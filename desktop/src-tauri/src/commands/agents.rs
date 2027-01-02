//! New agent IPC: the agent catalog, creating an agent into a new pane, the
//! sheet's `/add` preview, project status and recent projects.

use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::{AppHandle, Manager};
use ts_rs::TS;

use crate::agents::ProtocolKiller;
use crate::artifact_store::ArtifactPicks;
use crate::commands::workspace::{emit, Workspace};
use crate::entry_store::{self, EntryPicks};
use crate::env_vars::{self, OwnVar};
use crate::error::{ApiError, ApiErrorCode};
use crate::git_project;
use crate::home_volume::HomeChoice;
use crate::keys::KeySource;
use crate::new_agent::{
    check_new, create_check, credential_status, credential_status_unresolved, first_step,
    name_taken, prepare_with, run_create, CheckContext, CheckField, CheckMessage, CreateCheck,
    CreateEnv, CredentialSource, EnvLayers, FreeResources, NewAgentReq, Prepared,
    INTERACTIVE_SIGN_IN_AGENTS,
};
use crate::persist::{desktop_dir, RECENT_FILE};
use crate::recent::{self, RecentProject};
use crate::sandbox_skills;
use crate::settings_store::SettingsStore;

/// One credential key an agent accepts, and whether agent creation can find
/// a value for it (app env, login shell or secret store). Never carries the value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ProviderStatus {
    pub key: String,
    pub configured: bool,
}

/// An agent the New agent sheet offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AgentOption {
    /// `/add` name (`claude`).
    pub name: String,
    /// Display name (`Claude Code`).
    pub label: String,
    /// The agent's default provider (`anthropic`), or `None` when it derives
    /// the provider from the model (multi-provider).
    pub provider: Option<String>,
    /// Credential keys it accepts.
    pub providers: Vec<ProviderStatus>,
    /// Known model ids (the provider catalog).
    pub models: Vec<String>,
    pub default_model: Option<String>,
    /// Default vCPUs / memory (MiB) for this agent.
    pub cpus: u32,
    pub memory_mb: u32,
    /// Whether an interactive pane can start it without a provider key: it
    /// signs in or sets up keys inside the agent.
    pub interactive_sign_in: bool,
}

/// Display name of an agent (`/add` name → product name).
pub fn agent_label(name: &str) -> String {
    match name {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "goose" => "Goose",
        "opencode" => "OpenCode",
        "cursor" => "Cursor",
        "aider" => "Aider",
        "gemini" => "Gemini CLI",
        "crush" => "Crush",
        "oh-my-openagent" => "Oh-My-OpenAgent",
        "oh-my-codex" => "Oh-My-Codex",
        "oh-my-claude" => "Oh-My-Claude",
        other => other,
    }
    .to_string()
}

/// The sheet's agent cards, in `/add`'s order (Claude Code, Goose, …), with
/// the credential keys `host` (the key resolver) can find.
pub fn catalog(host: &dyn Fn(&str) -> bool) -> Vec<AgentOption> {
    let models = sandbox::config::models::ModelsRegistry::load();
    if models.is_none() {
        // Every agent then lists no models (any model is still accepted):
        // say so once, not on every catalog read.
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| eprintln!("nanosb-desktop: warning: the models registry could not be loaded; agents list no models"));
    }
    nanosb_commands::SUPPORTED_AGENTS
        .iter()
        .map(|&name| {
            let compute = name
                .parse::<sandbox::AgentType>()
                .map(sandbox::agent_compute_for)
                .unwrap_or(sandbox::AgentComputeDefaults {
                    cpus: 2,
                    memory_mb: 2048,
                });
            AgentOption {
                name: name.to_string(),
                label: agent_label(name),
                // A bare model resolves to the agent's default provider.
                provider: sandbox::providers::resolve(name, "default").and_then(|r| r.provider),
                providers: sandbox::providers::accepted_keys(name)
                    .into_iter()
                    .map(|key| ProviderStatus {
                        configured: host(&key),
                        key,
                    })
                    .collect(),
                models: models
                    .as_ref()
                    .map(|m| m.models_for(name).to_vec())
                    .unwrap_or_default(),
                default_model: None,
                cpus: compute.cpus,
                memory_mb: compute.memory_mb,
                interactive_sign_in: INTERACTIVE_SIGN_IN_AGENTS.contains(&name),
            }
        })
        .collect()
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::internal(format!("task failed: {e}")))?
}

/// The project of `sandbox`: its pane's, else its saved request's. One from before is of
/// the project of its folder.
fn project_of(app: &AppHandle, sandbox: &str) -> Option<PathBuf> {
    let (id, folder) = match app.state::<Workspace>().pane_of(sandbox) {
        Some(p) if p.project_id.is_some() || p.project.is_some() => {
            (p.project_id, p.project.map(PathBuf::from))
        }
        _ => {
            let saved = app.state::<env_vars::SandboxEnvStore>().load(sandbox);
            let req = saved.ok()?.request?;
            (req.project_id(), req.project)
        }
    };
    match id {
        Some(id) => (!id.is_empty()).then(|| PathBuf::from(id)),
        None => folder,
    }
}

