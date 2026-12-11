//! Environment variables over IPC: the Environment page (app-wide), a
//! sandbox's own variables, `.env` import, and recreating a sandbox so its
//! changed variables apply. Names, non-secret values and the `secret` flag
//! travel to the WebView; a secret's value only ever travels the other way
//! and goes straight into the encrypted secret store. See [`crate::env_vars`].

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};

use super::agents::{env_layers, spawn_create};
use super::keys::Keys;
use super::sandboxes::blocking;
use super::workspace::{emit, Workspace};
use crate::agents::{ProtocolKiller, SandboxKiller};
use crate::env_vars::{
    self, AppEnv, EnvImportPick, EnvImportPreview, EnvInput, SandboxEnv, SandboxEnvStore,
};
use crate::error::{ApiError, ApiErrorCode};
use crate::new_agent::{
    check_recreate, check_resume_branch, clones_project, first_step, prepare,
    recorded_repo_branches, NewAgentReq, PaneClone, Prepared,
};
use crate::settings_store::SettingsStore;

fn app_env(app: &AppHandle) -> AppEnv {
    let keys = app.state::<Keys>();
    let settings = app.state::<SettingsStore>();
    AppEnv {
        vars: env_vars::app_rows(&settings, keys.secrets()),
        store: keys.store_label().to_string(),
        import_login_shell: settings.get().keys.import_login_shell,
        login_shell: keys.login_status(),
    }
}

fn sandbox_env(app: &AppHandle, name: &str) -> Result<SandboxEnv, ApiError> {
    let store = app.state::<SandboxEnvStore>();
    let mut env = store.view(
        &app.state::<SettingsStore>(),
        app.state::<Keys>().secrets(),
        name,
    )?;
    // Why Apply and recreate would be refused up front (the panel
    // disables it with this as the reason).
    let saved = store.load(name)?;
    let ws = app.state::<Workspace>();
    let pane = ws.pane_of(name);
    let clone = pane_clone(&ws, pane.as_ref());
    let repos = pane_repo_branches(&ws, pane.as_ref());
    env.recreate_blocked = check_recreate(
        name,
        saved.request,
        pane.as_ref(),
        saved.env_file,
        clone,
        repos.as_deref(),
    )
    .err()
    .map(|e| e.message);
    Ok(env)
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
}

// ── App-wide ──────────────────────────────────────────────────────────────

/// the Environment page: the app-wide variables (names, non-secret values,
/// `secret`), the secret store's name and the login-shell import.
#[tauri::command]
pub async fn env_vars_get(app: AppHandle) -> Result<AppEnv, ApiError> {
    blocking(move || Ok(app_env(&app))).await
}

/// Add or replace an app-wide variable. `value: null` keeps the stored
/// value (an edit that only changes Secret). A secret's value goes into the
/// secret store and is never returned.
#[tauri::command]
pub async fn env_var_set(
    app: AppHandle,
    name: String,
    value: Option<String>,
    secret: bool,
) -> Result<AppEnv, ApiError> {
    blocking(move || {
        let keys = app.state::<Keys>();
        let input = EnvInput {
            name,
            value,
            secret,
        };
        let result = env_vars::app_set(&app.state::<SettingsStore>(), keys.secrets(), &input);
        settings_changed(&app);
        result?;
        Ok(app_env(&app))
    })
    .await
}

/// Delete an app-wide variable (and its stored value).
#[tauri::command]
pub async fn env_var_delete(app: AppHandle, name: String) -> Result<AppEnv, ApiError> {
    blocking(move || {
        let keys = app.state::<Keys>();
        let result = env_vars::app_delete(&app.state::<SettingsStore>(), keys.secrets(), &name);
        settings_changed(&app);
        result?;
        Ok(app_env(&app))
    })
    .await
}

/// What importing the `.env` file at `path` would save, and the lines it
/// skips. `sandbox`: compare with that sandbox's own variables instead of
/// the app-wide ones. Values of rows that look secret stay in Rust.
#[tauri::command]
pub async fn env_import_preview(
    app: AppHandle,
    path: String,
    sandbox: Option<String>,
) -> Result<EnvImportPreview, ApiError> {
    blocking(move || {
        let path = PathBuf::from(path);
        let parsed = env_vars::read_dotenv(&path)?;
        let existing = match &sandbox {
            Some(name) => app
                .state::<SandboxEnvStore>()
                .load(name)?
                .vars
                .into_iter()
                .map(|v| v.name)
                .collect(),
            None => app
                .state::<SettingsStore>()
                .get()
                .env
                .vars
                .into_iter()
                .map(|v| v.name)
                .collect(),
        };
        Ok(env_vars::preview(&path, &parsed, &existing))
    })
    .await
}

/// Save the chosen rows of the `.env` file at `path` as app-wide variables
/// (the file is read again here, so no value crosses IPC).
#[tauri::command]
pub async fn env_import_apply(
    app: AppHandle,
    path: String,
    picks: Vec<EnvImportPick>,
) -> Result<AppEnv, ApiError> {
    blocking(move || {
        let parsed = env_vars::read_dotenv(&PathBuf::from(path))?;
        let keys = app.state::<Keys>();
        let result = env_vars::app_import(
            &app.state::<SettingsStore>(),
            keys.secrets(),
            &parsed,
            &picks,
        );
        settings_changed(&app);
        result?;
        Ok(app_env(&app))
    })
    .await
}

// ── Per sandbox ───────────────────────────────────────────────────────────

/// A sandbox's own variables and what it inherits, each with its source.
#[tauri::command]
pub async fn sandbox_env_get(app: AppHandle, name: String) -> Result<SandboxEnv, ApiError> {
    blocking(move || sandbox_env(&app, &name)).await
}

