//! The Secrets and Environment stores over IPC: their pages (list, add /
//! edit, delete, `.env` import), the store entries a sandbox picks, and
//! recreating a sandbox so its changed picks apply. Names, Variables and
//! plain values travel to the WebView; a secret's value only ever travels
//! the other way and goes straight into the encrypted secret store. See
//! [`crate::entry_store`] and [`crate::env_vars`].

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};

use super::agents::{env_layers, spawn_create};
use super::keys::Keys;
use super::sandboxes::blocking;
use super::workspace::{emit, RecreateRetry, Workspace};
use crate::agents::{ProtocolKiller, SandboxKiller};
use crate::entry_store::{EntryInput, EntryPicks, StoreKind, StoreList};
use crate::env_vars::{
    self, recreate_disk, EnvImportPick, EnvImportPreview, EnvImportResult, RecreateKeeps,
    RecreateWork, SandboxEnv, SandboxEnvStore,
};
use crate::error::{ApiError, ApiErrorCode};
use crate::home_volume::HomeChoice;
use crate::new_agent::{
    check_recreate, check_resume_branch, clones_project, first_step, prepare,
    recorded_repo_branches, NewAgentReq, PaneClone, Prepared,
};
use crate::settings_store::SettingsStore;

fn list_of(app: &AppHandle, kind: StoreKind) -> StoreList {
    let keys = app.state::<Keys>();
    app.state::<SandboxEnvStore>().store_list(
        &app.state::<SettingsStore>(),
        keys.secrets(),
        kind,
        keys.store_label(),
    )
}

fn sandbox_env(app: &AppHandle, name: &str) -> Result<SandboxEnv, ApiError> {
    let store = app.state::<SandboxEnvStore>();
    let ws = app.state::<Workspace>();
    let mut env = store.view_managed(
        &app.state::<SettingsStore>(),
        app.state::<Keys>().secrets(),
        name,
        ws.creating_in_app(name),
    )?;
    // Why Apply and recreate would be refused up front (the panel
    // disables it with this as the reason).
    let saved = store.load(name)?;
    let pane = ws.pane_of(name);
    let clone = pane_clone(&ws, pane.as_ref());
    let repos = pane_repo_branches(&ws, pane.as_ref());
    let allowed = store.refuse_unmoved(name).and_then(|()| {
        check_recreate(
            name,
            saved.request,
            pane.as_ref(),
            saved.env_file,
            clone,
            repos.as_deref(),
        )
    });
    let dir = nanosb_host::supervisor::sandbox_dir(name);
    match allowed.and_then(|req| may_ask(&dir).map(|()| req)) {
        Ok(req) => env.recreate_keeps = Some(recreate_keeps(name, &req, clone, repos.is_some())),
        Err(e) => env.recreate_blocked = Some(e.message),
    }
    Ok(env)
}

/// What a recreate of `sandbox` with `req` keeps; `multi`: its clone holds
/// several repositories.
fn recreate_keeps(
    sandbox: &str,
    req: &NewAgentReq,
    clone: PaneClone,
    multi: bool,
) -> RecreateKeeps {
    let dir = nanosb_host::supervisor::sandbox_dir(sandbox);
    let dir_root = std::env::var("NANOSB_OCI_ROOTFS").is_ok_and(|v| v.trim() == "dir");
    RecreateKeeps {
        work: match (&req.project, clone) {
            (None, _) => RecreateWork::None,
            (Some(_), PaneClone::Git) if multi => RecreateWork::Clones,
            (Some(_), PaneClone::Git) => RecreateWork::Clone,
            (Some(_), _) => RecreateWork::Folder,
        },
        disk: recreate_disk(&dir, dir_root),
        headless: req.headless_prompt.is_some(),
        loses: nanosb_host::deploy::asked_work(&dir)
            .map(|why| nanosb_host::deploy::kept_work_sentence(&why)),
    }
}

/// The project clone `pane` holds (see [`PaneClone`]).
fn pane_clone(ws: &Workspace, pane: Option<&crate::store::Pane>) -> PaneClone {
    let Some(p) = pane else {
        return PaneClone::Missing;
    };
    ws.with_project(p.id, |project| PaneClone::of(project.map(|p| &p.mount)))
        .unwrap_or(PaneClone::Missing)
}

/// The recorded branch per sub-repo of the multi-repo clone `pane` holds
/// (see [`recorded_repo_branches`]); read before a recreate tears it down.
fn pane_repo_branches(
    ws: &Workspace,
    pane: Option<&crate::store::Pane>,
) -> Option<Vec<(std::path::PathBuf, String)>> {
    let p = pane?;
    ws.with_project(p.id, |project| {
        project.and_then(|p| recorded_repo_branches(&p.mount))
    })
    .ok()
    .flatten()
}

