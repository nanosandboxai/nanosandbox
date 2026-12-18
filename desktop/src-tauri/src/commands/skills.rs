//! The Skills store over IPC ([`crate::skill_store`]): the page (list, get,
//! save, delete, default), the catalog with its cache, adding many skills
//! at once (catalog, installed, file), import scans, catalog updates, the
//! catalog sources (the two built-ins and the user's own), and mapping an
//! imported `sandbox.yml`'s `skills:` names to the store ([`map_names`]).
//!
//! **Catalog sources.** The built-in `public` (name and URL from the
//! runtime, `NANOSB_SKILLS_PUBLIC_CATALOG_URL` override included) can be
//! switched off or removed (adding a catalog with its URL lists it again);
//! the runtime's `nanosandbox` source is not offered. Custom sources
//! (`settings.json` `skills.catalogs`) are checked by fetching their list
//! once before they are saved. Only switched-on sources are listed.
//!
//! **Catalog cache.** `$NANOSB_HOME/desktop/skills-catalog.json`
//! (`{ sources: {<id>: { fetched_ms, failed_ms, error, items }}, updates }`)
//! keeps each source's list ([`AgentsRegistryClient::list_catalog_with_errors`]).
//! A source is fetched again when its list is older than
//! [`CATALOG_MAX_AGE_MS`], or when its last fetch failed and
//! [`CATALOG_RETRY_MS`] have passed since (even when its list is fresh);
//! Refresh fetches every source. A source that fails keeps its cached
//! items, so one failing source never hides the others; the list is then
//! `offline`. A cache file of another shape (the earlier two-catalog file)
//! reads as empty and is fetched again. `updates` maps an installed catalog
//! skill's id to the hash its catalog content had at the last Refresh:
//! only a Refresh downloads every installed catalog skill, and an update is
//! available while that hash differs from the stored one.
//!
//! **Per sandbox.** [`sandbox_skills_get`] and [`sandbox_skills_apply`]
//! ([`crate::sandbox_skills::view`], [`crate::sandbox_skills::apply`]):
//! the side panel's skills and Apply (no network: the store's content).
//!
//! Catalog calls are blocking network I/O: every command runs off the
//! async runtime ([`blocking`]).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use sandbox::{AgentsRegistryClient, CatalogSkill, CatalogSourceConfig, SkillDef};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use ts_rs::TS;

use super::sandboxes::blocking;
use crate::error::{ApiError, ApiErrorCode};
use crate::settings_store::SettingsStore;
use crate::skill_store::{
    self, entry_catalog_id, SkillEntry, SkillInput, SkillSource, SKILL_FILE, SKILL_FILE_MAX,
};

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

/// A catalog skill's current version, fetched without installing it (the
/// Update dialog's preview).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SkillUpdatePreview {
    /// The whole `SKILL.md` as an Update would store it.
    pub body: String,
    /// Its sha256 (what `content_hash` would become).
    pub content_hash: String,
}

/// What deleting a skill changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SkillDeleteResult {
    /// The sandboxes whose picks or excludes dropped it (their skill files
    /// stay until their skills are applied).
    pub sandboxes_updated: Vec<String>,
    /// The sandboxes whose skills file can't be read or saved: left as
    /// they are (an id the store no longer has is ignored there).
    pub sandboxes_unreadable: Vec<String>,
}

/// One catalog skill as the Add skills sheet lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct CatalogItem {
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    /// The catalog source's id (`"nanosandbox"`, `"public"` or a custom
    /// source's; as [`SkillSource::Catalog`] names it).
    pub source_id: String,
    /// The catalog source's name (the row's chip).
    pub source_name: String,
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
    /// When the oldest listed source was fetched (ms since the epoch; 0:
    /// never).
    #[ts(type = "number")]
    pub fetched_ms: u64,
    /// A source's last fetch failed: its items are the cached ones (or none).
    pub offline: bool,
}

/// One skill to add.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum AddSkill {
    /// Download a catalog skill by name, from catalog source `source` (its
    /// id; `null`: the first source listing it).
    Catalog {
        name: String,
        #[serde(default)]
        source: Option<String>,
    },
    /// A skill the store has (the caller picks it).
    Installed { id: String },
    /// Import a `SKILL.md` file (a path from [`import_scan`]).
    File { path: String },
}

