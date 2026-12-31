//! Import sandbox.yml (the Sandboxes page): preview a manifest, then deploy
//! it exactly like `nanosb apply` through the shared
//! [`nanosb_host::apply`] orchestration, and give each started sandbox a
//! Workspace pane.
//!
//! [`preview`] resolves every entry on its own (so each gets its own
//! validation error) and plans it against the saved sandbox state: the
//! `nanosb apply --dry-run` answer. [`load_for_apply`] loads the file with
//! the CLI's loader (one invalid entry refuses the whole file, as the CLI
//! does) and [`run_import`] plans every selected entry before applying any,
//! then applies them one by one. Env values never leave this module: the
//! preview carries key names only.
//!
//! **Skills.** The registry resolves agents only ([`resolve_registry`]): an
//! entry's `skills:` names map to the app's Skills store instead
//! ([`ImportEnv::map_skills`]: the store skill of that name, else fetched
//! from a catalog source and added). Only the mapped skills (the store's
//! other defaults are excluded) are written from the store like a New
//! sandbox's ([`crate::sandbox_skills::prepare_import`]), and the sandbox
//! gets a sandbox-skills file, so its skills can be changed in the app
//! (not a Goose or Aider registry agent with skills of its own: read-only).
//! A name
//! that maps to nothing never fails the import: it is listed in the
//! entry's result (`skill_problems`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use nanosb_host::apply::{plan_apply, ApplyAction, ApplyFailure, ApplyPlan};
use serde::Serialize;
use ts_rs::TS;

use crate::commands::skills::SkillNames;
use crate::commands::workspace::Workspace;
use crate::dto::label_keys;
use crate::entry_store::EntryPicks;
use crate::error::{ApiError, ApiErrorCode};
use crate::sandbox_mcp::{self, SandboxMcp};
use crate::sandbox_skills::{self, SandboxSkills};
use crate::store::{NewPane, PaneMode};

/// What applying an entry would do (`nanosb apply --dry-run`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum ImportAction {
    Create,
    Recreate,
    Start,
    Unchanged,
}

impl From<ApplyAction> for ImportAction {
    fn from(a: ApplyAction) -> Self {
        match a {
            ApplyAction::Created => ImportAction::Create,
            ApplyAction::Recreated => ImportAction::Recreate,
            ApplyAction::Started => ImportAction::Start,
            ApplyAction::Unchanged => ImportAction::Unchanged,
        }
    }
}

/// A sandbox of the same name that already exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum ExistingState {
    Running,
    Stopped,
}

/// One manifest entry as the preview sheet shows it. Never carries an env
/// value: `env_keys` are names only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ImportEntry {
    /// The key under `sandboxes:`.
    pub key: String,
    /// The sandbox name (`name:` or the key).
    pub name: String,
    /// Agent type (`type:`) or registry agent (`agent:`).
    pub agent: Option<String>,
    pub image: Option<String>,
    pub model: Option<String>,
    pub interactive: bool,
    pub auto_mode: bool,
    /// Host project path (resolved against the file's directory).
    pub project: Option<String>,
    pub cpus: Option<u32>,
    pub memory_mb: Option<u32>,
    pub mcp: u32,
    pub skills: u32,
    /// Env key names (defaults + entry + env files), sorted.
    pub env_keys: Vec<String>,
    /// `host → guest` (` (ro)`), resolved like the CLI.
    pub mounts: Vec<String>,
    /// A sandbox of this name exists (and whether it runs).
    pub existing: Option<ExistingState>,
    /// What Apply does; `None` when the entry is invalid.
    pub action: Option<ImportAction>,
    /// Where the sandbox will work, when that needs saying: in the project
    /// folder itself (Windows, [`nanosb_host::apply::ApplyPlan::notice`]).
    pub notice: Option<String>,
    pub error: Option<String>,
}

/// The preview sheet's content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ImportPreview {
    /// The manifest file.
    pub file: String,
    /// Its directory (relative paths resolve against it).
    pub dir: String,
    /// Entries sorted by name.
    pub entries: Vec<ImportEntry>,
    /// Why the file as a whole cannot be read or parsed.
    pub error: Option<String>,
    /// Every entry is valid (`nanosb apply` refuses a file with an invalid
    /// entry).
    pub can_apply: bool,
}

