//! The Skills store: reusable agent skills a sandbox either gets by default
//! or picks.
//!
//! **Entries.** `settings.json` `skills.entries` holds one [`SkillEntry`]
//! per skill: a stable random `id` (the generator of
//! [`crate::entry_store`]), a `name` unique in the store and checked by
//! [`crate::validation::skill_name`] (it becomes a folder name in the
//! guest), its `description`, where it came from ([`SkillSource`]), a
//! `default` switch, the `content_hash` (lowercase hex sha256 of its stored
//! `SKILL.md`) and `changed_ms` (raised when the content or the default
//! changes).
//!
//! **Content.** Each skill's `SKILL.md` (YAML frontmatter + markdown body,
//! read back with [`sandbox::parse_skill_markdown`]) lives in
//! `$NANOSB_HOME/desktop/skills/<id>/SKILL.md`, written to a temp file and
//! renamed. The whole file is at most [`SKILL_FILE_MAX`] bytes.
//!
//! **Rules.** Editing a catalog skill turns it into [`SkillSource::Custom`]
//! (no more update offers); an imported or custom skill keeps its source.
//! A sandbox uses every default it does not exclude plus every skill it
//! picks ([`effective`]).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use sandbox::SkillDef;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

use crate::entry_store::{random_id, valid_id, EntryPicks};
use crate::error::{ApiError, ApiErrorCode};
use crate::settings_store::{Settings, SettingsStore};

/// The largest stored `SKILL.md` (bytes): the runtime's limit for one
/// agent config file (`MAX_AGENT_CONFIG_FILE_BYTES`, 256 KiB) minus 4 KiB
/// for the per-agent wrapping (e.g. Cursor's `.mdc` header).
pub const SKILL_FILE_MAX: usize = 252 * 1024;

/// A skill's content file name.
pub const SKILL_FILE: &str = "SKILL.md";

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

fn not_found(id: &str) -> ApiError {
    ApiError::new(
        ApiErrorCode::NotFound,
        format!("skill {id} no longer exists"),
    )
}

/// Where a skill came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum SkillSource {
    /// Added from a catalog, content pinned as it was then: `catalog` is
    /// the catalog source's id (the built-ins `"nanosandbox"` and
    /// `"public"`, or a custom source's id, which may since have been
    /// removed); `url` is where it was downloaded from.
    Catalog {
        catalog: String,
        url: Option<String>,
    },
    /// Created or edited in the app; `from` is the catalog url of a
    /// catalog skill that was edited (absent in older files).
    Custom {
        #[serde(default)]
        from: Option<String>,
    },
    /// Imported from a file or folder (`from`: its path).
    Imported { from: String },
}

impl Default for SkillSource {
    fn default() -> Self {
        Self::Custom { from: None }
    }
}

/// A skill as `settings.json` stores it (never its content).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SkillEntry {
    /// 16 lowercase hex characters, never changed.
    pub id: String,
    /// Unique in the store; the skill's folder name in the guest.
    pub name: String,
    pub description: String,
    pub source: SkillSource,
    /// Every sandbox gets it unless it excludes it.
    pub default: bool,
    /// The projects whose new sandboxes get it ([`crate::project_gets`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub projects: Vec<String>,
    /// Lowercase hex sha256 of the stored `SKILL.md`.
    pub content_hash: String,
    /// When the content or the default last changed (ms since the epoch).
    #[ts(type = "number")]
    pub changed_ms: u64,
    /// Fields this app does not know (a newer app wrote them): kept as they
    /// are and written back unchanged.
    #[serde(flatten)]
    #[ts(skip)]
    pub extra: Map<String, Value>,
}

/// A skill catalog as `settings.json` `skills.catalogs` stores it: a custom
/// source (`builtin: false`, a random id, its name and URL), or only the
/// `enabled` switch and `removed` mark of the built-in (`builtin: true`,
/// id `public`; its name and URL come from the runtime). A row for the
/// former built-in `nanosandbox` is dropped when settings load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct CatalogSetting {
    pub id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// Where the list's `path` entries are read from (default: the URL's
    /// folder).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    pub enabled: bool,
    pub builtin: bool,
    /// A built-in the user removed: not listed until a catalog with its
    /// URL is added again.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
    /// Fields this app does not know (a newer app wrote them): kept as they
    /// are and written back unchanged.
    #[serde(flatten)]
    #[ts(skip)]
    pub extra: Map<String, Value>,
}

