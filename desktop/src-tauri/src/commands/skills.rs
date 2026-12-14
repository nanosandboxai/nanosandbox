//! The Skills store over IPC ([`crate::skill_store`]): the page (list, get,
//! save, delete, default), the catalog with its cache, adding many skills
//! at once (catalog, installed, file), import scans and catalog updates.
//!
//! **Catalog cache.** `$NANOSB_HOME/desktop/skills-catalog.json`
//! (`{ fetched_ms, failed_ms, items, updates }`) holds the merged catalog
//! ([`AgentsRegistryClient::list_catalog_with_errors`]). It is used while
//! younger than [`CATALOG_MAX_AGE_MS`], else fetched again; Refresh always
//! fetches. When a catalog fails, the catalogs that answered are merged
//! with the failed one's cached items and returned with `offline: true`;
//! `failed_ms` records the attempt, and for [`CATALOG_RETRY_MS`] after it
//! calls without Refresh use the cache. `updates` maps an installed
//! catalog skill's id to the hash its catalog content had at the last
//! Refresh: only a Refresh downloads every installed catalog skill, and an
//! update is available while that hash differs from the stored one.
//!
//! Catalog calls are blocking network I/O: every command runs off the
//! async runtime ([`blocking`]).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use sandbox::{AgentsRegistryClient, CatalogSkill, CatalogSource, SkillDef};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use ts_rs::TS;

use super::sandboxes::blocking;
use crate::error::{ApiError, ApiErrorCode};
use crate::settings_store::SettingsStore;
use crate::skill_store::{self, SkillEntry, SkillInput, SkillSource, SKILL_FILE, SKILL_FILE_MAX};

/// The catalog cache's file name in `$NANOSB_HOME/desktop`.
pub const CATALOG_FILE: &str = "skills-catalog.json";

/// How long the cached catalog is used before it is fetched again (24 h).
pub const CATALOG_MAX_AGE_MS: u64 = 24 * 60 * 60 * 1000;

/// After a failed fetch, how long calls without `refresh` use the cache
/// instead of trying again (10 min).
pub const CATALOG_RETRY_MS: u64 = 10 * 60 * 1000;

/// A skill as the editor shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SkillDetail {
    pub entry: SkillEntry,
    pub body: String,
    pub when_to_use: String,
    pub allowed_tools: Vec<String>,
    pub paths: Vec<String>,
}

/// What deleting a skill changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SkillDeleteResult {
    /// The sandboxes whose picks dropped it (per-sandbox picks arrive with
    /// Task 5, which fills this; empty until then).
    pub sandboxes_updated: Vec<String>,
}

/// One catalog skill as the Add skills sheet lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct CatalogItem {
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    /// `"nanosandbox"` or `"public"` (as [`SkillSource::Catalog`] names it).
    pub source: String,
    /// The store's skill of this name, if any.
    pub installed_id: Option<String>,
    /// The installed catalog skill differs from the catalog (known after a
    /// Refresh).
    pub update_available: bool,
}

/// The catalog, from the network or the cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct CatalogList {
    pub items: Vec<CatalogItem>,
    /// When the list was fetched (ms since the epoch; 0: never).
    #[ts(type = "number")]
    pub fetched_ms: u64,
    /// The fetch failed: `items` is the cached list (or what could be read).
    pub offline: bool,
}

/// One skill to add.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum AddSkill {
    /// Download a catalog skill by name.
    Catalog { name: String },
    /// A skill the store has (the caller picks it).
    Installed { id: String },
    /// Import a `SKILL.md` file (a path from [`import_scan`]).
    File { path: String },
}

impl AddSkill {
    /// `catalog:<name>`, `installed:<id>` or `file:<path>`.
    fn key(&self) -> String {
        match self {
            Self::Catalog { name } => format!("catalog:{name}"),
            Self::Installed { id } => format!("installed:{id}"),
            Self::File { path } => format!("file:{path}"),
        }
    }
}

/// One item's outcome: `ok` the skill, else `error` why not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddSkillResult {
    /// The item's key ([`AddSkill`]: `catalog:<name>` …).
    pub key: String,
    pub ok: Option<SkillEntry>,
    pub error: Option<String>,
}

/// A `SKILL.md` an import scan found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ImportCandidate {
    /// The `SKILL.md` file.
    pub path: String,
    /// Its frontmatter name, else its folder's name.
    pub name: String,
    /// Why it can't be imported.
    pub error: Option<String>,
}