/// Keep `picks` as one part of the setup of `sandbox`'s project
/// ([`crate::project_setup::update`]): the next sandbox of the project
/// starts with them. A failure is only logged (the sandbox has them).
pub(crate) fn remember_setup(
    app: &AppHandle,
    sandbox: &str,
    part: crate::project_setup::Part,
    picks: &crate::entry_store::EntryPicks,
) {
    let Some(project) = project_of(app, sandbox) else {
        return;
    };
    let desktop = desktop_dir(&nanosb_host::supervisor::nanosb_home());
    if let Err(e) = crate::project_setup::update(&desktop, &project, sandbox, part, picks, now_ms())
    {
        eprintln!("nanosb-desktop: warning: {}", e.message);
    }
}

/// What a launch in `project` starts with, if anything is known: what its last sandbox used, and
/// what is given to the project. The New sandbox sheet starts its pickers with it.
#[tauri::command]
pub async fn project_setup_get(
    app: AppHandle,
    project: String,
) -> Result<Option<crate::project_setup::ProjectSetup>, ApiError> {
    blocking(move || {
        let desktop = desktop_dir(&nanosb_host::supervisor::nanosb_home());
        let last = crate::project_setup::get(&desktop, Path::new(&project));
        let settings = app.state::<SettingsStore>().get();
        Ok(crate::project_gets::start(&settings, &project, last))
    })
    .await
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or_default()
}

pub(crate) fn recent_file() -> PathBuf {
    desktop_dir(&nanosb_host::supervisor::nanosb_home()).join(RECENT_FILE)
}

/// The values of the store entries a sandbox with `picks` uses, for
/// [`prepare`] ([`entry_store::layers`]).
pub(crate) fn env_layers(app: &AppHandle, picks: &EntryPicks) -> Result<EnvLayers, ApiError> {
    let keys = app.state::<super::keys::Keys>();
    entry_store::layers(&app.state::<SettingsStore>(), keys.secrets(), picks)
}

/// Validate `req`, add a `Loading` pane for it and create the agent in the
/// background (progress and failure show on the pane). Returns the pane id;
/// validation errors (unknown agent, missing credentials, …) are returned
/// before any pane appears. Once created, the sandbox's picks, env file and
/// request are saved ([`env_vars::SandboxEnvStore::record_created`]).
pub fn start_create(
    app: &AppHandle,
    mut req: NewAgentReq,
    own: Vec<OwnVar>,
) -> Result<u32, ApiError> {
    env_vars::check_own(&own)?;
    req.own_env = own.iter().map(|v| v.name.clone()).collect();
    // Picks saved in the pane's panel from now on are kept by
    // `record_created`.
    let started_ms = now_ms();
    let ws = app.state::<Workspace>();
    let named = req.name.is_some();
    let (req, folder) = with_folder(req, &ws)?;
    let (mut prepared, status, skills, mcp) =
        prepare_create(app, &req, &own, None).inspect_err(|_| {
            let home = nanosb_host::supervisor::nanosb_home();
            if let Some(folder) = &folder {
                crate::sources::unmade(&home, folder);
            }
        })?;
    if folder.is_some() && !named {
        prepared.pane.display_name = None;
    }
    // The name was free when checked; claim it with the pane under the
    // Workspace lock (another create may have claimed it since).
    let id = ws
        .add_creating_unique(prepared.pane.clone(), first_step(&prepared))
        .ok_or_else(|| {
            ApiError::new(
                ApiErrorCode::Conflict,
                crate::new_agent::name_taken_message(&prepared.name),
            )
        })?;
    // Kept until the create succeeds: a failed create is retried from it.
    ws.keep_request(id, req.clone());
    ws.keep_own(id, own.clone());
    emit(app);
    spawn_create(app, id, prepared, status, move |app, name, ok| {
        created(app, id, name, ok, (&req, &own), (skills, mcp), started_ms)
    })?;
    Ok(id)
}

/// `req` with what the form chose for it ([`crate::sources::settle`]), or a folder for its
/// files when it has no project, and the folder that was made for it. Its name is settled here, since the folder has it too.
fn with_folder(
    req: NewAgentReq,
    ws: &Workspace,
) -> Result<(NewAgentReq, Option<PathBuf>), ApiError> {
    if req.project.is_some() && req.sources.is_none() {
        return Ok((req, None));
    }
    let root = nanosb_host::supervisor::sandboxes_root();
    let panes = ws.snapshot().panes;
    let taken = |n: &str| name_taken(&root, &panes, None, n);
    let name = crate::new_agent::pick_name(&req, &taken)?;
    let home = nanosb_host::supervisor::nanosb_home();
    crate::sources::settle(&req, &home, &name)
}

/// Validate `req` into a create ([`prepare_with`]) against the current
/// runtime: compatible, and with the runtime files it needs
/// ([`refuse_missing_files`]). A new sandbox also needs a free name (no
/// sandbox folder with state, no other pane; [`name_taken`]), picks that
/// name existing entries, one per variable
/// ([`entry_store::check_picks`]), and passes [`check_new`]. `own` is a
/// Retry's pane and sandbox (its own name is no clash). The skills it
/// picks (and the store's defaults) are read from the store into its
/// agent config ([`sandbox_skills::prepare_create`]; a skill that can't be
/// read is refused); the returned record is saved once it is created.
fn prepare_create(
    app: &AppHandle,
    req: &NewAgentReq,
    vars: &[OwnVar],
    own: Option<(u32, &str)>,
) -> Result<
    (
        Prepared,
        crate::runtime_mgr::RuntimeStatus,
        sandbox_skills::SandboxSkills,
        crate::sandbox_mcp::SandboxMcp,
    ),
    ApiError,
