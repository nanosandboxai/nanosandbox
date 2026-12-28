//! A pane whose sandbox is not running ([`PaneStatus::Stopped`]): what
//! happened, read from the sandbox's `state.json` (the supervisor's recorded
//! start failure) and, for a sandbox stopped by an older supervisor that
//! recorded none, the VM's last lines in its supervisor log.
//!
//! Panes go `Stopped` when a restore finds the sandbox stopped
//! ([`crate::persist::restore_panes`]), when opening the terminal finds it
//! not running, and when a session's stream ends because the sandbox
//! stopped ([`crate::commands::pty`]). The pane then offers Start, not
//! Reconnect ([`crate::commands::start`]). A stop the app asks for shows
//! `Stopping` first and `Stopped` once the sandbox has stopped
//! ([`requested_stop`], [`settle`]).

use std::path::Path;
use std::time::Duration;

use nanosb_host::supervisor::client::{SupervisorClient, ENDED_UNSEEN};
use nanosb_host::supervisor::{SandboxState, SupervisorState};

use crate::commands::workspace::Workspace;
use crate::dto::LastRun;
use crate::error::ApiError;
use crate::store::PaneStatus;

/// Log lines searched for the VM's last words.
const LOG_LINES: usize = 200;
/// VM lines quoted as the reason.
const QUOTED: usize = 2;

/// How long a session whose stream ended waits for its sandbox to stop
/// before it is shown as a dropped terminal.
pub const STOP_GRACE: Duration = Duration::from_secs(5);

/// How long a stop the app asked for is waited for before its panes say it
/// is still under way, and its row offers Kill (`activity::OVERDUE`): a normal
/// stop's longest time on this OS plus a margin, so one is never "taking
/// longer than usual" (macOS, Linux: flush 15 s + the VM's end 10 s + 5 s =
/// 30 s; Windows: + the workspace's save, 20 s without progress, 50 s; a
/// save that moves on for longer is marked, as Remove then waits for it).
pub const REQUESTED_STOP_GRACE: Duration =
    Duration::from_secs(nanosb_protocol::exec_v2::stop_budget_secs(cfg!(windows)) + 5);

/// What [`requested_stop`] needs from the app.
pub struct StopHooks<'a> {
    /// Tell the UI the workspace changed.
    pub changed: &'a dyn Fn(),
    /// Whether pane `id`'s terminal session is still open (its stream has
    /// not ended).
    pub session_open: &'a dyn Fn(u32) -> bool,
    /// Panes a failed request leaves `Stopping`: wait for the sandbox and
    /// [`settle`] them.
    pub settle_later: &'a dyn Fn(Vec<(u32, PaneStatus)>),
    /// Record in the sandbox that the app asked for its stop
    /// ([`mark_requested`]), unless `stop` already did when the sandbox took
    /// it ([`crate::acting::StopTaken`]): called once the request was sent,
    /// or when it failed but the sandbox stopped anyway.
    pub record: &'a dyn Fn(),
}

/// A pane of the sandbox that [`Workspace::begin_stopping`] returns but did
/// not mark: its session had already ended (Exited, Disconnected, a dropped
/// terminal). It changes only once the sandbox has stopped.
fn idle(before: &PaneStatus) -> bool {
    matches!(before, PaneStatus::Exited { .. } | PaneStatus::Error { .. })
}

/// Counts a stop as under way until it ends, even if it panics.
struct InFlight<'a> {
    ws: &'a Workspace,
    sandbox: &'a str,
    ended: bool,
}

impl InFlight<'_> {
    /// The stop ended: how many others are still under way.
    fn end(mut self) -> usize {
        self.ended = true;
        self.ws.stop_ended(self.sandbox)
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        if !self.ended {
            self.ws.stop_ended(self.sandbox);
        }
    }
}

/// A stop the app asked for (Stop, Kill, Remove, Recreate, `/stop`,
/// `/kill`): `sandbox`'s panes with a live session show `Stopping`
/// ([`Workspace::begin_stopping`]) and the UI is told before `stop` is
/// sent, so the session's end it causes is never shown as a failure. On
/// success the request is recorded and the panes (those without a session
/// too) are returned for [`settle`] (a pane that goes away with its sandbox
/// needs none). If `stop` fails the error is returned for the caller to
/// report, and the panes show `stopped_now()` when the sandbox did stop
/// (recorded as requested too); else each marked pane gets its earlier
/// status back (Live for one whose terminal finished attaching meanwhile),
/// unless its session already ended (the VM began to exit: nothing would
/// watch it) or another stop of the sandbox is under way: those stay
/// `Stopping` and go to `settle_later`. Panes without a session are left
/// as they were.
pub fn requested_stop<T>(
    ws: &Workspace,
    sandbox: &str,
    hooks: &StopHooks<'_>,
    stop: impl FnOnce() -> Result<T, ApiError>,
    stopped_now: impl FnOnce() -> Option<PaneStatus>,
) -> Result<(T, Vec<(u32, PaneStatus)>), ApiError> {
    let panes = ws.begin_stopping(sandbox);
    let in_flight = InFlight {
        ws,
        sandbox,
        ended: false,
    };
    if panes.iter().any(|(_, before)| !idle(before)) {
        (hooks.changed)();
    }
    let result = stop();
    let others = in_flight.end();
    let e = match result {
        Ok(v) => {
            (hooks.record)();
            return Ok((v, panes));
        }
        Err(e) => e,
    };
    if let Some(now) = stopped_now() {
        (hooks.record)();
        if settle_to(ws, &panes, &now) {
            (hooks.changed)();
        }
        return Err(e);
    }
    let marked = panes.into_iter().filter(|(_, before)| !idle(before));
    let attaching = |before: &PaneStatus| matches!(before, PaneStatus::Loading { .. });
    let (restore, later): (Vec<_>, Vec<_>) = marked
        .partition(|(id, before)| others == 0 && (attaching(before) || (hooks.session_open)(*id)));
    let restored = ws.end_stopping(&restore, |before| before.clone());
    // An attaching pane whose open finished meanwhile is Live.
    let live: Vec<_> = restore
        .iter()
        .filter(|(id, before)| attaching(before) && (hooks.session_open)(*id))
        .cloned()
        .collect();
    let attached = live
        .iter()
        .any(|(id, before)| ws.replace_status(*id, before, PaneStatus::Connected));
    if restored || attached {
        (hooks.changed)();
    }
    if !later.is_empty() {
        (hooks.settle_later)(later);
    }
    Err(e)
}

/// The panes of a stop show `next`: the marked ones still `Stopping`, the
/// unmarked ones ([`idle`]) still as they were.
fn settle_to(ws: &Workspace, panes: &[(u32, PaneStatus)], next: &PaneStatus) -> bool {
    let (unmarked, marked): (Vec<_>, Vec<_>) =
        panes.iter().cloned().partition(|(_, before)| idle(before));
    let mut changed = ws.end_stopping(&marked, |_| next.clone());
    for (id, before) in &unmarked {
        changed |= ws.replace_status(*id, before, next.clone());
    }
    changed
}

