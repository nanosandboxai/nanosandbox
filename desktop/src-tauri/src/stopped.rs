//! A pane whose sandbox is not running ([`PaneStatus::Stopped`]): what
//! happened, read from the sandbox's `state.json` (the supervisor's recorded
//! start failure) and, for a sandbox stopped by an older supervisor that
//! recorded none, the VM's last lines in its supervisor log.
//!
//! Panes go `Stopped` when a restore finds the sandbox stopped
//! ([`crate::persist::restore_panes`]), when opening the terminal finds it
//! not running, and when a session's stream ends because the sandbox
//! stopped ([`crate::commands::pty`]). The pane then offers Start, not
//! Reconnect ([`crate::commands::start`]).

use std::path::Path;
use std::time::{Duration, Instant};

use nanosb_host::supervisor::client::SupervisorClient;
use nanosb_host::supervisor::{SandboxState, SupervisorState};

use crate::store::PaneStatus;

/// Log lines searched for the VM's last words.
const LOG_LINES: usize = 200;
/// VM lines quoted as the reason.
const QUOTED: usize = 2;

/// How long a session whose stream ended waits for its sandbox to stop
/// before it is shown as a dropped terminal.
pub const STOP_GRACE: Duration = Duration::from_secs(5);

/// The `Stopped` status for `sandbox` (under `sandboxes_root`) when it is
/// not running; `None` while it runs (or is starting).
pub fn status_if_stopped(sandboxes_root: &Path, sandbox: &str) -> Option<PaneStatus> {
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
pub fn wait_stopped(sandboxes_root: &Path, sandbox: &str, grace: Duration) -> Option<PaneStatus> {
    let deadline = Instant::now() + grace;
    loop {
        if let Some(s) = status_if_stopped(sandboxes_root, sandbox) {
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
    )
}

/// What a stopped sandbox's `state` (and its VM's last `vm_lines`) say:
/// a recorded start failure; an `error` state; a non-zero exit with the
/// VM's last lines; else a plain stop. `code` is used when the state has
/// none; `startable` as [`startable`] found it.
pub fn status(
    state: Option<&SupervisorState>,
    code: Option<i32>,
    vm_lines: &[String],
    startable: bool,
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
    let errored = state.is_some_and(|s| s.state == SandboxState::Error);
    let abnormal = errored || code.is_some_and(|c| c != 0);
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
    use nanosb_host::supervisor::StartFailure;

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
            status(Some(&s), None, &[], true),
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
        } = status(Some(&s), None, &lines, true)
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
            status(Some(&s), None, &lines, true),
            PaneStatus::Stopped {
                code: Some(0),
                failed: false,
                reason: None,
                startable: true
            }
        );
        // No state file: the probe's code is used.
        assert_eq!(
            status(None, Some(0), &[], true),
            PaneStatus::Stopped {
                code: Some(0),
                failed: false,
                reason: None,
                startable: true
            }
        );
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
        assert_eq!(status_if_stopped(root.path(), "live"), None);

        let PaneStatus::Stopped { failed, reason, .. } =
            status_if_stopped(root.path(), "gone").unwrap()
        else {
            panic!("not stopped");
        };
        assert!(failed);
        assert_eq!(reason.as_deref(), Some("gone no longer exists."));
        assert!(matches!(
            status_if_stopped(root.path(), "gone"),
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
            wait_stopped(root.path(), "live", Duration::from_millis(500)),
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