> {
    let auto_sync = sandbox::UserSettings::load().gitsync.auto_sync;
    let keys = app.state::<super::keys::Keys>().inner().clone();
    {
        let s = app.state::<SettingsStore>().get();
        // A Retry can't open the picker: its message says what to do instead.
        if let Some(p) = entry_store::pick_problem(&s.env.entries, &s.secrets.entries, &req.picks) {
            return Err(ApiError::new(
                ApiErrorCode::Conflict,
                p.message(own.is_some()),
            ));
        }
    }
    let layers = env_layers(app, &req.picks)?.with_own(vars.to_vec());
    let panes = app.state::<Workspace>().snapshot().panes;
    let root = nanosb_host::supervisor::sandboxes_root();
    let prepared = {
        let lookup = keys.lookup();
        prepare_with(
            req,
            &|k: &str| lookup.value(k),
            &keys.custom(),
            auto_sync,
            &layers,
            &|n: &str| name_taken(&root, &panes, own, n),
        )?
    };
    check_new(req, &panes, own.map(|(id, _)| id))?;
    let mut prepared = prepared;
    let skills = sandbox_skills::prepare_create(
        &nanosb_host::supervisor::nanosb_home(),
        &app.state::<SettingsStore>().get().skills.entries,
        &req.skills,
        &mut prepared.config,
    )?;
    // Its MCP servers (picked, and the store's defaults), secret values
    // read from the secret store, join the same agent config.
    // One that signs in through the app gets the new sandbox's route
    // through the app's proxy; a refusal from here on takes back the
    // routes it made.
    let name = prepared.name.clone();
    let rest = (|| {
        let mcp = crate::sandbox_mcp::prepare_create(
            &app.state::<SettingsStore>().get().mcp.entries,
            &req.mcp,
            keys.secrets(),
            &prepared.name,
            app.state::<super::mcp_auth::McpBroker>().get(),
            &mut prepared.config,
        )?;
        // A leftover version 1 file under this name still holds variables
        // the one-time move has not moved: creating would replace it.
        if let Some(name) = &req.name {
            app.state::<env_vars::SandboxEnvStore>()
                .refuse_unmoved(name)?;
        }
        let status = super::sandboxes::current_status(app)?;
        if !status.compatible {
            return Err(ApiError::new(
                ApiErrorCode::RuntimeIncompatible,
                "the runtime is incompatible with this app",
            ));
        }
        refuse_missing_files(app, &prepared)?;
        Ok((status, mcp))
    })();
    match rest {
        Ok((status, mcp)) => Ok((prepared, status, skills, mcp)),
        Err(e) => {
            super::mcp::prune_to_saved(app, &name);
            Err(e)
        }
    }
}

/// A create (or Retry) of pane `id` ended: on success its request is no
/// longer kept, and the sandbox's picks, env file and request are saved
/// ([`env_vars::SandboxEnvStore::record_created`]), and its skills
/// ([`sandbox_skills::record_created`]).
fn created(
    app: &AppHandle,
    id: u32,
    name: &str,
    ok: bool,
    (req, own): (&NewAgentReq, &[OwnVar]),
    (skills, mcp): (
        sandbox_skills::SandboxSkills,
        crate::sandbox_mcp::SandboxMcp,
    ),
    started_ms: u64,
) {
    if !ok {
        // Routes made for it lead nowhere (a Retry makes them again).
        super::mcp::prune_to_saved(app, name);
        return;
    }
    app.state::<Workspace>().forget_request(id);
    let home = nanosb_host::supervisor::nanosb_home();
    // What the project is known by.
    let project = match &req.sources {
        Some(sources) => sources.project.as_deref().map(Path::new),
        None => {
            let project = req.project.as_deref();
            project.filter(|p| !crate::uncategorized::is_in(&home, p))
        }
    };
    if let Some(id) = req.sources.as_ref().and_then(|s| s.project.as_deref()) {
        let stores = super::projects_cmd::ProjectStores::default_paths();
        if let Err(e) = crate::project_list::touch(&stores, id, started_ms) {
            eprintln!("nanosb-desktop: warning: {}", e.message);
        }
    }
    if let Some(project) = project {
        let desktop = desktop_dir(&home);
        if let Err(e) = crate::project_setup::save_request(&desktop, project, name, req, started_ms)
        {
            eprintln!("nanosb-desktop: warning: {}", e.message);
        }
    }
    record_skills(app, name, skills, started_ms);
    record_mcp(app, name, mcp, started_ms);
    let keys = app.state::<super::keys::Keys>();
    if let Err(e) = app.state::<env_vars::SandboxEnvStore>().record_created(
        keys.secrets(),
        name,
        req,
        own,
        started_ms,
    ) {
        super::app::notify(
            app,
            format!(
                "Sandbox {name} was created, but its environment variables were not saved: {}",
                e.message
            ),
        );
    }
}