/// The environment to start the stopped `sandbox` with ([`crate::start_env`]). A
/// fork is looked up as the sandbox it was made from. `None`: nobody knows whether it
/// had one.
pub fn start_env(
    app: &AppHandle,
    sandbox: &str,
) -> Result<Option<std::collections::HashMap<String, String>>, ApiError> {
    let dir = nanosb_host::supervisor::sandbox_dir(sandbox);
    if nanosb_host::deploy::save_only_asked(&dir, std::time::SystemTime::now()) {
        return Ok(None);
    }
    let store = app.state::<SandboxEnvStore>();
    let keys = app.state::<Keys>().inner().clone();
    let lookup = keys.lookup();
    let host = |k: &str| lookup.value(k);
    let mut saved = store.load(sandbox)?;
    // Whose file it is: a fork has the variables of its source.
    let mut of = sandbox.to_string();
    if saved.request.is_none() {
        if let Some(source) = nanosb_host::boot_env::origin(&dir).forked_from {
            saved = store.load(&source)?;
            of = source;
        }
    }
    let Some(mut req) = saved.request else {
        let process = |k: &str| std::env::var(k).ok();
        let say = |text| super::app::notify(app, text);
        return crate::start_env::of_records(sandbox, &dir, &say, &process, &host);
    };
    store.refuse_unmoved(sandbox)?;
    req.env_file = saved.env_file;
    let own = env_vars::own_vars(keys.secrets(), &of, &req.own_env)?;
    let layers = env_layers(app, &saved.picks)?.with_own(own);
    crate::start_env::of_request(sandbox, &dir, &req, &host, &keys.custom(), &layers)
}

/// Broadcast `settings.json` after an app-wide change (even a half-done one).
fn settings_changed(app: &AppHandle) {
    super::prefs::emit_settings(app);
}

/// Delete `sandbox`'s saved environment (file and secret-store entries): the
/// sandbox is gone. A failure is logged by name only.
pub fn forget_sandbox_env(app: &AppHandle, sandbox: &str) {
    let keys = app.state::<Keys>();
    if let Err(e) = app
        .state::<SandboxEnvStore>()
        .forget(keys.secrets(), sandbox)
    {
        eprintln!(
            "nanosb-desktop: could not delete the saved environment of {sandbox}: {}",
            e.message
        );
    }
    if let Err(e) = crate::sandbox_skills::forget(&nanosb_host::supervisor::nanosb_home(), sandbox)
    {
        eprintln!(
            "nanosb-desktop: could not delete the saved skills of {sandbox}: {}",
            e.message
        );
    }
    if let Err(e) =
        crate::sandbox_artifacts::forget(&nanosb_host::supervisor::nanosb_home(), sandbox)
    {
        eprintln!(
            "nanosb-desktop: could not delete the list of files given to {sandbox}: {}",
            e.message
        );
    }
    if let Err(e) =
        crate::sandbox_mcp::forget(&nanosb_host::supervisor::nanosb_home(), sandbox, None)
    {
        eprintln!(
            "nanosb-desktop: could not delete the saved MCP servers of {sandbox}: {}",
            e.message
        );
    }
    // Its routes through the MCP sign-in proxy go with it (at launch, while
    // the proxy still starts: once it has).
    if let Err(e) = app
        .state::<super::mcp_auth::McpBroker>()
        .revoke_sandbox(sandbox)
    {
        eprintln!(
            "nanosb-desktop: the MCP routes of {sandbox} were not revoked: {}",
            e.message
        );
    }
    // The record of what its folder held at the start, and what it pushed.
    let desktop = crate::persist::desktop_dir(&nanosb_host::supervisor::nanosb_home());
    crate::folder_changes::forget(&desktop, sandbox);
    crate::folder_git::forget(&desktop, sandbox);
    for n in 0..crate::project_list::MOST {
        let record = crate::sources::record_name(sandbox, n);
        crate::folder_changes::forget(&desktop, &record);
        crate::folder_git::forget(&desktop, &record);
    }
    crate::pushed::forget(&desktop, sandbox);
    // What its files were saved as, and its last listing.
    crate::save_out::forget(&desktop, sandbox);
    crate::guest_files::forget(sandbox);
}

// ── Store pages ───────────────────────────────────────────────────────────

/// A store page: `kind`'s entries (never a secret value) and the sandboxes
/// using each.
#[tauri::command]
pub async fn store_list(app: AppHandle, kind: StoreKind) -> Result<StoreList, ApiError> {
    blocking(move || Ok(list_of(&app, kind))).await
}

/// Add (`input.id == null`) or edit an entry of `kind`
/// ([`SandboxEnvStore::save_entry`]). A secret's value goes into the secret
/// store and is never returned.
#[tauri::command]
pub async fn store_save(
    app: AppHandle,
    kind: StoreKind,
    input: EntryInput,
) -> Result<StoreList, ApiError> {
    blocking(move || {
        let keys = app.state::<Keys>();
        let result = app.state::<SandboxEnvStore>().save_entry(
            &app.state::<SettingsStore>(),
            keys.secrets(),
            kind,
            input,
        );
        settings_changed(&app);
        result?;
        Ok(list_of(&app, kind))
    })
    .await
}

/// Delete `kind`'s entries `ids`; the sandboxes using them are marked
/// pending ([`SandboxEnvStore::delete_entries`]).
#[tauri::command]
pub async fn store_delete(
    app: AppHandle,
    kind: StoreKind,
    ids: Vec<String>,
) -> Result<StoreList, ApiError> {
    blocking(move || {
        let keys = app.state::<Keys>();
        let result = app.state::<SandboxEnvStore>().delete_entries(
            &app.state::<SettingsStore>(),
            keys.secrets(),
            kind,
            &ids,
        );
        settings_changed(&app);
        result?;
        Ok(list_of(&app, kind))
    })
    .await
}