/// How an entry's apply ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum ImportOutcome {
    Created,
    Recreated,
    Started,
    /// Already running with this config: skipped.
    Unchanged,
    Failed,
}

/// One result row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ImportResult {
    pub name: String,
    pub outcome: ImportOutcome,
    /// The image (success) or the reason (failure).
    pub detail: String,
    /// The Workspace pane showing it.
    pub pane_id: Option<u32>,
    /// Its `skills:` names that it did not get (`Unknown skill: <name>`,
    /// `<name>: <why>`), and a skills list that could not be saved.
    pub skill_problems: Vec<String>,
}

/// Progress of an apply, streamed to the sheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum ImportEvent {
    Applying { name: String },
    Done { result: ImportResult },
}

/// `host → guest` (` (ro)`).
pub fn mount_label(host: &str, guest: &str, readonly: bool) -> String {
    format!("{host} → {guest}{}", if readonly { " (ro)" } else { "" })
}

fn conflict(message: impl Into<String>) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, message)
}

/// The manifest for `path`: the file itself, or a directory's
/// `sandbox.yml` / `sandbox.yaml` (as `nanosb apply -f`).
pub fn manifest_path(path: &Path) -> Result<PathBuf, ApiError> {
    if path.is_dir() {
        return sandbox::find_sandbox_file(path).ok_or_else(|| {
            ApiError::new(
                ApiErrorCode::NotFound,
                format!("no sandbox.yml found in {}", path.display()),
            )
        });
    }
    if !path.exists() {
        return Err(ApiError::new(
            ApiErrorCode::NotFound,
            format!("manifest not found: {}", path.display()),
        ));
    }
    Ok(path.to_path_buf())
}

/// The directory relative paths resolve against (as the CLI loader).
fn config_dir(file: &Path) -> &Path {
    file.parent().unwrap_or(Path::new("."))
}

/// `${VAR}` lookup for a manifest: the process environment, then the
/// manifest's `env_file` values (which the isolated loader never exports
/// into this long-lived, multi-threaded process).
fn env_lookup(vars: &sandbox::EnvFileVars) -> impl Fn(&str) -> Option<String> + '_ {
    move |name| std::env::var(name).ok().or_else(|| vars.get(name).cloned())
}

/// The agent an entry runs: its `type:`, else its registry `agent:`.
fn agent_name(c: &sandbox::AgentSandboxConfig) -> Option<String> {
    c.agent_type
        .map(|t| t.as_str().to_string())
        .or_else(|| c.agent.clone())
}

/// Label the sandbox like New agent does, for the Sandboxes view.
fn label(c: &mut sandbox::AgentSandboxConfig) {
    let agent = agent_name(c);
    let model = c.model.clone();
    let project = c
        .sandbox
        .project
        .as_ref()
        .map(|p| p.path.display().to_string());
    let labels = &mut c.sandbox.labels;
    labels.insert(label_keys::IMPORTED.into(), "true".into());
    if let Some(a) = agent {
        labels.insert(label_keys::AGENT.into(), a);
    }
    if let Some(m) = model {
        labels.insert(label_keys::MODEL.into(), m);
    }
    if let Some(p) = project {
        labels.insert(label_keys::PROJECT.into(), p);
    }
}

