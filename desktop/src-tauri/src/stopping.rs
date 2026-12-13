//! What a pane shows while a stop or restart the app asked for runs
//! (`Pane.stopping`, the same step list as a start-up): only what the app
//! can read cheaply, never a timer.
//!
//! A stop (Stop, Kill, Remove, Recreate, Apply and recreate, `/stop`,
//! `/kill`): **Stopping the VM** while the run's VM process (`state.json`
//! `pid`) is alive · **Cleaning up** once it is gone while the supervisor
//! still answers (it tears down the network and the disk) · **Saving
//! project work** once the supervisor is gone while the request still runs
//! and it saves a clone (Kill, Remove, Recreate of a sandbox with a git
//! clone). A restart: Stopping the VM and Cleaning up for the old run, the
//! new run's boot phases (`state.json` `boot`), then Attaching terminal.
//! What the agent itself does as it stops is not visible to the app, so
//! there is no step for it.

use nanosb_host::supervisor::{boot, SandboxState, SupervisorState};

use crate::startup::{StartupProgress, StartupStep, StartupStepState};
use crate::store::ATTACH_STEP;

pub const VM_STOP: &str = "vm-stop";
pub const CLEANUP: &str = "cleanup";
pub const SAVE: &str = "save";
pub const ATTACH: &str = crate::startup::ATTACH;

fn step(id: &str, label: &str) -> StartupStep {
    StartupStep {
        id: id.to_string(),
        label: label.to_string(),
        state: StartupStepState::Pending,
        started_ms: None,
        elapsed_ms: None,
        detail: None,
        bytes_done: None,
        bytes_total: None,
    }
}

/// The steps of a stop, Stopping the VM active at `now_ms`.
pub fn for_stop(now_ms: u64) -> StartupProgress {
    let mut p = StartupProgress {
        steps: vec![
            step(VM_STOP, "Stopping the VM"),
            step(CLEANUP, "Cleaning up"),
        ],
    };
    p.advance(VM_STOP, None, None, now_ms);
    p
}

/// The steps of a restart: the old run's stop, the new run's boot phases,
/// Attaching terminal; Stopping the VM active at `now_ms`.
pub fn for_restart(now_ms: u64) -> StartupProgress {
    let mut steps = vec![
        step(VM_STOP, "Stopping the VM"),
        step(CLEANUP, "Cleaning up"),
    ];
    steps.extend(
        boot::PHASES
            .iter()
            .map(|id| step(id, boot::phase_label(id).unwrap_or(id))),
    );
    steps.push(step(ATTACH, ATTACH_STEP));
    let mut p = StartupProgress { steps };
    p.advance(VM_STOP, None, None, now_ms);
    p
}

/// The step a stop is at, from what is read: the VM process alive, the
/// supervisor answering, and whether the request saves project work.
/// `None`: nothing left to show (the stop's own end settles the pane).
pub fn stop_step(vm_alive: bool, supervisor_running: bool, saves: bool) -> Option<&'static str> {
    if supervisor_running {
        Some(if vm_alive { VM_STOP } else { CLEANUP })
    } else if saves {
        Some(SAVE)
    } else {
        None
    }
}

/// Where a restart of the run that started at `before` is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub id: String,
    pub detail: Option<String>,
    pub bytes: Option<(u64, u64)>,
}

/// The step a restart is at, from `state.json` (`vm_alive`: its `pid` is a
/// live process). The old run (`started_at == before`) still active:
/// Stopping the VM while its VM lives, else Cleaning up. A new run
/// starting: its boot phase; running: Attaching terminal. `None` when
/// nothing can be read, or the run ended (the restart's watcher says so).
pub fn restart_step(
    before: Option<&str>,
    state: Option<&SupervisorState>,
    vm_alive: bool,
) -> Option<Seen> {
    let state = state?;
    let seen = |id: &str| Seen {
        id: id.to_string(),
        detail: None,
        bytes: None,
    };
    let old = before == Some(state.started_at.as_str());
    match state.state {
        SandboxState::Stopped | SandboxState::Error => None,
        _ if old => Some(seen(if vm_alive { VM_STOP } else { CLEANUP })),
        SandboxState::Starting => Some(match &state.boot {
            Some(b) => Seen {
                id: b.phase.clone(),
                detail: b.detail.clone(),
                bytes: b.bytes_done.zip(b.bytes_total),
            },
            None => seen(boot::ADMISSION),
        }),
        SandboxState::Running => Some(seen(ATTACH)),
    }
}