/// The words of the status a requested stop still under way after
/// [`REQUESTED_STOP_GRACE`] leaves ([`settle`], [`is_still_stopping`]).
const STILL_STOPPING: &str = " is still stopping after ";

/// Whether `status` is the one [`settle`] leaves for a stop still under
/// way: the session's later end does not change it.
pub fn is_still_stopping(status: &PaneStatus) -> bool {
    matches!(status, PaneStatus::Error { msg } if msg.contains(STILL_STOPPING) && msg.ends_with(" s."))
}

/// A requested stop was sent and waited for: its panes show `stopped`
/// (the sandbox stopped); with none, the marked ones say it is still
/// stopping after [`REQUESTED_STOP_GRACE`] and the unmarked ones stay as
/// they were. `true` when any changed.
pub fn settle(
    ws: &Workspace,
    sandbox: &str,
    panes: &[(u32, PaneStatus)],
    stopped: Option<PaneStatus>,
) -> bool {
    match stopped {
        Some(next) => settle_to(ws, panes, &next),
        None => {
            let next = PaneStatus::Error {
                msg: format!(
                    "{sandbox}{STILL_STOPPING}{} s.",
                    REQUESTED_STOP_GRACE.as_secs()
                ),
            };
            ws.end_stopping(panes, |_| next.clone())
        }
    }
}

/// The `Stopped` status for `sandbox` (under `sandboxes_root`) when it is
/// not running; `None` while it runs (or is starting). `requested`: the app
/// asked for the stop (see [`status`]).
pub fn status_if_stopped(
    sandboxes_root: &Path,
    sandbox: &str,
    requested: bool,
) -> Option<PaneStatus> {
    let dir = nanosb_protocol::dir_of(sandboxes_root, sandbox);
    if !dir.is_dir() {
        return Some(PaneStatus::Stopped {
            code: None,
            failed: true,
            reason: Some(format!("{sandbox} no longer exists.")),
            startable: false,
        });
    }
    let start = startable(&dir);
    let client = SupervisorClient::at(dir.clone());
    if client.is_running() {
        return None;
    }
    let state = client.settled_state();
    let requested = requested || was_requested(&dir, state.as_ref());
    if let Some(unseen) = unseen(state.as_ref(), start, requested) {
        return Some(with_way_out(&dir, unseen));
    }
    let status = status(
        state.as_ref(),
        None,
        &vm_lines(sandboxes_root, sandbox),
        start,
        requested,
    );
    Some(with_way_out(&dir, status))
}

/// `status` of the sandbox in `dir` with what the user has to do before it can be
/// started, where that is known: nothing else says why there is no Start.
fn with_way_out(dir: &Path, mut status: PaneStatus) -> PaneStatus {
    if let PaneStatus::Stopped { reason, .. } = &mut status {
        if let Err(why) = nanosb_host::agent::refuse_relative_paths(dir) {
            *reason = Some(why);
        }
    }
    status
}

/// The file in a sandbox's folder recording a stop the app asked for:
/// the `started_at` of the run it stopped ([`mark_requested`]).
pub const STOP_REQUEST_FILE: &str = "desktop-stop-requested";

/// Record that the app asked the sandbox in `dir` to stop (Stop, Kill, …),
/// for the run its `state.json` shows now, so its exit reads as a plain stop
/// even after a relaunch ([`stopped_status`]). Best effort.
pub fn mark_requested(dir: &Path) {
    let Some(state) = SupervisorClient::at(dir.to_path_buf()).read_state() else {
        return;
    };
    if let Err(e) = std::fs::write(dir.join(STOP_REQUEST_FILE), state.started_at) {
        eprintln!("nanosb-desktop: cannot record a stop request: {e}");
    }
}

/// The run (`started_at`) the sandbox in `dir` was last asked to stop by the
/// app ([`mark_requested`]), and how long ago.
pub fn asked_to_stop(dir: &Path) -> Option<(String, Duration)> {
    let file = dir.join(STOP_REQUEST_FILE);
    let run = std::fs::read_to_string(&file).ok()?;
    let age = std::fs::metadata(&file)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .unwrap_or_default();
    (!run.is_empty()).then_some((run, age))
}

/// Whether the app asked for the stop that ended `state`'s run: the record
/// [`mark_requested`] wrote names that run (a later run, started from the
/// TUI or CLI, is not covered by it).
fn was_requested(dir: &Path, state: Option<&SupervisorState>) -> bool {
    let Some(state) = state else { return false };
    std::fs::read_to_string(dir.join(STOP_REQUEST_FILE))
        .is_ok_and(|run| !run.is_empty() && run == state.started_at)
}

/// Whether the stopped sandbox in `dir` can be started again: it once ran
/// (its supervisor wrote `deploy.json`) and every mount in it still exists
/// (`nanosb_host::agent::check_restart_mounts`: a project clone torn down by
/// a failed create or a kill refuses the restart). Start is offered only then.
pub fn startable(dir: &Path) -> bool {
    dir.join("deploy.json").is_file() && nanosb_host::agent::check_restart_mounts(dir).is_ok()
}