/// What importing the `.env` file at `path` would save: each row offered
/// for Secrets when its name looks secret (its value stays in Rust), else
/// for Environment, and the stores that already have an entry of its name.
#[tauri::command]
pub async fn store_import_preview(
    app: AppHandle,
    path: String,
) -> Result<EnvImportPreview, ApiError> {
    blocking(move || {
        let path = PathBuf::from(path);
        let parsed = env_vars::read_dotenv(&path)?;
        let s = app.state::<SettingsStore>().get();
        Ok(env_vars::preview(
            &path,
            &parsed,
            &s.env.entries,
            &s.secrets.entries,
        ))
    })
    .await
}

/// The variables of the `.env` file that the person chose for a launch form which takes them
/// like typed ones. A line that can't be read is an error, which names no value.
#[tauri::command]
pub async fn env_file_vars(path: String) -> Result<Vec<(String, String)>, ApiError> {
    blocking(move || env_vars::file_vars(&PathBuf::from(path))).await
}

/// Import the chosen rows of the `.env` file at `path`, each into the
/// store it names (the file is read again here, so no value crosses IPC).
#[tauri::command]
pub async fn store_import_apply(
    app: AppHandle,
    path: String,
    picks: Vec<EnvImportPick>,
) -> Result<EnvImportResult, ApiError> {
    blocking(move || {
        let parsed = env_vars::read_dotenv(&PathBuf::from(path))?;
        let keys = app.state::<Keys>();
        let result = app.state::<SandboxEnvStore>().import_entries(
            &app.state::<SettingsStore>(),
            keys.secrets(),
            &parsed,
            &picks,
        );
        settings_changed(&app);
        result?;
        Ok(EnvImportResult {
            env: list_of(&app, StoreKind::Env),
            secrets: list_of(&app, StoreKind::Secret),
        })
    })
    .await
}

// ── Per sandbox ───────────────────────────────────────────────────────────

/// Every store entry and whether the sandbox uses it, its env file and
/// state.
#[tauri::command]
pub async fn sandbox_env_get(app: AppHandle, name: String) -> Result<SandboxEnv, ApiError> {
    blocking(move || sandbox_env(&app, &name)).await
}

/// Set the store entries a sandbox picks and the defaults it excludes. It
/// applies when the sandbox is recreated ([`sandbox_recreate`]).
#[tauri::command]
pub async fn sandbox_picks_set(
    app: AppHandle,
    name: String,
    picks: EntryPicks,
) -> Result<SandboxEnv, ApiError> {
    blocking(move || {
        app.state::<SandboxEnvStore>()
            .set_picks(&name, picks.clone())?;
        super::agents::remember_setup(&app, &name, crate::project_setup::Part::Picks, &picks);
        sandbox_env(&app, &name)
    })
    .await
}

/// Set (or, with `null`, clear) a sandbox's env file.
#[tauri::command]
pub async fn sandbox_env_file_set(
    app: AppHandle,
    name: String,
    path: Option<String>,
) -> Result<SandboxEnv, ApiError> {
    blocking(move || {
        app.state::<SandboxEnvStore>()
            .set_env_file(&name, path.map(PathBuf::from))?;
        sandbox_env(&app, &name)
    })
    .await
}

// ── Recreate ──────────────────────────────────────────────────────────────

/// Sandboxes being recreated (managed state): a second *Apply and
/// recreate* of the same sandbox while one runs is refused.
#[derive(Default)]
pub struct Recreating(Mutex<HashSet<String>>);

impl Recreating {
    fn set(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Mark `name` as being recreated (`Conflict` when it already is).
    pub fn begin(&self, name: &str) -> Result<(), ApiError> {
        if self.set().insert(name.to_string()) {
            Ok(())
        } else {
            Err(ApiError::new(
                ApiErrorCode::Conflict,
                format!("{name} is already being recreated. Wait for it to finish."),
            ))
        }
    }

    pub fn end(&self, name: &str) {
        self.set().remove(name);
    }
}

/// How long a recreate waits for the killed sandbox's supervisor to exit: the
/// longer of a kill (on Windows its save first) and a stop that was already
/// under way, on this OS, and a margin: 30 s on macOS and Linux, 50 s on
/// Windows.
pub const STOP_WAIT: Duration = Duration::from_secs(
    5 + {
        use nanosb_protocol::exec_v2::{kill_budget_secs, stop_budget_secs};
        let (kill, stop) = (
            kill_budget_secs(cfg!(windows)),
            stop_budget_secs(cfg!(windows)),
        );
        if kill > stop {
            kill
        } else {
            stop
        }
    },
);

/// What a recreate says when the old sandbox outlives [`STOP_WAIT`].
pub const STILL_STOPPING: &str =
    "The old sandbox is still stopping. Try Apply and recreate again in a moment.";

/// Poll `running` every `step` until it is false or `timeout` passed;
/// `true` once it stopped.
pub fn wait_until_stopped(running: &dyn Fn() -> bool, timeout: Duration, step: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if !running() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(step);
    }
}

