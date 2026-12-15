//! Sandboxes view commands: list, per-sandbox actions, prune, metrics
//! subscription and visibility reporting. All protocol calls are blocking, so
//! each runs on `spawn_blocking`.

use nanosb_client::SandboxClient;
use nanosb_host::supervisor::client::SupervisorClient;
use tauri::{AppHandle, Manager, State};

use crate::dto::{PruneFailure, PruneReport, SandboxAction, SandboxRow, SandboxRowState};
use crate::error::{ApiError, ApiErrorCode};
use crate::runtime_mgr::{RuntimeMonitor, RuntimeStatus};
use crate::watchers::{rows_from_infos, Watchers};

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

/// Every sandbox the runtime owns (running or not). Also becomes the watcher's
/// baseline so later `app://sandboxes` patches apply on top of this list.
#[tauri::command]
pub async fn sandboxes_list(app: AppHandle) -> Result<Vec<SandboxRow>, ApiError> {
    blocking(move || {
        let (client, _) = connect(&app)?;
        let rows = rows_from_infos(&client.list(true)?);
        app.state::<Watchers>().set_baseline(rows.clone());
        Ok(rows)
    })
    .await
}

/// Run one lifecycle action. Pause/resume/restart require their capability.
#[tauri::command]
pub async fn sandbox_action(
    app: AppHandle,
    name: String,
    action: SandboxAction,
) -> Result<(), ApiError> {
    blocking(move || run_action(&app, &name, action)).await
}