impl Default for CatalogSetting {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            url: String::new(),
            base_url: None,
            enabled: true,
            builtin: false,
            removed: false,
            extra: Map::new(),
        }
    }
}

/// A skill as the UI sends it (New / Edit).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SkillInput {
    /// `None` adds a skill; `Some` edits that one.
    pub id: Option<String>,
    pub name: String,
    pub description: String,
    /// When the agent should use it (empty: not written).
    pub when_to_use: String,
    /// Tools pre-approved for it (Claude).
    pub allowed_tools: Vec<String>,
    /// Glob patterns it attaches to.
    pub paths: Vec<String>,
    /// The markdown body (the whole `SKILL.md` at most [`SKILL_FILE_MAX`]
    /// bytes).
    pub body: String,
    pub default: bool,
}

/// `$NANOSB_HOME/desktop/skills`.
pub fn skills_dir(home: &Path) -> PathBuf {
    crate::persist::desktop_dir(home).join("skills")
}

/// `$NANOSB_HOME/desktop/skills/<id>/SKILL.md` (`id` must be checked with
/// [`valid_id`] first).
pub fn skill_file(home: &Path, id: &str) -> PathBuf {
    skills_dir(home).join(id).join(SKILL_FILE)
}

/// Lowercase hex sha256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A skill's Name as the field checks it ([`crate::validation::skill_name`],
/// the UI's message after `Name: `).
pub fn check_skill_name(name: &str) -> Result<(), String> {
    crate::validation::skill_name(name).map_err(|m| format!("Name: {m}"))
}

fn check_size(bytes: &[u8]) -> Result<(), ApiError> {
    if bytes.len() > SKILL_FILE_MAX {
        return Err(conflict(format!(
            "Skill is too large: at most {} KiB",
            SKILL_FILE_MAX / 1024
        )));
    }
    Ok(())
}

/// `def` as a `SKILL.md`: YAML frontmatter (every value JSON-quoted, which
/// is valid YAML; empty optional fields left out) and the body. Checked by
/// reading it back with the parser the runtime uses.
fn render(def: &SkillDef) -> Result<Vec<u8>, ApiError> {
    let mut fm = String::from("---\n");
    fm.push_str(&format!("name: {}\n", q(&def.name)));
    fm.push_str(&format!("description: {}\n", q(&def.description)));
    if !def.version.is_empty() {
        fm.push_str(&format!("version: {}\n", q(&def.version)));
    }
    if !def.tags.is_empty() {
        fm.push_str(&format!("tags: {}\n", q(&def.tags)));
    }
    if !def.when_to_use.is_empty() {
        fm.push_str(&format!("when_to_use: {}\n", q(&def.when_to_use)));
    }
    if !def.allowed_tools.is_empty() {
        fm.push_str(&format!("allowed_tools: {}\n", q(&def.allowed_tools)));
    }
    if let Some(u) = def.user_invocable {
        fm.push_str(&format!("user_invocable: {u}\n"));
    }
    if !def.paths.is_empty() {
        fm.push_str(&format!("paths: {}\n", q(&def.paths)));
    }
    fm.push_str("---\n\n");
    fm.push_str(&def.content);
    if !fm.ends_with('\n') {
        fm.push('\n');
    }
    sandbox::parse_skill_markdown(&def.name, &fm)
        .map_err(|e| conflict(format!("{} can't be saved as SKILL.md: {e}", def.name)))?;
    Ok(fm.into_bytes())
}

/// A frontmatter value, JSON-quoted (a string or a list of strings never
/// fails to serialize).
fn q<T: Serialize + ?Sized>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

/// Write `bytes` to `file` through a temp file in its folder and a rename.
fn write_atomic(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    crate::persist::refuse_linked_desktop(file)?;
    let dir = file.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{SKILL_FILE}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, file)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// A new id no entry of any store (or catalog) has.