/// Recreate `sandbox` so its saved variables apply: everything is checked
/// first (request, credentials, variables), then the sandbox is killed and
/// its project clone torn down (work committed and fetched back to the
/// source's `refs/nanosb/<branch>`), the old supervisor is waited for (up to
/// [`STOP_WAIT`]), and it is created again with the same name, agent, model,
/// resources, project and branch — resumed from that saved ref, so the new
/// clone has the earlier work — in the same pane (a new pane when none shows
/// it). One recreate per sandbox at a time ([`Recreating`]). Kill, teardown
/// and wait failures are returned (the pane and the saved variables stay);
/// the create's progress and failure show on the pane.
///
/// Refused for a sandbox that works on its own disk (Windows), unless the user
/// gave that up (`discard`: what they were told of it, [`disk_given_up`]).
///
/// It keeps the home it had. When another sandbox writes to that one by now, the pane
/// asks, and the Retry brings the answer (`home`).
pub fn start_recreate(
    app: &AppHandle,
    sandbox: &str,
    discard: Option<String>,
    home: Option<HomeChoice>,
) -> Result<u32, ApiError> {
    let recreating = app.state::<Recreating>();
    recreating.begin(sandbox)?;
    let result = recreate(app, sandbox, discard.as_deref(), home);
    if result.is_err() {
        recreating.end(sandbox);
        // Refused: routes it made for the new set go; the saved set stays.
        super::mcp::prune_to_saved(app, sandbox);
    }
    result
}

/// A recreate ended after the old sandbox was stopped: its pane shows `msg` as
/// a failed create, which offers Retry.
fn recreate_failed(
    app: &AppHandle,
    pane: Option<&crate::store::Pane>,
    prepared: &Prepared,
    msg: &str,
) {
    let Some(p) = pane else { return };
    let ws = app.state::<Workspace>();
    let now = super::agents::now_ms();
    ws.set_startup(p.id, crate::new_agent::first_steps(prepared, now));
    ws.fail_startup(p.id, msg.to_string(), now);
    emit(app);
}

/// What a recreate refused after the old sandbox was stopped adds.
pub const AFTER_STOP_NOTE: &str =
    "The old sandbox was stopped and its work saved; nothing was created.";

/// [`check_resume_branch`] again for a recreate that clones its project,
/// once the old sandbox has stopped (its clone's record was read before).
pub fn recheck_after_stop(req: &NewAgentReq, prepared: &Prepared) -> Result<(), ApiError> {
    if !clones_project(&prepared.config) {
        return Ok(());
    }
    let (Some(project), Some(branch)) = (&req.project, &req.branch) else {
        return Ok(());
    };
    let repos = (!prepared.resume_repo_branches.is_empty())
        .then_some(prepared.resume_repo_branches.as_slice());
    check_resume_branch(project, branch, repos)
}

/// Refused while it runs and works on its own disk (Windows): what its stop saves,
/// or can't, has to be known before the user gives anything up.
fn stopped_first(dir: &std::path::Path) -> Result<(), ApiError> {
    match nanosb_host::deploy::stop_before_giving_up(dir) {
        Some(why) => Err(ApiError::new(ApiErrorCode::Conflict, why)),
        None => Ok(()),
    }
}

/// Said before the user is asked what may become of the disk of the sandbox in `dir`:
/// somebody else is starting it, and nothing of that runs yet.
pub(crate) fn not_being_started(dir: &std::path::Path) -> Result<(), ApiError> {
    if !nanosb_host::starting::preparing(dir) {
        return Ok(());
    }
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let why = match nanosb_host::starting::saving_last_run(dir) {
        true => format!("The last run of {name} is being saved. Try again in a moment."),
        false => {
            format!("{name} is being started. Wait until it runs, or stop it, then try again.")
        }
    };
    Err(ApiError::new(ApiErrorCode::Conflict, why))
}

/// What comes before the question whether to give up the disk of the sandbox in `dir`
/// ([`disk_given_up`]), if there is one. Not once this process has claimed its start.
fn may_ask(dir: &std::path::Path) -> Result<(), ApiError> {
    match nanosb_host::deploy::asked_work(dir) {
        Some(_) => not_being_started(dir).and_then(|()| stopped_first(dir)),
        None => Ok(()),
    }
}

/// Whether a recreate of the sandbox in `dir` may leave what its own disk has of
/// its project (Windows): the new one works in the host's clone, and nothing would
/// ask about the disk any more. `told`: what the user was told of it when they said so
/// (`RecreateKeeps::loses`); what is something else by now is not given up.
fn disk_given_up(dir: &std::path::Path, told: Option<&str>) -> Result<(), ApiError> {
    stopped_first(dir)?;
    let Some(why) = nanosb_host::deploy::asked_work(dir) else {
        return Ok(());
    };
    let why = nanosb_host::deploy::kept_work_sentence(&why);
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let message = match told {
        Some(told) if told == why => return Ok(()),
        Some(_) => format!(
            "{name} was not recreated: its disk is not as it was when you were asked. {why} Recreate asks again."
        ),
        None => format!(
            "{name} was not recreated. {why} Recreate in its ••• menu on the Sandboxes page says what would be lost and goes on if you want."
        ),
    };
    Err(ApiError::new(ApiErrorCode::Conflict, message))
}