/// Move `progress` to step `id` at `now_ms` (Saving project work is added
/// when it first runs). `true` when anything changed.
pub fn apply(
    progress: &mut StartupProgress,
    id: &str,
    detail: Option<String>,
    bytes: Option<(u64, u64)>,
    now_ms: u64,
) -> bool {
    if id == SAVE && !progress.steps.iter().any(|s| s.id == SAVE) {
        progress.steps.push(step(SAVE, "Saving project work"));
    }
    let before = progress.clone();
    progress.advance(id, detail, bytes, now_ms);
    *progress != before
}

/// Whether the VM process `pid` (`state.json` `pid`) is alive.
pub fn vm_alive(state: Option<&SupervisorState>) -> bool {
    let Some(pid) = state.filter(|s| s.state.is_active()).and_then(|s| s.pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanosb_host::supervisor::BootProgress;

    fn ids(p: &StartupProgress, state: StartupStepState) -> Vec<&str> {
        p.steps
            .iter()
            .filter(|s| s.state == state)
            .map(|s| s.id.as_str())
            .collect()
    }

    fn state(started_at: &str, s: SandboxState, boot: Option<&str>) -> SupervisorState {
        SupervisorState {
            sandbox_name: "box".into(),
            state: s,
            pid: None,
            exit_code: None,
            started_at: started_at.into(),
            config_hash: String::new(),
            exited_at_ms: None,
            supervisor_pid: None,
            boot: boot.map(|phase| BootProgress {
                phase: phase.into(),
                detail: Some("cached".into()),
                phase_started_at: String::new(),
                bytes_done: None,
                bytes_total: None,
            }),
            failure: None,
        }
    }

    #[test]
    fn a_stop_moves_from_the_vm_to_cleaning_up_to_saving() {
        assert_eq!(stop_step(true, true, false), Some(VM_STOP));
        assert_eq!(stop_step(false, true, true), Some(CLEANUP));
        assert_eq!(stop_step(false, false, true), Some(SAVE));
        // Nothing to save: the stop's own end settles the pane.
        assert_eq!(stop_step(false, false, false), None);

        let mut p = for_stop(1_000);
        assert_eq!(ids(&p, StartupStepState::Active), vec![VM_STOP]);
        assert!(
            !apply(&mut p, VM_STOP, None, None, 1_200),
            "same step: no change"
        );
        assert!(apply(&mut p, CLEANUP, None, None, 3_000));
        assert_eq!(p.steps[0].elapsed_ms, Some(2_000));
        assert!(apply(&mut p, SAVE, None, None, 3_500));
        assert_eq!(ids(&p, StartupStepState::Done), vec![VM_STOP, CLEANUP]);
        assert_eq!(ids(&p, StartupStepState::Active), vec![SAVE]);
        assert_eq!(p.steps[2].label, "Saving project work");
        assert_eq!(p.steps[1].elapsed_ms, Some(500));
    }

    #[test]
    fn a_restart_goes_through_the_stop_the_boot_phases_and_the_attach() {
        let old = state("t1", SandboxState::Running, None);
        assert_eq!(
            restart_step(Some("t1"), Some(&old), true).unwrap().id,
            VM_STOP
        );
        assert_eq!(
            restart_step(Some("t1"), Some(&old), false).unwrap().id,
            CLEANUP
        );
        let booting = state("t2", SandboxState::Starting, Some(boot::IMAGE));
        let seen = restart_step(Some("t1"), Some(&booting), false).unwrap();
        assert_eq!(
            (seen.id.as_str(), seen.detail.as_deref()),
            (boot::IMAGE, Some("cached"))
        );
        let starting = state("t2", SandboxState::Starting, None);
        assert_eq!(
            restart_step(Some("t1"), Some(&starting), false).unwrap().id,
            boot::ADMISSION
        );
        let back = state("t2", SandboxState::Running, None);
        assert_eq!(
            restart_step(Some("t1"), Some(&back), true).unwrap().id,
            ATTACH
        );
        let ended = state("t2", SandboxState::Error, None);
        assert_eq!(restart_step(Some("t1"), Some(&ended), false), None);
        assert_eq!(restart_step(Some("t1"), None, false), None);

        let mut p = for_restart(0);
        assert!(apply(&mut p, CLEANUP, None, None, 500));
        assert!(apply(&mut p, boot::IMAGE, Some("cached".into()), None, 900));
        assert!(apply(&mut p, ATTACH, None, None, 2_000));
        let done = ids(&p, StartupStepState::Done);
        assert_eq!(&done[..2], &[VM_STOP, CLEANUP]);
        assert!(done.contains(&boot::IMAGE));
        assert_eq!(ids(&p, StartupStepState::Active), vec![ATTACH]);
    }

    #[test]
    fn only_a_live_active_run_has_a_live_vm() {
        let mut s = state("t1", SandboxState::Running, None);
        assert!(!vm_alive(Some(&s)), "no pid");
        s.pid = Some(std::process::id() as i32);
        assert!(vm_alive(Some(&s)));
        s.state = SandboxState::Stopped;
        assert!(!vm_alive(Some(&s)), "a terminal state's pid may be reused");
        assert!(!vm_alive(None));
    }

    fn pane(ws: &crate::commands::workspace::Workspace, id: u32) -> crate::store::Pane {
        ws.snapshot()
            .panes
            .into_iter()
            .find(|p| p.id == id)
            .unwrap()
    }

    /// A stop shows its steps from the moment its panes show Stopping, they
    /// move as it goes, and a pane no longer stopping sends none.
    #[test]
    fn a_stopping_pane_carries_its_steps_until_it_has_stopped() {
        use crate::commands::workspace::Workspace;
        use crate::store::{NewPane, PaneStatus};
        let ws = Workspace::default();
        let new = |sandbox: &str| NewPane {
            sandbox: sandbox.into(),
            ..NewPane::default()
        };
        let a = ws.add(new("box"), None);
        let b = ws.add(new("other"), None);
        ws.set_status(a, PaneStatus::Connected);
        ws.set_status(b, PaneStatus::Connected);
        ws.begin_stopping("box");
        let steps = pane(&ws, a).stopping.expect("steps while stopping");
        assert_eq!(steps.active_label(), Some("Stopping the VM"));
        assert!(pane(&ws, b).stopping.is_none());

        assert!(ws.advance_stopping("box", CLEANUP, None, None, u64::MAX / 2));
        assert_eq!(
            pane(&ws, a).stopping.unwrap().active_label(),
            Some("Cleaning up")
        );
        assert!(
            !ws.advance_stopping("box", CLEANUP, None, None, u64::MAX / 2),
            "no change"
        );
        assert!(
            !ws.advance_stopping("other", CLEANUP, None, None, 0),
            "not stopping"
        );

        ws.set_status(
            a,
            PaneStatus::Stopped {
                code: Some(0),
                failed: false,
                reason: None,
                startable: true,
            },
        );
        assert!(
            pane(&ws, a).stopping.is_none(),
            "Stopped: the steps are gone"
        );
        assert!(!ws.advance_stopping("box", SAVE, None, None, 0));
    }

    /// A restart's panes show the restart's steps while Restarting.
    #[test]
    fn a_restarting_pane_carries_the_restart_steps() {
        use crate::commands::workspace::Workspace;
        use crate::store::{NewPane, PaneStatus};
        let ws = Workspace::default();
        let a = ws.add(
            NewPane {
                sandbox: "box".into(),
                ..NewPane::default()
            },
            None,
        );
        ws.set_status(a, PaneStatus::Connected);
        let marked = ws.begin_transition(
            "box",
            PaneStatus::Loading {
                step: crate::restart::RESTART_STEP.into(),
            },
        );
        ws.set_stopping(&marked, for_restart(0));
        let steps = pane(&ws, a).stopping.expect("restart steps");
        assert_eq!(
            steps.steps.last().map(|s| s.label.as_str()),
            Some(ATTACH_STEP)
        );
        assert!(ws.advance_stopping("box", boot::IMAGE, Some("cached".into()), None, 10));
        assert_eq!(pane(&ws, a).stopping.unwrap().active_label(), Some("Image"));
        ws.set_status(a, PaneStatus::Connected);
        assert!(pane(&ws, a).stopping.is_none());
    }
}