/// [`nanosb_host::apply::resolve_agent_configs_with_env`] without the
/// entries' `skills:` names: those map to the Skills store at apply
/// ([`ImportEnv::map_skills`]), so a name the registry doesn't know never
/// refuses the file. The names stay in `config.skills`.
fn resolve_registry(
    registry: Option<&sandbox::AgentsRegistryClient>,
    mut configs: Vec<(String, sandbox::AgentSandboxConfig)>,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> anyhow::Result<Vec<(String, sandbox::AgentSandboxConfig)>> {
    let names: Vec<Vec<String>> = configs
        .iter_mut()
        .map(|(_, c)| std::mem::take(&mut c.skills))
        .collect();
    let mut out = nanosb_host::apply::resolve_agent_configs_with_env(registry, configs, lookup)?;
    for ((_, c), n) in out.iter_mut().zip(names) {
        c.skills = n;
    }
    Ok(out)
}

/// One entry resolved on its own: `(key, name, config or error)`.
type Resolved = (String, String, Result<sandbox::AgentSandboxConfig, String>);

/// Parse `file` and resolve each entry separately (with the file's
/// defaults), so every invalid entry gets its own error. `Err` = the file
/// itself cannot be read or parsed.
fn resolve_each(
    file: &Path,
    registry: Option<&sandbox::AgentsRegistryClient>,
) -> Result<Vec<Resolved>, String> {
    let content = std::fs::read_to_string(file)
        .map_err(|e| format!("Failed to read {}: {}", file.display(), e))?;
    let parsed = sandbox::config::file::parse_sandbox_file(&content)?;
    let dir = config_dir(file);
    let mut out: Vec<Resolved> = parsed
        .sandboxes
        .iter()
        .map(|(key, def)| {
            let single = sandbox::SandboxFile {
                defaults: parsed.defaults.clone(),
                sandboxes: HashMap::from([(key.clone(), def.clone())]),
            };
            let config = sandbox::resolve_sandbox_configs_isolated(&single, dir)
                .and_then(|(mut v, vars)| {
                    let entry = v
                        .pop()
                        .ok_or_else(|| format!("Sandbox '{key}' did not resolve"))?;
                    resolve_registry(registry, vec![entry], &env_lookup(&vars))
                        .map_err(|e| format!("{e:#}"))
                })
                .map(|mut v| v.remove(0).1);
            let name = def.name.clone().unwrap_or_else(|| key.clone());
            (key.clone(), name, config)
        })
        .collect();
    // `nanosb apply` refuses a name defined twice.
    let mut seen: HashMap<String, usize> = HashMap::new();
    for (_, name, _) in &out {
        *seen.entry(name.clone()).or_default() += 1;
    }
    for (_, name, config) in &mut out {
        if seen[name.as_str()] > 1 && config.is_ok() {
            *config = Err(format!("Sandbox name '{name}' is defined more than once"));
        }
    }
    out.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    Ok(out)
}

fn invalid_entry(key: String, name: String, error: String) -> ImportEntry {
    ImportEntry {
        key,
        name,
        agent: None,
        image: None,
        model: None,
        interactive: false,
        auto_mode: false,
        project: None,
        cpus: None,
        memory_mb: None,
        mcp: 0,
        skills: 0,
        env_keys: Vec::new(),
        mounts: Vec::new(),
        existing: None,
        action: None,
        notice: None,
        error: Some(error),
    }
}

fn describe(key: String, c: &sandbox::AgentSandboxConfig) -> ImportEntry {
    let mut env_keys: Vec<String> = c.sandbox.env.keys().cloned().collect();
    env_keys.sort();
    ImportEntry {
        key,
        name: c.sandbox.name.clone(),
        agent: agent_name(c),
        image: Some(c.sandbox.image.clone()),
        model: c.model.clone(),
        interactive: c.interactive,
        auto_mode: c.auto_mode,
        project: c
            .sandbox
            .project
            .as_ref()
            .map(|p| p.path.display().to_string()),
        cpus: Some(c.sandbox.cpus),
        memory_mb: Some(c.sandbox.memory_mb),
        mcp: u32::try_from(c.mcp_servers.len()).unwrap_or(u32::MAX),
        skills: u32::try_from(c.skills.len()).unwrap_or(u32::MAX),
        env_keys,
        mounts: c
            .sandbox
            .mounts
            .iter()
            .map(|m| {
                mount_label(
                    &m.host_path.display().to_string(),
                    &m.container_path,
                    m.readonly,
                )
            })
            .collect(),
        existing: None,
        action: None,
        notice: None,
        error: None,
    }
}

/// Preview `file` against the sandbox state under `sandboxes_root`.
pub fn preview(
    file: &Path,
    force: bool,
    registry: Option<&sandbox::AgentsRegistryClient>,
    sandboxes_root: &Path,
) -> Result<ImportPreview, ApiError> {
    let mut preview = ImportPreview {
        file: file.display().to_string(),
        dir: config_dir(file).display().to_string(),
        entries: Vec::new(),
        error: None,
        can_apply: false,
    };
    let resolved = match resolve_each(file, registry) {
        Ok(r) => r,
        Err(e) => {
            preview.error = Some(e);
            return Ok(preview);
        }
    };
    for (key, name, config) in resolved {
        let entry = match config {
            Err(e) => invalid_entry(key, name, e),
            Ok(mut c) => {
                label(&mut c);
                let mut entry = describe(key, &c);
                match plan_apply(
                    &c,
                    &nanosb_protocol::dir_of(sandboxes_root, &c.sandbox.name),
                    force,
                ) {
                    Ok(p) => {
                        entry.action = Some(p.action.into());
                        entry.notice = p.said();
                        entry.existing = match p.action {
                            ApplyAction::Created => None,
                            _ if p.running => Some(ExistingState::Running),
                            _ => Some(ExistingState::Stopped),
                        };
                    }
                    Err(e) => entry.error = Some(format!("{e:#}")),
                }
                entry
            }
        };
        preview.entries.push(entry);
    }
    preview.can_apply =
        !preview.entries.is_empty() && preview.entries.iter().all(|e| e.error.is_none());
    Ok(preview)
}

/// Load `file` like `nanosb apply`: the CLI loader (isolated), then registry
/// agents ([`resolve_registry`]: skills map to the store at apply); labelled
/// for the Sandboxes view.
pub fn load_for_apply(
    file: &Path,
    registry: Option<&sandbox::AgentsRegistryClient>,
) -> Result<Vec<sandbox::AgentSandboxConfig>, ApiError> {
    // The CLI loader's semantics without exporting env_file values into the
    // app's process environment (`load_sandbox_files_isolated`).
    let (configs, vars) =
        sandbox::load_sandbox_files_isolated(&[file.to_path_buf()]).map_err(conflict)?;
    let configs = resolve_registry(registry, configs, &env_lookup(&vars))
        .map_err(|e| conflict(format!("{e:#}")))?;
    Ok(configs
        .into_iter()
        .map(|(_, mut c)| {
            label(&mut c);
            c
        })
        .collect())
}

/// Everything [`run_import`] needs from the app, as seams for tests.
pub struct ImportEnv<'a> {
    pub ws: &'a Workspace,
    /// `$NANOSB_HOME/sandboxes`.
    pub sandboxes_root: PathBuf,
    /// `$NANOSB_HOME/desktop/recent.json`.
    pub recent_file: PathBuf,
    /// Broadcast the workspace after a change.
    pub notify: &'a (dyn Fn() + Sync),
    pub now_ms: u64,
    /// `$NANOSB_HOME`: the store's skills and the sandbox-skills files.
    pub home: PathBuf,
    /// Map `skills:` names to store skills, fetching missing ones
    /// ([`crate::commands::skills::map_names`]).
    pub map_skills: &'a dyn Fn(&[String]) -> SkillNames,
    /// The app's MCP sign-in proxy (when it runs): a created or recreated
    /// sandbox keeps no route through it (its file names no store server).
    pub broker: Option<&'a crate::mcp_broker::Broker>,
}