/// Ends a sandbox whose own disk the user gives up. `.1` is what they were told of
/// it ([`disk_given_up`]).
struct GivesUpDisk<'a>(&'a dyn SandboxKiller, &'a str);

/// Give up the disk of the sandbox in `dir`, of which nothing runs, if it is still what
/// the user was `told`.
fn give_up_told(dir: &std::path::Path, told: &str) -> Result<(), String> {
    disk_given_up(dir, Some(told)).map_err(|e| e.message)?;
    nanosb_host::deploy::give_up_disk_work(dir)
        .map_err(|e| format!("Its records could not be changed: {e}"))
}

impl SandboxKiller for GivesUpDisk<'_> {
    fn kill(&self, sandbox: &str) -> Result<(), ApiError> {
        self.0.kill(sandbox)
    }

    fn wait_down(&self, sandbox: &str, within: Duration) -> bool {
        let down = self.0.wait_down(sandbox, within);
        if down {
            if let Err(e) = give_up_told(&self.sandbox_dir(sandbox), self.1) {
                // The clone's teardown refuses then, and says why.
                eprintln!("nanosb-desktop: {sandbox}: {e}");
            }
        }
        down
    }

    fn sandbox_dir(&self, sandbox: &str) -> std::path::PathBuf {
        self.0.sandbox_dir(sandbox)
    }
}

