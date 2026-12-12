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
use std::time::{Duration, Instant};

use nanosb_host::supervisor::client::SupervisorClient;
use nanosb_host::supervisor::{SandboxState, SupervisorState};

use crate::commands::workspace::Workspace;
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
/// is still under way: a busy VM drains (and its network and disk are torn
/// down) for longer than [`STOP_GRACE`].
pub const REQUESTED_STOP_GRACE: Duration = Duration::from_secs(30);

/// A stop the app asked for (Stop, Kill, Remove, Recreate, `/stop`,
/// `/kill`): `sandbox`'s panes show `Stopping` ([`Workspace::begin_stopping`])
/// and `changed` tells the UI before `stop` is sent, so the session's end it
/// causes is never shown as a failure. If `stop` fails the panes show
/// `stopped_now()` (the sandbox did stop) or their earlier status, and the
/// error is returned for the caller to report. On success the panes are
/// returned for [`settle`] (a pane that goes away with its sandbox needs
/// none).
pub fn requested_stop<T>(
    ws: &Workspace,
    sandbox: &str,
    changed: &dyn Fn(),
    stop: impl FnOnce() -> Result<T, ApiError>,
    stopped_now: impl FnOnce() -> Option<PaneStatus>,
) -> Result<(T, Vec<(u32, PaneStatus)>), ApiError> {
    let panes = ws.begin_stopping(sandbox);
    if !panes.is_empty() {
        changed();
    }
    match stop() {
        Ok(v) => Ok((v, panes)),
        Err(e) => {
            if !panes.is_empty() {
                let now = stopped_now();
                if ws.end_stopping(&panes, |before| {
                    now.clone().unwrap_or_else(|| before.clone())
                }) {
                    changed();
                }
            }
            Err(e)
        }
    }
}

/// A requested stop was sent and waited for: the panes still `Stopping`
/// show `stopped` (the sandbox stopped), else that it is still stopping
/// after [`REQUESTED_STOP_GRACE`]. `true` when any changed.
pub fn settle(
    ws: &Workspace,
    sandbox: &str,
    panes: &[(u32, PaneStatus)],
    stopped: Option<PaneStatus>,
) -> bool {
    let next = stopped.unwrap_or_else(|| PaneStatus::Error {
        msg: format!(
            "{sandbox} is still stopping after {} s; its terminal was closed.",
            REQUESTED_STOP_GRACE.as_secs()
        ),
    });
    ws.end_stopping(panes, |_| next.clone())
}

/// The `Stopped` status for `sandbox` (under `sandboxes_root`) when it is
/// not running; `None` while it runs (or is starting). `requested`: the app
/// asked for the stop (see [`status`]).
pub fn status_if_stopped(
    sandboxes_root: &Path,
    sandbox: &str,
    requested: bool,
) -> Option<PaneStatus> {
    let dir = sandboxes_root.join(sandbox);
    if !dir.is_dir() {
        return Some(PaneStatus::Stopped {
            code: None,
            failed: true,
            reason: Some(format!("{sandbox} no longer exists.")),
            startable: false,
        });
    }
    let start = startable(&dir);
    let client = SupervisorClient::at(dir);
    if client.is_running() {
        return None;
    }
    Some(status(
        client.read_state().as_ref(),
        None,
        &vm_lines(sandboxes_root, sandbox),
        start,
        requested,
    ))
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
    let deadline = Instant::now() + grace;
    loop {
        if let Some(s) = status_if_stopped(sandboxes_root, sandbox, requested) {
            return Some(s);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// The `Stopped` status of a sandbox known to be stopped (a restore's probe
/// said so, with its exit `code`).
pub fn stopped_status(sandboxes_root: &Path, sandbox: &str, code: Option<i32>) -> PaneStatus {
    let dir = sandboxes_root.join(sandbox);
    let start = startable(&dir);
    let state = SupervisorClient::at(dir).read_state();
    status(
        state.as_ref(),
        code,
        &vm_lines(sandboxes_root, sandbox),
        start,
        false,
    )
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
    use crate::error::ApiError;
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
            boot: None,
            failure,
        }
    }

    const LOG: &str = "2026-12-11T20:06:21.490148Z  INFO runtime::runtime::libkrun: [vm-e4799a41] nanosb-seatbelt: confinement applied
2026-12-11T20:06:21.493067Z  INFO runtime::runtime::libkrun: [vm-e4799a41] Couldn't find or load libkrunfw.5.dylib
2026-12-11T20:06:21.493093Z  INFO runtime::runtime::libkrun: [vm-e4799a41] internal-boot-vm: configure_and_start_vm failed: krun_start_enter failed with code -2
2026-12-11T20:06:49.753810Z  INFO nanosb_cli::supervisor: VM exited for sandbox 'claude-ad31f10c'
";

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
                reason: "the VM exited (code 1) before its guest agent answered: Couldn't find or load libkrunfw.5.dylib".into(),
            }),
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
        let (sent, panes) = requested_stop(
            &ws,
            "box",
            &|| told.set(told.get() + 1),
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

    /// A stop that is still under way after the grace: the pane says so
    /// (its terminal is gone), not a silent `Stopping` forever.
    #[test]
    fn a_stop_that_outlasts_the_grace_says_so() {
        let (ws, ids) = ws_with(&[("box", PaneStatus::Connected)]);
        let (_, panes) = requested_stop(&ws, "box", &|| {}, || Ok(()), || None).unwrap();
        assert!(settle(&ws, "box", &panes, None));
        let PaneStatus::Error { msg } = status_of(&ws, ids[0]) else {
            panic!("not an error");
        };
        assert!(msg.contains("box is still stopping"), "{msg}");
        // A pane changed meanwhile (closed, recreated) is not touched.
        let (ws, ids) = ws_with(&[("box", PaneStatus::Connected)]);
        let (_, panes) = requested_stop(&ws, "box", &|| {}, || Ok(()), || None).unwrap();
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
        let err = requested_stop(
            &ws,
            "box",
            &|| told.set(told.get() + 1),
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
            &|| {},
            || Err::<(), _>(ApiError::internal("save failed")),
            || Some(plain()),
        )
        .unwrap_err();
        assert_eq!(status_of(&ws, ids[0]), plain());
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
}