/// Applies one planned entry (the real one is
/// [`nanosb_host::apply::apply_planned`] with abort-on-failure).
pub type ApplyFn<'a> = dyn Fn(&ApplyPlan) -> Result<Option<u32>, ApplyFailure> + 'a;

/// The pane showing sandbox `name`: an existing one (switched to headless),
/// else a new pane. Apply boots the agent as the VM's command, with no exec
/// PTY, so the pane is headless: it follows the sandbox's logs read-only.
/// Only when the import `created` the sandbox (created or recreated it —
/// not merely started an existing one) is it the desktop's: `/destroy` may
/// kill it and the desktop's `/gc` may collect it.
fn pane_for(env: &ImportEnv<'_>, c: &sandbox::AgentSandboxConfig, created: bool) -> u32 {
    let name = &c.sandbox.name;
    if let Some(p) = env.ws.panes().into_iter().find(|p| &p.sandbox == name) {
        // The sandbox was (re)started by apply, without an exec PTY: the pane
        // shows its logs read-only from now on (its old terminal is gone).
        env.ws.set_mode(p.id, PaneMode::Headless);
        env.ws.set_status(
            p.id,
            crate::store::PaneStatus::Loading {
                step: crate::store::ATTACH_STEP.into(),
            },
        );
        if created {
            // Re-materialized: a fresh creation fingerprint.
            env.ws.mark_created(p.id, &env.sandboxes_root);
        }
        (env.notify)();
        return p.id;
    }
    let id = env.ws.add(
        NewPane {
            sandbox: name.clone(),
            agent: agent_name(c),
            display_name: None,
            model: c.model.clone(),
            project: c
                .sandbox
                .project
                .as_ref()
                .map(|p| p.path.display().to_string()),
            project_id: None,
            folders: Vec::new(),
            branch: None,
            folder: false,
            mode: PaneMode::Headless,
        },
        None,
    );
    if created {
        env.ws.mark_created(id, &env.sandboxes_root);
    }
    (env.notify)();
    id
}