fn recreate(
    app: &AppHandle,
    sandbox: &str,
    discard: Option<&str>,
    home_choice: Option<HomeChoice>,
) -> Result<u32, ApiError> {
    // The saved picks are read now; a change saved after this stays pending.
    let started_ms = super::agents::now_ms();
    let ws = app.state::<Workspace>();
    let store = app.state::<SandboxEnvStore>();
    let keys = app.state::<Keys>().inner().clone();
    let saved = store.load(sandbox)?;
    // Its own variables (a version 1 file) are not moved yet: the recreate
    // would start it without them.
    store.refuse_unmoved(sandbox)?;
    let pane = ws.pane_of(sandbox);
    // Refused before anything is stopped: no saved request, a project
    // whose clone no pane holds (it could not be torn down), a project that is
    // not a git repository (its clone is the only copy of the work), or a
    // branch that can't be resumed.
    // A multi-repo clone's branch per sub-repo, read now: the teardown
    // below clears them.
    // A Retry of a recreate that failed once its clone was saved and removed
    // goes on with what that one read.
    let before = pane.as_ref().and_then(|p| ws.failed_recreate(p.id));
    let RecreateRetry { clone, repos } = before.unwrap_or_else(|| RecreateRetry {
        clone: pane_clone(&ws, pane.as_ref()),
        repos: pane_repo_branches(&ws, pane.as_ref()),
    });
    let req = check_recreate(
        sandbox,
        saved.request.clone(),
        pane.as_ref(),
        saved.env_file.clone(),
        clone,
        repos.as_deref(),
    )?;
    // (Its request holds the choice for the home it was made with.) One without a
    // project has a home that ends with it.
    let nanosb_home = nanosb_host::supervisor::nanosb_home();
    let alone = match &req.sources {
        Some(sources) => sources.project.is_none(),
        None => {
            let project = req.project.as_deref();
            project.is_some_and(|p| crate::uncategorized::is_in(&nanosb_home, p))
        }
    };
    let own = if alone {
        HomeChoice::Off
    } else {
        HomeChoice::Auto
    };
    let req = NewAgentReq {
        home_volume: home_choice.unwrap_or(own),
        ..req
    };
    let retry = RecreateRetry {
        clone,
        repos: repos.clone(),
    };
    // Before anything is stopped.
    let its_dir = nanosb_host::supervisor::sandbox_dir(sandbox);
    may_ask(&its_dir)?;
    disk_given_up(&its_dir, discard)?;
    let its_own = env_vars::own_vars(keys.secrets(), sandbox, &req.own_env)?;
    let layers = env_layers(app, &saved.picks)?.with_own(its_own);
    let home = nanosb_host::supervisor::nanosb_home();
    // Its skills (a sandbox created in the app has a file) come back with
    // their current store content.
    let saved_skills = crate::sandbox_skills::load_for_recreate(&home, sandbox)?;
    // The files the previous record lists: the ones the new one no longer
    // has are removed from the kept state/ folder once it is created.
    let previous_written = saved_skills
        .as_ref()
        .map(|s| s.written.clone())
        .unwrap_or_default();
    let auto_sync = match &pane {
        Some(p) => ws.auto_sync(p.id),
        None => sandbox::UserSettings::load().gitsync.auto_sync,
    };
    let mut prepared = {
        let lookup = keys.lookup();
        prepare(
            &req,
            &|k: &str| lookup.value(k),
            &keys.custom(),
            auto_sync,
            &layers,
        )?
    };
    let skills = match &saved_skills {
        Some(saved) => Some(crate::sandbox_skills::prepare_recreate(
            &home,
            &app.state::<SettingsStore>().get().skills.entries,
            saved,
            &mut prepared.config,
        )?),
        None => None,
    };
    // Its MCP servers (a sandbox created in the app has a file) come back
    // with the store's current settings and secret values.
    let mcp = match crate::sandbox_mcp::load(&home, sandbox)? {
        Some(saved) => Some(crate::sandbox_mcp::prepare_recreate(
            &app.state::<SettingsStore>().get().mcp.entries,
            &saved,
            keys.secrets(),
            sandbox,
            app.state::<super::mcp_auth::McpBroker>().get(),
            &mut prepared.config,
        )?),
        None => None,
    };
    // The create writes the skill files into the kept state/ following
    // links: refused up front when one would land on a link or on a skill
    // the sandbox has of its own.
    let sandbox_dir = nanosb_host::supervisor::sandbox_dir(sandbox);
    let check_skills = |prepared: &Prepared| match &saved_skills {
        Some(_) => {
            crate::sandbox_skills::check_recreate(&sandbox_dir, &previous_written, &prepared.config)
        }
        None => Ok(()),
    };
    check_skills(&prepared)?;
    // The new clone starts where the old one's work was saved: each
    // sub-repo of a multi-repo project on its own recorded branch.
    prepared.resume_branch = true;
    if let Some(repos) = repos {
        prepared.resume_repo_branches = repos;
    }
    let status = super::sandboxes::current_status(app)?;
    if !status.compatible {
        return Err(ApiError::new(
            ApiErrorCode::RuntimeIncompatible,
            "the runtime is incompatible with this app",
        ));
    }
    // Before anything is stopped: the new sandbox could not start.
    super::agents::refuse_missing_files(app, &prepared)?;
    let killer = ProtocolKiller::new(status.helper_socket.clone());
    let stop = crate::activity::Activity::Stop;
    match &pane {
        Some(p) => {
            // The pane shows Stopping until it is created again.
            let ((_, notes), _) = super::sandboxes::requested_stop(
                app,
                sandbox,
                ws.has_clone(p.id),
                stop,
                |taken| {
                    let taken = taken.killer(&killer);
                    let gives_up = GivesUpDisk(&taken, discard.unwrap_or_default());
                    let killer: &dyn SandboxKiller = match discard {
                        Some(_) => &gives_up,
                        None => &taken,
                    };
                    ws.stop_for_recreate(&app.state::<super::workflow::Discards>(), p.id, killer)
                },
            )?;
            if let Some(notice) = recreate_saved_notice(sandbox, &notes) {
                super::app::notify(app, notice);
            }
            app.state::<super::pty::PtyPanes>().close(p.id);
            // From here on a failure can be retried: the old sandbox is gone.
            ws.keep_recreate(p.id, req.clone(), retry.clone());
        }
        // No project (`check_recreate`): there is no clone to tear down.
        None => {
            super::sandboxes::requested_stop(app, sandbox, false, stop, |taken| {
                match taken.killer(&killer).kill(sandbox) {
                    Err(e) if e.code != ApiErrorCode::NotFound => Err(e),
                    _ => Ok(()),
                }
            })?;
        }
    }
    // Its row says Restarting from its end to the new sandbox's start; an
    // early return below forgets it.
    let acting = crate::acting::Acting::recreating(app, sandbox);
    if killer.forced() {
        super::app::notify(app, crate::force_stop::forced_notice(sandbox));
    }
    let client = nanosb_host::supervisor::client::SupervisorClient::new(sandbox);
    if !wait_until_stopped(
        &|| client.is_running(),
        STOP_WAIT,
        Duration::from_millis(100),
    ) {
        recreate_failed(app, pane.as_ref(), &prepared, STILL_STOPPING);
        return Err(ApiError::new(ApiErrorCode::Conflict, STILL_STOPPING));
    }
    // The project's repositories may have changed while the old sandbox
    // stopped: check again before anything is created (the old work is
    // already saved). The host setup refuses too, so in the short window
    // left after this check a change only fails the create, never resumes
    // a guessed branch.
    // Checked again now its guest can't change state/ any more.
    if let Err(e) = recheck_after_stop(&req, &prepared).and_then(|()| check_skills(&prepared)) {
        let msg = format!("{} {AFTER_STOP_NOTE}", e.message);
        recreate_failed(app, pane.as_ref(), &prepared, &msg);
        return Err(ApiError::new(e.code, msg));
    }
    // Claimed before the disk is touched, and until the swap is over.
    let starting = match nanosb_host::starting::claim_within(
        &sandbox_dir,
        nanosb_host::starting::STOPPED_WAIT,
    ) {
        Ok(claim) => std::sync::Arc::new(claim),
        Err(e) => {
            let msg = format!("{e}. {AFTER_STOP_NOTE}");
            recreate_failed(app, pane.as_ref(), &prepared, &msg);
            return Err(ApiError::new(ApiErrorCode::Conflict, msg));
        }
    };
    if let Some(told) = discard {
        // (A pane without a clone waited for nothing above.)
        if let Err(msg) = give_up_told(&sandbox_dir, told) {
            recreate_failed(app, pane.as_ref(), &prepared, &msg);
            return Err(ApiError::new(ApiErrorCode::Conflict, msg));
        }
    }
    prepared.starting = Some(starting.clone());
    // Only a damaged disk is replaced, and it is kept until the sandbox runs
    // on the new one; `state/` stays in any case.
    let swap = match nanosb_host::supervisor::disk_swap::set_aside(&starting) {
        Ok(swap) => swap,
        Err(e) => {
            let msg = format!("The disk of {sandbox} could not be replaced: {e}");
            recreate_failed(app, pane.as_ref(), &prepared, &msg);
            return Err(ApiError::new(ApiErrorCode::Conflict, msg));
        }
    };
    let id = match pane {
        Some(p) => {
            ws.set_status(
                p.id,
                crate::store::PaneStatus::Loading {
                    step: first_step(&prepared).to_string(),
                },
            );
            p.id
        }
        None => ws.add_creating(prepared.pane.clone(), first_step(&prepared)),
    };
    ws.keep_recreate(id, req.clone(), retry);
    emit(app);
    spawn_create(app, id, prepared, status, move |app, name, ok| {
        // Before anything else may start it.
        let disk = match (swap, ok) {
            (Some(swap), true) => {
                let why = swap.why();
                if let Some(kept) = swap.done() {
                    let kept = kept.display();
                    super::app::notify(
                        app,
                        format!("The old disk of {name} {why}. It is kept at {kept}, with the installed packages and other files that are only there."),
                    );
                }
                String::new()
            }
            (Some(swap), false) if swap.kept_at().is_none() => String::new(),
            (Some(swap), false) => match swap.undo() {
                Ok(()) => " Its old disk was put back.".to_string(),
                Err(kept) => format!(" Careful: {kept}."),
            },
            (None, _) => String::new(),
        };
        drop(starting);
        acting.end(ok);
        app.state::<Recreating>().end(name);
        if ok {
            app.state::<Workspace>().forget_request(id);
        } else {
            super::app::notify(
                app,
                format!(
                    "Could not recreate {name}. The pane shows why; its saved variables are kept.{disk}"
                ),
            );
            super::mcp::prune_to_saved(app, name);
            return;
        }
        // Its routes through the MCP sign-in proxy follow the new set (a
        // server it no longer gets loses its route).
        match mcp {
            Some(mcp) => super::agents::record_mcp(app, name, mcp, started_ms),
            None => super::mcp::prune_to(app, name, &Default::default()),
        }
        if let Some(skills) = skills {
            let dir = nanosb_host::supervisor::sandbox_dir(name);
            if let Err(e) = crate::sandbox_skills::finish_recreate(
                &nanosb_host::supervisor::nanosb_home(),
                &dir,
                name,
                &previous_written,
                skills,
                started_ms,
            ) {
                super::app::notify(
                    app,
                    format!(
                        "Sandbox {name} was recreated with its skills, but its old skill files were not all removed: {}",
                        e.message
                    ),
                );
            }
        }
        if let Err(e) = app
            .state::<SandboxEnvStore>()
            .mark_applied(name, started_ms)
        {
            eprintln!(
                "nanosb-desktop: could not update the saved environment of {name}: {}",
                e.message
            );
        }
    })?;
    Ok(id)
}

