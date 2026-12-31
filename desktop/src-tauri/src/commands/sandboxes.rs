//! Sandboxes view commands: list, per-sandbox actions, prune, metrics
//! subscription and visibility reporting. All protocol calls are blocking, so
//! each runs on `spawn_blocking`.

use nanosb_client::SandboxClient;
use nanosb_host::supervisor::client::{Life, SupervisorClient};
use tauri::{AppHandle, Manager, State};

use crate::acting::{with_activity, with_stop, StopTaken, TellingOps};
use crate::activity::Activity;
use crate::dto::{
    LastRun, PruneFailure, PruneReport, SandboxAction, SandboxDetails, SandboxRow, SandboxRowState,
};
use crate::error::{ApiError, ApiErrorCode};
use crate::runtime_mgr::{RuntimeMonitor, RuntimeStatus};
use crate::watchers::{rows_from_infos, SandboxList, Watchers};

/// The capability a [`SandboxAction`] needs beyond base lifecycle, if any.
pub fn required_capability(action: SandboxAction) -> Option<&'static str> {
    match action {
        SandboxAction::Pause | SandboxAction::Resume => Some("pause"),
        SandboxAction::Restart => Some("restart"),
        SandboxAction::Stop | SandboxAction::Kill | SandboxAction::Remove => None,
    }
}

/// `Unsupported` when the helper does not advertise what `action` needs.
pub fn check_capability(capabilities: &[String], action: SandboxAction) -> Result<(), ApiError> {
    match required_capability(action) {
        Some(cap) if !capabilities.iter().any(|c| c == cap) => Err(ApiError::new(
            ApiErrorCode::Unsupported,
            format!("the runtime does not advertise the `{cap}` capability"),
        )),
        _ => Ok(()),
    }
}

/// `Unsupported` unless the helper advertises `cap`. Every drawer and
/// Volumes command checks its capability before touching the runtime.
pub fn require_cap(capabilities: &[String], cap: &str) -> Result<(), ApiError> {
    if capabilities.iter().any(|c| c == cap) {
        Ok(())
    } else {
        Err(ApiError::new(
            ApiErrorCode::Unsupported,
            format!("the runtime does not advertise the `{cap}` capability"),
        ))
    }
}

/// Names `prune` removes: every sandbox that is stopped or in error.
pub fn prune_candidates(rows: &[SandboxRow]) -> Vec<String> {
    rows.iter()
        .filter(|r| matches!(r.state, SandboxRowState::Stopped | SandboxRowState::Error))
        .map(|r| r.name.clone())
        .collect()
}

/// Remove each name in order, collecting failures instead of stopping at the
/// first.
pub fn prune_with(
    names: Vec<String>,
    mut remove: impl FnMut(&str) -> Result<(), ApiError>,
) -> PruneReport {
    let mut report = PruneReport::default();
    for name in names {
        match remove(&name) {
            Ok(()) => report.removed.push(name),
            Err(error) => report.failed.push(PruneFailure { name, error }),
        }
    }
    report
}

/// Status of the connected helper: the cached one, else ensure it.
pub(crate) fn current_status(app: &AppHandle) -> Result<RuntimeStatus, ApiError> {
    let monitor = app.state::<RuntimeMonitor>();
    match monitor.status() {
        Some(s) => Ok(s),
        None => super::app::refresh_runtime(app),
    }
}

pub(crate) fn connect(app: &AppHandle) -> Result<(SandboxClient, RuntimeStatus), ApiError> {
    let status = current_status(app)?;
    if !status.compatible {
        return Err(ApiError::new(
            ApiErrorCode::RuntimeIncompatible,
            "the runtime speaks an unsupported protocol version",
        ));
    }
    match SandboxClient::connect(&status.helper_socket) {
        Ok(client) => Ok((client, status)),
        // The helper went away since the last health check: let the
        // supervisor restart it and try once more (waits up to CALL_WAIT).
        Err(nanosb_client::Error::Connect(_)) => {
            let monitor = app.state::<RuntimeMonitor>();
            let status = monitor
                .recheck(crate::runtime_sup::CALL_WAIT)
                .ok_or_else(|| monitor.unavailable())?;
            let client = SandboxClient::connect(&status.helper_socket)?;
            Ok((client, status))
        }
        Err(e) => Err(e.into()),
    }
}

pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::internal(format!("task failed: {e}")))?
}

/// The app as [`crate::acting`] sees it.
impl crate::acting::Host for AppHandle {
    fn watchers(&self) -> impl std::ops::Deref<Target = Watchers> {
        self.state::<Watchers>()
    }

    fn emit(&self, patch: &crate::dto::SandboxesPatch) {
        crate::watchers::emit(self, crate::dto::SANDBOXES_EVENT, patch);
    }

    fn alive(&self, name: &str) -> bool {
        let dir = nanosb_host::supervisor::sandbox_dir(name);
        let state = SupervisorClient::at(dir.clone()).read_state();
        state.as_ref().is_some_and(|s| s.state.is_active())
            && crate::stopping::supervisor_answers(&dir, state.as_ref())
    }

    fn run(&self, name: &str) -> Option<u64> {
        SupervisorClient::at(nanosb_host::supervisor::sandbox_dir(name))
            .read_state()
            .and_then(|s| crate::watchers::parse_started_at_ms(&s.started_at))
    }

    fn mark_stop(&self, name: &str) {
        crate::stopped::mark_requested(&nanosb_host::supervisor::sandbox_dir(name));
    }
}

/// `Conflict` when `name` is paused: its guest answers nothing until it is
/// resumed, so `what` ("open its files") would hang until a timeout, and a
/// command sent to it would still run after the app gave up on it.
pub(crate) fn refuse_paused(
    client: &SandboxClient,
    name: &str,
    what: &str,
) -> Result<(), ApiError> {
    match client.get(name) {
        Ok(info) if info.paused => Err(ApiError::new(
            ApiErrorCode::Conflict,
            format!("{name} is paused. Resume it to {what}."),
        )),
        Ok(info) if info.held => Err(ApiError::new(
            ApiErrorCode::Conflict,
            format!("{name} is on hold while its disk is copied for a snapshot. Try to {what} again when it is done."),
        )),
        // Not known to be paused: the call itself says what is wrong.
        _ => Ok(()),
    }
}

/// Every sandbox the runtime owns (running or not). Also becomes the watcher's
/// baseline so later `app://sandboxes` patches apply on top of this list.
#[tauri::command]
pub async fn sandboxes_list(app: AppHandle) -> Result<SandboxList, ApiError> {
    blocking(move || {
        let (client, _) = connect(&app)?;
        let watchers = app.state::<Watchers>();
        let start = watchers.begin_list();
        let rows = watchers.with_ends(rows_from_infos(&client.list(true)?));
        Ok(watchers.set_baseline(rows, start))
    })
    .await
}

