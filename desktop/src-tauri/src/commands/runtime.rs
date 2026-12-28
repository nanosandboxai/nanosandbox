//! The runtime's lifecycle commands and the supervisor thread's hooks.
//!
//! * `runtime_state` — the current [`RuntimeState`] (also pushed as
//!   `app://runtime-state`).
//! * `runtime_restart` — stop the helper on this app's socket and start it
//!   again; sandboxes keep running (their supervisors are separate
//!   processes, see `helper_stop`). Resolves with the new status.
//! * `runtime_repair` — copy the bundled runtime into the app's version
//!   folder (`$NANOSB_HOME/desktop/runtime/<version>`) again, then restart.
//!   Fails in a build without a bundle.
//! * `runtime_info { fresh? }` — Settings → Runtime & storage's lifecycle
//!   facts ([`RuntimeInfo`]: state, started by the app, last restart, helper
//!   log, the app's runtime folder and version, sandboxes, other clients). The other-clients count (`lsof`) is
//!   reused for a few seconds unless `fresh` (the restart confirm).
//! * `runtime_files` — the runtime files sandboxes need (exec agent,
//!   `libkrunfw`, `gvproxy`) that are missing or unusable, with the fix
//!   ([`crate::preflight::RuntimeFiles`]); the shell's banner and New sandbox
//!   use it, and `agent_create` refuses while one is missing.
//! * `runtime_log_open` — open `$NANOSB_HOME/logs/helper.log` in the
//!   system's viewer.
//! * `startup_get` — the startup screen's steps now ([`LaunchChecks`], also
//!   pushed as `app://startup`).
//! * `startup_retry` — Check again: re-run the startup steps in the open
//!   (after a failed one).
//!
//! [`on_exit`] applies the quit policy (decision R1) when the app exits.

use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;

use crate::dto::RuntimeUpdate;
use crate::error::{ApiError, ApiErrorCode};
use crate::helper_stop::{QuitStopper, SignalStopper};
use crate::launch::{LaunchChecks, STARTUP_EVENT};
use crate::runtime_mgr::{DetachedSpawner, RuntimeStatus};
use crate::runtime_sup::{
    Deps, Hooks, QuitOutcome, RuntimeInfo, RuntimeMonitor, RuntimeState, RUNTIME_STATE_EVENT,
};
use crate::watchers::Watchers;

/// The real hooks: events to the WebView, notices, watcher nudges.
pub struct AppHooks(pub AppHandle);

impl Hooks for AppHooks {
    fn update(&self, update: &RuntimeUpdate) {
        crate::emit_runtime(&self.0, update);
    }

    fn state(&self, state: &RuntimeState) {
        if let Err(e) = self.0.emit(RUNTIME_STATE_EVENT, state) {
            eprintln!("nanosb-desktop: failed to emit {RUNTIME_STATE_EVENT}: {e}");
        }
    }

    fn restarted(&self) {
        eprintln!("nanosb-desktop: the runtime answers again");
        self.0.state::<Watchers>().nudge();
    }

    fn notice(&self, text: String) {
        super::app::notify(&self.0, text);
    }

    fn startup(&self, checks: &LaunchChecks) {
        if let Err(e) = self.0.emit(STARTUP_EVENT, checks) {
            eprintln!("nanosb-desktop: failed to emit {STARTUP_EVENT}: {e}");
        }
    }
}

/// Run `f` with the real [`Deps`].
pub fn with_deps<T>(app: &AppHandle, f: impl FnOnce(&RuntimeMonitor, &Deps<'_>) -> T) -> T {
    let hooks = AppHooks(app.clone());
    let deps = Deps {
        spawner: &DetachedSpawner,
        stopper: &SignalStopper,
        hooks: &hooks,
    };
    f(&app.state::<RuntimeMonitor>(), &deps)
}

/// Start the supervisor thread (checks at once, then every few seconds).
pub fn spawn_supervisor(app: &AppHandle) -> std::io::Result<()> {
    let app = app.clone();
    std::thread::Builder::new()
        .name("runtime-supervisor".into())
        .spawn(move || {
            let stop = std::sync::atomic::AtomicBool::new(false);
            with_deps(&app, |mon, deps| mon.run(deps, &stop));
        })
        .map(|_| ())
}

#[tauri::command]
pub fn runtime_state(monitor: State<'_, RuntimeMonitor>) -> RuntimeState {
    monitor.state()
}

/// The startup screen's steps now.
#[tauri::command]
pub fn startup_get(monitor: State<'_, RuntimeMonitor>) -> LaunchChecks {
    monitor.startup()
}

/// Check again: re-run the startup steps (the supervisor thread runs them;
/// the result arrives as `app://startup`).
#[tauri::command]
pub fn startup_retry(monitor: State<'_, RuntimeMonitor>) {
    monitor.retry_startup();
}

#[tauri::command]
pub async fn runtime_restart(app: AppHandle) -> Result<RuntimeStatus, ApiError> {
    super::sandboxes::blocking(move || with_deps(&app, |mon, deps| mon.restart(deps))).await
}

#[tauri::command]
pub async fn runtime_repair(app: AppHandle) -> Result<RuntimeStatus, ApiError> {
    super::sandboxes::blocking(move || with_deps(&app, |mon, deps| mon.repair(deps))).await
}

/// `fresh`: count the other clients now (a confirm is about to ask);
/// otherwise a count up to `CLIENTS_CACHE` old is reused.
#[tauri::command]
pub async fn runtime_info(app: AppHandle, fresh: Option<bool>) -> Result<RuntimeInfo, ApiError> {
    let fresh = fresh.unwrap_or(false);
    super::sandboxes::blocking(move || {
        Ok(app.state::<RuntimeMonitor>().info(&SignalStopper, fresh))
    })
    .await
}

/// The runtime files sandboxes need that are missing or unusable (none
/// when everything is in place).
#[tauri::command]
pub async fn runtime_files(app: AppHandle) -> Result<crate::preflight::RuntimeFiles, ApiError> {
    super::sandboxes::blocking(move || Ok(app.state::<RuntimeMonitor>().files())).await
}

/// Open the helper's log (`$NANOSB_HOME/logs/helper.log`).
#[tauri::command]
pub async fn runtime_log_open(app: AppHandle) -> Result<(), ApiError> {
    super::sandboxes::blocking(move || {
        let monitor = app.state::<RuntimeMonitor>();
        let log = crate::helper_diag::helper_log_path(&monitor.cfg().nanosb_home);
        if !log.is_file() {
            return Err(ApiError::new(
                ApiErrorCode::NotFound,
                format!("the runtime has not written a log yet ({})", log.display()),
            ));
        }
        app.opener()
            .open_path(log.display().to_string(), None::<&str>)
            .map_err(|e| ApiError::internal(format!("open {}: {e}", log.display())))
    })
    .await
}

/// The app exits (⌘Q, the last window closed, any other exit path that ends
/// Tauri's event loop): apply the quit policy and log what happened.
pub fn on_exit(app: &AppHandle) {
    let Some(monitor) = app.try_state::<RuntimeMonitor>() else {
        return;
    };
    match monitor.quit(&QuitStopper) {
        QuitOutcome::Stopped => {
            eprintln!("nanosb-desktop: stopped the runtime helper this app started (idle)")
        }
        QuitOutcome::Left(why) => {
            eprintln!("nanosb-desktop: leaving the runtime helper running: {why}")
        }
        QuitOutcome::Failed(e) => {
            eprintln!("nanosb-desktop: could not stop the runtime helper: {e}")
        }
    }
}