impl AddSkill {
    /// `catalog:<name>` (`catalog:<source>/<name>` with a source),
    /// `installed:<id>` or `file:<path>`.
    fn key(&self) -> String {
        match self {
            Self::Catalog { name, source: None } => format!("catalog:{name}"),
            Self::Catalog {
                name,
                source: Some(src),
            } => format!("catalog:{src}/{name}"),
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
    /// `ok` is a skill this call added (not one the store already had).
    pub added: bool,
}

/// A catalog source as the Catalogs sheet lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct CatalogSourceEntry {
    /// `"nanosandbox"`, `"public"` or a custom source's id.
    pub id: String,
    pub name: String,
    pub url: String,
    pub base_url: Option<String>,
    pub enabled: bool,
    /// Built-in: can be switched off or removed, never edited.
    pub builtin: bool,
    /// How many skills its last good fetch listed (`None`: never fetched).
    pub count: Option<u32>,
    /// Why its last fetch failed (`None`: it did not).
    pub last_error: Option<String>,
    /// Its last good fetch (ms since the epoch; 0: never).
    #[ts(type = "number")]
    pub fetched_ms: u64,
}

/// A custom catalog source as the Add / Edit catalog form sends it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct CatalogSourceInput {
    /// `None` adds a source; `Some` edits that custom source.
    pub id: Option<String>,
    pub name: String,
    pub url: String,
    /// Where `path` entries are read from (`None` or empty: the URL's
    /// folder).
    pub base_url: Option<String>,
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
    /// Catalog source id → its list.
    sources: BTreeMap<String, SourceCache>,
    /// Installed skill id → the hash its catalog content had at the last
    /// Refresh.
    updates: BTreeMap<String, String>,
}

/// One catalog source's cached list.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct SourceCache {
    /// The last fetch it answered (0: never).
    fetched_ms: u64,
    /// The last fetch it failed (0: none since `fetched_ms`).
    failed_ms: u64,
    /// Why that fetch failed.
    error: Option<String>,
    /// Its skills as last fetched.
    items: Vec<CatalogSkill>,
}