fn new_id(s: &Settings) -> Result<String, ApiError> {
    random_id(&|id| {
        s.skills.entries.iter().any(|e| e.id == id)
            || s.skills.catalogs.iter().any(|c| c.id == id)
            || s.env
                .entries
                .iter()
                .chain(&s.secrets.entries)
                .any(|e| e.id == id)
    })
}

fn entries_patch(list: &[SkillEntry]) -> Value {
    serde_json::json!({ "skills": { "entries": list } })
}

// ── The store ─────────────────────────────────────────────────────────────

/// The skills, in the order they were added.
pub fn list(settings: &SettingsStore) -> Vec<SkillEntry> {
    settings.get().skills.entries
}

/// Add (`input.id == None`) or edit a skill and return it as saved.
///
/// Refused (`Conflict`): an invalid name (the field's message), a name the
/// store already has, a `SKILL.md` over [`SKILL_FILE_MAX`]; an edit of an id the
/// store does not have is `NotFound`. An edit keeps what the editor does
/// not show (`version`, `tags`, `user_invocable`) and turns a catalog skill
/// into a custom one that keeps its url as `from`. A stored file that can't
/// be read is an error (not silently replaced).
pub fn save(
    settings: &SettingsStore,
    home: &Path,
    input: SkillInput,
) -> Result<SkillEntry, ApiError> {
    check_skill_name(&input.name).map_err(conflict)?;
    // What the editor does not show, from the stored file (none yet, or an
    // id the store lacks, which `put` refuses as NotFound).
    let kept = match input.id.as_deref().filter(|id| valid_id(id)) {
        Some(id) => match content(home, id) {
            Ok(def) => Some(def),
            Err(e) if e.code == ApiErrorCode::NotFound => None,
            Err(e) => return Err(e),
        },
        None => None,
    };
    let def = SkillDef {
        name: input.name,
        description: input.description,
        content: input.body,
        version: kept.as_ref().map(|k| k.version.clone()).unwrap_or_default(),
        tags: kept.as_ref().map(|k| k.tags.clone()).unwrap_or_default(),
        when_to_use: input.when_to_use,
        allowed_tools: input.allowed_tools,
        user_invocable: kept.as_ref().and_then(|k| k.user_invocable),
        paths: input.paths,
    };
    put(settings, home, input.id, def, None, input.default)
}

/// Add `def` (a catalog download or an import) as a new skill from
/// `source`, not a default. Checked like [`save`].
pub fn add_def(
    settings: &SettingsStore,
    home: &Path,
    def: SkillDef,
    source: SkillSource,
) -> Result<SkillEntry, ApiError> {
    check_skill_name(&def.name).map_err(conflict)?;
    put(settings, home, None, def, Some(source), false)
}

/// Replace skill `id`'s content with `def` (a catalog update), keeping its
/// id and default; its source becomes `source`. Checked like [`save`].
pub fn replace_def(
    settings: &SettingsStore,
    home: &Path,
    id: &str,
    def: SkillDef,
    source: SkillSource,
) -> Result<SkillEntry, ApiError> {
    check_skill_name(&def.name).map_err(conflict)?;
    let default = settings
        .get()
        .skills
        .entries
        .iter()
        .find(|e| e.id == id)
        .ok_or_else(|| not_found(id))?
        .default;
    put(
        settings,
        home,
        Some(id.to_string()),
        def,
        Some(source),
        default,
    )
}

/// The `content_hash` `def` would be stored with.
pub fn rendered_hash(def: &SkillDef) -> Result<String, ApiError> {
    Ok(sha256_hex(&render(def)?))
}

/// The `SKILL.md` text `def` would be stored as.
pub fn rendered_text(def: &SkillDef) -> Result<String, ApiError> {
    Ok(String::from_utf8_lossy(&render(def)?).into_owned())
}