/// What an entry's skills record becomes once it is applied.
enum EntrySkills {
    /// Save it ([`record_skills`]).
    Record(SandboxSkills),
    /// The app can't manage its skills
    /// ([`sandbox_skills::prepare_import`] `None`): no record.
    ReadOnly,
    /// A store skill can't be read: nothing is saved.
    Unreadable,
}

/// Each of `chosen`'s skills (its `skills:` names mapped to the store
/// once for all of them; every store default it does not name is
/// excluded), put into its agent config before it is planned: what to
/// save once it is applied and the names it does not get.
fn prepare_skills(
    env: &ImportEnv<'_>,
    chosen: &mut [sandbox::AgentSandboxConfig],
) -> Vec<(EntrySkills, Vec<String>)> {
    let mut names: Vec<String> = Vec::new();
    for n in chosen.iter().flat_map(|c| &c.skills) {
        if !names.contains(n) {
            names.push(n.clone());
        }
    }
    let mapped = (env.map_skills)(&names);
    chosen
        .iter_mut()
        .map(|c| {
            let mut problems: Vec<String> = Vec::new();
            let mut picked: Vec<String> = Vec::new();
            for n in &c.skills {
                if let Some(id) = mapped.found.get(n) {
                    if !picked.contains(id) {
                        picked.push(id.clone());
                    }
                } else if let Some(m) = mapped.problems.get(n) {
                    if !problems.contains(m) {
                        problems.push(m.clone());
                    }
                }
            }
            // Only the file's skills: the defaults it does not name are
            // excluded.
            let excluded = mapped
                .entries
                .iter()
                .filter(|e| e.default && !picked.contains(&e.id))
                .map(|e| e.id.clone())
                .collect();
            let picks = EntryPicks { picked, excluded };
            let record = match sandbox_skills::prepare_import(&env.home, &mapped.entries, &picks, c)
            {
                Ok(Some(r)) => EntrySkills::Record(r),
                Ok(None) => EntrySkills::ReadOnly,
                Err(e) => {
                    problems.push(e.message);
                    EntrySkills::Unreadable
                }
            };
            (record, problems)
        })
        .collect()
}

/// Save the skills record of `name`, applied with `action` (`ok`: it
/// started): what a create or recreate wrote (a recreate first deletes the
/// previous record's files it no longer writes); a start writes nothing,
/// so only the picks are saved (they then show as not applied). A create
/// or recreate that failed may have written its files before the start
/// failed: they are added to the listed ones
/// ([`sandbox_skills::record_failed`]). A read-only entry
/// ([`EntrySkills::ReadOnly`]) created or recreated, started or not, drops
/// a previous record. The message when it can't be saved.
fn record_skills(
    env: &ImportEnv<'_>,
    name: &str,
    action: ApplyAction,
    ok: bool,
    skills: EntrySkills,
) -> Result<(), String> {
    let home = &env.home;
    let writes = matches!(action, ApplyAction::Created | ApplyAction::Recreated);
    let record = match skills {
        EntrySkills::Record(r) => r,
        // Whether or not it started: its files may have been written.
        EntrySkills::ReadOnly if writes => {
            return sandbox_skills::forget(home, name)
                .map_err(|e| format!("Its old list of skills was not removed: {}", e.message));
        }
        EntrySkills::ReadOnly | EntrySkills::Unreadable => return Ok(()),
    };
    let saved = match action {
        _ if !ok && !writes => return Ok(()),
        _ if !ok => sandbox_skills::record_failed(home, name, record, env.now_ms),
        ApplyAction::Created => sandbox_skills::record_created(home, name, record, env.now_ms),
        ApplyAction::Recreated => {
            let previous = sandbox_skills::load(home, name)
                .ok()
                .flatten()
                .map(|f| f.written)
                .unwrap_or_default();
            sandbox_skills::finish_recreate(
                home,
                &nanosb_protocol::dir_of(&env.sandboxes_root, name),
                name,
                &previous,
                record,
                env.now_ms,
            )
        }
        ApplyAction::Started | ApplyAction::Unchanged => {
            sandbox_skills::save_picks(home, name, &record.picks, record.agent_type)
        }
    };
    saved.map_err(|e| format!("The list of its skills was not saved: {}", e.message))
}