/// One lifecycle action on `name` (blocking); also used by the Workspace's
/// `/stop`, `/restart`, `/pause`, `/resume`.
pub(crate) fn run_action(
    app: &AppHandle,
    name: &str,
    action: SandboxAction,
) -> Result<(), ApiError> {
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
    match action {
        // The panes show Stopping, then Stopped once it has (not the
        // session's end as a failure).
        SandboxAction::Stop => {
            let ((), panes) = requested_stop(app, name, false, || stop_or_force(sb.stop(false)))?;
            settle_in_background(app, name, panes);
        }
        SandboxAction::Kill => {
            let ((), panes) = requested_stop(app, name, false, || stop_or_force(sb.kill()))?;
            settle_in_background(app, name, panes);
        }
        SandboxAction::Pause => sb.pause()?,
        SandboxAction::Resume => sb.resume()?,
        SandboxAction::Restart => {
            // A restart re-uses the saved mounts: refuse up front when the
            // project clone (or another mounted path) is gone.
            let dir = nanosb_host::supervisor::sandboxes_root().join(name);
            nanosb_host::agent::check_restart_mounts(&dir)
                .map_err(|why| ApiError::new(ApiErrorCode::Conflict, why))?;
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
            let from_stopped = !state_of.is_running();
            let steps = || crate::stopping::for_restart(super::agents::now_ms(), from_stopped);
            let hooks = crate::restart::RestartHooks {
                changed: &|| super::workspace::emit(app),
                refused: &refused,
                watch_later: &watch_later,
                steps: &steps,
            };
            let ((), panes) = crate::restart::requested_restart(
                &app.state::<crate::commands::workspace::Workspace>(),
                name,
                &hooks,
                || {
                    // The panes' steps follow the restart while it runs.
                    watch_restart_steps(app, name, before.clone());
                    Ok(restarter.restart()?)
                },
            )?;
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
        SandboxAction::Remove => remove_sandbox(app, &client, name)?,
    }
    app.state::<Watchers>().nudge();
    Ok(())
}

/// [`crate::stopped::requested_stop`] in the app: the UI is told of each
/// change; a failed `stop` leaves the panes as they were (or `Stopped`
/// when the sandbox did stop). While it runs the panes' steps follow it
/// ([`watch_stop_steps`]; `saves`: the request saves a project clone once
/// the sandbox stopped: Kill, Remove, Recreate).
pub(crate) fn requested_stop<T>(
    app: &AppHandle,
    name: &str,
    saves: bool,
    stop: impl FnOnce() -> Result<T, ApiError>,
) -> Result<(T, Vec<(u32, crate::store::PaneStatus)>), ApiError> {
    let ws = app.state::<crate::commands::workspace::Workspace>();
    let root = nanosb_host::supervisor::sandboxes_root();
    let changed = || super::workspace::emit(app);
    let session_open = |id: u32| app.state::<super::pty::PtyPanes>().has_session(id);
    let settle_later = |panes| settle_in_background(app, name, panes);
    // Recorded in the sandbox once sent, so its exit reads as a plain stop
    // even after a relaunch (crate::stopped::stopped_status).
    let record = || crate::stopped::mark_requested(&root.join(name));
    let hooks = crate::stopped::StopHooks {
        changed: &changed,
        session_open: &session_open,
        settle_later: &settle_later,
        record: &record,
    };
    let stop = || {
        watch_stop_steps(app, name, saves);
        stop()
    };
    crate::stopped::requested_stop(&ws, name, &hooks, stop, || {
        crate::stopped::status_if_stopped(&root, name, true)
    })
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
            let dir = nanosb_host::supervisor::sandboxes_root().join(&name);
            let client = SupervisorClient::at(dir.clone());
            let ws = app.state::<Workspace>();
            let deadline = std::time::Instant::now() + STEPS_WAIT;
            while ws.in_transition(&name)
                && ws.owns_steps(&name, StepKind::Stop, token)
                && std::time::Instant::now() < deadline
            {
                let state = client.read_state();
                let vm = crate::stopping::vm_alive(state.as_ref());
                let answers = crate::stopping::supervisor_answers(&dir, state.as_ref());
                if let Some(id) = crate::stopping::stop_step(state.as_ref(), vm, answers, saves) {
                    let now = super::agents::now_ms();
                    if ws.advance_stopping(&name, StepKind::Stop, token, id, None, None, now) {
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
            let client =
                SupervisorClient::at(nanosb_host::supervisor::sandboxes_root().join(&name));
            let ws = app.state::<Workspace>();
            let deadline = std::time::Instant::now() + STEPS_WAIT;
            while ws.in_transition(&name)
                && ws.owns_steps(&name, StepKind::Restart, token)
                && std::time::Instant::now() < deadline
            {
                let state = client.read_state();
                let vm = crate::stopping::vm_alive(state.as_ref());
                if let Some(seen) =
                    crate::stopping::restart_step(before.as_deref(), state.as_ref(), vm)
                {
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
            let client = SupervisorClient::at(root.join(&name));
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
            let ws = app.state::<crate::commands::workspace::Workspace>();
            if crate::stopped::settle(&ws, &name, &panes, stopped) {
                super::workspace::emit(&app);
            }
        });
    if let Err(e) = spawned {
        eprintln!("nanosb-desktop: cannot wait for a sandbox to stop: {e}");
    }
}

/// Stop `name` (unless stopped) and wait for it, save its project work (a
/// pane's clone, or the clones its saved config names: auto-commit, fetch
/// back, remove), then remove it; close its panes and forget its env. On a
/// stop that times out, a failed stop or a failed save nothing is removed.
pub(crate) fn remove_sandbox(
    app: &AppHandle,
    client: &SandboxClient,
    name: &str,
) -> Result<(), ApiError> {
    use crate::commands::workspace::Workspace;
    use crate::remove::{
        save_config_clones, save_pane_work, stop_and_remove, CloneScan, ProtocolOps, STOP_WAIT,
    };
    let ws = app.state::<Workspace>();
    let pane_ids: Vec<u32> = ws
        .panes()
        .iter()
        .filter(|p| p.sandbox == name)
        .map(|p| p.id)
        .collect();
    let rows = rows_from_infos(&client.list(true)?);
    let saves = has_project_work(&ws, &rows, name);
    let label_project = rows
        .into_iter()
        .find(|r| r.name == name)
        .and_then(|r| r.project);
    // Work the agents had left elsewhere, saved under `-moved-` refs: one
    // notice per remove.
    let mut notes = Vec::new();
    let mut save = || -> Result<(), String> {
        save_pane_work(&ws, &pane_ids, &mut notes)?;
        let home = nanosb_host::supervisor::nanosb_home();
        let projects = scan_projects(&ws, label_project.as_deref());
        let referenced = ws.referenced_clones();
        // Under every clones root (`$NANOSB_HOME/clones`, and the older
        // `~/.nanosandbox/clones`).
        for i in 0..sandbox::project::clones_roots().len() {
            let clones_dir =
                |source: &std::path::Path| sandbox::project::clones_dirs(source)[i].clone();
            let scan = CloneScan {
                sandboxes_root: &home.join("sandboxes"),
                projects: &projects,
                referenced: &referenced,
                clones_dir: &clones_dir,
                sessions: &crate::reconcile::tui_session_clones,
            };
            save_config_clones(&scan, name, &mut notes)?;
        }
        Ok(())
    };
    let ops = ProtocolOps {
        client,
        forced: std::cell::Cell::new(false),
    };
    // Its panes show Stopping meanwhile (they go once it is removed).
    let removed = requested_stop(app, name, saves, || {
        stop_and_remove(&ops, name, STOP_WAIT, &mut save)
    });
    if ops.forced.get() {
        super::app::notify(app, crate::force_stop::forced_notice(name));
    }
    if let Some(notice) = removed_saved_notice(name, &notes) {
        super::app::notify(app, notice);
    }
    removed?;
    for &id in &pane_ids {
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
    (0..sandbox::project::clones_roots().len()).any(|i| {
        crate::remove::clones_of_sandbox(
            &root,
            name,
            &projects,
            &referenced,
            &|source: &std::path::Path| sandbox::project::clones_dirs(source)[i].clone(),
        )
        .map_or(true, |c| !c.is_empty())
    })
}

/// Remove one sandbox the safe way (bulk delete): see [`remove_sandbox`].
#[tauri::command]
pub async fn sandbox_stop_and_remove(app: AppHandle, name: String) -> Result<(), ApiError> {
    blocking(move || {
        let (client, _) = connect(&app)?;
        remove_sandbox(&app, &client, &name)?;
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
        let names = prune_candidates(&rows_from_infos(&client.list(true)?));
        let report = prune_with(names, |n| remove_sandbox(&app, &client, n));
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
    watchers.set_visibility(view == "sandboxes", focused);
    // A health ping on window focus.
    if focused {
        monitor.ping();
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn row(name: &str, state: SandboxRowState) -> SandboxRow {
        SandboxRow {
            name: name.into(),
            image: "img".into(),
            agent: None,
            model: None,
            state,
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

    #[test]
    fn action_deserializes_from_lowercase_names() {
        let a: SandboxAction = serde_json::from_str("\"restart\"").unwrap();
        assert_eq!(a, SandboxAction::Restart);
        assert!(serde_json::from_str::<SandboxAction>("\"explode\"").is_err());
    }
}