/// Write `def` for skill `id` (a new one when `None`) and its entry; the
/// content file first, put back as it was when `settings.json` can't be
/// saved. `source` is the new skill's; for an edit, `None` keeps it (a
/// catalog skill becomes custom: see [`save`]) and `Some` replaces it.
fn put(
    settings: &SettingsStore,
    home: &Path,
    id: Option<String>,
    def: SkillDef,
    source: Option<SkillSource>,
    default: bool,
) -> Result<SkillEntry, ApiError> {
    let bytes = render(&def)?;
    check_size(&bytes)?;
    let hash = sha256_hex(&bytes);
    // What the file held before, to undo a failed save.
    let mut undo: Option<(PathBuf, Option<Vec<u8>>)> = None;
    let mut saved: Option<SkillEntry> = None;
    let result = settings.update_with(|cur| {
        let mut list = cur.skills.entries.clone();
        let current = match &id {
            Some(id) => Some(
                list.iter()
                    .position(|e| &e.id == id)
                    .ok_or_else(|| not_found(id))?,
            ),
            None => None,
        };
        if list
            .iter()
            .any(|e| e.name == def.name && id.as_ref() != Some(&e.id))
        {
            return Err(conflict(format!("{} exists", def.name)));
        }
        let now = epoch_ms();
        let next = match current.map(|i| list[i].clone()) {
            Some(old) => {
                let changed = old.content_hash != hash || old.default != default;
                SkillEntry {
                    name: def.name.clone(),
                    description: def.description.clone(),
                    source: match (source.clone(), old.source) {
                        (Some(new), _) => new,
                        (None, SkillSource::Catalog { url, .. }) => {
                            SkillSource::Custom { from: url }
                        }
                        (None, other) => other,
                    },
                    default,
                    content_hash: hash.clone(),
                    changed_ms: if changed {
                        now.max(old.changed_ms + 1)
                    } else {
                        old.changed_ms
                    },
                    ..old
                }
            }
            None => SkillEntry {
                id: new_id(cur)?,
                name: def.name.clone(),
                description: def.description.clone(),
                source: source.clone().unwrap_or_default(),
                default,
                projects: Vec::new(),
                content_hash: hash.clone(),
                changed_ms: now,
                extra: Map::new(),
            },
        };
        let file = skill_file(home, &next.id);
        let before = std::fs::read(&file).ok();
        write_atomic(&file, &bytes)
            .map_err(|e| ApiError::internal(format!("could not save {}: {e}", file.display())))?;
        undo = Some((file, before));
        match current {
            Some(i) => list[i] = next.clone(),
            None => list.push(next.clone()),
        }
        saved = Some(next);
        Ok(entries_patch(&list))
    });
    match result {
        Ok(_) => saved.ok_or_else(|| ApiError::internal("the skill was not saved")),
        Err(e) => {
            // Put the content back as it was (best effort: the save's own
            // error is what the user needs).
            if let Some((file, before)) = undo {
                match before {
                    Some(b) => {
                        let _ = write_atomic(&file, &b);
                    }
                    None => {
                        if let Some(dir) = file.parent() {
                            let _ = std::fs::remove_dir_all(dir);
                        }
                    }
                }
            }
            Err(e)
        }
    }
}

/// Skill `id`'s stored content, parsed (`NotFound` when it has none).
pub fn content(home: &Path, id: &str) -> Result<SkillDef, ApiError> {
    if !valid_id(id) {
        return Err(not_found(id));
    }
    let file = skill_file(home, id);
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(not_found(id)),
        Err(e) => return Err(conflict(format!("could not read {}: {e}", file.display()))),
    };
    sandbox::parse_skill_markdown(id, &text)
        .map_err(|e| conflict(format!("{} can't be read: {e}", file.display())))
}

/// Delete skill `id`: `settings.json` first, then its folder.
pub fn delete(settings: &SettingsStore, home: &Path, id: &str) -> Result<(), ApiError> {
    if !valid_id(id) {
        return Err(not_found(id));
    }
    settings.update_with(|cur| {
        let list = &cur.skills.entries;
        if !list.iter().any(|e| e.id == id) {
            return Err(not_found(id));
        }
        let keep: Vec<SkillEntry> = list.iter().filter(|e| e.id != id).cloned().collect();
        Ok(entries_patch(&keep))
    })?;
    let dir = skills_dir(home).join(id);
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(conflict(format!(
            "deleted, but its folder {} was not: {e}",
            dir.display()
        ))),
    }
}