/// The last run of `name` when it is not running (the Sandboxes drawer's
/// Last run card), read from its `state.json`; `null` while it runs or
/// starts, or when it has no state file. Needs no runtime.
#[tauri::command]
pub async fn sandbox_last_run(name: String) -> Result<Option<LastRun>, ApiError> {
    blocking(move || crate::stopped::last_run(&nanosb_host::supervisor::sandboxes_root(), &name))
        .await
}

/// The details of `name` (under `sandboxes_root`) from its `config.json`:
/// limits, guest workdir, published ports. Every field is `None` (ports
/// empty) when the file is missing or unreadable; `home` is set either way.
pub fn details(sandboxes_root: &std::path::Path, name: &str) -> Result<SandboxDetails, ApiError> {
    crate::commands::logs::check_sandbox_name(name)?;
    let home = crate::fsio::home_var()
        .and_then(|h| h.into_string().ok())
        .filter(|h| !h.is_empty());
    let config =
        std::fs::read_to_string(nanosb_protocol::dir_of(sandboxes_root, name).join("config.json"))
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
    let Some(v) = config else {
        return Ok(SandboxDetails {
            home,
            ..SandboxDetails::default()
        });
    };
    let num = |key: &str| {
        v.get(key)
            .and_then(serde_json::Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
    };
    let ports = v
        .pointer("/network/port_mappings")
        .and_then(serde_json::Value::as_array)
        .map(|maps| {
            maps.iter()
                .filter_map(|m| {
                    let host = m.get("host_port")?.as_u64()?;
                    let guest = m.get("container_port")?.as_u64()?;
                    let proto = m.get("protocol").and_then(|p| p.as_str()).unwrap_or("tcp");
                    Some(if proto == "tcp" {
                        format!("{host} → {guest}")
                    } else {
                        format!("{host} → {guest}/{proto}")
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(SandboxDetails {
        cpus: num("cpus"),
        memory_mb: num("memory_mb"),
        timeout_secs: num("timeout_secs"),
        workdir: v
            .get("workdir")
            .and_then(|w| w.as_str())
            .filter(|w| !w.is_empty())
            .map(str::to_string),
        ports,
        volumes: volume_lines(sandboxes_root, &v),
        home,
    })
}

/// [`SandboxDetails::volumes`] of the saved config `v`: a shared volume and one
/// of the app's volumes by its name, a folder by its path.
fn volume_lines(sandboxes_root: &std::path::Path, v: &serde_json::Value) -> Vec<String> {
    let app = sandboxes_root.parent().unwrap_or(sandboxes_root);
    let text = |m: &serde_json::Value, key: &str| {
        m.get(key)
            .and_then(|x| x.as_str())
            .filter(|x| !x.is_empty())
            .map(str::to_string)
    };
    let workdir = text(v, "workdir");
    let mounts = v.get("mounts").and_then(|m| m.as_array());
    mounts
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let guest = text(m, "container_path")?;
            if let Some(name) = text(m, "volume") {
                return Some(format!("{name} → {guest}"));
            }
            let host = text(m, "host_path")?;
            let path = std::path::Path::new(&host);
            if path.starts_with(app.join("volumes")) {
                let name = path.file_stem()?.to_string_lossy();
                return Some(format!("{name} → {guest}"));
            }
            let own = path.starts_with(app) || workdir.as_deref() == Some(guest.as_str());
            (!own).then(|| format!("{host} → {guest}"))
        })
        .collect()
}

/// The Sandboxes drawer's details of `name` (limits, workdir, ports) from
/// its saved config. Needs no runtime.
#[tauri::command]
pub async fn sandbox_details(name: String) -> Result<SandboxDetails, ApiError> {
    blocking(move || details(&nanosb_host::supervisor::sandboxes_root(), &name)).await
}

/// The project folder of `name` to reveal: its `nanosb.project` label from
/// the saved `config.json` (no runtime), an existing absolute folder; never
/// a path the UI sends.
pub fn project_dir(
    sandboxes_root: &std::path::Path,
    name: &str,
) -> Result<std::path::PathBuf, ApiError> {
    crate::commands::logs::check_sandbox_name(name)?;
    let config =
        std::fs::read_to_string(nanosb_protocol::dir_of(sandboxes_root, name).join("config.json"))
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
    let project = config
        .as_ref()
        .and_then(|v| v.pointer("/labels/nanosb.project"))
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            ApiError::new(
                ApiErrorCode::NotFound,
                format!("{name} has no project folder"),
            )
        })?;
    let path = std::path::PathBuf::from(project);
    if !path.is_absolute() || !path.is_dir() {
        return Err(ApiError::new(
            ApiErrorCode::NotFound,
            format!("the project folder of {name} is gone: {project}"),
        ));
    }
    Ok(path)
}

/// Show the project folder of `name` in Finder / the file manager (the
/// drawer's More → Reveal folder). Needs no runtime.
#[tauri::command]
pub async fn sandbox_reveal_project(app: AppHandle, name: String) -> Result<(), ApiError> {
    use tauri_plugin_opener::OpenerExt;
    blocking(move || {
        let path = project_dir(&nanosb_host::supervisor::sandboxes_root(), &name)?;
        app.opener()
            .reveal_item_in_dir(&path)
            .map_err(|e| ApiError::internal(format!("reveal {}: {e}", path.display())))
    })
    .await
}

/// The current boot phase label of a starting `name` (`state.json` `boot`,
/// `boot::phase_label`: "Image", "Starting microVM", …); `None` once it
/// runs, before a phase is recorded, or for an unknown phase id.
pub fn boot_phase(
    sandboxes_root: &std::path::Path,
    name: &str,
) -> Result<Option<String>, ApiError> {
    crate::commands::logs::check_sandbox_name(name)?;
    let state = SupervisorClient::at(nanosb_protocol::dir_of(sandboxes_root, name)).read_state();
    Ok(state
        .filter(|s| s.state == nanosb_host::supervisor::SandboxState::Starting)
        .and_then(|s| s.boot)
        .and_then(|b| nanosb_host::supervisor::boot::phase_label(&b.phase))
        .map(str::to_string))
}

/// The Sandboxes drawer's status line while `name` starts: its boot phase
/// label, read from `state.json` (no runtime).
#[tauri::command]
pub async fn sandbox_boot_phase(name: String) -> Result<Option<String>, ApiError> {
    blocking(move || boot_phase(&nanosb_host::supervisor::sandboxes_root(), &name)).await
}

/// Run one lifecycle action. Pause/resume/restart require their capability.
#[tauri::command]
pub async fn sandbox_action(
    app: AppHandle,
    name: String,
    action: SandboxAction,
) -> Result<(), ApiError> {
    blocking(move || {
        let asked = app.state::<Watchers>().generation();
        match run_action(&app, &name, action) {
            // Started, then killed by the user: that its start ended is no news.
            Err(_)
                if action == SandboxAction::Restart
                    && app.state::<Watchers>().stop_asked_since(&name, asked) =>
            {
                Ok(())
            }
            r => r,
        }
    })
    .await
}

/// The refusal of a restart before anything is stopped, as the app shows it.
fn can_restart(sandbox_dir: &std::path::Path) -> Result<(), ApiError> {
    nanosb_host::agent::check_restart(sandbox_dir)
        .map_err(|why| ApiError::new(ApiErrorCode::Conflict, why))
}

/// One lifecycle action on `name` (blocking); also used by the Workspace's
/// `/stop`, `/restart`, `/pause`, `/resume`.
pub(crate) fn run_action(
    app: &AppHandle,
    name: &str,
    action: SandboxAction,
) -> Result<(), ApiError> {
    crate::commands::logs::check_sandbox_name(name)?;
    let (client, status) = connect(app)?;
    check_capability(&status.capabilities, action)?;
    let sb = client.sandbox(name.to_string());
    // A sandbox whose own socket refuses a stop is stopped by force.
    let stop_or_force = |asked: Result<(), nanosb_client::Error>| -> Result<(), ApiError> {
        let refused = match asked {
            Ok(()) => return Ok(()),
            Err(e) => e,
        };
        if crate::force_stop::after_refused(name, refused)? == crate::force_stop::Forced::Stopped {
            super::app::notify(app, crate::force_stop::forced_notice(name));
        }
        Ok(())
    };
    // A stop of one that has stopped: said here, not sent.
    if matches!(action, SandboxAction::Stop | SandboxAction::Kill) {
        use crate::acting::Host;
        let (alive, run) = (app.alive(name), app.run(name));
        app.state::<Watchers>()
            .check(name, Activity::Stop, alive, run)?;
    }
    match action {
        // The panes show Stopping, then Stopped once it has (not the
        // session's end as a failure).
        SandboxAction::Stop => {
            let told = SupervisorClient::new(name).read_state();
            let ((), panes) = requested_stop(app, name, false, Activity::Stop, |_| {
                stop_or_force(sb.stop(false))
            })?;
            settle_in_background(app, name, panes);
            tell_of_stop_in_background(app, name, told);
        }
        SandboxAction::Kill => {
            let ((), panes) = requested_stop(app, name, false, Activity::Stop, |_| {
                stop_or_force(sb.kill())
            })?;
            settle_in_background(app, name, panes);
        }
        SandboxAction::Pause => with_activity(app, name, Activity::Pause, || Ok(sb.pause()?))?,
        SandboxAction::Resume => with_activity(app, name, Activity::Resume, || Ok(sb.resume()?))?,
        SandboxAction::Restart => {
            // Refused up front when the project clone (or another mounted
            // path) is gone, or its supervisor can't start it again.
            let dir = nanosb_host::supervisor::sandbox_dir(name);
            can_restart(&dir)?;
            // The panes show Restarting (the session's end is not an
            // error), then reattach once it runs again (crate::restart). The
            // reply comes after the reboot and the guest wait: a longer
            // timeout than a call's 30 s.
            let state_of = SupervisorClient::at(dir);
            let before = state_of.read_state().map(|s| s.started_at);
            // Skills applied before this request load in the run it starts.
            let asked_ms = super::agents::now_ms();
            let restarter = client
                .clone()
                .with_timeout(crate::restart::RESTART_WAIT)
                .sandbox(name.to_string());
            let refused = || {
                crate::restart::refused(
                    before.as_deref(),
                    state_of.read_state().as_ref(),
                    state_of.is_running(),
                )
            };
            let watch_later = |panes| watch_restart_in_background(app, name, before.clone(), panes);
            // A sandbox that was not running has no stop to show: its list starts at the boot.
            // (Nor has one that is ending already.)
            let from_stopped = state_of.life() != Life::Up;
            // (One that runs keeps the environment it has.)
            let env = match from_stopped {
                true => super::env::start_env(app, name)?,
                false => None,
            };
            let steps = || crate::stopping::for_restart(super::agents::now_ms(), from_stopped);
            let hooks = crate::restart::RestartHooks {
                changed: &|| super::workspace::emit(app),
                refused: &refused,
                watch_later: &watch_later,
                steps: &steps,
            };
            let what = if from_stopped {
                Activity::Start
            } else {
                Activity::Restart
            };
            let ((), panes) = with_activity(app, name, what, || {
                crate::restart::requested_restart(
                    &app.state::<crate::commands::workspace::Workspace>(),
                    name,
                    &hooks,
                    || {
                        // The panes' steps follow the restart while it runs.
                        watch_restart_steps(app, name, before.clone());
                        match &env {
                            Some(env) => restarter.restart_with_env(env)?,
                            None => restarter.restart()?,
                        }
                        Ok(())
                    },
                )
            })?;
            watch_restart_in_background(app, name, before, panes);
            // The reply comes once it runs again: its pending skills are
            // loaded (a pane's Start runs this restart too).
            if let Err(e) = crate::sandbox_skills::mark_started(
                &nanosb_host::supervisor::nanosb_home(),
                name,
                asked_ms,
            ) {
                eprintln!(
                    "nanosb-desktop: could not update the saved skills of {name}: {}",
                    e.message
                );
            }
            if let Err(e) = crate::sandbox_mcp::mark_started(
                &nanosb_host::supervisor::nanosb_home(),
                name,
                asked_ms,
            ) {
                eprintln!(
                    "nanosb-desktop: could not update the saved MCP servers of {name}: {}",
                    e.message
                );
            }
        }
        // Never a bare `remove`: a sandbox that is not stopped is stopped
        // and waited for first, and its project work saved (crate::remove).
        SandboxAction::Remove => remove_sandbox(app, &client, name, false)?,
    }
    app.state::<Watchers>().nudge();
    Ok(())
}

/// [`crate::stopped::requested_stop`] in the app: the UI is told of each
/// change; a failed `stop` leaves the panes as they were (or `Stopped`
/// when the sandbox did stop). While it runs the panes' steps follow it
/// ([`watch_stop_steps`]; `saves`: the request saves a project clone once
/// the sandbox stopped: Kill, Remove, Recreate). `what` is recorded on the
/// sandbox's row ([`with_activity`]): refused there, no pane changes. A
/// `stop` that goes on after the sandbox took it (its work is saved) says
/// so with the [`StopTaken`] it gets; any other is recorded when it returns.
pub(crate) fn requested_stop<T>(
    app: &AppHandle,
    name: &str,
    saves: bool,
    what: Activity,
    stop: impl FnOnce(&StopTaken<'_, AppHandle>) -> Result<T, ApiError>,
) -> Result<(T, Vec<(u32, crate::store::PaneStatus)>), ApiError> {
    let ws = app.state::<crate::commands::workspace::Workspace>();
    let root = nanosb_host::supervisor::sandboxes_root();
    let changed = || super::workspace::emit(app);
    let session_open = |id: u32| app.state::<super::pty::PtyPanes>().has_session(id);
    let settle_later = |panes| settle_in_background(app, name, panes);
    // Recorded in the sandbox once sent, so its exit reads as a plain stop
    // even after a relaunch (crate::stopped::stopped_status).
    let taken = StopTaken::new(app, name);
    let record = || taken.record();
    let hooks = crate::stopped::StopHooks {
        changed: &changed,
        session_open: &session_open,
        settle_later: &settle_later,
        record: &record,
    };
    let stop = || {
        watch_stop_steps(app, name, saves);
        stop(&taken)
    };
    with_stop(app, name, what, saves, || {
        crate::stopped::requested_stop(&ws, name, &hooks, stop, || {
            crate::stopped::status_if_stopped(&root, name, true)
        })
    })
}

/// Tell the user what a stop of `name` left to know, once it is over
/// ([`crate::stopped::stop_notices`]); `told`: its state before.
fn tell_of_stop_in_background(
    app: &AppHandle,
    name: &str,
    told: Option<nanosb_host::supervisor::SupervisorState>,
) {
    let app = app.clone();
    let name = name.to_string();
    let spawned = std::thread::Builder::new()
        .name("stop-notices".into())
        .spawn(move || {
            let root = nanosb_host::supervisor::sandboxes_root();
            let grace = crate::stopped::REQUESTED_STOP_GRACE;
            for note in crate::stopped::stop_notices(&root, &name, told, grace) {
                super::app::notify(&app, format!("{name}: {note}"));
            }
        });
    if let Err(e) = spawned {
        eprintln!("nanosb-desktop: cannot tell of a stop: {e}");
    }
}

/// How long the steps of a stop or restart are followed at most.
const STEPS_WAIT: std::time::Duration = std::time::Duration::from_secs(150);
/// How often they are read.
const STEPS_POLL: std::time::Duration = std::time::Duration::from_millis(150);

/// Follow a stop of `name` while its panes show Stopping: move their steps
/// to what `state.json`, the VM process and the supervisor's socket say
/// ([`crate::stopping::stop_step`]). It owns the stop steps until a newer
/// stop's watcher claims them.
fn watch_stop_steps(app: &AppHandle, name: &str, saves: bool) {
    use crate::commands::workspace::{StepKind, Workspace};
    let token = app.state::<Workspace>().claim_steps(name, StepKind::Stop);
    let app = app.clone();
    let name = name.to_string();
    let spawned = std::thread::Builder::new()
        .name(format!("stop-steps-{name}"))
        .spawn(move || {
            let dir = nanosb_host::supervisor::sandbox_dir(&name);
            let client = SupervisorClient::at(dir.clone());
            let ws = app.state::<Workspace>();
            // And while a save of its work moves on.
            let mut wait = nanosb_host::supervisor::save_progress::StopWait::new(STEPS_WAIT);
            while ws.in_transition(&name)
                && ws.owns_steps(&name, StepKind::Stop, token)
                && !wait.over(&dir)
            {
                let state = client.read_state();
                let vm = crate::stopping::vm_alive(state.as_ref());
                let answers = crate::stopping::supervisor_answers(&dir, state.as_ref());
                if let Some(id) = crate::stopping::stop_step(state.as_ref(), vm, answers, saves) {
                    let now = super::agents::now_ms();
                    let detail = (id == crate::stopping::VM_STOP)
                        .then(|| crate::stopping::save_detail(&dir))
                        .flatten();
                    if ws.advance_stopping(&name, StepKind::Stop, token, id, detail, None, now) {
                        super::workspace::emit(&app);
                    }
                }
                std::thread::sleep(STEPS_POLL);
            }
        });
    if let Err(e) = spawned {
        eprintln!("nanosb-desktop: cannot follow a stop: {e}");
    }
}

/// Follow a restart of `name` (whose run started at `before`) while its
/// panes show Restarting ([`crate::stopping::restart_step`]); a stop
/// meanwhile owns its own steps, and if it is refused this one goes on.
fn watch_restart_steps(app: &AppHandle, name: &str, before: Option<String>) {
    use crate::commands::workspace::{StepKind, Workspace};
    let token = app
        .state::<Workspace>()
        .claim_steps(name, StepKind::Restart);
    let app = app.clone();
    let name = name.to_string();
    let spawned = std::thread::Builder::new()
        .name(format!("restart-steps-{name}"))
        .spawn(move || {
            let dir = nanosb_host::supervisor::sandbox_dir(&name);
            let client = SupervisorClient::at(dir.clone());
            let ws = app.state::<Workspace>();
            // And while a save of its work moves on.
            let mut wait = nanosb_host::supervisor::save_progress::StopWait::new(STEPS_WAIT);
            while ws.in_transition(&name)
                && ws.owns_steps(&name, StepKind::Restart, token)
                && !wait.over(&dir)
            {
                let state = client.read_state();
                let vm = crate::stopping::vm_alive(state.as_ref());
                if let Some(mut seen) =
                    crate::stopping::restart_step(before.as_deref(), state.as_ref(), vm)
                {
                    if seen.id == crate::stopping::VM_STOP && seen.detail.is_none() {
                        seen.detail = crate::stopping::save_detail(&dir);
                    }
                    let now = super::agents::now_ms();
                    let kind = StepKind::Restart;
                    if ws.advance_stopping(
                        &name,
                        kind,
                        token,
                        &seen.id,
                        seen.detail,
                        seen.bytes,
                        now,
                    ) {
                        super::workspace::emit(&app);
                    }
                }
                std::thread::sleep(STEPS_POLL);
            }
        });
    if let Err(e) = spawned {
        eprintln!("nanosb-desktop: cannot follow a restart: {e}");
    }
}

/// A restart of `name` (whose run started at `before`) was sent: wait in
/// the background (up to [`crate::restart::RESTART_WAIT`]) for it to run
/// again, then [`crate::restart::finish`] its `panes`: they reattach, or
/// show it stopped (or its start failure) when it did not come back.
fn watch_restart_in_background(
    app: &AppHandle,
    name: &str,
    before: Option<String>,
    panes: Vec<(u32, crate::store::PaneStatus)>,
) {
    use crate::restart::{poll, RestartPoll, RESTART_WAIT};
    if panes.is_empty() {
        return;
    }
    let app = app.clone();
    let name = name.to_string();
    let spawned = std::thread::Builder::new()
        .name("restart-wait".into())
        .spawn(move || {
            let root = nanosb_host::supervisor::sandboxes_root();
            let client = SupervisorClient::new(&name);
            let deadline = std::time::Instant::now() + RESTART_WAIT;
            let ended = loop {
                let state = client.read_state();
                match poll(before.as_deref(), state.as_ref(), client.is_running()) {
                    RestartPoll::Back => break None,
                    RestartPoll::Ended => {
                        break Some(crate::stopped::stopped_status(&root, &name, None))
                    }
                    RestartPoll::Waiting if std::time::Instant::now() >= deadline => {
                        break Some(
                            crate::stopped::status_if_stopped(&root, &name, false).unwrap_or_else(
                                || crate::store::PaneStatus::Error {
                                    msg: format!(
                                        "{name} did not come back within {} s of its restart.",
                                        RESTART_WAIT.as_secs()
                                    ),
                                },
                            ),
                        )
                    }
                    RestartPoll::Waiting => {
                        std::thread::sleep(std::time::Duration::from_millis(200))
                    }
                }
            };
            let ws = app.state::<crate::commands::workspace::Workspace>();
            if crate::restart::finish(&ws, &panes, ended) {
                super::workspace::emit(&app);
            }
        });
    if let Err(e) = spawned {
        eprintln!("nanosb-desktop: cannot wait for a restart: {e}");
    }
}

/// A requested stop of `name` was sent: wait for it in the background (up to
/// [`crate::stopped::REQUESTED_STOP_GRACE`]) and [`crate::stopped::settle`]
/// its `panes`.
pub(crate) fn settle_in_background(
    app: &AppHandle,
    name: &str,
    panes: Vec<(u32, crate::store::PaneStatus)>,
) {
    if panes.is_empty() {
        return;
    }
    let app = app.clone();
    let name = name.to_string();
    let thread_name = format!("stop-wait-{name}");
    let spawned = std::thread::Builder::new()
        .name(thread_name)
        .spawn(move || {
            let stopped = crate::stopped::wait_stopped(
                &nanosb_host::supervisor::sandboxes_root(),
                &name,
                crate::stopped::REQUESTED_STOP_GRACE,
                true,
            );
            if stopped.is_some() {
                let dir = nanosb_host::supervisor::sandbox_dir(&name);
                if let Some(at) = nanosb_host::deploy::saved_work(&dir) {
                    super::app::notify(&app, format!("{name}: {}.", own_disk_saved(&at)));
                }
            }
            let ws = app.state::<crate::commands::workspace::Workspace>();
            if crate::stopped::settle(&ws, &name, &panes, stopped) {
                super::workspace::emit(&app);
            }
        });
    if let Err(e) = spawned {
        eprintln!("nanosb-desktop: cannot wait for a sandbox to stop: {e}");
    }
}

/// Where a save put the work of a sandbox that works on its own disk (Windows,
/// made by an earlier version or by `nanosb apply`).
fn own_disk_saved(at: &str) -> String {
    format!("the work on its own disk was saved to the project as {at}")
}

/// Stop `name` (unless stopped) and wait for it, save its project work (a
/// pane's clone, or the clones its saved config names: auto-commit, fetch
/// back, remove), then remove it; close its panes and forget its env. On a
/// stop that times out, a failed stop or a failed save nothing is removed.
/// Remove refused: `name`'s disk may have what its project lacks (`why`,
/// [`nanosb_host::deploy::kept_work`]).
pub(crate) fn unsaved_work(name: &str, why: &str) -> ApiError {
    unsaved_work_in(&nanosb_host::supervisor::sandbox_dir(name), why)
}

/// Why the user is asked before the sandbox in `dir` is removed
/// ([`nanosb_host::deploy::kept_work`]); that somebody starts it is said first.
fn asks_first(dir: &std::path::Path) -> Result<Option<String>, ApiError> {
    let why = nanosb_host::deploy::kept_work(dir);
    if why.is_some() {
        super::env::not_being_started(dir)?;
    }
    Ok(why)
}

fn unsaved_work_in(dir: &std::path::Path, why: &str) -> ApiError {
    let stuck = nanosb_host::deploy::work_stuck(dir);
    let why = nanosb_host::deploy::kept_work_sentence(why);
    if nanosb_host::deploy::saved_work(dir).is_some() {
        return ApiError::new(ApiErrorCode::SavedWork, why);
    }
    // Nothing to save: no way to it, or its records were given up by a Recreate that
    // failed.
    if nanosb_host::deploy::no_save_reaches(dir) || nanosb_host::deploy::is_given_up(dir) {
        return ApiError::new(ApiErrorCode::UnsavedWorkStuck, why);
    }
    match stuck {
        true => ApiError::new(
            ApiErrorCode::UnsavedWorkStuck,
            format!("{why} Fix that in the sandbox, then stop it to save its work."),
        ),
        false => ApiError::new(ApiErrorCode::UnsavedWork, why),
    }
}

/// How long [`save_work`] waits for the guest to come up, and for the stop
/// that saves, while its supervisor runs.
const SAVE_START: std::time::Duration = std::time::Duration::from_secs(5 * 60);
const SAVE_STOP: std::time::Duration = std::time::Duration::from_secs(2 * 60 * 60);

/// Save the work only `name`'s disk holds (Windows): start it without its
/// workload, wait for its guest, and stop it, which saves. Remove then checks
/// that all of it was saved.
fn save_work(app: &AppHandle, name: &str) -> Result<(), ApiError> {
    let sup = nanosb_host::supervisor::client::SupervisorClient::new(name);
    let asked = nanosb_host::deploy::ask_save_only(sup.sandbox_dir())
        .map_err(|e| ApiError::internal(format!("{name}: {e}")))?;
    if !asked {
        return Err(ApiError::new(
            ApiErrorCode::Unsupported,
            format!("{name}'s work is not on its disk alone"),
        ));
    }
    let failed = |why: String| {
        nanosb_host::deploy::drop_save_only(sup.sandbox_dir());
        ApiError::new(
            ApiErrorCode::UnsavedWorkStuck,
            format!("{name} did not start ({why}), so its work could not be saved."),
        )
    };
    let before = sup.read_state().map(|s| s.started_at);
    run_action(app, name, SandboxAction::Restart).map_err(|e| failed(e.message))?;
    // The new run's own state, never the one before it.
    let until = std::time::Instant::now() + SAVE_START;
    loop {
        let state = sup
            .read_state()
            .filter(|s| Some(&s.started_at) != before.as_ref());
        match state {
            Some(s)
                if s.state == nanosb_host::supervisor::SandboxState::Running && s.exec_ready =>
            {
                break
            }
            Some(s) if !s.state.is_active() => return Err(failed("it stopped again".into())),
            _ if std::time::Instant::now() > until => {
                return Err(failed("its guest did not come up".into()))
            }
            _ => std::thread::sleep(std::time::Duration::from_millis(250)),
        }
    }
    run_action(app, name, SandboxAction::Stop)?;
    let until = std::time::Instant::now() + SAVE_STOP;
    while sup.is_running() && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    Ok(())
}

/// The desktop's Save and remove, its first half: see [`save_work`].
#[tauri::command]
pub async fn sandbox_save_work(app: AppHandle, name: String) -> Result<(), ApiError> {
    blocking(move || save_work(&app, &name)).await
}

pub(crate) fn remove_sandbox(
    app: &AppHandle,
    client: &SandboxClient,
    name: &str,
    keep_clones: bool,
) -> Result<(), ApiError> {
    use crate::commands::workspace::Workspace;
    use crate::remove::{
        keep_config_clones, save_config_clones, save_pane_work, stop_and_remove, CloneScan,
        ProtocolOps, STOP_WAIT,
    };
    crate::commands::logs::check_sandbox_name(name)?;
    let ws = app.state::<Workspace>();
    let discards = app.state::<super::workflow::Discards>();
    // Before the stop, which cuts a `/discard` in its guest off.
    let ending = discards.ending(&ws, name);
    let pane_ids = ending.panes();
    let rows = rows_from_infos(&client.list(true)?);
    let saves = has_project_work(&ws, &rows, name);
    let label_project = rows
        .into_iter()
        .find(|r| r.name == name)
        .and_then(|r| r.project);
    // Work the agents had left elsewhere, saved under `-moved-` refs: one
    // notice per remove.
    let mut notes = Vec::new();
    let mut unsaved = None;
    let mut refused = None;
    let mut save = || -> Result<(), String> {
        let keep = |clones: Vec<String>, notes: &mut Vec<String>| {
            notes.extend(clones.iter().map(|c| {
                let left = crate::agents::left_clone(c);
                left.trim_end_matches('.').to_string()
            }));
        };
        if keep_clones {
            keep(ws.keep_clones(pane_ids).map_err(|e| e.message)?, &mut notes);
        } else {
            // Its disk may have what its project lacks (Windows), whatever the
            // last save came to: only the user decides to remove it anyway.
            let dir = nanosb_host::supervisor::sandbox_dir(name);
            match asks_first(&dir) {
                Ok(None) => {}
                Ok(why) => {
                    unsaved = why;
                    return Err(String::new());
                }
                Err(e) => {
                    refused = Some(e);
                    return Err(String::new());
                }
            }
            save_pane_work(
                &ws,
                &nanosb_host::supervisor::sandboxes_root(),
                pane_ids,
                &mut notes,
            )?;
        }
        let home = nanosb_host::supervisor::nanosb_home();
        let projects = scan_projects(&ws, label_project.as_deref());
        let referenced = ws.referenced_clones();
        let scan = CloneScan {
            sandboxes_root: &home.join("sandboxes"),
            projects: &projects,
            referenced: &referenced,
            clones_dir: &sandbox::project::clones_dir,
            sessions: &crate::reconcile::tui_session_clones,
        };
        if keep_clones {
            keep(keep_config_clones(&scan, name)?, &mut notes);
        } else {
            save_config_clones(&scan, name, &mut notes)?;
        }
        // One of another home stays, and the user knows where.
        let dir = nanosb_host::supervisor::sandbox_dir(name);
        let clones = nanosb_host::clone_ops::clones_of(&dir);
        let theirs = clones
            .iter()
            .filter_map(|c| sandbox::project::in_other_home(c));
        notes.extend(theirs);
        Ok(())
    };
    let ops = ProtocolOps {
        client,
        forced: std::cell::Cell::new(false),
        discard: keep_clones,
    };
    // Its panes show Stopping meanwhile (they go once it is removed).
    let removed = requested_stop(app, name, saves, Activity::Remove, |taken| {
        let telling = TellingOps { ops: &ops, taken };
        stop_and_remove(&telling, name, STOP_WAIT, &mut save)
    });
    let removed = match (removed, refused) {
        (Err(e), Some(refused)) if e.code == ApiErrorCode::SaveFailed => Err(refused),
        (r, _) => r,
    };
    let removed = match (removed, unsaved) {
        (Err(e), Some(why)) if e.code == ApiErrorCode::SaveFailed => Err(unsaved_work(name, &why)),
        (r, _) => r,
    };
    if ops.forced.get() {
        super::app::notify(app, crate::force_stop::forced_notice(name));
    }
    if let Some(notice) = removed_saved_notice(name, &notes) {
        super::app::notify(app, notice);
    }
    removed?;
    for &id in pane_ids {
        app.state::<super::pty::PtyPanes>().close(id);
        ws.drop_pane(id);
    }
    super::env::forget_sandbox_env(app, name);
    if !pane_ids.is_empty() {
        super::workspace::emit(app);
    }
    Ok(())
}

/// The notice for a remove whose save found work the agent had left on
/// another branch or a detached HEAD (`None` when there was none).
pub(crate) fn removed_saved_notice(name: &str, notes: &[String]) -> Option<String> {
    (!notes.is_empty()).then(|| format!("Removing {name}: {}.", notes.join("; ")))
}

/// Source repos a sandbox's clones may belong to: the panes', its
/// `nanosb.project` label, the recent projects.
fn scan_projects(
    ws: &crate::commands::workspace::Workspace,
    label: Option<&str>,
) -> Vec<std::path::PathBuf> {
    use crate::persist::{desktop_dir, read_recent_projects, RECENT_FILE};
    let home = nanosb_host::supervisor::nanosb_home();
    let mut projects = ws.known_projects();
    projects.extend(label.map(std::path::PathBuf::from));
    projects.extend(read_recent_projects(&desktop_dir(&home).join(RECENT_FILE)));
    projects.extend(crate::project_list::cloned_from(&home));
    projects
}

/// Which of `names` have project work a remove saves first: a pane's clone,
/// or a clone their saved config names (the bulk-delete confirm says so).
#[tauri::command]
pub async fn sandboxes_project_work(
    app: AppHandle,
    names: Vec<String>,
) -> Result<Vec<String>, ApiError> {
    use crate::commands::workspace::Workspace;
    blocking(move || {
        let (client, _) = connect(&app)?;
        let rows = rows_from_infos(&client.list(true)?);
        let ws = app.state::<Workspace>();
        Ok(names
            .into_iter()
            .filter(|name| has_project_work(&ws, &rows, name))
            .collect())
    })
    .await
}

/// Whether removing `name` saves project work: a pane's git clone, or a
/// clone its saved config names (an unreadable config counts: it is
/// saved). The Remove's steps show Saving project work only then.
fn has_project_work(
    ws: &crate::commands::workspace::Workspace,
    rows: &[SandboxRow],
    name: &str,
) -> bool {
    if ws.sandbox_has_clone(name) {
        return true;
    }
    let referenced = ws.referenced_clones();
    let root = nanosb_host::supervisor::sandboxes_root();
    let label = rows
        .iter()
        .find(|r| r.name == name)
        .and_then(|r| r.project.clone());
    let projects = scan_projects(ws, label.as_deref());
    crate::remove::clones_of_sandbox(
        &root,
        name,
        &projects,
        &referenced,
        &sandbox::project::clones_dir,
    )
    .map_or(true, |c| !c.is_empty())
}

/// Remove one sandbox the safe way (bulk delete): see [`remove_sandbox`].
/// `keep_clones`: its project work could not be saved (`SaveFailed`), and the
/// user chose to go on and keep the clones.
#[tauri::command]
pub async fn sandbox_stop_and_remove(
    app: AppHandle,
    name: String,
    keep_clones: bool,
) -> Result<(), ApiError> {
    blocking(move || {
        let (client, _) = connect(&app)?;
        remove_sandbox(&app, &client, &name, keep_clones)?;
        app.state::<Watchers>().nudge();
        Ok(())
    })
    .await
}

/// Remove every stopped/error sandbox, one after another, reporting each
/// failure rather than stopping at the first. Each goes through
/// [`remove_sandbox`] (never a bare remove): its pane clone and the clones
/// its saved config names are saved first, with its `nanosb.branch` label,
/// before the config goes; its panes close and its env is forgotten.
#[tauri::command]
pub async fn sandboxes_prune_stopped(app: AppHandle) -> Result<PruneReport, ApiError> {
    blocking(move || {
        let (client, _) = connect(&app)?;
        // As the page shows them: not one being removed or started already.
        let rows = rows_from_infos(&client.list(true)?);
        let names = prune_candidates(&app.state::<Watchers>().overlay(&rows));
        let report = prune_with(names, |n| remove_sandbox(&app, &client, n, false));
        app.state::<Watchers>().nudge();
        Ok(report)
    })
    .await
}

/// Replace the set of sandboxes whose live metrics the visible rows show.
#[tauri::command]
pub fn metrics_subscribe(watchers: State<'_, Watchers>, names: Vec<String>) {
    watchers.set_metrics(names);
}

/// The WebView reports which view is showing and whether the window has focus;
/// the watcher polls fast only when Sandboxes is visible and focused.
#[tauri::command]
pub fn view_visibility(
    watchers: State<'_, Watchers>,
    monitor: State<'_, RuntimeMonitor>,
    view: String,
    focused: bool,
) {
    watchers.set_visibility(matches!(&*view, "sandboxes" | "overview"), focused);
    // A health ping on window focus.
    if focused {
        monitor.ping();
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    /// A fork that v0.3.0 has running is not stopped, and the user reads what to do.
    #[cfg(unix)]
    #[test]
    fn a_restart_that_an_older_run_can_not_do_is_refused_with_the_way_out() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("fork");
        std::fs::create_dir_all(&dir).unwrap();
        let channel = root.path().join("source/exec.sock");
        let config = serde_json::json!({ "name": "source", "vsock_socket": channel });
        std::fs::write(dir.join("config.json"), config.to_string()).unwrap();
        let state = serde_json::json!({
            "sandbox_name": "fork", "state": "running", "pid": null, "exit_code": null,
            "started_at": "2026-01-01T00:00:00Z", "config_hash": "h",
            "supervisor_pid": std::process::id(),
        });
        std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
        let refused = can_restart(&dir).unwrap_err();
        assert_eq!(refused.code, ApiErrorCode::Conflict);
        for part in ["Nothing was stopped", "`nanosb stop fork`"] {
            assert!(refused.message.contains(part), "{}", refused.message);
        }
    }

    /// After a Recreate that gave the work up and failed there is nothing to save
    /// any more: a remove does not offer it.
    #[test]
    fn a_remove_after_a_failed_recreate_offers_no_save() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("rw.ext4"), "disk").unwrap();
        let why = Err(("the disk was full".to_string(), false));
        nanosb_host::deploy::record_work(dir, "t", why).unwrap();
        let code = || {
            let why = nanosb_host::deploy::kept_work(dir).unwrap();
            super::unsaved_work_in(dir, &why).code
        };
        assert_eq!(code(), ApiErrorCode::UnsavedWork);
        // Somebody else starts it: that is said, and nothing asked.
        assert!(super::asks_first(dir).unwrap().is_some());
        let start = nanosb_host::starting::claim(dir).unwrap();
        let said = super::asks_first(dir).unwrap_err().message;
        assert!(said.contains("is being started"), "{said}");
        drop(start);
        nanosb_host::deploy::give_up_disk_work(dir).unwrap();
        assert_eq!(code(), ApiErrorCode::UnsavedWorkStuck);
    }

    /// The drawer's details come from `config.json`: limits, workdir and
    /// ports, never the environment; no file → nothing but `home`.
    #[test]
    fn details_read_the_saved_config() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("claude-a");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.json"),
            r#"{"name":"claude-a","image":"img","cpus":2,"memory_mb":4096,"timeout_secs":0,"workdir":"/home/developer/examples","env":{"SECRET":"x"},"network":{"port_mappings":[{"host_port":3000,"container_port":3000},{"host_port":53,"container_port":53,"protocol":"udp"}]}}"#,
        )
        .unwrap();
        let d = details(root.path(), "claude-a").unwrap();
        assert_eq!(d.cpus, Some(2));
        assert_eq!(d.memory_mb, Some(4096));
        assert_eq!(d.timeout_secs, Some(0));
        assert_eq!(d.workdir.as_deref(), Some("/home/developer/examples"));
        assert_eq!(d.ports, vec!["3000 → 3000", "53 → 53/udp"]);
        assert_eq!(d.volumes, Vec::<String>::new());
        assert!(!format!("{d:?}").contains("SECRET"));
        let none = details(root.path(), "gone").unwrap();
        assert_eq!((none.cpus, none.workdir, none.ports.len()), (None, None, 0));
        assert!(details(root.path(), "../x").is_err());
    }

    /// Volumes by name and added folders by path; not the project, nor the
    /// folders the app mounts for itself.
    #[test]
    fn details_name_the_volumes() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("sandboxes");
        let dir = root.join("claude-a");
        std::fs::create_dir_all(&dir).unwrap();
        let mount = |host: std::path::PathBuf, guest: &str| serde_json::json!({"host_path": host, "container_path": guest});
        let config = serde_json::json!({"workdir": "/work/web", "mounts": [
            mount(home.path().join("volumes/pg.img"), "/var/lib/postgresql"),
            {"volume": "shared", "container_path": "/shared"},
            mount("/data/sets".into(), "/sets"),
            mount("/code/web".into(), "/work/web"),
            mount(dir.join("state"), "/home/developer/.claude"),
        ]});
        std::fs::write(dir.join("config.json"), config.to_string()).unwrap();
        assert_eq!(
            details(&root, "claude-a").unwrap().volumes,
            [
                "pg → /var/lib/postgresql",
                "shared → /shared",
                "/data/sets → /sets"
            ]
        );
    }

    /// Reveal folder only shows the `nanosb.project` label's existing
    /// absolute folder, read from the saved config (no runtime).
    #[test]
    fn project_dir_is_the_labelled_existing_folder() {
        let root = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let write = |name: &str, project: Option<&str>| {
            let dir = root.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let labels = project.map_or_else(
                || "{}".to_string(),
                // JSON-escaped: a Windows path holds backslashes.
                |p| serde_json::json!({ "nanosb.project": p }).to_string(),
            );
            std::fs::write(
                dir.join("config.json"),
                format!(r#"{{"name":"{name}","image":"img","labels":{labels}}}"#),
            )
            .unwrap();
        };
        write("a", Some(&project.path().display().to_string()));
        write("b", Some("relative/dir"));
        write("c", None);
        write("d", Some("/no/such/folder/anywhere"));
        assert_eq!(project_dir(root.path(), "a").unwrap(), project.path());
        assert!(project_dir(root.path(), "b").is_err());
        assert!(project_dir(root.path(), "c").is_err());
        assert!(project_dir(root.path(), "d").is_err());
        assert!(project_dir(root.path(), "zz").is_err());
        assert!(project_dir(root.path(), "../x").is_err());
    }

    /// A starting sandbox's current boot phase label (`state.json` `boot`);
    /// none once running, or with no phase recorded.
    #[test]
    fn boot_phase_is_the_starting_states_label() {
        let root = tempfile::tempdir().unwrap();
        let write = |name: &str, state: &str, boot: &str| {
            let dir = root.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("state.json"),
                format!(r#"{{"sandbox_name":"{name}","state":"{state}","pid":null,"exit_code":null,"started_at":"2026-12-16T09:00:00Z","config_hash":"h","supervisor_pid":null{boot}}}"#),
            )
            .unwrap();
        };
        write(
            "boot",
            "starting",
            r#","boot":{"phase":"vm","phase_started_at":"2026-12-16T09:00:01Z"}"#,
        );
        write(
            "odd",
            "starting",
            r#","boot":{"phase":"later","phase_started_at":"2026-12-16T09:00:01Z"}"#,
        );
        write("bare", "starting", "");
        write(
            "up",
            "running",
            r#","boot":{"phase":"guest","phase_started_at":"2026-12-16T09:00:01Z"}"#,
        );
        assert_eq!(
            boot_phase(root.path(), "boot").unwrap().as_deref(),
            Some("Starting microVM")
        );
        assert_eq!(boot_phase(root.path(), "odd").unwrap(), None);
        assert_eq!(boot_phase(root.path(), "bare").unwrap(), None);
        assert_eq!(boot_phase(root.path(), "up").unwrap(), None);
        assert_eq!(boot_phase(root.path(), "gone").unwrap(), None);
        assert!(boot_phase(root.path(), "../x").is_err());
    }

    fn row(name: &str, state: SandboxRowState) -> SandboxRow {
        SandboxRow {
            project_id: None,
            folders: Vec::new(),
            name: name.into(),
            image: "img".into(),
            agent: None,
            model: None,
            state,
            overdue: false,
            saving_bytes: None,
            ends_with_run: None,
            exit_code: None,
            ports: Vec::new(),
            project: None,
            branch: None,
            started_at_ms: None,
            labels: BTreeMap::new(),
        }
    }

    fn caps(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn pause_resume_restart_are_capability_gated() {
        let base = caps(&["lifecycle", "metrics"]);
        for a in [
            SandboxAction::Pause,
            SandboxAction::Resume,
            SandboxAction::Restart,
        ] {
            let e = check_capability(&base, a).unwrap_err();
            assert_eq!(e.code, ApiErrorCode::Unsupported, "{a:?}");
        }
        for a in [
            SandboxAction::Stop,
            SandboxAction::Kill,
            SandboxAction::Remove,
        ] {
            assert!(check_capability(&base, a).is_ok(), "{a:?}");
        }
        let full = caps(&["lifecycle", "pause", "restart"]);
        assert!(check_capability(&full, SandboxAction::Pause).is_ok());
        assert!(check_capability(&full, SandboxAction::Resume).is_ok());
        assert!(check_capability(&full, SandboxAction::Restart).is_ok());
        assert!(check_capability(&caps(&["pause"]), SandboxAction::Restart).is_err());
    }

    #[test]
    fn prune_targets_only_stopped_and_error() {
        let rows = [
            row("a", SandboxRowState::Running),
            row("b", SandboxRowState::Stopped),
            row("c", SandboxRowState::Error),
            row("d", SandboxRowState::Starting),
            row("e", SandboxRowState::Paused),
            // Under way: a Start and a Remove of a stopped one, a stop.
            row("f", SandboxRowState::Restarting),
            row("g", SandboxRowState::Removing),
            row("h", SandboxRowState::Stopping),
        ];
        assert_eq!(prune_candidates(&rows), vec!["b", "c"]);
    }

    #[test]
    fn prune_continues_past_failures_in_order() {
        let mut seen = Vec::new();
        let report = prune_with(vec!["a".into(), "b".into(), "c".into()], |n| {
            seen.push(n.to_string());
            if n == "b" {
                Err(ApiError::new(ApiErrorCode::Conflict, "busy"))
            } else {
                Ok(())
            }
        });
        assert_eq!(seen, vec!["a", "b", "c"], "sequential, none skipped");
        assert_eq!(report.removed, vec!["a", "c"]);
        assert_eq!(report.failed.len(), 1);
        assert_eq!(report.failed[0].name, "b");
        assert_eq!(report.failed[0].error.code, ApiErrorCode::Conflict);
    }

    #[test]
    fn client_errors_map_to_api_codes() {
        use nanosb_client::Error;
        use nanosb_protocol::{ErrorCode, ProtocolError};
        let nf = Error::Protocol(ProtocolError::new(ErrorCode::NotFound, "x"));
        assert_eq!(ApiError::from(nf).code, ApiErrorCode::NotFound);
        let st = Error::Protocol(ProtocolError::new(ErrorCode::InvalidState, "x"));
        assert_eq!(ApiError::from(st).code, ApiErrorCode::Conflict);
        assert_eq!(
            ApiError::from(Error::connect("no socket")).code,
            ApiErrorCode::RuntimeUnavailable
        );
        assert_eq!(
            ApiError::from(Error::Unsupported("pause".into())).code,
            ApiErrorCode::Unsupported
        );
    }

    /// A guest call on a paused sandbox is refused before it is sent; one
    /// that runs, or a runtime that does not say, goes on.
    #[test]
    fn guest_calls_are_refused_while_paused() {
        use nanosb_client::testserver::FakeHelper;
        for (paused, refused) in [
            (r#","paused":true"#, true),
            (r#","paused":false"#, false),
            ("", false),
        ] {
            let h = FakeHelper::start();
            h.push_script(&format!(
                r#"{{"type":"sandbox","name":"box","state":"running","image":"i","labels":{{}}{paused}}}"#
            ));
            let client = SandboxClient::connect(h.path()).unwrap();
            let r = refuse_paused(&client, "box", "open its files");
            assert_eq!(r.is_err(), refused);
            if let Err(e) = r {
                assert_eq!(e.code, ApiErrorCode::Conflict);
                assert_eq!(e.message, "box is paused. Resume it to open its files.");
            }
        }
    }

    #[test]
    fn action_deserializes_from_lowercase_names() {
        let a: SandboxAction = serde_json::from_str("\"restart\"").unwrap();
        assert_eq!(a, SandboxAction::Restart);
        assert!(serde_json::from_str::<SandboxAction>("\"explode\"").is_err());
    }
}