/// Save the MCP servers of the created `name`
/// ([`crate::sandbox_mcp::record_created`]); a failure is a notice.
pub(crate) fn record_mcp(
    app: &AppHandle,
    name: &str,
    mcp: crate::sandbox_mcp::SandboxMcp,
    started_ms: u64,
) {
    // Its routes through the sign-in proxy: only the servers its file names.
    super::mcp::prune_to(app, name, &mcp);
    if let Err(e) = crate::sandbox_mcp::record_created(
        &nanosb_host::supervisor::nanosb_home(),
        &nanosb_host::supervisor::sandbox_dir(name),
        name,
        mcp,
        started_ms,
    ) {
        super::app::notify(
            app,
            format!(
                "Sandbox {name} was created with its MCP servers, but the list of them was not saved: {}",
                e.message
            ),
        );
    }
}

/// Save the skills of the created `name` ([`sandbox_skills::record_created`]);
/// a failure is a notice (the sandbox already has the files).
pub(crate) fn record_skills(
    app: &AppHandle,
    name: &str,
    skills: sandbox_skills::SandboxSkills,
    started_ms: u64,
) {
    if let Err(e) = sandbox_skills::record_created(
        &nanosb_host::supervisor::nanosb_home(),
        name,
        skills,
        started_ms,
    ) {
        super::app::notify(
            app,
            format!(
                "Sandbox {name} was created with its skills, but the list of them was not saved: {}",
                e.message
            ),
        );
    }
}

/// The request a Retry of a failed create runs ([`retry_create`]): the
/// kept one, under the pane's sandbox name and on its branch (a git
/// project's work then resumes from `refs/nanosb/<branch>` when the failed
/// create saved any, as a recreate does; a folder is simply used again).
pub fn retry_req(mut req: NewAgentReq, sandbox: &str, branch: Option<String>) -> NewAgentReq {
    req.name = Some(sandbox.to_string());
    if branch.is_some() {
        req.branch = branch;
    }
    req
}

/// Retry pane `id`'s failed create in place: remove what the failed create
/// left (its own stopped sandbox folder, if it got that far: nothing to
/// save, its clone was already torn down and its work fetched back), then
/// create again from the kept request ([`retry_req`]). Returns once the new
/// create runs; its steps and outcome show on the pane. `home`: what the user chose
/// when the home it would get was in use.
pub fn retry_create(app: &AppHandle, id: u32, home: Option<HomeChoice>) -> Result<(), ApiError> {
    let started_ms = now_ms();
    let ws = app.state::<Workspace>();
    let (sandbox, record) = ws.retry_request(id)?;
    if record.recreate.is_some() {
        return super::env::start_recreate(app, &sandbox, None, home).map(|_| ());
    }
    let branch = ws
        .snapshot()
        .panes
        .into_iter()
        .find(|p| p.id == id)
        .and_then(|p| p.branch);
    let own = record.own;
    let mut req = retry_req(record.req, &sandbox, branch);
    if let Some(home) = home {
        req.home_volume = home;
    }
    let (mut prepared, status, skills, mcp) =
        prepare_create(app, &req, &own, Some((id, sandbox.as_str()))).map_err(retry_refusal)?;
    prepared.resume_branch = true;
    if record.leftover {
        let killer = ProtocolKiller::new(status.helper_socket.clone());
        remove_leftover(
            &nanosb_host::supervisor::sandboxes_root(),
            &sandbox,
            &killer,
        )?;
    }
    // The next Retry brings no answer: it goes by this one.
    ws.keep_request(id, req.clone());
    ws.keep_own(id, own.clone());
    ws.set_status(
        id,
        crate::store::PaneStatus::Loading {
            step: first_step(&prepared).to_string(),
        },
    );
    emit(app);
    spawn_create(app, id, prepared, status, move |app, name, ok| {
        created(app, id, name, ok, (&req, &own), (skills, mcp), started_ms)
    })
}

/// A Retry's refusal: one for `--use-env` keys the app can't find also says
/// how to go on (a Retry sends the same request, names included); any
/// other is passed on as it is.
pub fn retry_refusal(err: ApiError) -> ApiError {
    if !err
        .message
        .starts_with(crate::new_agent::MISSING_KEYS_PREFIX)
    {
        return err;
    }
    ApiError::new(
        err.code,
        format!(
            "{}. Retry sends the same request, so it fails again until the app finds the key (set it in Settings → Provider keys); or close the pane and create the sandbox again without it.",
            err.message
        ),
    )
}

/// Remove the stopped sandbox folder a failed create of `sandbox` left
/// under `sandboxes_root`: the runtime's remove (`kill`; already gone is
/// fine), then the folder itself if it is still there. Refused while its
/// supervisor runs (it would then not be a leftover).
pub fn remove_leftover(
    sandboxes_root: &Path,
    sandbox: &str,
    killer: &dyn crate::agents::SandboxKiller,
) -> Result<(), ApiError> {
    let dir = nanosb_protocol::dir_of(sandboxes_root, sandbox);
    if !dir.is_dir() {
        return Ok(());
    }
    // One that is ending is a leftover too: the removal waits for it.
    use nanosb_host::supervisor::client::{Life, SupervisorClient};
    if SupervisorClient::at(dir.clone()).life() == Life::Up {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            format!("{sandbox} is running, so the failed create can't be retried"),
        ));
    }
    match killer.kill(sandbox) {
        Ok(()) => {}
        Err(e) if e.code == ApiErrorCode::NotFound => {}
        Err(e) => return Err(e),
    }
    if dir.exists() {
        nanosb_host::starting::hold(&dir, nanosb_host::starting::REMOVE_WAIT)
            .and_then(|held| held.remove(sandboxes_root))
            .map_err(|e| ApiError::internal(format!("cannot remove {}: {e}", dir.display())))?;
    }
    Ok(())
}