/// Turn skill `id`'s default on or off and return it as saved.
pub fn set_default(settings: &SettingsStore, id: &str, on: bool) -> Result<SkillEntry, ApiError> {
    let now = settings.get();
    let current = now
        .skills
        .entries
        .iter()
        .find(|e| e.id == id)
        .ok_or_else(|| not_found(id))?;
    if current.default == on {
        return Ok(current.clone());
    }
    let mut saved = None;
    settings.update_with(|cur| {
        let mut list = cur.skills.entries.clone();
        let e = list
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or_else(|| not_found(id))?;
        if e.default != on {
            e.default = on;
            e.changed_ms = epoch_ms().max(e.changed_ms + 1);
        }
        saved = Some(e.clone());
        Ok(entries_patch(&list))
    })?;
    saved.ok_or_else(|| ApiError::internal("the skill was not saved"))
}

/// The catalog source `entry` was added from, if it was.
pub fn entry_catalog_id(entry: &SkillEntry) -> Option<&str> {
    match &entry.source {
        SkillSource::Catalog { catalog, .. } => Some(catalog),
        _ => None,
    }
}

// ── Catalog sources ───────────────────────────────────────────────────────

/// The built-in catalogs' ids and names, in listing order. The runtime's
/// `nanosandbox` source (the repo's own skills list) is not offered here.
pub const BUILTIN_CATALOGS: [(&str, &str); 1] = [(sandbox::BUILTIN_CATALOG_PUBLIC, "Public")];

/// The former built-in `nanosandbox`: its stored switch is dropped quietly.
const RETIRED_CATALOG: &str = sandbox::BUILTIN_CATALOG_NANOSANDBOX;

/// `id` is a built-in catalog's.
pub fn is_builtin_catalog(id: &str) -> bool {
    BUILTIN_CATALOGS.iter().any(|(b, _)| *b == id)
}

fn catalogs_patch(list: &[CatalogSetting]) -> Value {
    serde_json::json!({ "skills": { "catalogs": list } })
}

fn catalog_not_found(id: &str) -> ApiError {
    ApiError::new(
        ApiErrorCode::NotFound,
        format!("catalog {id} no longer exists"),
    )
}

/// The stored catalog rows (custom sources in the order added, and the
/// built-ins' switches).
pub fn catalog_settings(settings: &SettingsStore) -> Vec<CatalogSetting> {
    settings.get().skills.catalogs
}

/// Whether catalog `id` (built-in or custom) is switched on (`None`: no
/// such catalog).
pub fn catalog_enabled(stored: &[CatalogSetting], id: &str) -> Option<bool> {
    match stored.iter().find(|c| c.id == id) {
        Some(c) => Some(c.enabled),
        None => is_builtin_catalog(id).then_some(true),
    }
}

/// Built-in catalog `id` was removed by the user.
pub fn catalog_removed(stored: &[CatalogSetting], id: &str) -> bool {
    stored.iter().any(|c| c.id == id && c.builtin && c.removed)
}

/// List removed built-in `id` again, switched on.
pub fn restore_builtin(settings: &SettingsStore, id: &str) -> Result<(), ApiError> {
    settings.update_with(|cur| {
        let list: Vec<CatalogSetting> = cur
            .skills
            .catalogs
            .iter()
            .filter(|c| c.id != id)
            .cloned()
            .collect();
        Ok(catalogs_patch(&list))
    })?;
    Ok(())
}

/// A catalog's Name as the field checks it, unique among the catalogs in
/// any case (`except`: the one being edited).
fn check_catalog_name(cur: &Settings, name: &str, except: Option<&str>) -> Result<(), ApiError> {
    crate::validation::field_error("Name", crate::validation::catalog_name(name))?;
    let taken = BUILTIN_CATALOGS
        .iter()
        .filter(|(id, _)| !catalog_removed(&cur.skills.catalogs, id))
        .map(|(_, n)| n.to_string())
        .chain(
            cur.skills
                .catalogs
                .iter()
                .filter(|c| !c.builtin && Some(c.id.as_str()) != except)
                .map(|c| c.name.clone()),
        )
        .any(|n| n.to_lowercase() == name.to_lowercase());
    if taken {
        return Err(conflict(format!("Name: A catalog named {name} exists")));
    }
    Ok(())
}