/// Add or replace one of a sandbox's own variables. It applies when the
/// sandbox is recreated ([`sandbox_recreate`]).
#[tauri::command]
pub async fn sandbox_env_set(
    app: AppHandle,
    name: String,
    var: EnvInput,
) -> Result<SandboxEnv, ApiError> {
    blocking(move || {
        app.state::<SandboxEnvStore>()
            .set_var(app.state::<Keys>().secrets(), &name, &var)?;
        sandbox_env(&app, &name)
    })
    .await
}

/// Delete one of a sandbox's own variables.
#[tauri::command]
pub async fn sandbox_env_delete(
    app: AppHandle,
    name: String,
    key: String,
) -> Result<SandboxEnv, ApiError> {
    blocking(move || {
        app.state::<SandboxEnvStore>()
            .delete_var(app.state::<Keys>().secrets(), &name, &key)?;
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

/// Save the chosen rows of the `.env` file at `path` as a sandbox's own
/// variables (read again here; no value crosses IPC).
#[tauri::command]
pub async fn sandbox_env_import_apply(
    app: AppHandle,
    name: String,
    path: String,
    picks: Vec<EnvImportPick>,
) -> Result<SandboxEnv, ApiError> {
    blocking(move || {
        let parsed = env_vars::read_dotenv(&PathBuf::from(path))?;
        app.state::<SandboxEnvStore>().import(
            app.state::<Keys>().secrets(),
            &name,
            &parsed,
            &picks,
        )?;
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

/// How long a recreate waits for the killed sandbox's supervisor to exit.
pub const STOP_WAIT: Duration = Duration::from_secs(15);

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
pub fn start_recreate(app: &AppHandle, sandbox: &str) -> Result<u32, ApiError> {
    let recreating = app.state::<Recreating>();
    recreating.begin(sandbox)?;
    let result = recreate(app, sandbox);
    if result.is_err() {
        recreating.end(sandbox);
    }
    result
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

fn recreate(app: &AppHandle, sandbox: &str) -> Result<u32, ApiError> {
    // The saved variables are read now; one saved after this stays pending.
    let started_ms = super::agents::now_ms();
    let ws = app.state::<Workspace>();
    let store = app.state::<SandboxEnvStore>();
    let keys = app.state::<Keys>().inner().clone();
    let saved = store.load(sandbox)?;
    let pane = ws.pane_of(sandbox);
    // Refused before anything is stopped: no saved request, a project
    // whose clone no pane holds (it could not be torn down), a project that is
    // not a git repository (its clone is the only copy of the work), or a
    // branch that can't be resumed.
    // A multi-repo clone's branch per sub-repo, read now: the teardown
    // below clears them.
    let repos = pane_repo_branches(&ws, pane.as_ref());
    let req = check_recreate(
        sandbox,
        saved.request.clone(),
        pane.as_ref(),
        saved.env_file.clone(),
        pane_clone(&ws, pane.as_ref()),
        repos.as_deref(),
    )?;
    let layers = env_layers(app, store.layer(keys.secrets(), sandbox)?)?;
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
    match &pane {
        Some(p) => {
            let (_, notes) = ws.stop_for_recreate(p.id, &killer)?;
            if let Some(notice) = recreate_saved_notice(sandbox, &notes) {
                super::app::notify(app, notice);
            }
            app.state::<super::pty::PtyPanes>().close(p.id);
        }
        // No project (`check_recreate`): there is no clone to tear down.
        None => match killer.kill(sandbox) {
            Ok(()) => {}
            Err(e) if e.code == ApiErrorCode::NotFound => {}
            Err(e) => return Err(e),
        },
    }
    if killer.forced() {
        super::app::notify(app, crate::force_stop::forced_notice(sandbox));
    }
    let client = nanosb_host::supervisor::client::SupervisorClient::new(sandbox);
    if !wait_until_stopped(
        &|| client.is_running(),
        STOP_WAIT,
        Duration::from_millis(100),
    ) {
        if let Some(p) = &pane {
            ws.set_status(
                p.id,
                crate::store::PaneStatus::Error {
                    msg: STILL_STOPPING.to_string(),
                },
            );
            emit(app);
        }
        return Err(ApiError::new(ApiErrorCode::Conflict, STILL_STOPPING));
    }
    // The project's repositories may have changed while the old sandbox
    // stopped: check again before anything is created (the old work is
    // already saved). The host setup refuses too, so in the short window
    // left after this check a change only fails the create, never resumes
    // a guessed branch.
    if let Err(e) = recheck_after_stop(&req, &prepared) {
        let msg = format!("{} {AFTER_STOP_NOTE}", e.message);
        if let Some(p) = &pane {
            ws.set_status(p.id, crate::store::PaneStatus::Error { msg: msg.clone() });
            emit(app);
        }
        return Err(ApiError::new(e.code, msg));
    }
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
    emit(app);
    spawn_create(app, id, prepared, status, move |app, name, ok| {
        app.state::<Recreating>().end(name);
        if !ok {
            super::app::notify(
                app,
                format!(
                    "Could not recreate {name}. The pane shows why; its saved variables are kept."
                ),
            );
            return;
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
    (!notes.is_empty()).then(|| {
        format!(
            "Recreating {sandbox}: {}. The new sandbox resumes from its own branch.",
            notes.join("; ")
        )
    })
}

/// Recreate a sandbox so its saved variables apply (see [`start_recreate`]).
/// Returns the pane it is created in.
#[tauri::command]
pub async fn sandbox_recreate(app: AppHandle, name: String) -> Result<u32, ApiError> {
    blocking(move || start_recreate(&app, &name)).await
}

#[cfg(test)]
mod tests {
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