/// Retry a failed create in its pane ([`retry_create`]).
#[tauri::command]
pub async fn pane_retry(app: AppHandle, id: u32, home: Option<HomeChoice>) -> Result<(), ApiError> {
    blocking(move || retry_create(&app, id, home)).await
}

/// A missing runtime file would only fail the create later, in its pane:
/// refuse it now with the file and the fix (`Conflict`). The exec agent is
/// needed only by an interactive sandbox.
pub(crate) fn refuse_missing_files(app: &AppHandle, prepared: &Prepared) -> Result<(), ApiError> {
    let interactive = prepared.pane.mode == crate::store::PaneMode::Interactive;
    match app
        .state::<crate::runtime_sup::RuntimeMonitor>()
        .files()
        .blocks(interactive)
    {
        Some(why) => Err(ApiError::new(ApiErrorCode::Conflict, why)),
        None => Ok(()),
    }
}

/// Run the create of `prepared` for pane `id` (already `Loading`) on its own
/// thread; `done` runs when it ends (`ok`: the sandbox was created). A
/// failure shows on the pane. When the thread cannot start, `done` never
/// runs and the error is returned.
pub(crate) fn spawn_create(
    app: &AppHandle,
    id: u32,
    prepared: Prepared,
    status: crate::runtime_mgr::RuntimeStatus,
    done: impl FnOnce(&AppHandle, &str, bool) + Send + 'static,
) -> Result<(), ApiError> {
    let exe = crate::runtime_mgr::supervisor_exe(&status);
    let handle = app.clone();
    let spawned = std::thread::Builder::new()
        .name("agent-create".into())
        .spawn(move || {
            let app = handle;
            let ws = app.state::<Workspace>();
            let killer = ProtocolKiller::new(status.helper_socket);
            let notify = || emit(&app);
            let notice = |text: String| crate::commands::app::notify(&app, text);
            let env = CreateEnv {
                ws: &ws,
                sandboxes_root: nanosb_host::supervisor::sandboxes_root(),
                recent_file: recent_file(),
                killer: &killer,
                notify: &notify,
                notice: &notice,
                now_ms: now_ms(),
                clock: &now_ms,
                place: &|name: &str, picks: &ArtifactPicks, project: Option<&str>| {
                    super::artifacts::place(&app, name, picks, project)
                },
            };
            let name = prepared.name.clone();
            renew(&prepared).into_iter().for_each(notice);
            // The home volume can have the conversations of the project's other sandboxes.
            // A new one starts with its own; they are in its list.
            if !nanosb_client::sandbox_dir(&name)
                .join("config.json")
                .exists()
            {
                app.state::<super::pty::PtyPanes>().request_fresh(id);
            }
            match run_create(&env, id, prepared, exe, &crate::home_volume::create) {
                Ok(()) => {
                    done(&app, &name, true);
                    app.state::<crate::watchers::Watchers>().nudge();
                }
                Err(e) => {
                    eprintln!("nanosb-desktop: creating '{name}' failed: {}", e.message);
                    done(&app, &name, false);
                }
            }
        });
    if let Err(e) = spawned {
        let msg = format!("could not start the create: {e}");
        app.state::<Workspace>()
            .set_status(id, crate::store::PaneStatus::Error { msg: msg.clone() });
        emit(app);
        return Err(ApiError::internal(msg));
    }
    Ok(())
}

/// Bring the app's copies of a project's repositories up to date before a sandbox
/// of it is made. Why one stays as it is, for people: the create goes on with it.
fn renew(prepared: &Prepared) -> Vec<String> {
    let Some(dir) = prepared.pane.project.as_deref().map(PathBuf::from) else {
        return Vec::new();
    };
    let home = nanosb_host::supervisor::nanosb_home();
    let several = sandbox::gathered::listed(&home, &dir).ok().flatten();
    let all = several.map_or_else(|| vec![dir], |l| l.into_iter().map(|r| r.path).collect());
    let copies = all
        .into_iter()
        .filter(|dir| git_project::is_copy(&home, dir));
    let tools = crate::pull_request::Tools::find();
    copies
        .flat_map(|dir| git_project::update(&dir, &tools))
        .collect()
}

/// Whether agent creation can find a value for each key: an app-wide
/// variable (the Environment page), or the key resolver (app env → login
/// shell → secret store). Names only; values stay in Rust.
fn key_finder(app: &AppHandle) -> impl Fn(&str) -> bool + '_ {
    let keys = app.state::<super::keys::Keys>().inner();
    let app_wide = env_vars::app_names(&app.state::<SettingsStore>(), keys.secrets());
    let status = keys.status();
    move |k: &str| app_wide.contains(k) || status.has(k)
}