/// Check a custom catalog before it is fetched: its name (filled in, ≤ 64,
/// unique in any case), its URL and base URL
/// ([`crate::validation::catalog_url`]); `id` must be a custom source's.
pub fn check_catalog(
    settings: &SettingsStore,
    id: Option<&str>,
    name: &str,
    url: &str,
    base_url: Option<&str>,
) -> Result<(), ApiError> {
    let cur = settings.get();
    if let Some(id) = id {
        if is_builtin_catalog(id) {
            return Err(conflict("A built-in catalog can't be changed"));
        }
        if !cur.skills.catalogs.iter().any(|c| c.id == id && !c.builtin) {
            return Err(catalog_not_found(id));
        }
    }
    check_catalog_name(&cur, name, id)?;
    crate::validation::field_error("URL", crate::validation::catalog_url(url))?;
    if let Some(b) = base_url {
        crate::validation::field_error("Base URL", crate::validation::catalog_url(b))?;
    }
    Ok(())
}

/// Add (`id == None`) or edit a custom catalog (checked again under the
/// store's lock) and return it as saved; an edit keeps its switch.
pub fn put_catalog(
    settings: &SettingsStore,
    id: Option<&str>,
    name: &str,
    url: &str,
    base_url: Option<&str>,
) -> Result<CatalogSetting, ApiError> {
    check_catalog(settings, id, name, url, base_url)?;
    let mut saved = None;
    settings.update_with(|cur| {
        check_catalog_name(cur, name, id)?;
        let mut list = cur.skills.catalogs.clone();
        let row = match id {
            Some(id) => {
                let row = list
                    .iter_mut()
                    .find(|c| c.id == id && !c.builtin)
                    .ok_or_else(|| catalog_not_found(id))?;
                row.name = name.to_string();
                row.url = url.to_string();
                row.base_url = base_url.map(str::to_string);
                row.clone()
            }
            None => {
                let row = CatalogSetting {
                    id: new_id(cur)?,
                    name: name.to_string(),
                    url: url.to_string(),
                    base_url: base_url.map(str::to_string),
                    ..CatalogSetting::default()
                };
                list.push(row.clone());
                row
            }
        };
        saved = Some(row);
        Ok(catalogs_patch(&list))
    })?;
    saved.ok_or_else(|| ApiError::internal("the catalog was not saved"))
}

/// Switch catalog `id` (built-in or custom) on or off.
pub fn set_catalog_enabled(settings: &SettingsStore, id: &str, on: bool) -> Result<(), ApiError> {
    settings.update_with(|cur| {
        let mut list = cur.skills.catalogs.clone();
        match list.iter_mut().find(|c| c.id == id) {
            Some(row) => row.enabled = on,
            None if is_builtin_catalog(id) => list.push(CatalogSetting {
                id: id.to_string(),
                enabled: on,
                builtin: true,
                ..CatalogSetting::default()
            }),
            None => return Err(catalog_not_found(id)),
        }
        Ok(catalogs_patch(&list))
    })?;
    Ok(())
}

/// Remove catalog `id` (its installed skills stay). A built-in is kept as
/// a `removed` mark: adding a catalog with its URL lists it again.
pub fn delete_catalog(settings: &SettingsStore, id: &str) -> Result<(), ApiError> {
    if is_builtin_catalog(id) {
        settings.update_with(|cur| {
            let mut list: Vec<CatalogSetting> = cur
                .skills
                .catalogs
                .iter()
                .filter(|c| c.id != id)
                .cloned()
                .collect();
            list.push(CatalogSetting {
                id: id.to_string(),
                enabled: false,
                builtin: true,
                removed: true,
                ..CatalogSetting::default()
            });
            Ok(catalogs_patch(&list))
        })?;
        return Ok(());
    }
    settings.update_with(|cur| {
        let list = &cur.skills.catalogs;
        if !list.iter().any(|c| c.id == id) {
            return Err(catalog_not_found(id));
        }
        let keep: Vec<CatalogSetting> = list.iter().filter(|c| c.id != id).cloned().collect();
        Ok(catalogs_patch(&keep))
    })?;
    Ok(())
}