impl SourceCache {
    fn failed(&self) -> bool {
        self.failed_ms > self.fetched_ms
    }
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
        crate::persist::refuse_linked_desktop(&file)?;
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

/// The source must be fetched: Refresh, never fetched, a list older than
/// [`CATALOG_MAX_AGE_MS`], or a failed last fetch [`CATALOG_RETRY_MS`] ago
/// or more (whatever the age of its list).
fn is_due(c: Option<&SourceCache>, refresh: bool, now: u64) -> bool {
    match c {
        _ if refresh => true,
        None => true,
        Some(c) if c.failed() => now.saturating_sub(c.failed_ms) >= CATALOG_RETRY_MS,
        Some(c) => now.saturating_sub(c.fetched_ms) >= CATALOG_MAX_AGE_MS,
    }
}

/// Record source `id`'s fetch: its items, or (failed) the error, keeping
/// its cached items.
fn record(
    cache: &mut CatalogCache,
    id: &str,
    items: &[CatalogSkill],
    errors: &[(String, String)],
    now: u64,
) {
    let entry = cache.sources.entry(id.to_string()).or_default();
    match errors.iter().find(|(e, _)| e == id) {
        Some((_, msg)) => {
            entry.failed_ms = now;
            entry.error = Some(msg.clone());
        }
        None => {
            entry.fetched_ms = now;
            entry.failed_ms = 0;
            entry.error = None;
            entry.items = items.iter().filter(|i| i.source == id).cloned().collect();
        }
    }
}

/// The catalog of `client`'s sources (each cached while fresh unless
/// `refresh`; only the due ones are fetched).
fn load_catalog(home: &Path, client: &AgentsRegistryClient, refresh: bool, now: u64) -> Loaded {
    let sources = client.sources().to_vec();
    let cached = read_cache(home).unwrap_or_default();
    let due: Vec<CatalogSourceConfig> = sources
        .iter()
        .filter(|s| is_due(cached.sources.get(&s.id), refresh, now))
        .cloned()
        .collect();
    let cache = if due.is_empty() {
        cached
    } else {
        let (items, errors) = client
            .clone()
            .with_sources(due.clone())
            .list_catalog_with_errors();
        let _lock = cache_lock();
        // Read again under the lock: another command may have written it.
        let mut cache = read_cache(home).unwrap_or_default();
        for s in &due {
            record(&mut cache, &s.id, &items, &errors, now);
        }
        write_cache(home, &cache);
        cache
    };
    let mine: Vec<&SourceCache> = sources
        .iter()
        .filter_map(|s| cache.sources.get(&s.id))
        .collect();
    Loaded {
        items: mine.iter().flat_map(|c| c.items.iter().cloned()).collect(),
        failed: sources
            .iter()
            .filter(|s| cache.sources.get(&s.id).is_some_and(SourceCache::failed))
            .map(|s| s.id.clone())
            .collect(),
        unavailable: mine.iter().any(|c| c.failed() && c.fetched_ms == 0),
        fetched_ms: mine
            .iter()
            .map(|c| c.fetched_ms)
            .filter(|f| *f > 0)
            .min()
            .unwrap_or(0),
        updates: cache.updates.clone(),
    }
}

/// A catalog list as [`load_catalog`] found it.
struct Loaded {
    /// The listed sources' items, source by source.
    items: Vec<CatalogSkill>,
    /// The sources whose last fetch failed (now or within the backoff).
    failed: Vec<String>,
    /// One of them was never fetched: a missing name may just be
    /// unreachable.
    unavailable: bool,
    /// The oldest good fetch of a listed source (0: none).
    fetched_ms: u64,
    updates: BTreeMap<String, String>,
}

/// Serializes the cache's read-modify-write (one process: the app).
fn cache_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// A catalog source as configured.
struct SourceRow {
    config: CatalogSourceConfig,
    enabled: bool,
    builtin: bool,
}

/// Every catalog source in listing order: `base`'s built-ins (with their
/// switches from `skills.catalogs`), then the custom sources in the order
/// added.
fn source_rows(settings: &SettingsStore, base: &AgentsRegistryClient) -> Vec<SourceRow> {
    let stored = skill_store::catalog_settings(settings);
    let mut rows: Vec<SourceRow> = base
        .sources()
        .iter()
        .filter(|s| {
            skill_store::is_builtin_catalog(&s.id) && !skill_store::catalog_removed(&stored, &s.id)
        })
        .map(|s| SourceRow {
            config: s.clone(),
            enabled: skill_store::catalog_enabled(&stored, &s.id).unwrap_or(true),
            builtin: true,
        })
        .collect();
    rows.extend(
        stored
            .into_iter()
            .filter(|c| !c.builtin)
            .map(|c| SourceRow {
                config: CatalogSourceConfig {
                    id: c.id,
                    name: c.name,
                    url: c.url,
                    base_url: c.base_url,
                },
                enabled: c.enabled,
                builtin: false,
            }),
    );
    rows
}

/// `base` listing the switched-on sources of `rows`.
fn client_for(base: &AgentsRegistryClient, rows: &[SourceRow]) -> AgentsRegistryClient {
    base.clone().with_sources(
        rows.iter()
            .filter(|r| r.enabled)
            .map(|r| r.config.clone())
            .collect(),
    )
}

/// The name of source `id` (the id itself when it has none).
fn source_name(rows: &[SourceRow], id: &str) -> String {
    rows.iter()
        .find(|r| r.config.id == id)
        .map(|r| r.config.name.clone())
        .unwrap_or_else(|| id.to_string())
}

/// Download `skill`, named as the catalog names it.
fn fetch(client: &AgentsRegistryClient, skill: &CatalogSkill) -> Result<SkillDef, String> {
    let mut def = client.fetch_catalog_skill(skill)?;
    def.name = skill.name.clone();
    Ok(def)
}

/// The catalog of the switched-on sources: cached unless stale or
/// `refresh`. A Refresh also downloads each installed catalog skill whose
/// source answered, to find updates.
pub fn catalog(
    settings: &SettingsStore,
    home: &Path,
    base: &AgentsRegistryClient,
    refresh: bool,
    now: u64,
) -> CatalogList {
    let rows = source_rows(settings, base);
    let client = client_for(base, &rows);
    let mut loaded = load_catalog(home, &client, refresh, now);
    let entries = skill_store::list(settings);
    if refresh {
        let mut updates = BTreeMap::new();
        for e in &entries {
            let Some(cat) = entry_catalog_id(e) else {
                continue;
            };
            if loaded.failed.iter().any(|f| f == cat) {
                // Its source did not answer: keep what the last Refresh found.
                if let Some(h) = loaded.updates.get(&e.id) {
                    updates.insert(e.id.clone(), h.clone());
                }
                continue;
            }
            let Some(skill) = loaded
                .items
                .iter()
                .find(|s| s.name == e.name && s.source == cat)
            else {
                continue;
            };
            let hash = fetch(&client, skill)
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
        let mut current = read_cache(home).unwrap_or_default();
        current.updates = updates.clone();
        write_cache(home, &current);
        loaded.updates = updates;
    }
    let items = loaded
        .items
        .iter()
        .map(|s| {
            let installed = entries.iter().find(|e| e.name == s.name);
            let update_available = installed.is_some_and(|e| {
                entry_catalog_id(e) == Some(s.source.as_str())
                    && loaded
                        .updates
                        .get(&e.id)
                        .is_some_and(|h| *h != e.content_hash)
            });
            CatalogItem {
                name: s.name.clone(),
                description: s.description.clone(),
                tags: s.tags.clone(),
                source_id: s.source.clone(),
                source_name: source_name(&rows, &s.source),
                installed_id: installed.map(|e| e.id.clone()),
                update_available,
            }
        })
        .collect();
    CatalogList {
        items,
        fetched_ms: loaded.fetched_ms,
        offline: !loaded.failed.is_empty(),
    }
}

fn already_installed(name: &str) -> String {
    format!("Already installed: {name}")
}

/// Add each item on its own: one that fails never stops the others.
pub fn add(
    settings: &SettingsStore,
    home: &Path,
    base: &AgentsRegistryClient,
    items: Vec<AddSkill>,
    now: u64,
) -> Vec<AddSkillResult> {
    let client = client_for(base, &source_rows(settings, base));
    let mut catalog: Option<Loaded> = None;
    items
        .into_iter()
        .map(|item| {
            let key = item.key();
            let result = match item {
                AddSkill::Catalog { name, source } => {
                    let loaded =
                        catalog.get_or_insert_with(|| load_catalog(home, &client, false, now));
                    add_catalog(settings, home, &client, loaded, &name, source.as_deref())
                }
                AddSkill::Installed { id } => skill_store::list(settings)
                    .into_iter()
                    .find(|e| e.id == id)
                    .map(|e| (e, false))
                    .ok_or_else(|| format!("skill {id} no longer exists")),
                AddSkill::File { path } => {
                    add_file(settings, home, Path::new(&path)).map(|e| (e, true))
                }
            };
            match result {
                Ok((e, added)) => AddSkillResult {
                    key,
                    ok: Some(e),
                    error: None,
                    added,
                },
                Err(m) => AddSkillResult {
                    key,
                    ok: None,
                    error: Some(m),
                    added: false,
                },
            }
        })
        .collect()
}

/// Add catalog skill `name` (from `source`, else the first source listing
/// it): the skill and whether it was added (`false`: the store had it).
fn add_catalog(
    settings: &SettingsStore,
    home: &Path,
    client: &AgentsRegistryClient,
    loaded: &Loaded,
    name: &str,
    source: Option<&str>,
) -> Result<(SkillEntry, bool), String> {
    let skill = loaded
        .items
        .iter()
        .find(|s| s.name == name && source.is_none_or(|src| s.source == src));
    if let Some(e) = skill_store::list(settings)
        .into_iter()
        .find(|e| e.name == name)
    {
        // The same catalog skill is already there: that one.
        let same = match (entry_catalog_id(&e), skill) {
            (Some(cat), Some(s)) => cat == s.source,
            (Some(cat), None) => source.is_none_or(|src| src == cat),
            (None, _) => false,
        };
        return if same {
            Ok((e, false))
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
            catalog: skill.source.clone(),
            url: skill.url.clone(),
        },
    )
    .map(|e| (e, true))
    .map_err(|e| e.message)
}

/// What [`map_names`] made of a `sandbox.yml`'s `skills:` names.
#[derive(Debug, Clone, Default)]
pub struct SkillNames {
    /// The store after mapping (fetched skills included).
    pub entries: Vec<SkillEntry>,
    /// Name → the id of the store skill it maps to.
    pub found: BTreeMap<String, String>,
    /// Name → why it maps to none: `Unknown skill: <name>`, or
    /// `<name>: <why it could not be added>`.
    pub problems: BTreeMap<String, String>,
    /// A skill was added to the store.
    pub added: bool,
}

/// Map `sandbox.yml` skill names to store skills (Import sandbox.yml): the
/// store's skill of that name, whatever its source; else the first
/// switched-on catalog source listing it (the cached list under the usual
/// rules, fetched again once if no name is found in it), downloaded and
/// added as [`add`] adds a catalog skill. A name that is in no catalog, or
/// that can't be downloaded or stored, is a problem; the others still map.
pub fn map_names(
    settings: &SettingsStore,
    home: &Path,
    base: &AgentsRegistryClient,
    names: &[String],
    now: u64,
) -> SkillNames {
    let client = client_for(base, &source_rows(settings, base));
    let mut out = SkillNames::default();
    let mut loaded: Option<Loaded> = None;
    let mut refreshed = false;
    for name in names {
        if out.found.contains_key(name) || out.problems.contains_key(name) {
            continue;
        }
        if let Some(e) = skill_store::list(settings)
            .into_iter()
            .find(|e| &e.name == name)
        {
            out.found.insert(name.clone(), e.id);
            continue;
        }
        let listed = |l: &Loaded| l.items.iter().any(|s| &s.name == name);
        let mut cat = loaded.get_or_insert_with(|| load_catalog(home, &client, false, now));
        if !listed(cat) && !refreshed {
            refreshed = true;
            cat = loaded.insert(load_catalog(home, &client, true, now));
        }
        let result = if listed(cat) {
            add_catalog(settings, home, &client, cat, name, None)
        } else if cat.unavailable {
            Err("Catalog unavailable — try again when online".to_string())
        } else {
            out.problems
                .insert(name.clone(), format!("Unknown skill: {name}"));
            continue;
        };
        match result {
            Ok((e, added)) => {
                out.added |= added;
                out.found.insert(name.clone(), e.id);
            }
            Err(m) => {
                out.problems.insert(name.clone(), format!("{name}: {m}"));
            }
        }
    }
    out.entries = skill_store::list(settings);
    out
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

/// A skill file read into the New skill form (nothing is stored): its
/// frontmatter fields and body; the name falls back to its folder's (or
/// the file's stem). `Err`: the file can't be read or parsed, or is over
/// [`SKILL_FILE_MAX`].
pub fn read_file(file: &Path) -> Result<SkillInput, ApiError> {
    let def = read_skill_file(file).map_err(|e| ApiError::new(ApiErrorCode::Conflict, e))?;
    Ok(SkillInput {
        id: None,
        name: def.name,
        description: def.description,
        when_to_use: def.when_to_use,
        allowed_tools: def.allowed_tools,
        paths: def.paths,
        body: def.content,
        default: false,
    })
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

/// Catalog skill `id`'s current version from its source: the entry, the
/// source id, the catalog's url for it and the downloaded definition.
/// Refused when it is not a catalog skill, or its source was removed, is
/// off, no longer lists it or can't be reached.
fn fetch_current(
    settings: &SettingsStore,
    home: &Path,
    base: &AgentsRegistryClient,
    id: &str,
    now: u64,
) -> Result<(String, Option<String>, SkillDef), ApiError> {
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
    let cat = entry_catalog_id(&entry)
        .ok_or_else(|| conflict(format!("{} is not from a catalog", entry.name)))?
        .to_string();
    let rows = source_rows(settings, base);
    match rows.iter().find(|r| r.config.id == cat) {
        None => {
            return Err(conflict(format!(
                "The catalog of {} was removed",
                entry.name
            )))
        }
        Some(r) if !r.enabled => {
            return Err(conflict(format!(
                "The catalog of {} ({}) is switched off",
                entry.name, r.config.name
            )))
        }
        Some(_) => {}
    }
    let client = client_for(base, &rows);
    let loaded = load_catalog(home, &client, false, now);
    let skill = loaded
        .items
        .iter()
        .find(|s| s.name == entry.name && s.source == cat)
        .ok_or_else(|| conflict(format!("{} is no longer in the catalog", entry.name)))?;
    let def = fetch(&client, skill).map_err(conflict)?;
    Ok((cat, skill.url.clone(), def))
}

/// Download catalog skill `id` again and replace its content (same id and
/// default). Refused when its catalog source was removed or is off.
pub fn update(
    settings: &SettingsStore,
    home: &Path,
    base: &AgentsRegistryClient,
    id: &str,
    now: u64,
) -> Result<SkillEntry, ApiError> {
    let (cat, url, def) = fetch_current(settings, home, base, id, now)?;
    skill_store::replace_def(
        settings,
        home,
        id,
        def,
        SkillSource::Catalog { catalog: cat, url },
    )
}

/// Catalog skill `id`'s current `SKILL.md` and its hash, fetched like
/// [`update`] but never stored.
pub fn update_preview(
    settings: &SettingsStore,
    home: &Path,
    base: &AgentsRegistryClient,
    id: &str,
    now: u64,
) -> Result<SkillUpdatePreview, ApiError> {
    let (_, _, def) = fetch_current(settings, home, base, id, now)?;
    Ok(SkillUpdatePreview {
        body: skill_store::rendered_text(&def)?,
        content_hash: skill_store::rendered_hash(&def)?,
    })
}

// ── Catalog sources ───────────────────────────────────────────────────────

fn source_entry(row: &SourceRow, cached: Option<&SourceCache>) -> CatalogSourceEntry {
    CatalogSourceEntry {
        id: row.config.id.clone(),
        name: row.config.name.clone(),
        url: row.config.url.clone(),
        base_url: row.config.base_url.clone(),
        enabled: row.enabled,
        builtin: row.builtin,
        count: cached
            .filter(|c| c.fetched_ms > 0)
            .map(|c| u32::try_from(c.items.len()).unwrap_or(u32::MAX)),
        last_error: cached.filter(|c| c.failed()).and_then(|c| c.error.clone()),
        fetched_ms: cached.map(|c| c.fetched_ms).unwrap_or(0),
    }
}

/// Every catalog source: the built-ins, then the custom ones in the order
/// added, each with its count or last error from the cache.
pub fn catalogs(
    settings: &SettingsStore,
    home: &Path,
    base: &AgentsRegistryClient,
) -> Vec<CatalogSourceEntry> {
    let cache = read_cache(home).unwrap_or_default();
    source_rows(settings, base)
        .iter()
        .map(|r| source_entry(r, cache.sources.get(&r.config.id)))
        .collect()
}

/// The id a source being checked is fetched under (not a built-in's, so
/// the custom size limit applies).
const CHECK_ID: &str = "check";

/// Add (`input.id == None`) or edit a custom catalog source. It is checked
/// ([`skill_store::check_catalog`]), then its list is fetched once; a
/// source whose list can't be fetched or read is not saved (the error
/// says why). Saved, its list is cached at once.
pub fn catalog_save(
    settings: &SettingsStore,
    home: &Path,
    base: &AgentsRegistryClient,
    input: CatalogSourceInput,
    now: u64,
) -> Result<CatalogSourceEntry, ApiError> {
    let name = input.name.trim();
    let url = input.url.trim();
    let base_url = input
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty());
    let id = input.id.as_deref();
    // The URL of a removed built-in lists that built-in again.
    if id.is_none() {
        let stored = skill_store::catalog_settings(settings);
        let builtin = base.sources().iter().find(|s| {
            skill_store::catalog_removed(&stored, &s.id)
                && s.url.trim_end_matches('/') == url.trim_end_matches('/')
        });
        if let Some(b) = builtin {
            let bid = b.id.clone();
            skill_store::restore_builtin(settings, &bid)?;
            return catalogs(settings, home, base)
                .into_iter()
                .find(|c| c.id == bid)
                .ok_or_else(|| ApiError::internal("the catalog was not saved"));
        }
    }
    skill_store::check_catalog(settings, id, name, url, base_url)?;
    let check = CatalogSourceConfig {
        id: CHECK_ID.to_string(),
        name: name.to_string(),
        url: url.to_string(),
        base_url: base_url.map(str::to_string),
    };
    let (items, errors) = base
        .clone()
        .with_sources(vec![check])
        .list_catalog_with_errors();
    if let Some((_, msg)) = errors.into_iter().next() {
        return Err(ApiError::new(ApiErrorCode::Conflict, msg));
    }
    let saved = skill_store::put_catalog(settings, id, name, url, base_url)?;
    let items: Vec<CatalogSkill> = items
        .into_iter()
        .map(|mut i| {
            i.source = saved.id.clone();
            i
        })
        .collect();
    let cached = SourceCache {
        fetched_ms: now,
        items,
        ..SourceCache::default()
    };
    {
        let _lock = cache_lock();
        let mut cache = read_cache(home).unwrap_or_default();
        cache.sources.insert(saved.id.clone(), cached.clone());
        write_cache(home, &cache);
    }
    let row = SourceRow {
        config: CatalogSourceConfig {
            id: saved.id,
            name: saved.name,
            url: saved.url,
            base_url: saved.base_url,
        },
        enabled: saved.enabled,
        builtin: false,
    };
    Ok(source_entry(&row, Some(&cached)))
}

/// Switch catalog source `id` (built-in or custom) on or off.
pub fn catalog_set_enabled(
    settings: &SettingsStore,
    home: &Path,
    base: &AgentsRegistryClient,
    id: &str,
    on: bool,
) -> Result<CatalogSourceEntry, ApiError> {
    skill_store::set_catalog_enabled(settings, id, on)?;
    catalogs(settings, home, base)
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(|| ApiError::internal("the catalog was not saved"))
}

/// Remove catalog source `id` (custom or built-in) and its cached list;
/// skills added from it stay (with no more updates).
pub fn catalog_delete(settings: &SettingsStore, home: &Path, id: &str) -> Result<(), ApiError> {
    skill_store::delete_catalog(settings, id)?;
    let _lock = cache_lock();
    if let Some(mut cache) = read_cache(home) {
        if cache.sources.remove(id).is_some() {
            write_cache(home, &cache);
        }
    }
    Ok(())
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
    let dropped = crate::sandbox_skills::drop_skill(home, id).map_err(|e| {
        ApiError::new(
            e.code,
            format!(
                "Deleted, but the sandboxes that chose it could not be updated: {}",
                e.message
            ),
        )
    })?;
    Ok(SkillDeleteResult {
        sandboxes_updated: dropped.updated,
        sandboxes_unreadable: dropped.unreadable,
    })
}

/// The sandboxes using skill `id` (`NotFound`: the store has no such
/// skill): the delete confirm's count.
pub fn usage(settings: &SettingsStore, home: &Path, id: &str) -> Result<Vec<String>, ApiError> {
    let entries = skill_store::list(settings);
    if !entries.iter().any(|e| e.id == id) {
        return Err(ApiError::new(
            ApiErrorCode::NotFound,
            format!("skill {id} no longer exists"),
        ));
    }
    Ok(crate::sandbox_skills::usage(home, &entries, id))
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

/// The sandboxes using skill `id` ([`usage`]), for the delete confirm.
#[tauri::command]
pub async fn skill_usage(app: AppHandle, id: String) -> Result<Vec<String>, ApiError> {
    blocking(move || usage(&app.state::<SettingsStore>(), &home(), &id)).await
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
        if out.iter().any(|r| r.added) {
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

/// A skill file's fields for the New skill form ([`read_file`]).
#[tauri::command]
pub async fn skill_read_file(path: String) -> Result<SkillInput, ApiError> {
    blocking(move || read_file(Path::new(&path))).await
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

/// Catalog skill `id`'s current version, not installed ([`update_preview`]).
#[tauri::command]
pub async fn skill_update_preview(
    app: AppHandle,
    id: String,
) -> Result<SkillUpdatePreview, ApiError> {
    blocking(move || {
        update_preview(
            &app.state::<SettingsStore>(),
            &home(),
            &AgentsRegistryClient::load_default(),
            &id,
            now_ms(),
        )
    })
    .await
}

/// The catalog sources: built-ins, then custom ([`catalogs`]).
#[tauri::command]
pub async fn skill_catalogs(app: AppHandle) -> Result<Vec<CatalogSourceEntry>, ApiError> {
    blocking(move || {
        Ok(catalogs(
            &app.state::<SettingsStore>(),
            &home(),
            &AgentsRegistryClient::load_default(),
        ))
    })
    .await
}

/// Add or edit a custom catalog source, after fetching its list once
/// ([`catalog_save`]).
#[tauri::command]
pub async fn skill_catalog_save(
    app: AppHandle,
    input: CatalogSourceInput,
) -> Result<CatalogSourceEntry, ApiError> {
    blocking(move || {
        let result = catalog_save(
            &app.state::<SettingsStore>(),
            &home(),
            &AgentsRegistryClient::load_default(),
            input,
            now_ms(),
        );
        if result.is_ok() {
            settings_changed(&app);
        }
        result
    })
    .await
}

/// Switch catalog source `id` on or off.
#[tauri::command]
pub async fn skill_catalog_set_enabled(
    app: AppHandle,
    id: String,
    on: bool,
) -> Result<CatalogSourceEntry, ApiError> {
    blocking(move || {
        let result = catalog_set_enabled(
            &app.state::<SettingsStore>(),
            &home(),
            &AgentsRegistryClient::load_default(),
            &id,
            on,
        );
        if result.is_ok() {
            settings_changed(&app);
        }
        result
    })
    .await
}

/// Remove custom catalog source `id` (its skills stay).
#[tauri::command]
pub async fn skill_catalog_delete(app: AppHandle, id: String) -> Result<(), ApiError> {
    blocking(move || {
        let result = catalog_delete(&app.state::<SettingsStore>(), &home(), &id);
        if result.is_ok() {
            settings_changed(&app);
        }
        result
    })
    .await
}

// ── Per sandbox ───────────────────────────────────────────────────────────

/// Whether the app manages `sandbox`'s skills: created or imported in the
/// app (the rule of `SandboxEnv.managed`: a sandbox-env file, or a create
/// running in the app), or it has a sandbox-skills file.
pub(super) fn managed(app: &AppHandle, home: &Path, sandbox: &str) -> Result<bool, ApiError> {
    let ws = app.state::<super::workspace::Workspace>();
    Ok(app
        .state::<crate::env_vars::SandboxEnvStore>()
        .has_file(sandbox)
        || ws.creating_in_app(sandbox)
        || crate::sandbox_skills::path(home, sandbox)?.is_file())
}

/// Give a sandbox the app did not create a skills record
/// ([`crate::sandbox_skills::adopt`]) before its first change; refused for
/// one that can't be adopted (Goose, Aider, an agent that can't be told).
fn adopt_if_needed(app: &AppHandle, home: &Path, sandbox: &str) -> Result<(), ApiError> {
    if managed(app, home, sandbox)? {
        return Ok(());
    }
    let dir = nanosb_host::supervisor::sandboxes_root().join(sandbox);
    let record = target_of(app, sandbox, &dir, None).and_then(|t| {
        crate::sandbox_skills::adopt(
            home,
            &dir,
            &skill_store::list(&app.state::<SettingsStore>()),
            &t,
        )
    });
    match record {
        Some(r) => crate::sandbox_skills::save(home, sandbox, &r),
        None => Err(ApiError::new(
            ApiErrorCode::Conflict,
            format!("{sandbox}'s skills are set by its sandbox.yml in one file the app can't share; the app can't change them."),
        )),
    }
}

/// `sandbox`'s saved request (created in the app), if any.
pub(super) fn saved_request(
    app: &AppHandle,
    sandbox: &str,
) -> Option<crate::new_agent::NewAgentReq> {
    app.state::<crate::env_vars::SandboxEnvStore>()
        .load(sandbox)
        .ok()
        .and_then(|f| f.request)
}

/// The agent `sandbox`'s skill files are made for when its record has no
/// `agent_type`: its saved request, else its `nanosb.agent` label (its
/// `config.json`, else its pane's); `None` when none names a known agent.
pub(super) fn target_of(
    app: &AppHandle,
    sandbox: &str,
    dir: &Path,
    req: Option<&crate::new_agent::NewAgentReq>,
) -> Option<crate::sandbox_skills::Target> {
    let label = crate::sandbox_skills::agent_label(dir).or_else(|| {
        app.state::<super::workspace::Workspace>()
            .pane_of(sandbox)
            .and_then(|p| p.agent)
    });
    crate::sandbox_skills::Target::of(req, label.as_deref())
}

/// `sandbox`'s skills for its side panel ([`crate::sandbox_skills::view`]).
#[tauri::command]
pub async fn sandbox_skills_get(
    app: AppHandle,
    sandbox: String,
) -> Result<crate::sandbox_skills::SandboxSkillsView, ApiError> {
    blocking(move || {
        let home = home();
        let dir = nanosb_host::supervisor::sandboxes_root().join(&sandbox);
        let req = saved_request(&app, &sandbox);
        crate::sandbox_skills::view(
            &home,
            &dir,
            &sandbox,
            &skill_store::list(&app.state::<SettingsStore>()),
            managed(&app, &home, &sandbox)?,
            target_of(&app, &sandbox, &dir, req.as_ref()).as_ref(),
            req.is_some(),
        )
    })
    .await
}

/// Save `picks` as `sandbox`'s skills without writing its files
/// ([`crate::sandbox_skills::save_picks`]): the panel's error dialog runs
/// it before a Recreate, which then creates the sandbox with them.
#[tauri::command]
pub async fn sandbox_skills_save_picks(
    app: AppHandle,
    sandbox: String,
    picks: crate::entry_store::EntryPicks,
) -> Result<(), ApiError> {
    blocking(move || {
        let home = home();
        adopt_if_needed(&app, &home, &sandbox)?;
        crate::sandbox_skills::save_picks(&home, &sandbox, &picks, None)?;
        super::agents::remember_setup(&app, &sandbox, crate::project_setup::Part::Skills, &picks);
        Ok(())
    })
    .await
}

/// Write `picks` into `sandbox`'s `state/` folder now
/// ([`crate::sandbox_skills::apply`]), running or stopped. `running` in
/// the result: the agent loads them after a restart (the caller asks
/// first). An error names the path; Recreate is the way out.
#[tauri::command]
pub async fn sandbox_skills_apply(
    app: AppHandle,
    sandbox: String,
    picks: crate::entry_store::EntryPicks,
) -> Result<crate::sandbox_skills::ApplyResult, ApiError> {
    blocking(move || {
        let home = home();
        adopt_if_needed(&app, &home, &sandbox)?;
        if app
            .state::<super::workspace::Workspace>()
            .creating_in_app(&sandbox)
        {
            return Err(ApiError::new(
                ApiErrorCode::Conflict,
                format!("{sandbox} is still being created. Apply its skills once it is."),
            ));
        }
        let dir = nanosb_host::supervisor::sandboxes_root().join(&sandbox);
        if !dir.join("state").is_dir() {
            return Err(ApiError::new(
                ApiErrorCode::NotFound,
                format!("{sandbox} has no state folder; recreate it to give it skills."),
            ));
        }
        let running =
            nanosb_host::supervisor::client::SupervisorClient::at(dir.clone()).is_running();
        let result = crate::sandbox_skills::apply(
            &home,
            &dir,
            &sandbox,
            &skill_store::list(&app.state::<SettingsStore>()),
            &picks,
            target_of(&app, &sandbox, &dir, saved_request(&app, &sandbox).as_ref()).as_ref(),
            running,
            now_ms(),
        )?;
        super::agents::remember_setup(&app, &sandbox, crate::project_setup::Part::Skills, &picks);
        Ok(result)
    })
    .await
}

#[cfg(test)]
#[path = "skills_tests.rs"]
pub(crate) mod tests;