/// [`status_if_stopped`] polled until the sandbox stops or `grace` ends.
pub fn wait_stopped(
    sandboxes_root: &Path,
    sandbox: &str,
    grace: Duration,
    requested: bool,
) -> Option<PaneStatus> {
    // And as long as a save of its work moves on (Windows).
    let mut wait = nanosb_host::supervisor::save_progress::StopWait::new(grace);
    let dir = nanosb_protocol::dir_of(sandboxes_root, sandbox);
    loop {
        if let Some(s) = status_if_stopped(sandboxes_root, sandbox, requested) {
            return Some(s);
        }
        if wait.over(&dir) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// What the end of the stopping run of `sandbox` has to say that `told`, its notices
/// until then, did not have (where its work was saved, what stayed on its disk).
/// Waits for that end as [`wait_stopped`] does. Nothing once another run began.
pub fn stop_notices(
    sandboxes_root: &Path,
    sandbox: &str,
    told: Option<SupervisorState>,
    grace: Duration,
) -> Vec<String> {
    let Some(told) = told else { return Vec::new() };
    if wait_stopped(sandboxes_root, sandbox, grace, true).is_none() {
        return Vec::new();
    }
    let dir = nanosb_protocol::dir_of(sandboxes_root, sandbox);
    let now = SupervisorClient::at(dir).read_state();
    let now = now.filter(|now| now.started_at == told.started_at);
    let all = now.map(|now| now.notices).unwrap_or_default();
    all.into_iter()
        .filter(|n| !told.notices.contains(n))
        .collect()
}

/// The `Stopped` status of a sandbox known to be stopped (a restore's probe
/// said so, with its exit `code`).
pub fn stopped_status(sandboxes_root: &Path, sandbox: &str, code: Option<i32>) -> PaneStatus {
    let dir = nanosb_protocol::dir_of(sandboxes_root, sandbox);
    let start = startable(&dir);
    let client = SupervisorClient::at(dir.clone());
    let state = client.settled_state();
    let requested = was_requested(&dir, state.as_ref());
    if let Some(unseen) = unseen(state.as_ref(), start, requested) {
        return with_way_out(&dir, unseen);
    }
    let status = status(
        state.as_ref(),
        code,
        &vm_lines(sandboxes_root, sandbox),
        start,
        requested,
    );
    with_way_out(&dir, status)
}

/// The status of a run whose supervisor went without a word (the computer restarted,
/// or it was killed), else `None`. Its 255 is no exit code and the log's last lines
/// are no reason, so neither is shown; only a start that was cut off is a failure.
fn unseen(state: Option<&SupervisorState>, startable: bool, requested: bool) -> Option<PaneStatus> {
    let state = state.filter(|s| s.ended_unseen)?;
    // One that was asked to stop was stopped: a plain stop.
    let requested = requested || state.stop_asked;
    Some(PaneStatus::Stopped {
        code: None,
        failed: !requested && state.state == SandboxState::Error,
        reason: (!requested).then(|| ENDED_UNSEEN.to_string()),
        startable,
    })
}

/// What a stopped sandbox's `state` (and its VM's last `vm_lines`) say:
/// a recorded start failure; an `error` state; a non-zero exit with the
/// VM's last lines; else a plain stop. `code` is used when the state has
/// none; `startable` as [`startable`] found it. `requested`: the app asked
/// for the stop (Stop, Kill, …): the exit a stop or kill causes (137, 143,
/// an `error` state) is then a plain stop; only a recorded start failure
/// counts.
pub fn status(
    state: Option<&SupervisorState>,
    code: Option<i32>,
    vm_lines: &[String],
    startable: bool,
    requested: bool,
) -> PaneStatus {
    let code = state.and_then(|s| s.exit_code).or(code);
    if let Some(f) = state.and_then(|s| s.failure.as_ref()) {
        return PaneStatus::Stopped {
            code,
            failed: true,
            reason: Some(f.reason.clone()),
            startable,
        };
    }
    let errored = !requested && state.is_some_and(|s| s.state == SandboxState::Error);
    let abnormal = errored || (!requested && code.is_some_and(|c| c != 0));
    let quoted = &vm_lines[vm_lines.len().saturating_sub(QUOTED)..];
    let reason = (abnormal && !quoted.is_empty()).then(|| {
        let exit = match code {
            Some(c) => format!("the VM exited (code {c})"),
            None => "the VM exited".to_string(),
        };
        format!("{exit}: {}", quoted.join("; "))
    });
    PaneStatus::Stopped {
        code,
        failed: errored || reason.is_some(),
        reason,
        startable,
    }
}

/// The last run of `sandbox` (under `sandboxes_root`) for the Sandboxes
/// drawer's Last run card: `None` while it runs or starts, and when it has
/// no readable `state.json` (never ran, or no such sandbox). Failed and
/// reason are read as a stopped pane's ([`status`]). `stopped_ms` is
/// `exited_at_ms`, else (an older supervisor) `state.json`'s modification
/// time; of a run whose supervisor was killed, the last word in its files, as
/// everywhere else ([`SupervisorClient::settled_state`]).
pub fn last_run(sandboxes_root: &Path, sandbox: &str) -> Result<Option<LastRun>, ApiError> {
    crate::commands::logs::check_sandbox_name(sandbox)?;
    let dir = nanosb_protocol::dir_of(sandboxes_root, sandbox);
    let client = SupervisorClient::at(dir.clone());
    if client.is_running() {
        return Ok(None);
    }
    let Some(state) = client.settled_state() else {
        return Ok(None);
    };
    let stopped_ms = state.exited_at_ms.or_else(|| {
        let modified = std::fs::metadata(dir.join("state.json"))
            .ok()?
            .modified()
            .ok()?;
        let since = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
        u64::try_from(since.as_millis()).ok()
    });
    let requested = was_requested(&dir, Some(&state));
    let said = unseen(Some(&state), false, requested).unwrap_or_else(|| {
        let lines = vm_lines(sandboxes_root, sandbox);
        status(Some(&state), None, &lines, false, requested)
    });
    let PaneStatus::Stopped {
        code,
        failed,
        reason,
        ..
    } = said
    else {
        // `status` always reads as Stopped.
        return Ok(None);
    };
    Ok(Some(LastRun {
        started_ms: crate::watchers::parse_started_at_ms(&state.started_at),
        stopped_ms,
        exit_code: code,
        failed,
        reason,
    }))
}

/// The VM's own lines in `sandbox`'s supervisor log tail (`… [vm-<id>] <line>`).
fn vm_lines(sandboxes_root: &Path, sandbox: &str) -> Vec<String> {
    match crate::commands::logs::boot_log_tail(sandboxes_root, sandbox, LOG_LINES) {
        Ok(lines) => lines.iter().filter_map(|l| vm_line(l)).collect(),
        Err(e) => {
            eprintln!(
                "nanosb-desktop: cannot read the log of {sandbox}: {}",
                e.message
            );
            Vec::new()
        }
    }
}

/// The VM's line in a supervisor log line, as the supervisor keeps it
/// (`src/supervisor/vm_log.rs`).
pub fn vm_line(log_line: &str) -> Option<String> {
    let at = log_line.find("[vm-")?;
    let rest = &log_line[at + 4..];
    let end = rest.find("] ")?;
    let line = rest[end + 2..].trim();
    (!line.is_empty()).then(|| line.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::workspace::Workspace;
    use crate::store::NewPane;
    use nanosb_host::supervisor::StartFailure;
    use std::cell::Cell;

    fn state(
        s: SandboxState,
        exit_code: Option<i32>,
        failure: Option<StartFailure>,
    ) -> SupervisorState {
        SupervisorState {
            sandbox_name: "box".into(),
            state: s,
            pid: None,
            exit_code,
            started_at: "t".into(),
            config_hash: "h".into(),
            exited_at_ms: Some(1),
            supervisor_pid: None,
            supervisor_created: None,
            boot: None,
            failure,
            workload_ended: false,
            notices: Vec::new(),
            exec_ready: false,
            ending: false,
            ended_unseen: false,
            stop_asked: false,
        }
    }

    const LOG: &str = "2026-12-11T20:06:21.490148Z  INFO runtime::runtime::libkrun: [vm-e4799a41] nanosb-seatbelt: confinement applied
2026-12-11T20:06:21.493067Z  INFO runtime::runtime::libkrun: [vm-e4799a41] Couldn't find or load libkrunfw.5.dylib
2026-12-11T20:06:21.493093Z  INFO runtime::runtime::libkrun: [vm-e4799a41] internal-boot-vm: configure_and_start_vm failed: krun_start_enter failed with code -2
2026-12-11T20:06:49.753810Z  INFO nanosb_cli::supervisor: VM exited for sandbox 'claude-ad31f10c'
";

    /// The Sandboxes drawer's Last run card: started, stopped and exit code
    /// from `state.json`, and the recorded failure as the reason. A state
    /// from a supervisor that wrote no `exited_at_ms` takes `state.json`'s
    /// modification time; a running sandbox (or none) has no last run.
    #[test]
    fn last_run_facts_for_a_stopped_sandbox() {
        let root = tempfile::tempdir().unwrap();
        let write = |name: &str, json: String| {
            let dir = root.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("state.json"), json).unwrap();
        };
        write(
            "failed",
            r#"{"sandbox_name":"failed","state":"error","pid":null,"exit_code":1,"started_at":"2026-12-16T09:00:00Z","config_hash":"h","exited_at_ms":1797415211000,"supervisor_pid":null,"failure":{"phase":"guest","reason":"the VM exited (code 1): Couldn't find or load libkrunfw.5.dylib"}}"#.into(),
        );
        assert_eq!(
            last_run(root.path(), "failed").unwrap(),
            Some(LastRun {
                started_ms: Some(1_797_411_600_000),
                stopped_ms: Some(1_797_415_211_000),
                exit_code: Some(1),
                failed: true,
                reason: Some(
                    "the VM exited (code 1): Couldn't find or load libkrunfw.5.dylib".into()
                ),
            })
        );

        // A plain stop by an older supervisor: no exited_at_ms → the file's
        // modification time; no reason.
        write(
            "old",
            r#"{"sandbox_name":"old","state":"stopped","pid":null,"exit_code":0,"started_at":"2026-12-16T09:00:00Z","config_hash":"h","supervisor_pid":null}"#.into(),
        );
        let mtime = std::fs::metadata(root.path().join("old/state.json"))
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let old = last_run(root.path(), "old").unwrap().unwrap();
        assert_eq!(old.stopped_ms, Some(mtime));
        assert_eq!(old.exit_code, Some(0));
        assert!(!old.failed);
        assert_eq!(old.reason, None);
        assert_eq!(old.started_ms, Some(1_797_411_600_000));

        // Running (owned by this live process): no last run.
        write(
            "live",
            format!(
                r#"{{"sandbox_name":"live","state":"running","pid":1,"exit_code":null,"started_at":"2026-12-16T09:00:00Z","config_hash":"h","supervisor_pid":{}}}"#,
                std::process::id()
            ),
        );
        assert_eq!(last_run(root.path(), "live").unwrap(), None);
        // No state.json, or no such sandbox: nothing to show.
        std::fs::create_dir_all(root.path().join("bare")).unwrap();
        assert_eq!(last_run(root.path(), "bare").unwrap(), None);
        assert_eq!(last_run(root.path(), "gone").unwrap(), None);
        // A path is refused.
        assert!(last_run(root.path(), "../x").is_err());
    }

    /// A `state.json` that still says running or starting (its supervisor
    /// died without writing a terminal state) is told as everywhere else: over,
    /// at the last word in its files; nobody knows how.
    #[test]
    fn last_run_of_a_dead_supervisor_ended_unseen() {
        let root = tempfile::tempdir().unwrap();
        for (name, st) in [("stale", "running"), ("boot", "starting")] {
            let dir = root.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::create_dir_all(dir.join("logs")).unwrap();
            std::fs::write(dir.join("logs/supervisor.log"), LOG).unwrap();
            // No supervisor_pid: nothing answers, so it is not running.
            std::fs::write(
                dir.join("state.json"),
                format!(
                    r#"{{"sandbox_name":"{name}","state":"{st}","pid":null,"exit_code":null,"started_at":"2026-12-16T09:00:00Z","config_hash":"h","supervisor_pid":null}}"#
                ),
            )
            .unwrap();
            let run = last_run(root.path(), name).unwrap().unwrap();
            let settled = SupervisorClient::at(dir).settled_state().unwrap();
            assert_eq!(run.stopped_ms, settled.exited_at_ms, "{name}");
            assert!(run.stopped_ms.is_some(), "{name}");
            // Not "the VM exited (code 255): <its last line>".
            assert_eq!(run.exit_code, None, "{name}");
            assert_eq!(run.failed, st == "starting", "{name}");
            assert_eq!(run.reason.as_deref(), Some(ENDED_UNSEEN), "{name}");
            let pane = PaneStatus::Stopped {
                code: None,
                failed: st == "starting",
                reason: Some(ENDED_UNSEEN.into()),
                startable: false,
            };
            assert_eq!(
                status_if_stopped(root.path(), name, false).as_ref(),
                Some(&pane)
            );
            assert_eq!(stopped_status(root.path(), name, Some(255)), pane);
            // A Kill that the app asked for ends it so, too.
            let killed = PaneStatus::Stopped {
                code: None,
                failed: false,
                reason: None,
                startable: false,
            };
            assert_eq!(status_if_stopped(root.path(), name, true), Some(killed));
            assert_eq!(run.started_ms, Some(1_797_411_600_000), "{name}");
        }
    }

    /// A supervisor that died during a stop that was asked for, from anywhere:
    /// a plain stop, also of a sandbox that was starting.
    #[test]
    fn a_dead_supervisor_that_was_stopping_is_a_plain_stop() {
        let root = tempfile::tempdir().unwrap();
        for (name, st) in [("stop", "running"), ("boot", "starting")] {
            let dir = root.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("state.json"),
                format!(
                    r#"{{"sandbox_name":"{name}","state":"{st}","pid":null,"exit_code":null,"started_at":"2026-12-16T09:00:00Z","config_hash":"h","supervisor_pid":null,"ending":true,"stop_asked":true}}"#
                ),
            )
            .unwrap();
            let run = last_run(root.path(), name).unwrap().unwrap();
            assert_eq!(
                (run.exit_code, run.failed, run.reason),
                (None, false, None),
                "{name}"
            );
        }
    }

    #[test]
    fn the_vm_lines_are_read_from_the_supervisor_log() {
        let lines: Vec<String> = LOG.lines().filter_map(vm_line).collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[1], "Couldn't find or load libkrunfw.5.dylib");
        assert_eq!(vm_line("INFO nanosb_cli::supervisor: VM exited"), None);
    }

    #[test]
    fn a_recorded_start_failure_is_the_reason() {
        let s = state(
            SandboxState::Error,
            Some(1),
            Some(StartFailure {
                phase: "guest".into(),
                reason: "the VM exited (code 1) before its guest agent answered: Couldn't find or load libkrunfw.5.dylib".into(), disk_damaged: None }),
        );
        assert_eq!(
            status(Some(&s), None, &[], true, false),
            PaneStatus::Stopped {
                code: Some(1),
                failed: true,
                reason: Some("the VM exited (code 1) before its guest agent answered: Couldn't find or load libkrunfw.5.dylib".into()),
                startable: true,
            }
        );
    }

    /// The evidence sandbox: an older supervisor wrote `stopped` exit 1 with
    /// no failure; the VM's last log lines say why.
    #[test]
    fn an_older_stopped_state_with_a_failing_vm_quotes_its_log() {
        let lines: Vec<String> = LOG.lines().filter_map(vm_line).collect();
        let s = state(SandboxState::Stopped, Some(1), None);
        let PaneStatus::Stopped {
            code,
            failed,
            reason,
            ..
        } = status(Some(&s), None, &lines, true, false)
        else {
            panic!("not stopped");
        };
        assert_eq!(code, Some(1));
        assert!(failed);
        assert_eq!(
            reason.as_deref(),
            Some("the VM exited (code 1): Couldn't find or load libkrunfw.5.dylib; internal-boot-vm: configure_and_start_vm failed: krun_start_enter failed with code -2")
        );
    }

    #[test]
    fn a_normal_stop_is_plain() {
        let lines: Vec<String> = LOG.lines().filter_map(vm_line).collect();
        let s = state(SandboxState::Stopped, Some(0), None);
        assert_eq!(
            status(Some(&s), None, &lines, true, false),
            PaneStatus::Stopped {
                code: Some(0),
                failed: false,
                reason: None,
                startable: true
            }
        );
        // No state file: the probe's code is used.
        assert_eq!(
            status(None, Some(0), &[], true, false),
            PaneStatus::Stopped {
                code: Some(0),
                failed: false,
                reason: None,
                startable: true
            }
        );
    }

    /// The real case: the supervisor stopped the VM on request and tore it
    /// down (`state.json` stopped, exit 0, no failure) with the VM's own
    /// shutdown lines in its log: a plain stop, never failed.
    #[test]
    fn an_exit_0_with_no_failure_record_is_never_failed() {
        let lines = vec!["reboot: Power down".to_string()];
        let s = state(SandboxState::Stopped, Some(0), None);
        assert!(matches!(
            status(Some(&s), None, &lines, true, false),
            PaneStatus::Stopped {
                failed: false,
                reason: None,
                ..
            }
        ));
    }

    /// A stop the app asked for that the supervisor escalated to a kill
    /// (or a Kill): exit 137 / 143, even an `error` state, with the VM's
    /// last lines in the log, is a plain stop, never "the VM exited (code
    /// 137)". A recorded start failure still counts. Unrequested exits keep
    /// the rule.
    #[test]
    fn a_requested_stop_that_ends_in_a_kill_is_not_failed() {
        let lines = vec!["reboot: Power down".to_string()];
        for code in [137, 143] {
            let s = state(SandboxState::Stopped, Some(code), None);
            assert_eq!(
                status(Some(&s), None, &lines, true, true),
                PaneStatus::Stopped {
                    code: Some(code),
                    failed: false,
                    reason: None,
                    startable: true,
                }
            );
            // Unrequested: as before, failed with the VM's lines.
            assert!(matches!(
                status(Some(&s), None, &lines, true, false),
                PaneStatus::Stopped {
                    failed: true,
                    reason: Some(_),
                    ..
                }
            ));
        }
        let errored = state(SandboxState::Error, Some(137), None);
        assert!(matches!(
            status(Some(&errored), None, &lines, true, true),
            PaneStatus::Stopped {
                failed: false,
                reason: None,
                ..
            }
        ));
        assert!(matches!(
            status(Some(&errored), None, &[], true, false),
            PaneStatus::Stopped { failed: true, .. }
        ));
        let recorded = state(
            SandboxState::Error,
            Some(1),
            Some(StartFailure {
                phase: "guest".into(),
                reason: "the guest agent never answered".into(),
                disk_damaged: None,
            }),
        );
        assert!(matches!(
            status(Some(&recorded), None, &lines, true, true),
            PaneStatus::Stopped {
                failed: true,
                reason: Some(_),
                ..
            }
        ));
    }

    /// The wait a requested stop uses reads the state the same way.
    #[test]
    fn the_wait_after_a_requested_stop_is_not_failed() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("box");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("state.json"),
            serde_json::to_string(&state(SandboxState::Error, Some(137), None)).unwrap(),
        )
        .unwrap();
        assert!(matches!(
            wait_stopped(root.path(), "box", Duration::from_millis(100), true),
            Some(PaneStatus::Stopped {
                failed: false,
                reason: None,
                ..
            })
        ));
        assert!(matches!(
            status_if_stopped(root.path(), "box", false),
            Some(PaneStatus::Stopped { failed: true, .. })
        ));
    }

    fn ws_with(panes: &[(&str, PaneStatus)]) -> (Workspace, Vec<u32>) {
        let ws = Workspace::default();
        let ids = panes
            .iter()
            .map(|(sandbox, status)| {
                let id = ws.add(
                    NewPane {
                        sandbox: sandbox.to_string(),
                        ..NewPane::default()
                    },
                    None,
                );
                ws.set_status(id, status.clone());
                id
            })
            .collect();
        (ws, ids)
    }

    fn status_of(ws: &Workspace, id: u32) -> PaneStatus {
        ws.snapshot()
            .panes
            .into_iter()
            .find(|p| p.id == id)
            .unwrap()
            .status
    }

    fn plain() -> PaneStatus {
        PaneStatus::Stopped {
            code: Some(0),
            failed: false,
            reason: None,
            startable: true,
        }
    }

    /// Stop (and Kill, Remove, Recreate, `/stop`, `/kill`): the sandbox's
    /// panes show `Stopping` before the request is sent, and the UI is told.
    /// A pane of another sandbox, or one already stopped, is left alone.
    #[test]
    fn a_requested_stop_shows_stopping_before_it_is_sent() {
        let (ws, ids) = ws_with(&[
            ("box", PaneStatus::Connected),
            ("other", PaneStatus::Connected),
            ("box", plain()),
        ]);
        let told = Cell::new(0);
        let changed = || told.set(told.get() + 1);
        let (sent, panes) = requested_stop(
            &ws,
            "box",
            &StopHooks {
                changed: &changed,
                ..QUIET
            },
            || {
                assert_eq!(status_of(&ws, ids[0]), PaneStatus::Stopping);
                assert_eq!(told.get(), 1, "the UI saw Stopping first");
                Ok("sent")
            },
            || None,
        )
        .unwrap();
        assert_eq!(sent, "sent");
        assert_eq!(panes, vec![(ids[0], PaneStatus::Connected)]);
        assert_eq!(status_of(&ws, ids[0]), PaneStatus::Stopping);
        assert_eq!(status_of(&ws, ids[1]), PaneStatus::Connected);
        assert_eq!(status_of(&ws, ids[2]), plain());

        // The sandbox stopped: Stopped (as its state says), told once more.
        assert!(settle(&ws, "box", &panes, Some(plain())));
        assert_eq!(status_of(&ws, ids[0]), plain());
    }

    /// A normal stop is never "still stopping": the grace is its longest time on
    /// this OS (Windows' workspace sync, the guest's flush, the VM's end) and a
    /// margin, and within what `nanosb apply` and Remove wait for a stop.
    #[test]
    fn the_grace_covers_a_normal_stop() {
        use nanosb_protocol::exec_v2::{
            stop_budget_secs, FLUSH_WITHIN_SECS, VM_END_SECS, WORKSPACE_SAVE_IDLE_SECS,
        };
        let sync = if cfg!(windows) {
            WORKSPACE_SAVE_IDLE_SECS
        } else {
            0
        };
        let grace = REQUESTED_STOP_GRACE.as_secs();
        assert!(grace > sync + FLUSH_WITHIN_SECS + VM_END_SECS, "{grace} s");
        assert!(grace > stop_budget_secs(cfg!(windows)));
        assert!(grace <= nanosb_host::apply::STOP_WAIT_SECS);
        assert_eq!(crate::activity::OVERDUE, REQUESTED_STOP_GRACE);
        assert_eq!(grace, if cfg!(windows) { 50 } else { 30 });
    }

    /// A stop that is still under way after the grace: the pane says so
    /// (its terminal is gone), not a silent `Stopping` forever.
    #[test]
    fn a_stop_that_outlasts_the_grace_says_so() {
        let (ws, ids) = ws_with(&[("box", PaneStatus::Connected)]);
        let (_, panes) = requested_stop(&ws, "box", &QUIET, || Ok(()), || None).unwrap();
        assert!(settle(&ws, "box", &panes, None));
        let PaneStatus::Error { msg } = status_of(&ws, ids[0]) else {
            panic!("not an error");
        };
        // It says what is known: the stop is not done (not that the terminal closed).
        let grace = REQUESTED_STOP_GRACE.as_secs();
        assert_eq!(msg, format!("box is still stopping after {grace} s."));
        // A pane changed meanwhile (closed, recreated) is not touched.
        let (ws, ids) = ws_with(&[("box", PaneStatus::Connected)]);
        let (_, panes) = requested_stop(&ws, "box", &QUIET, || Ok(()), || None).unwrap();
        ws.set_status(
            ids[0],
            PaneStatus::Loading {
                step: "Booting".into(),
            },
        );
        assert!(!settle(&ws, "box", &panes, Some(plain())));
        assert!(matches!(status_of(&ws, ids[0]), PaneStatus::Loading { .. }));
    }

    /// The stop request failed: the panes get their status back (the
    /// caller reports the error), or `Stopped` when the sandbox did stop.
    #[test]
    fn a_failed_stop_request_restores_the_panes() {
        let (ws, ids) = ws_with(&[("box", PaneStatus::Connected)]);
        let told = Cell::new(0);
        let changed = || told.set(told.get() + 1);
        let err = requested_stop(
            &ws,
            "box",
            &StopHooks {
                changed: &changed,
                ..QUIET
            },
            || Err::<(), _>(ApiError::internal("refused")),
            || None,
        )
        .unwrap_err();
        assert_eq!(err.message, "refused");
        assert_eq!(status_of(&ws, ids[0]), PaneStatus::Connected);
        assert_eq!(told.get(), 2, "Stopping, then the restore");

        let (ws, ids) = ws_with(&[("box", PaneStatus::Connected)]);
        requested_stop(
            &ws,
            "box",
            &QUIET,
            || Err::<(), _>(ApiError::internal("save failed")),
            || Some(plain()),
        )
        .unwrap_err();
        assert_eq!(status_of(&ws, ids[0]), plain());
    }

    /// Hooks for a pane whose session is open, nothing settled later.
    const QUIET: StopHooks<'static> = StopHooks {
        changed: &|| {},
        session_open: &|_| true,
        settle_later: &|_| {},
        record: &|| {},
    };

    /// The request is recorded in the sandbox (for a restore after a
    /// relaunch) only once it was sent, or when it failed but the sandbox
    /// stopped anyway: a refused stop of a sandbox that keeps running would
    /// otherwise hide a later crash of that run.
    #[test]
    fn the_request_is_recorded_only_once_it_was_sent() {
        let records = Cell::new(0);
        let record = || records.set(records.get() + 1);
        let hooks = StopHooks {
            record: &record,
            ..QUIET
        };
        let (ws, _) = ws_with(&[("box", PaneStatus::Connected)]);
        requested_stop(&ws, "box", &hooks, || Ok(()), || None).unwrap();
        assert_eq!(records.get(), 1);
        let (ws, _) = ws_with(&[("box", PaneStatus::Connected)]);
        requested_stop(
            &ws,
            "box",
            &hooks,
            || Err::<(), _>(ApiError::internal("no")),
            || None,
        )
        .unwrap_err();
        assert_eq!(records.get(), 1, "refused, still running: not recorded");
        let (ws, _) = ws_with(&[("box", PaneStatus::Connected)]);
        requested_stop(
            &ws,
            "box",
            &hooks,
            || Err::<(), _>(ApiError::internal("no")),
            || Some(plain()),
        )
        .unwrap_err();
        assert_eq!(records.get(), 2, "it stopped anyway: recorded");
    }

    /// A pane whose session already ended (Exited, Disconnected, a dropped
    /// terminal) is not marked Stopping: a refused stop leaves it as it
    /// was; a stop that is sent settles it like the others (never "still
    /// stopping" for it).
    #[test]
    fn panes_without_a_live_session_are_left_alone_until_the_stop_is_sent() {
        let lost = PaneStatus::Error {
            msg: "stream closed".into(),
        };
        let exited = PaneStatus::Exited { code: None };
        let (ws, ids) = ws_with(&[
            ("box", PaneStatus::Connected),
            ("box", exited.clone()),
            ("box", lost.clone()),
        ]);
        let later = std::cell::RefCell::new(Vec::new());
        let settle_later = |p: Vec<(u32, PaneStatus)>| later.borrow_mut().extend(p);
        let closed = |_| false;
        requested_stop(
            &ws,
            "box",
            &StopHooks {
                session_open: &closed,
                settle_later: &settle_later,
                ..QUIET
            },
            || {
                assert_eq!(status_of(&ws, ids[1]), exited);
                assert_eq!(status_of(&ws, ids[2]), lost);
                Err::<(), _>(ApiError::internal("refused"))
            },
            || None,
        )
        .unwrap_err();
        assert_eq!(status_of(&ws, ids[1]), exited);
        assert_eq!(status_of(&ws, ids[2]), lost);
        assert_eq!(later.into_inner(), vec![(ids[0], PaneStatus::Connected)]);

        // Sent: all three settle once it stopped; a timeout leaves the idle ones.
        let (ws, ids) = ws_with(&[
            ("box", PaneStatus::Connected),
            ("box", exited.clone()),
            ("box", lost.clone()),
        ]);
        let ((), panes) = requested_stop(&ws, "box", &QUIET, || Ok(()), || None).unwrap();
        assert_eq!(panes.len(), 3);
        assert!(settle(&ws, "box", &panes, None));
        assert!(matches!(status_of(&ws, ids[0]), PaneStatus::Error { .. }));
        assert_eq!(status_of(&ws, ids[1]), exited);
        assert_eq!(status_of(&ws, ids[2]), lost);
        let (ws, ids) = ws_with(&[("box", PaneStatus::Connected), ("box", exited.clone())]);
        let ((), panes) = requested_stop(&ws, "box", &QUIET, || Ok(()), || None).unwrap();
        assert!(settle(&ws, "box", &panes, Some(plain())));
        assert_eq!(status_of(&ws, ids[0]), plain());
        assert_eq!(status_of(&ws, ids[1]), plain());
    }

    /// A pane attaching its terminal when the stop began, whose open
    /// finished meanwhile (its session is open): a refused stop shows it
    /// Live, not stuck at "Attaching terminal". One whose open has not
    /// finished goes back to attaching (the open then sets it).
    #[test]
    fn a_refused_stop_restores_an_attached_pane_as_live() {
        let attaching = PaneStatus::Loading {
            step: crate::store::ATTACH_STEP.into(),
        };
        for (open, want) in [(true, PaneStatus::Connected), (false, attaching.clone())] {
            let (ws, ids) = ws_with(&[("box", attaching.clone())]);
            let session = move |_| open;
            requested_stop(
                &ws,
                "box",
                &StopHooks {
                    session_open: &session,
                    ..QUIET
                },
                || Err::<(), _>(ApiError::internal("refused")),
                || None,
            )
            .unwrap_err();
            assert_eq!(status_of(&ws, ids[0]), want);
        }
    }

    /// A stop that panics still ends (its in-flight count does not leak, so
    /// a later refused stop restores the panes).
    #[test]
    fn a_panicking_stop_still_ends() {
        let (ws, ids) = ws_with(&[("box", PaneStatus::Connected)]);
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            requested_stop(
                &ws,
                "box",
                &QUIET,
                || -> Result<(), ApiError> { panic!("boom") },
                || None,
            )
        }));
        assert!(panicked.is_err());
        ws.set_status(ids[0], PaneStatus::Connected);
        requested_stop(
            &ws,
            "box",
            &QUIET,
            || Err::<(), _>(ApiError::internal("x")),
            || None,
        )
        .unwrap_err();
        assert_eq!(status_of(&ws, ids[0]), PaneStatus::Connected);
    }

    #[test]
    fn the_settle_timeout_status_is_recognised() {
        let (ws, ids) = ws_with(&[("box", PaneStatus::Connected)]);
        let ((), panes) = requested_stop(&ws, "box", &QUIET, || Ok(()), || None).unwrap();
        settle(&ws, "box", &panes, None);
        assert!(is_still_stopping(&status_of(&ws, ids[0])));
        assert!(!is_still_stopping(&PaneStatus::Error {
            msg: "stream closed".into()
        }));
    }

    /// The request failed after the VM began to exit: the pane's stream
    /// already ended (nothing reads it any more), so it is not given back
    /// its Live status over a dead terminal; it is settled once the sandbox
    /// has stopped.
    #[test]
    fn a_failed_request_after_the_stream_ended_settles_instead_of_restoring() {
        let (ws, ids) = ws_with(&[
            ("box", PaneStatus::Connected),
            ("box", PaneStatus::Connected),
        ]);
        let later = std::cell::RefCell::new(Vec::new());
        let open = |id: u32| id == ids[1];
        let settle_later = |p: Vec<(u32, PaneStatus)>| later.borrow_mut().extend(p);
        requested_stop(
            &ws,
            "box",
            &StopHooks {
                session_open: &open,
                settle_later: &settle_later,
                ..QUIET
            },
            || Err::<(), _>(ApiError::internal("socket closed")),
            || None,
        )
        .unwrap_err();
        assert_eq!(status_of(&ws, ids[0]), PaneStatus::Stopping);
        assert_eq!(
            status_of(&ws, ids[1]),
            PaneStatus::Connected,
            "its session is open"
        );
        let later = later.into_inner();
        assert_eq!(later, vec![(ids[0], PaneStatus::Connected)]);
        assert!(settle(&ws, "box", &later, Some(plain())));
        assert_eq!(status_of(&ws, ids[0]), plain());
    }

    /// Two stops overlap: the first one failing does not restore the panes
    /// the second is still stopping (the second has no waiter for them: they
    /// were Stopping already); they are settled once the sandbox stopped.
    #[test]
    fn a_failed_request_while_another_stop_is_in_flight_does_not_restore() {
        let (ws, ids) = ws_with(&[("box", PaneStatus::Connected)]);
        let later = std::cell::RefCell::new(Vec::new());
        let settle_later = |p: Vec<(u32, PaneStatus)>| later.borrow_mut().extend(p);
        requested_stop(
            &ws,
            "box",
            &StopHooks {
                settle_later: &settle_later,
                ..QUIET
            },
            || {
                // The second stop starts while the first is under way.
                assert!(ws.begin_stopping("box").is_empty());
                Err::<(), _>(ApiError::internal("refused"))
            },
            || None,
        )
        .unwrap_err();
        assert_eq!(status_of(&ws, ids[0]), PaneStatus::Stopping);
        assert_eq!(later.into_inner(), vec![(ids[0], PaneStatus::Connected)]);
        // Once the second one ends too, a later failure restores again.
        ws.stop_ended("box");
        ws.set_status(ids[0], PaneStatus::Connected);
        requested_stop(
            &ws,
            "box",
            &QUIET,
            || Err::<(), _>(ApiError::internal("x")),
            || None,
        )
        .unwrap_err();
        assert_eq!(status_of(&ws, ids[0]), PaneStatus::Connected);
    }

    /// A pane whose sandbox is still being created, or a restored pane
    /// waiting for the runtime, has no session to stop: it is not marked.
    /// One attaching its terminal is.
    #[test]
    fn a_pane_without_a_session_is_not_marked_stopping() {
        let loading = |step: &str| PaneStatus::Loading { step: step.into() };
        let (ws, ids) = ws_with(&[
            ("box", loading("Booting microVM")),
            ("box", loading(crate::persist::WAITING_STEP)),
            ("box", loading(crate::store::ATTACH_STEP)),
            ("box", loading(crate::persist::REATTACH_STEP)),
        ]);
        let marked: Vec<u32> = ws
            .begin_stopping("box")
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(marked, vec![ids[2], ids[3]]);
        assert_eq!(status_of(&ws, ids[0]), loading("Booting microVM"));
    }

    /// The app records the stop it asked for in the sandbox (with the run it
    /// stopped), so a restore after a relaunch shows a kill's 137 as a plain
    /// stop; a later run (started from the TUI or CLI) is not covered by it.
    #[test]
    fn a_recorded_request_marks_that_run_only() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("box");
        std::fs::create_dir_all(&dir).unwrap();
        let write = |s: &SupervisorState| {
            std::fs::write(dir.join("state.json"), serde_json::to_string(s).unwrap()).unwrap()
        };
        let mut running = state(SandboxState::Running, None, None);
        running.started_at = "run-1".into();
        write(&running);
        mark_requested(&dir);
        let mut killed = state(SandboxState::Error, Some(137), None);
        killed.started_at = "run-1".into();
        write(&killed);
        assert!(matches!(
            stopped_status(root.path(), "box", None),
            PaneStatus::Stopped {
                failed: false,
                reason: None,
                ..
            }
        ));
        assert!(matches!(
            status_if_stopped(root.path(), "box", false),
            Some(PaneStatus::Stopped { failed: false, .. })
        ));
        killed.started_at = "run-2".into();
        write(&killed);
        assert!(matches!(
            stopped_status(root.path(), "box", None),
            PaneStatus::Stopped { failed: true, .. }
        ));
    }

    /// What a recreate makes of the disk: a damaged one is replaced, a
    /// healthy one kept.
    #[test]
    fn only_a_damaged_disk_is_replaced() {
        use crate::env_vars::{recreate_disk, RecreateDisk};
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let disk = std::fs::File::create(dir.join("rw.ext4")).unwrap();
        disk.set_len(16 << 30).unwrap();
        let after = |reason: String| {
            let failure = StartFailure {
                phase: "guest".into(),
                reason,
                disk_damaged: None,
            };
            let s = state(SandboxState::Error, Some(125), Some(failure));
            let json = serde_json::to_string(&s).unwrap();
            std::fs::write(dir.join("state.json"), json).unwrap();
        };
        after("the shared disk of the sandbox's image is damaged".into());
        assert_eq!(recreate_disk(dir, false), RecreateDisk::Kept);
        assert_eq!(recreate_disk(dir, true), RecreateDisk::New);
        let damaged = nanosb_host::supervisor::DISK_DAMAGED;
        after(format!("{damaged} (EXT4-fs error)"));
        assert_eq!(recreate_disk(dir, false), RecreateDisk::Replaced);
        // One that is sound, and only not for this start, is kept.
        after(
            "the disk image of the root is another one than the sandbox's disk was made over"
                .into(),
        );
        assert_eq!(recreate_disk(dir, false), RecreateDisk::SetAside);
        // Another size than its limit: it stays all the same.
        after("no".into());
        std::fs::write(dir.join("config.json"), r#"{"disk_quota_mb": 1024}"#).unwrap();
        assert_eq!(recreate_disk(dir, false), RecreateDisk::Kept);
        std::fs::remove_file(dir.join("rw.ext4")).unwrap();
        assert_eq!(recreate_disk(dir, false), RecreateDisk::New);
    }

    /// What only the end of the run says is told, and nothing of another run's.
    #[test]
    fn a_stop_tells_what_its_end_has_to_say() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("sb");
        std::fs::create_dir_all(&dir).unwrap();
        let mut before = state(SandboxState::Running, None, None);
        before.notices = vec!["a mount failed".into()];
        let mut end = state(SandboxState::Stopped, Some(0), None);
        end.notices = vec!["a mount failed".into(), "saved as refs/nanosb/x-1".into()];
        let told = |end: &SupervisorState, before: Option<&SupervisorState>| {
            let text = serde_json::to_string(end).unwrap();
            std::fs::write(dir.join("state.json"), text).unwrap();
            stop_notices(root.path(), "sb", before.cloned(), Duration::ZERO)
        };
        assert_eq!(told(&end, Some(&before)), ["saved as refs/nanosb/x-1"]);
        assert!(told(&end, None).is_empty());
        end.started_at = "later".into();
        assert!(told(&end, Some(&before)).is_empty());
    }

    #[test]
    fn a_running_sandbox_is_not_stopped_and_a_missing_one_is() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("live");
        std::fs::create_dir_all(&dir).unwrap();
        let mut live = state(SandboxState::Running, None, None);
        live.exited_at_ms = None;
        live.supervisor_pid = Some(std::process::id() as i32);
        std::fs::write(
            dir.join("state.json"),
            serde_json::to_string(&live).unwrap(),
        )
        .unwrap();
        assert_eq!(status_if_stopped(root.path(), "live", false), None);

        let PaneStatus::Stopped { failed, reason, .. } =
            status_if_stopped(root.path(), "gone", false).unwrap()
        else {
            panic!("not stopped");
        };
        assert!(failed);
        assert_eq!(reason.as_deref(), Some("gone no longer exists."));
        assert!(matches!(
            status_if_stopped(root.path(), "gone", false),
            Some(PaneStatus::Stopped {
                startable: false,
                ..
            })
        ));

        // Written as stopped meanwhile: the wait sees it.
        std::fs::write(
            dir.join("state.json"),
            serde_json::to_string(&state(SandboxState::Stopped, Some(0), None)).unwrap(),
        )
        .unwrap();
        assert!(matches!(
            wait_stopped(root.path(), "live", Duration::from_millis(500), false),
            Some(PaneStatus::Stopped { failed: false, .. })
        ));
    }

    /// Start only for a sandbox that once ran and still has its mounts: a
    /// failed create left no deploy.json; a torn-down clone mount refuses.
    #[test]
    fn only_a_sandbox_that_ran_with_its_mounts_is_startable() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("box");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!startable(&dir), "never ran: no deploy.json");
        let mount = root.path().join("project");
        std::fs::create_dir_all(&mount).unwrap();
        let mounts = serde_json::json!([{ "tag": "p", "host_path": mount, "target": "/p", "readonly": false }]);
        std::fs::write(
            dir.join("deploy.json"),
            serde_json::json!({ "extra_mounts_json": mounts.to_string() }).to_string(),
        )
        .unwrap();
        assert!(startable(&dir));
        std::fs::remove_dir_all(&mount).unwrap();
        assert!(!startable(&dir), "its mount is gone");
    }

    /// The pane of a sandbox that can't be started as its folder isn't known says
    /// the same as the command line does.
    #[test]
    fn a_pane_says_how_a_sandbox_with_relative_paths_is_started() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("box");
        std::fs::create_dir_all(&dir).unwrap();
        let deploy = r#"{"config_json":"{\"project\":{\"path\":\"./app\"}}"}"#;
        std::fs::write(dir.join("deploy.json"), deploy).unwrap();
        let origin = r#"{"source":"manifest","manifest_path":"sandbox.yml"}"#;
        std::fs::write(dir.join("origin.json"), origin).unwrap();
        let says = nanosb_host::agent::refuse_relative_paths(&dir).unwrap_err();
        for status in [
            stopped_status(root.path(), "box", None),
            status_if_stopped(root.path(), "box", false).unwrap(),
        ] {
            let PaneStatus::Stopped {
                reason,
                startable,
                failed,
                ..
            } = status
            else {
                panic!("{status:?}")
            };
            assert_eq!(
                (reason.as_ref(), startable, failed),
                (Some(&says), false, false)
            );
        }
    }
}