/// `$NANOSB_HOME/desktop/skills-catalog.json`.
pub fn catalog_file(home: &Path) -> PathBuf {
    crate::persist::desktop_dir(home).join(CATALOG_FILE)
}

/// The cache file's contents.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct CatalogCache {
    /// The last fetch every catalog answered (0: never).
    fetched_ms: u64,
    /// The last fetch some catalog failed (0: none since `fetched_ms`).
    failed_ms: u64,
    items: Vec<CatalogSkill>,
    /// Installed skill id → the hash its catalog content had at the last
    /// Refresh.
    updates: BTreeMap<String, String>,
}

fn read_cache(home: &Path) -> Option<CatalogCache> {
    let text = std::fs::read_to_string(catalog_file(home)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Best effort: a cache that can't be written is fetched again next time.
/// Callers hold [`cache_lock`].
fn write_cache(home: &Path, cache: &CatalogCache) {
    let file = catalog_file(home);
    let result = (|| {
        let dir = file.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join(format!(".{CATALOG_FILE}.{}.tmp", std::process::id()));
        let bytes = serde_json::to_vec_pretty(cache).map_err(std::io::Error::other)?;
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &file)
    })();
    if let Err(e) = result {
        eprintln!("nanosb-desktop: could not write {}: {e}", file.display());
    }
}

/// The catalog list (cached while fresh unless `refresh`) and whether a
/// fetch failed.
fn load_catalog(home: &Path, client: &AgentsRegistryClient, refresh: bool, now: u64) -> Loaded {
    if let Some(c) = read_cache(home) {
        let fresh = now.saturating_sub(c.fetched_ms) < CATALOG_MAX_AGE_MS;
        let backing_off = now.saturating_sub(c.failed_ms) < CATALOG_RETRY_MS;
        if !refresh && (fresh || backing_off) {
            let offline = c.failed_ms > c.fetched_ms;
            return Loaded {
                unavailable: offline && c.fetched_ms == 0,
                cache: c,
                offline,
            };
        }
    }
    let (items, errors) = client.list_catalog_with_errors();
    let _lock = cache_lock();
    // Read again under the lock: another command may have written it.
    let cached = read_cache(home);
    let cache = if errors.is_empty() {
        CatalogCache {
            fetched_ms: now,
            failed_ms: 0,
            items,
            updates: cached.map(|c| c.updates).unwrap_or_default(),
        }
    } else {
        // The catalogs that answered, fresh; the failed ones as cached.
        let failed: Vec<CatalogSource> = errors.iter().map(|(src, _)| *src).collect();
        let old = cached.unwrap_or_default();
        let mut merged = items;
        let kept: Vec<CatalogSkill> = old
            .items
            .into_iter()
            .filter(|s| failed.contains(&s.source) && !merged.iter().any(|m| m.name == s.name))
            .collect();
        merged.extend(kept);
        CatalogCache {
            fetched_ms: old.fetched_ms,
            failed_ms: now,
            items: merged,
            updates: old.updates,
        }
    };
    write_cache(home, &cache);
    let offline = !errors.is_empty();
    Loaded {
        unavailable: offline && cache.fetched_ms == 0,
        cache,
        offline,
    }
}

/// A catalog list as [`load_catalog`] found it.
struct Loaded {
    cache: CatalogCache,
    /// Some catalog failed (now or within the backoff).
    offline: bool,
    /// It failed and no full list was ever fetched: a missing name may
    /// just be unreachable.
    unavailable: bool,
}

/// Serializes the cache's read-modify-write (one process: the app).
fn cache_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// `"nanosandbox"` or `"public"`.
fn catalog_name(source: CatalogSource) -> &'static str {
    match source {
        CatalogSource::Nanosandbox => "nanosandbox",
        CatalogSource::Public => "public",
    }
}

/// The catalog `entry` was added from, if it was.
fn entry_catalog(entry: &SkillEntry) -> Option<&str> {
    match &entry.source {
        SkillSource::Catalog { catalog, .. } => Some(catalog),
        _ => None,
    }
}

/// Download `skill`, named as the catalog names it.
fn fetch(client: &AgentsRegistryClient, skill: &CatalogSkill) -> Result<SkillDef, String> {
    let mut def = client.fetch_catalog_skill(skill)?;
    def.name = skill.name.clone();
    Ok(def)
}