// ── A sandbox's set ───────────────────────────────────────────────────────

/// The skills a sandbox with `picks` uses, in store order: every default it
/// does not exclude, plus every skill it picks (ids no skill has are
/// ignored).
pub fn effective<'a>(entries: &'a [SkillEntry], picks: &EntryPicks) -> Vec<&'a SkillEntry> {
    entries
        .iter()
        .filter(|e| picks.picked.contains(&e.id) || (e.default && !picks.excluded.contains(&e.id)))
        .collect()
}

// ── Loading ───────────────────────────────────────────────────────────────

/// Drop entries a hand-edited or damaged `settings.json` holds
/// ([`crate::settings_store::Settings::sanitize`]): one message each. Dropped:
/// a bad id or name, an id or a name seen before.
pub fn sanitize(entries: &mut Vec<SkillEntry>) -> Vec<String> {
    let mut out = Vec::new();
    let mut ids: BTreeSet<String> = BTreeSet::new();
    let mut names: BTreeSet<String> = BTreeSet::new();
    entries.retain(|e| {
        let problem = if !valid_id(&e.id) {
            Some(format!("'{}' has no valid id", e.name))
        } else if let Err(why) = check_skill_name(&e.name) {
            Some(format!("'{}': {why}", e.name))
        } else if ids.contains(&e.id) {
            Some(format!("the id of {} is listed twice", e.name))
        } else if names.contains(&e.name) {
            Some(format!("{} is listed twice", e.name))
        } else {
            None
        };
        if let Some(why) = problem {
            out.push(format!("skills.entries: {why}; the entry is ignored"));
            return false;
        }
        ids.insert(e.id.clone());
        names.insert(e.name.clone());
        true
    });
    out
}

/// Drop `skills.catalogs` rows a hand-edited or damaged `settings.json`
/// holds: one message each. Dropped: a built-in row whose id is not a
/// built-in's, a custom row with a bad id, name or URL, an id seen before,
/// a custom name seen before (any case, built-ins' included).
pub fn sanitize_catalogs(rows: &mut Vec<CatalogSetting>) -> Vec<String> {
    let mut out = Vec::new();
    let mut ids: BTreeSet<String> = BTreeSet::new();
    let removed: Vec<String> = rows
        .iter()
        .filter(|c| c.builtin && c.removed)
        .map(|c| c.id.clone())
        .collect();
    let mut names: BTreeSet<String> = BUILTIN_CATALOGS
        .iter()
        .filter(|(id, _)| !removed.iter().any(|r| r == id))
        .map(|(_, n)| n.to_lowercase())
        .collect();
    rows.retain(|c| c.id != RETIRED_CATALOG || !c.builtin);
    rows.retain(|c| {
        let problem = if c.builtin {
            (!is_builtin_catalog(&c.id)).then(|| format!("'{}' is not a built-in catalog", c.id))
        } else if !valid_id(&c.id) {
            Some(format!("'{}' has no valid id", c.name))
        } else if let Err(why) = crate::validation::catalog_name(&c.name) {
            Some(format!("'{}': Name: {why}", c.name))
        } else if let Err(why) = crate::validation::catalog_url(&c.url) {
            Some(format!("{}: URL: {why}", c.name))
        } else if let Some(Err(why)) = c.base_url.as_deref().map(crate::validation::catalog_url) {
            Some(format!("{}: Base URL: {why}", c.name))
        } else if names.contains(&c.name.to_lowercase()) {
            Some(format!("{} is listed twice", c.name))
        } else {
            None
        };
        let problem = problem.or_else(|| {
            ids.contains(&c.id)
                .then(|| format!("the id of {} is listed twice", c.id))
        });
        if let Some(why) = problem {
            out.push(format!("skills.catalogs: {why}; the entry is ignored"));
            return false;
        }
        ids.insert(c.id.clone());
        if !c.builtin {
            names.insert(c.name.to_lowercase());
        }
        true
    });
    out
}

#[cfg(test)]
#[path = "skill_store_tests.rs"]
mod tests;