/// The notice for a recreate whose teardown saved work the agent had left
/// on another branch or a detached HEAD (`None` when there was none).
pub(crate) fn recreate_saved_notice(sandbox: &str, notes: &[String]) -> Option<String> {
    // The agent worked on another branch: the newest work is there.
    let elsewhere = notes.iter().find_map(|n| {
        let (before, saved_as) = n.split_once("; its work")?;
        (before.contains("the clone was on") || before.contains("was renamed or deleted"))
            .then(|| saved_as.rsplit(" was saved as ").next())
            .flatten()
    });
    let then = match elsewhere {
        Some(r) if !nanosb_platform::shell::is_plain(r) => format!(
            " The newest work is in {}: the new sandbox opens without it, from its own branch.",
            nanosb_platform::shell::cleaned(r)
        ),
        Some(r) => format!(
            " The newest work is in {r}: the new sandbox opens without it, from its own branch (`git merge {r}` there brings it in)."
        ),
        None => " The new sandbox resumes from its own branch.".to_string(),
    };
    (!notes.is_empty()).then(|| format!("Recreating {sandbox}: {}.{then}", notes.join("; ")))
}

/// Recreate a sandbox so its saved variables apply (see [`start_recreate`]).
/// Returns the pane it is created in. `discard`: `RecreateKeeps::loses` as the user
/// was shown it, which they give up.
#[tauri::command]
pub async fn sandbox_recreate(
    app: AppHandle,
    name: String,
    discard: Option<String>,
) -> Result<u32, ApiError> {
    blocking(move || start_recreate(&app, &name, discard, None)).await
}

#[cfg(test)]
mod tests {