/// Save the MCP record of `name`, applied with `action`: a create or
/// recreate saves the sandbox.yml's servers and the excluded defaults; a
/// start keeps the picks a record already has. The message when it can't
/// be saved.
fn record_mcp(
    env: &ImportEnv<'_>,
    name: &str,
    action: ApplyAction,
    record: SandboxMcp,
) -> Result<(), String> {
    let home = &env.home;
    let saved = match action {
        ApplyAction::Created | ApplyAction::Recreated => {
            // The sandbox.yml's servers only: a route an earlier sandbox
            // of this name had leads nowhere it names now.
            sandbox_mcp::prune_routes(env.broker, name, &Default::default());
            sandbox_mcp::record_created(
                home,
                &nanosb_protocol::dir_of(&env.sandboxes_root, name),
                name,
                record,
                env.now_ms,
            )
        }
        ApplyAction::Started | ApplyAction::Unchanged => {
            let picks = sandbox_mcp::load(home, name)
                .ok()
                .flatten()
                .map(|r| r.picks)
                .unwrap_or_else(|| record.picks.clone());
            sandbox_mcp::save_picks(home, name, &picks, Some(&record))
        }
    };
    saved.map_err(|e| format!("The list of its MCP servers was not saved: {}", e.message))
}

/// Before an entry with a skills record is recreated (its `state/` kept):
/// the skill files it writes must stay inside `state/`, off links and off
/// files the app did not write ([`sandbox_skills::check_import_recreate`]).
/// An entry with no record yet is not checked.
fn recreate_check(
    env: &ImportEnv<'_>,
    name: &str,
    record: &SandboxSkills,
    config: &sandbox::AgentSandboxConfig,
) -> Result<(), ApiError> {
    let Some(previous) = sandbox_skills::load(&env.home, name).ok().flatten() else {
        return Ok(());
    };
    sandbox_skills::check_import_recreate(
        &nanosb_protocol::dir_of(&env.sandboxes_root, name),
        &previous.written,
        record,
        config,
    )
}