/// The agents the sheet offers. A key counts as configured when agent
/// creation finds it ([`key_finder`]).
#[tauri::command]
pub async fn agents_catalog(app: AppHandle) -> Result<Vec<AgentOption>, ApiError> {
    blocking(move || {
        let found = key_finder(&app);
        Ok(catalog(&found))
    })
    .await
}

/// Create an agent into a new pane (see [`start_create`]). `own`: the variables that only its
/// sandbox gets.
#[tauri::command]
pub async fn agent_create(
    app: AppHandle,
    req: NewAgentReq,
    own: Vec<OwnVar>,
) -> Result<u32, ApiError> {
    blocking(move || start_create(&app, req, own)).await
}

/// Whether agent creation can find each key (the Environment page, app
/// env → login shell → secret store; names only, never values).
#[tauri::command]
pub async fn env_keys(app: AppHandle, keys: Vec<String>) -> Result<Vec<ProviderStatus>, ApiError> {
    blocking(move || {
        let found = key_finder(&app);
        Ok(keys
            .into_iter()
            .map(|key| ProviderStatus {
                configured: found(&key),
                key,
            })
            .collect())
    })
    .await
}

/// Recent projects, most recent first.
#[tauri::command]
pub async fn recent_projects() -> Result<Vec<RecentProject>, ApiError> {
    blocking(|| Ok(recent::read(&recent_file()))).await
}

/// The sheet's check before Create of what only the core knows (a name or
/// branch in use, the env file, the picks, free vCPUs / memory):
/// [`create_check`]; and a skill it would get that can't be read
/// ([`sandbox_skills::check_picks`]).
#[tauri::command]
pub async fn agent_check(app: AppHandle, req: NewAgentReq) -> Result<CreateCheck, ApiError> {
    blocking(move || {
        let s = app.state::<SettingsStore>().get();
        let panes = app.state::<Workspace>().snapshot().panes;
        let root = nanosb_host::supervisor::sandboxes_root();
        let mut check = create_check(
            &req,
            &CheckContext {
                sandboxes_root: &root,
                panes: &panes,
                env: &s.env.entries,
                secrets: &s.secrets.entries,
                free: FreeResources::detect(),
                volumes: &nanosb_host::volumes::VolumeRegistry::new(),
            },
        );
        // A skill it would get that can't be read: Create refuses it too.
        if let Some(message) = sandbox_skills::check_picks(
            &nanosb_host::supervisor::nanosb_home(),
            &s.skills.entries,
            &req.skills,
        ) {
            check.errors.push(CheckMessage {
                field: CheckField::Picks,
                message,
            });
        }
        // An MCP server it would get whose secret can't be read, or that
        // signs in through the app while its proxy isn't running (a check:
        // no route is made).
        if let Some(message) = crate::sandbox_mcp::check_picks(
            &s.mcp.entries,
            &req.mcp,
            app.state::<super::keys::Keys>().secrets(),
            app.state::<super::mcp_auth::McpBroker>().get(),
        ) {
            check.errors.push(CheckMessage {
                field: CheckField::Picks,
                message,
            });
        }
        // The Credentials row and Create's refusal for missing credentials,
        // resolved for the agent, its model and the mode. Values stay in
        // Rust; picks the stores can't resolve have their own message.
        let keys = app.state::<super::keys::Keys>().inner().clone();
        let store_problem = keys.store_problem();
        // Its own variables are only names here: Create gets their values.
        let own = req.own_env.iter().map(|name| OwnVar {
            name: name.clone(),
            value: "set".into(),
        });
        let creds = env_layers(&app, &req.picks).ok().and_then(|layers| {
            let layers = layers.with_own(own.collect());
            let lookup = keys.lookup();
            let status = keys.status();
            let source = |k: &str| match status.source(k) {
                KeySource::Environment => Some(CredentialSource::Environment),
                KeySource::LoginShell => Some(CredentialSource::LoginShell),
                KeySource::Stored => Some(CredentialSource::Stored),
                KeySource::Missing => None,
            };
            credential_status(
                &req,
                &|k: &str| lookup.value(k),
                &keys.custom(),
                &layers,
                &source,
                store_problem.clone(),
            )
        });
        if let Some(message) = creds.as_ref().and_then(|c| c.missing.clone()) {
            check.errors.push(CheckMessage {
                field: CheckField::Credentials,
                message,
            });
        }
        // The entries can't be resolved (often because the secret store
        // can't be read): the row still says why.
        check.credentials =
            creds.or_else(|| store_problem.map(|p| credential_status_unresolved(&req, p)));
        Ok(check)
    })
    .await
}