    /// A sandbox that works on its own disk (Windows; here its record says so) is
    /// not recreated without the user's word. With it the old one's clone goes and
    /// nothing is left that asks about the disk, which stays, as `state/` does.
    #[test]
    fn a_recreate_leaves_work_on_a_disk_only_on_the_users_word() {
        struct Gone(std::path::PathBuf);
        impl crate::agents::SandboxKiller for Gone {
            fn kill(&self, _: &str) -> Result<(), crate::error::ApiError> {
                Ok(())
            }
            fn wait_down(&self, _: &str, _: std::time::Duration) -> bool {
                true
            }
            fn sandbox_dir(&self, _: &str) -> std::path::PathBuf {
                self.0.clone()
            }
        }
        // As the dialog shows it.
        let told = |dir: &std::path::Path| {
            nanosb_host::deploy::kept_work_sentence(&nanosb_host::deploy::asked_work(dir).unwrap())
        };
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("web");
        std::fs::create_dir_all(dir.join("state")).unwrap();
        for file in ["state/talk", "rw.ext4"] {
            std::fs::write(dir.join(file), "kept").unwrap();
        }
        super::disk_given_up(&dir, None).unwrap();
        let record = Err(("the disk was full".to_string(), false));
        nanosb_host::deploy::record_work(&dir, "t", record).unwrap();
        let why = super::disk_given_up(&dir, None).unwrap_err().message;
        assert!(
            why.contains("the disk was full") && why.contains("Recreate"),
            "{why}"
        );
        super::disk_given_up(&dir, Some(&told(&dir))).unwrap();
        // Somebody else starts it: that is said, and nothing asked.
        super::may_ask(&dir).unwrap();
        let start = nanosb_host::starting::claim(&dir).unwrap();
        let why = super::may_ask(&dir).unwrap_err().message;
        assert!(why.contains("web is being started"), "{why}");
        drop(start);
        super::may_ask(&dir).unwrap();

        // The app's own clone of it, unused.
        let project = tmp.path().join("app");
        std::fs::create_dir(&project).unwrap();
        for args in [
            &["init", "-q"][..],
            &["commit", "-q", "--allow-empty", "-m", "i"],
        ] {
            let git = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(&project)
                .status();
            assert!(git.unwrap().success());
        }
        let mut mount = sandbox::ProjectMount::detect(&project).unwrap();
        let clone = mount
            .setup_in(
                &tmp.path().join("clones"),
                "one",
                &sandbox::BranchStrategy::Auto,
            )
            .unwrap();
        let gone = Gone(dir.clone());
        let end = crate::agents::kill_and_teardown(&gone, "web", Some(&mut mount)).unwrap();
        assert!(
            matches!(end, crate::agents::Teardown::Failed { .. }),
            "{end:?}"
        );
        assert!(clone.exists());
        // It ran meanwhile and its save failed in another way: nobody gave that up.
        let shown = told(&dir);
        let record = Err(("a commit failed".to_string(), true));
        nanosb_host::deploy::record_work(&dir, "t2", record).unwrap();
        let gives_up = super::GivesUpDisk(&gone, &shown);
        let end = crate::agents::kill_and_teardown(&gives_up, "web", Some(&mut mount)).unwrap();
        assert!(
            matches!(end, crate::agents::Teardown::Failed { .. }),
            "{end:?}"
        );
        assert!(clone.exists() && dir.join("work.json").exists());

        let shown = told(&dir);
        let gives_up = super::GivesUpDisk(&gone, &shown);
        let end = crate::agents::kill_and_teardown(&gives_up, "web", Some(&mut mount)).unwrap();
        assert!(
            matches!(end, crate::agents::Teardown::Done { .. }),
            "{end:?}"
        );
        assert!(!clone.exists());
        // A Retry goes on without asking; until the new one runs, a remove asks.
        super::disk_given_up(&dir, None).unwrap();
        assert!(nanosb_host::deploy::kept_work(&dir).is_some());
        nanosb_host::deploy::forget_given_up(&dir);
        assert!(nanosb_host::deploy::kept_work(&dir).is_none());
        for file in ["state/talk", "rw.ext4"] {
            assert_eq!(std::fs::read(dir.join(file)).unwrap(), b"kept", "{file}");
        }
    }

    /// A recreate waits out a kill, or a stop already under way, on this OS.
    #[test]
    fn a_recreate_waits_out_a_kill_and_a_stop() {
        use nanosb_protocol::exec_v2::{kill_budget_secs, stop_budget_secs};
        let wait = super::STOP_WAIT.as_secs();
        assert!(wait > kill_budget_secs(cfg!(windows)) && wait > stop_budget_secs(cfg!(windows)));
        assert_eq!(wait, if cfg!(windows) { 50 } else { 30 });
    }
    use super::*;
    use std::cell::Cell;

    #[test]
    fn a_second_recreate_of_the_same_sandbox_is_refused_until_the_first_ends() {
        let r = Recreating::default();
        r.begin("box").unwrap();
        let err = r.begin("box").unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert!(err.message.contains("already being recreated"));
        r.begin("other").unwrap();
        r.end("box");
        r.begin("box").unwrap();
    }

    #[test]
    fn the_wait_reports_a_supervisor_that_outlives_it() {
        let polls = Cell::new(0);
        let stops = || {
            polls.set(polls.get() + 1);
            polls.get() < 3
        };
        assert!(wait_until_stopped(
            &stops,
            Duration::from_secs(5),
            Duration::from_millis(1)
        ));
        assert_eq!(polls.get(), 3);
        assert!(!wait_until_stopped(
            &|| true,
            Duration::from_millis(20),
            Duration::from_millis(5)
        ));
        assert!(STILL_STOPPING.contains("Try Apply and recreate again"));
    }
}