/// The catalog: cached unless stale or `refresh`. A Refresh also downloads
/// each installed catalog skill to find updates.
pub fn catalog(
    settings: &SettingsStore,
    home: &Path,
    client: &AgentsRegistryClient,
    refresh: bool,
    now: u64,
) -> CatalogList {
    let Loaded {
        mut cache, offline, ..
    } = load_catalog(home, client, refresh, now);
    let entries = skill_store::list(settings);
    if refresh && !offline {
        let mut updates = BTreeMap::new();
        for e in &entries {
            let Some(cat) = entry_catalog(e) else {
                continue;
            };
            let Some(skill) = cache
                .items
                .iter()
                .find(|s| s.name == e.name && catalog_name(s.source) == cat)
            else {
                continue;
            };
            let hash = fetch(client, skill)
                .and_then(|def| skill_store::rendered_hash(&def).map_err(|e| e.message));
            match hash {
                Ok(h) => {
                    updates.insert(e.id.clone(), h);
                }
                Err(m) => eprintln!("nanosb-desktop: update check of {}: {m}", e.name),
            }
        }
        let _lock = cache_lock();
        // Only `updates` changes: keep what another command wrote.
        if let Some(mut current) = read_cache(home) {
            current.updates = updates.clone();
            write_cache(home, &current);
        }
        cache.updates = updates;
    }
    let items = cache
        .items
        .iter()
        .map(|s| {
            let installed = entries.iter().find(|e| e.name == s.name);
            let update_available = installed.is_some_and(|e| {
                entry_catalog(e) == Some(catalog_name(s.source))
                    && cache
                        .updates
                        .get(&e.id)
                        .is_some_and(|h| *h != e.content_hash)
            });
            CatalogItem {
                name: s.name.clone(),
                description: s.description.clone(),
                tags: s.tags.clone(),
                source: catalog_name(s.source).to_string(),
                installed_id: installed.map(|e| e.id.clone()),
                update_available,
            }
        })
        .collect();
    CatalogList {
        items,
        fetched_ms: cache.fetched_ms,
        offline,
    }
}

fn already_installed(name: &str) -> String {
    format!("Already installed: {name}")
}

/// Add each item on its own: one that fails never stops the others.
pub fn add(
    settings: &SettingsStore,
    home: &Path,
    client: &AgentsRegistryClient,
    items: Vec<AddSkill>,
    now: u64,
) -> Vec<AddSkillResult> {
    let mut catalog: Option<Loaded> = None;
    items
        .into_iter()
        .map(|item| {
            let key = item.key();
            let result = match item {
                AddSkill::Catalog { name } => {
                    let loaded =
                        catalog.get_or_insert_with(|| load_catalog(home, client, false, now));
                    add_catalog(settings, home, client, loaded, &name)
                }
                AddSkill::Installed { id } => skill_store::list(settings)
                    .into_iter()
                    .find(|e| e.id == id)
                    .ok_or_else(|| format!("skill {id} no longer exists")),
                AddSkill::File { path } => add_file(settings, home, Path::new(&path)),
            };
            match result {
                Ok(e) => AddSkillResult {
                    key,
                    ok: Some(e),
                    error: None,
                },
                Err(m) => AddSkillResult {
                    key,
                    ok: None,
                    error: Some(m),
                },
            }
        })
        .collect()
}

fn add_catalog(
    settings: &SettingsStore,
    home: &Path,
    client: &AgentsRegistryClient,
    loaded: &Loaded,
    name: &str,
) -> Result<SkillEntry, String> {
    let skill = loaded.cache.items.iter().find(|s| s.name == name);
    if let Some(e) = skill_store::list(settings)
        .into_iter()
        .find(|e| e.name == name)
    {
        // The same catalog skill is already there: that one.
        let same = match (entry_catalog(&e), skill) {
            (Some(cat), Some(s)) => cat == catalog_name(s.source),
            (Some(_), None) => true,
            (None, _) => false,
        };
        return if same {
            Ok(e)
        } else {
            Err(already_installed(name))
        };
    }
    let skill = skill.ok_or_else(|| {
        if loaded.unavailable {
            "Catalog unavailable — try again when online".to_string()
        } else {
            format!("Not in the catalog: {name}")
        }
    })?;
    let def = fetch(client, skill)?;
    skill_store::add_def(
        settings,
        home,
        def,
        SkillSource::Catalog {
            catalog: catalog_name(skill.source).to_string(),
            url: skill.url.clone(),
        },
    )
    .map_err(|e| e.message)
}