/// A short description of a project path for the sheet (`git, clean`,
/// `git, 3 changed`, `2 repos`, `no git`). A path that is no folder is
/// `NotFound` ("No folder at this path"); the home folder, a sandbox's
/// clone or an unreadable folder is a `Conflict` with the Project field's
/// message ([`crate::validation::project_dir`]).
pub fn describe_project(path: &Path) -> Result<String, ApiError> {
    let path = crate::new_agent::expand_home(path);
    let path = path.as_path();
    crate::validation::project_dir(path).map_err(|m| {
        let code = if m == crate::validation::PROJECT_MISSING {
            ApiErrorCode::NotFound
        } else {
            ApiErrorCode::Conflict
        };
        ApiError::new(code, m)
    })?;
    let pm = sandbox::ProjectMount::detect(path)
        .map_err(|e| ApiError::new(ApiErrorCode::NotFound, e))?;
    Ok(match &pm.layout {
        sandbox::ProjectLayout::SingleRepo { repo_path, .. } => {
            let repo = nanosb_host::gitcmd::UserRepo::of(repo_path, None)
                .map_err(|e| ApiError::new(ApiErrorCode::Conflict, e))?;
            let out = nanosb_host::gitcmd::At::Own(&repo)
                .git()
                .args(["status", "--porcelain"])
                .output()
                .map_err(|e| ApiError::internal(format!("git status: {e}")))?;
            if !out.status.success() {
                return Err(ApiError::internal(format!(
                    "git status failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            match String::from_utf8_lossy(&out.stdout).lines().count() {
                0 => "git, clean".to_string(),
                n => format!("git, {n} changed"),
            }
        }
        sandbox::ProjectLayout::MultiRepo { repos, .. } => format!("{} repos", repos.len()),
        sandbox::ProjectLayout::NoGit => "no git".to_string(),
    })
}

#[tauri::command]
pub async fn project_status(project: String) -> Result<String, ApiError> {
    blocking(move || describe_project(Path::new(&project))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_retry_refused_for_a_missing_use_env_key_says_how_to_go_on() {
        let missing = ApiError::new(
            ApiErrorCode::Conflict,
            crate::new_agent::missing_keys_message(&["NOPE_KEY"]),
        );
        let err = retry_refusal(missing);
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert!(
            err.message.starts_with("environment key(s) not found"),
            "{}",
            err.message
        );
        assert!(
            err.message.contains("Retry sends the same request"),
            "{}",
            err.message
        );
        assert!(
            err.message
                .contains("close the pane and create the sandbox again"),
            "{}",
            err.message
        );
        // Any other refusal is passed on as it is.
        let other = ApiError::new(ApiErrorCode::Conflict, "name in use");
        assert_eq!(retry_refusal(other).message, "name in use");
    }

    struct Killer(std::sync::Mutex<Vec<String>>, ApiErrorCode);

    impl crate::agents::SandboxKiller for Killer {
        fn wait_down(&self, _: &str, _: std::time::Duration) -> bool {
            true
        }
        fn kill(&self, sandbox: &str) -> Result<(), ApiError> {
            self.0
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(sandbox.to_string());
            Err(ApiError::new(self.1, "gone"))
        }
    }

    #[test]
    fn a_retry_creates_the_same_sandbox_on_its_branch() {
        let req = NewAgentReq {
            agent: "claude".into(),
            project: Some("/code/app".into()),
            ..NewAgentReq::default()
        };
        let again = retry_req(
            req.clone(),
            "claude-4ed436ca",
            Some("nanosb/4ed436ca".into()),
        );
        assert_eq!(again.name.as_deref(), Some("claude-4ed436ca"));
        assert_eq!(again.branch.as_deref(), Some("nanosb/4ed436ca"));
        assert_eq!(again.project, req.project);
        // A folder pane has no branch: the request's own stays.
        let folder = retry_req(req, "claude-1", None);
        assert_eq!(folder.branch, None);
    }

    #[test]
    fn a_retry_removes_only_a_stopped_leftover() {
        let root = tempfile::tempdir().unwrap();
        // Nothing left: nothing to do, nothing killed.
        let killer = Killer(std::sync::Mutex::new(Vec::new()), ApiErrorCode::NotFound);
        remove_leftover(root.path(), "claude-x", &killer).unwrap();
        assert!(killer.0.lock().unwrap().is_empty());
        // A stopped folder: removed through the runtime, then from disk
        // (the runtime said it was already gone).
        let dir = root.path().join("claude-x");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("state.json"),
            r#"{"sandbox_name":"claude-x","state":"error","pid":null,"exit_code":1,"started_at":"0","config_hash":"","supervisor_pid":null}"#,
        )
        .unwrap();
        remove_leftover(root.path(), "claude-x", &killer).unwrap();
        assert_eq!(*killer.0.lock().unwrap(), ["claude-x"]);
        assert!(!dir.exists());
        // Any other refusal stops the Retry and keeps the folder.
        std::fs::create_dir_all(&dir).unwrap();
        let refusing = Killer(std::sync::Mutex::new(Vec::new()), ApiErrorCode::Conflict);
        assert_eq!(
            remove_leftover(root.path(), "claude-x", &refusing)
                .unwrap_err()
                .code,
            ApiErrorCode::Conflict
        );
        assert!(dir.exists());
    }

    /// Two creates that both passed the name check (against an earlier
    /// snapshot) race to add their pane: only one claims the name.
    #[test]
    fn two_concurrent_creates_cannot_claim_one_name() {
        use crate::store::NewPane;
        let ws = std::sync::Arc::new(Workspace::default());
        let root = tempfile::tempdir().unwrap();
        // Both prepares see the name free.
        let panes = ws.snapshot().panes;
        assert!(!crate::new_agent::name_taken(
            root.path(),
            &panes,
            None,
            "claude-x"
        ));
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let claimed: Vec<Option<u32>> = (0..8)
            .map(|_| {
                let (ws, barrier) = (ws.clone(), barrier.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    ws.add_creating_unique(
                        NewPane {
                            sandbox: "claude-x".into(),
                            ..NewPane::default()
                        },
                        "Preparing sandbox",
                    )
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect();
        assert_eq!(claimed.iter().filter(|c| c.is_some()).count(), 1);
        let snap = ws.snapshot();
        assert_eq!(snap.panes.len(), 1);
        assert!(matches!(
            snap.panes[0].status,
            crate::store::PaneStatus::Loading { .. }
        ));
        // Another name is still free.
        assert!(ws
            .add_creating_unique(
                NewPane {
                    sandbox: "claude-y".into(),
                    ..NewPane::default()
                },
                "Preparing sandbox"
            )
            .is_some());
    }

    #[test]
    fn only_a_failed_create_with_its_request_can_be_retried() {
        use crate::store::{NewPane, PaneStatus};
        let ws = Workspace::default();
        let id = ws.add_creating(NewPane::default(), "Preparing sandbox");
        assert_eq!(
            ws.retry_request(id).unwrap_err().code,
            ApiErrorCode::Conflict,
            "still creating"
        );
        ws.keep_request(id, NewAgentReq::default());
        ws.set_startup(id, crate::startup::StartupProgress::new(false, true, 1));
        ws.fail_startup(id, "boom".into(), 2);
        assert!(ws.retry_request(id).is_ok());
        // Created after all (a Retry that succeeded): nothing kept.
        ws.forget_request(id);
        let err = ws.retry_request(id).unwrap_err();
        assert!(
            err.message.contains("create it again from New sandbox"),
            "{}",
            err.message
        );
        // A sandbox that stopped is Start's, never Retry's.
        let other = ws.add(NewPane::default(), None);
        ws.set_status(
            other,
            PaneStatus::Stopped {
                code: Some(1),
                failed: true,
                reason: None,
                startable: true,
            },
        );
        assert!(ws.retry_request(other).is_err());
    }

    #[test]
    fn catalog_lists_add_agents_with_key_status_only() {
        let cat = catalog(&|k| k == "ANTHROPIC_API_KEY");
        let names: Vec<&str> = cat.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, nanosb_commands::SUPPORTED_AGENTS);
        let claude = &cat[0];
        assert_eq!(claude.label, "Claude Code");
        assert_eq!(claude.provider.as_deref(), Some("anthropic"));
        assert!(claude.interactive_sign_in);
        assert!(claude.providers.contains(&ProviderStatus {
            key: "ANTHROPIC_API_KEY".into(),
            configured: true
        }));
        assert!(claude
            .providers
            .iter()
            .any(|p| p.key == "CLAUDE_CODE_OAUTH_TOKEN" && !p.configured));
        assert!(!claude.models.is_empty(), "models come from the catalog");
        let opencode = cat.iter().find(|a| a.name == "opencode").unwrap();
        assert_eq!(
            opencode.provider, None,
            "derives the provider from the model"
        );
        let omc = cat.iter().find(|a| a.name == "oh-my-claude").unwrap();
        assert!(!omc.interactive_sign_in);
        let omo = cat.iter().find(|a| a.name == "oh-my-openagent").unwrap();
        assert!(omo.interactive_sign_in, "OmO sets up keys inside the agent");
        let gemini = cat.iter().find(|a| a.name == "gemini").unwrap();
        assert!(!gemini.interactive_sign_in, "Gemini needs an API key");
    }

    #[test]
    fn store_only_key_is_not_configured() {
        // Creating an agent reads key values through the key resolver
        // (app env → login shell → secret store), so a key that lives only in
        // some sandbox's runtime secret store must not show as configured.
        let env = |k: &str| k == "CODEX_API_KEY";
        let cat = catalog(&env);
        let codex = cat.iter().find(|a| a.name == "codex").unwrap();
        let status = |k: &str| {
            codex
                .providers
                .iter()
                .find(|p| p.key == k)
                .map(|p| p.configured)
        };
        assert_eq!(status("CODEX_API_KEY"), Some(true), "in the env");
        assert_eq!(status("OPENAI_API_KEY"), Some(false), "store-only");
    }

    #[test]
    fn describe_project_reports_git_state() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(dir.path().join("a"), "1").unwrap();
        git(&["add", "a"]);
        git(&["commit", "-q", "-m", "i"]);
        assert_eq!(describe_project(dir.path()).unwrap(), "git, clean");
        std::fs::write(dir.path().join("b"), "2").unwrap();
        assert_eq!(describe_project(dir.path()).unwrap(), "git, 1 changed");
        let missing = describe_project(&dir.path().join("nope")).unwrap_err();
        assert_eq!(missing.code, ApiErrorCode::NotFound);
        assert_eq!(missing.message, "No folder at this path");
        // A file is no folder either.
        let file = describe_project(&dir.path().join("a")).unwrap_err();
        assert_eq!(
            (file.code, file.message.as_str()),
            (ApiErrorCode::NotFound, "No folder at this path")
        );
        // The home folder (only read, never written) is refused with its reason.
        if std::env::var_os("HOME").is_some_and(|h| Path::new(&h).is_dir()) {
            let home = describe_project(Path::new("~")).unwrap_err();
            assert_eq!(home.code, ApiErrorCode::Conflict);
            assert_eq!(home.message, crate::validation::PROJECT_HOME);
        }
    }
}