/// Apply the `selected` entries of `configs` (from [`load_for_apply`]),
/// in name order. Every entry is planned first: a planning error refuses
/// the import before anything is applied. Then each is applied in turn
/// (one failing does not stop the others; `apply` stops a supervisor whose
/// start failed), reported on `on_event`, and every started sandbox gets a
/// pane; the projects they mount become recent projects. Each entry's
/// skills come from the store ([`prepare_skills`]); what it did not get is
/// in its result. A recreated entry whose skill files would land on a link
/// or on a file the app did not write fails before it is applied
/// ([`recreate_check`]).
pub fn run_import(
    env: &ImportEnv<'_>,
    file: &Path,
    configs: Vec<sandbox::AgentSandboxConfig>,
    force: bool,
    selected: &[String],
    apply: &ApplyFn<'_>,
    on_event: &dyn Fn(ImportEvent),
) -> Result<Vec<ImportResult>, ApiError> {
    if selected.is_empty() {
        return Err(conflict("select at least one sandbox to apply"));
    }
    let unknown: Vec<&str> = selected
        .iter()
        .filter(|s| !configs.iter().any(|c| &c.sandbox.name == *s))
        .map(String::as_str)
        .collect();
    if !unknown.is_empty() {
        return Err(conflict(format!(
            "not defined in {}: {}",
            file.display(),
            unknown.join(", ")
        )));
    }
    let mut chosen: Vec<sandbox::AgentSandboxConfig> = configs
        .into_iter()
        .filter(|c| selected.contains(&c.sandbox.name))
        .collect();
    chosen.sort_by(|a, b| a.sandbox.name.cmp(&b.sandbox.name));
    let skills = prepare_skills(env, &mut chosen);
    // Each entry's MCP servers are its sandbox.yml's (read-only in the
    // app); the store's defaults are excluded ([`sandbox_mcp::prepare_import`]).
    let mcp_entries = crate::settings_store::load(&crate::settings_store::settings_file(&env.home))
        .settings
        .mcp
        .entries;
    let mcp: Vec<SandboxMcp> = chosen
        .iter()
        .map(|c| sandbox_mcp::prepare_import(&mcp_entries, c))
        .collect();
    let plans = chosen
        .iter()
        .map(|c| {
            let name = &c.sandbox.name;
            plan_apply(
                c,
                &nanosb_protocol::dir_of(&env.sandboxes_root, name),
                force,
            )
            .map_err(|e| conflict(format!("{name}: {e:#}")))
        })
        .collect::<Result<Vec<_>, _>>()?;

    let mut results = Vec::new();
    for (((c, p), (record, mut skill_problems)), mcp) in
        chosen.iter().zip(&plans).zip(skills).zip(mcp)
    {
        let name = c.sandbox.name.clone();
        on_event(ImportEvent::Applying { name: name.clone() });
        let checked = match (&record, p.action) {
            (EntrySkills::Record(r), ApplyAction::Recreated) => recreate_check(env, &name, r, c),
            _ => Ok(()),
        };
        if let Err(e) = checked {
            // Refused before anything is stopped: nothing was written.
            let result = ImportResult {
                name,
                outcome: ImportOutcome::Failed,
                detail: e.message,
                pane_id: None,
                skill_problems,
            };
            on_event(ImportEvent::Done {
                result: result.clone(),
            });
            results.push(result);
            continue;
        }
        let result = match apply(p) {
            Ok(_) => {
                let (outcome, detail) = match p.action {
                    ApplyAction::Created => (ImportOutcome::Created, c.sandbox.image.clone()),
                    ApplyAction::Recreated => (ImportOutcome::Recreated, c.sandbox.image.clone()),
                    ApplyAction::Started => (ImportOutcome::Started, c.sandbox.image.clone()),
                    ApplyAction::Unchanged => (
                        ImportOutcome::Unchanged,
                        "already running with this config".to_string(),
                    ),
                };
                let pane_id = if outcome == ImportOutcome::Unchanged {
                    env.ws
                        .panes()
                        .into_iter()
                        .find(|pane| pane.sandbox == name)
                        .map(|pane| pane.id)
                } else {
                    if let Some(project) = &c.sandbox.project {
                        let path = project.path.display().to_string();
                        if let Err(e) = crate::recent::record(&env.recent_file, &path, env.now_ms) {
                            eprintln!("nanosb-desktop: cannot update recent projects: {e}");
                        }
                    }
                    let created = matches!(p.action, ApplyAction::Created | ApplyAction::Recreated);
                    Some(pane_for(env, c, created))
                };
                if let Err(m) = record_skills(env, &name, p.action, true, record) {
                    skill_problems.push(m);
                }
                if let Err(m) = record_mcp(env, &name, p.action, mcp) {
                    skill_problems.push(m);
                }
                ImportResult {
                    name,
                    outcome,
                    detail,
                    pane_id,
                    skill_problems,
                }
            }
            Err(f) => {
                let mut detail = format!("{:#}", f.error);
                if let Some(pid) = f.spawned {
                    detail.push_str(&format!(" (its supervisor, pid {pid}, is still running)"));
                }
                if let Err(m) = record_skills(env, &name, p.action, false, record) {
                    skill_problems.push(m);
                }
                ImportResult {
                    name,
                    outcome: ImportOutcome::Failed,
                    detail,
                    pane_id: None,
                    skill_problems,
                }
            }
        };
        on_event(ImportEvent::Done {
            result: result.clone(),
        });
        results.push(result);
    }
    Ok(results)
}

#[cfg(test)]
#[path = "import_tests.rs"]
mod tests;