/// The name a `SKILL.md` gets without one in its frontmatter: its folder's
/// (another file: its own stem).
fn fallback_name(file: &Path) -> String {
    let named = if file.file_name().is_some_and(|n| n == SKILL_FILE) {
        file.parent().and_then(Path::file_name)
    } else {
        file.file_stem()
    };
    named
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Read and parse a skill file (`Err`: why it can't be imported).
fn read_skill_file(file: &Path) -> Result<SkillDef, String> {
    let len = std::fs::metadata(file)
        .map_err(|e| format!("could not read {}: {e}", file.display()))?
        .len();
    if len > SKILL_FILE_MAX as u64 {
        return Err(format!(
            "Skill is too large: at most {} KiB",
            SKILL_FILE_MAX / 1024
        ));
    }
    let text = std::fs::read_to_string(file)
        .map_err(|e| format!("could not read {}: {e}", file.display()))?;
    sandbox::parse_skill_markdown(&fallback_name(file), &text)
}

fn add_file(settings: &SettingsStore, home: &Path, file: &Path) -> Result<SkillEntry, String> {
    let def = read_skill_file(file)?;
    skill_store::add_def(
        settings,
        home,
        def,
        SkillSource::Imported {
            from: file.display().to_string(),
        },
    )
    .map_err(|e| e.message)
}

fn candidate(settings: &SettingsStore, file: &Path) -> ImportCandidate {
    let (name, error) = match read_skill_file(file) {
        Ok(def) => {
            let error = skill_store::check_skill_name(&def.name).err().or_else(|| {
                skill_store::list(settings)
                    .iter()
                    .any(|e| e.name == def.name)
                    .then(|| already_installed(&def.name))
            });
            (def.name, error)
        }
        Err(e) => (fallback_name(file), Some(e)),
    };
    ImportCandidate {
        path: file.display().to_string(),
        name,
        error,
    }
}

/// The skills at `path`: a skill file, or a folder holding `SKILL.md`
/// and/or subfolders that do (each direct subfolder, by name). Other files
/// next to a `SKILL.md` are ignored.
pub fn import_scan(
    settings: &SettingsStore,
    path: &Path,
) -> Result<Vec<ImportCandidate>, ApiError> {
    let meta = std::fs::metadata(path).map_err(|e| {
        ApiError::new(
            ApiErrorCode::NotFound,
            format!("could not read {}: {e}", path.display()),
        )
    })?;
    if meta.is_file() {
        return Ok(vec![candidate(settings, path)]);
    }
    let mut out = Vec::new();
    let own = path.join(SKILL_FILE);
    if own.is_file() {
        out.push(candidate(settings, &own));
    }
    let mut subs: Vec<PathBuf> = std::fs::read_dir(path)
        .map_err(|e| {
            ApiError::new(
                ApiErrorCode::Conflict,
                format!("could not read {}: {e}", path.display()),
            )
        })?
        .filter_map(|d| d.ok().map(|d| d.path()))
        .filter(|p| p.is_dir() && p.join(SKILL_FILE).is_file())
        .collect();
    subs.sort();
    out.extend(
        subs.iter()
            .map(|d| candidate(settings, &d.join(SKILL_FILE))),
    );
    Ok(out)
}

/// Download catalog skill `id` again and replace its content (same id and
/// default).
pub fn update(
    settings: &SettingsStore,
    home: &Path,
    client: &AgentsRegistryClient,
    id: &str,
    now: u64,
) -> Result<SkillEntry, ApiError> {
    let conflict = |m: String| ApiError::new(ApiErrorCode::Conflict, m);
    let entry = skill_store::list(settings)
        .into_iter()
        .find(|e| e.id == id)
        .ok_or_else(|| {
            ApiError::new(
                ApiErrorCode::NotFound,
                format!("skill {id} no longer exists"),
            )
        })?;
    let cat = entry_catalog(&entry)
        .ok_or_else(|| conflict(format!("{} is not from a catalog", entry.name)))?
        .to_string();
    let cache = load_catalog(home, client, false, now).cache;
    let skill = cache
        .items
        .iter()
        .find(|s| s.name == entry.name && catalog_name(s.source) == cat)
        .ok_or_else(|| conflict(format!("{} is no longer in the catalog", entry.name)))?;
    let def = fetch(client, skill).map_err(conflict)?;
    skill_store::replace_def(
        settings,
        home,
        id,
        def,
        SkillSource::Catalog {
            catalog: cat,
            url: skill.url.clone(),
        },
    )
}

/// Skill `id` with its content, for the editor.
pub fn detail(settings: &SettingsStore, home: &Path, id: &str) -> Result<SkillDetail, ApiError> {
    let entry = skill_store::list(settings)
        .into_iter()
        .find(|e| e.id == id)
        .ok_or_else(|| {
            ApiError::new(
                ApiErrorCode::NotFound,
                format!("skill {id} no longer exists"),
            )
        })?;
    let def = skill_store::content(home, id)?;
    Ok(SkillDetail {
        entry,
        body: def.content,
        when_to_use: def.when_to_use,
        allowed_tools: def.allowed_tools,
        paths: def.paths,
    })
}

/// Delete skill `id`.
pub fn delete(
    settings: &SettingsStore,
    home: &Path,
    id: &str,
) -> Result<SkillDeleteResult, ApiError> {
    skill_store::delete(settings, home, id)?;
    Ok(SkillDeleteResult::default())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn home() -> PathBuf {
    nanosb_host::supervisor::nanosb_home()
}

/// Broadcast `settings.json` after a change to the store (only when one
/// was made).
fn settings_changed(app: &AppHandle) {
    super::prefs::emit_settings(app);
}

// ── Commands ──────────────────────────────────────────────────────────────

/// The store's skills, in the order they were added.
#[tauri::command]
pub async fn skills_list(app: AppHandle) -> Result<Vec<SkillEntry>, ApiError> {
    blocking(move || Ok(skill_store::list(&app.state::<SettingsStore>()))).await
}

/// Skill `id` with its content.
#[tauri::command]
pub async fn skill_get(app: AppHandle, id: String) -> Result<SkillDetail, ApiError> {
    blocking(move || detail(&app.state::<SettingsStore>(), &home(), &id)).await
}

/// Add (`input.id == null`) or edit a skill ([`skill_store::save`]).
#[tauri::command]
pub async fn skill_save(app: AppHandle, input: SkillInput) -> Result<SkillEntry, ApiError> {
    blocking(move || {
        let result = skill_store::save(&app.state::<SettingsStore>(), &home(), input);
        if result.is_ok() {
            settings_changed(&app);
        }
        result
    })
    .await
}

/// Delete skill `id`.
#[tauri::command]
pub async fn skill_delete(app: AppHandle, id: String) -> Result<SkillDeleteResult, ApiError> {
    blocking(move || {
        let result = delete(&app.state::<SettingsStore>(), &home(), &id);
        if result.is_ok() {
            settings_changed(&app);
        }
        result
    })
    .await
}

/// Turn skill `id`'s default on or off.
#[tauri::command]
pub async fn skill_set_default(
    app: AppHandle,
    id: String,
    on: bool,
) -> Result<SkillEntry, ApiError> {
    blocking(move || {
        let result = skill_store::set_default(&app.state::<SettingsStore>(), &id, on);
        if result.is_ok() {
            settings_changed(&app);
        }
        result
    })
    .await
}

/// The catalog (cached for 24 h; `refresh` fetches it and checks installed
/// catalog skills for updates).
#[tauri::command]
pub async fn skills_catalog(app: AppHandle, refresh: bool) -> Result<CatalogList, ApiError> {
    blocking(move || {
        Ok(catalog(
            &app.state::<SettingsStore>(),
            &home(),
            &AgentsRegistryClient::load_default(),
            refresh,
            now_ms(),
        ))
    })
    .await
}

/// Add each item to the store, independently (see [`add`]).
#[tauri::command]
pub async fn skills_add(
    app: AppHandle,
    items: Vec<AddSkill>,
) -> Result<Vec<AddSkillResult>, ApiError> {
    blocking(move || {
        let out = add(
            &app.state::<SettingsStore>(),
            &home(),
            &AgentsRegistryClient::load_default(),
            items,
            now_ms(),
        );
        if out.iter().any(|r| r.ok.is_some()) {
            settings_changed(&app);
        }
        Ok(out)
    })
    .await
}

/// The skills a file or folder holds ([`import_scan`]).
#[tauri::command]
pub async fn skills_import_scan(
    app: AppHandle,
    path: String,
) -> Result<Vec<ImportCandidate>, ApiError> {
    blocking(move || import_scan(&app.state::<SettingsStore>(), Path::new(&path))).await
}

/// Download catalog skill `id` again and replace it ([`update`]).
#[tauri::command]
pub async fn skill_update(app: AppHandle, id: String) -> Result<SkillEntry, ApiError> {
    blocking(move || {
        let result = update(
            &app.state::<SettingsStore>(),
            &home(),
            &AgentsRegistryClient::load_default(),
            &id,
            now_ms(),
        );
        if result.is_ok() {
            settings_changed(&app);
        }
        result
    })
    .await
}

#[cfg(test)]
#[path = "skills_tests.rs"]
mod tests;
