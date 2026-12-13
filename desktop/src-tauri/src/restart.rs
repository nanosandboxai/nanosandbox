//! A restart the app asks for (`/restart`, Restart in the sandbox panel and
//! on the Sandboxes page): the sandbox's panes show `Restarting` (a
//! `Loading` step, no error) while the VM reboots, the session's end it
//! causes is not reported ([`crate::commands::pty::session_end`]), and once
//! the sandbox runs again the panes reattach their terminal (`Attaching
//! terminal`, which the WebView reopens as it does after a recreate). A
//! restart that does not bring it back shows it `Stopped` (or its start
//! failure).

use std::time::Duration;

use nanosb_host::supervisor::{SandboxState, SupervisorState};

use crate::commands::workspace::Workspace;
use crate::error::ApiError;
use crate::store::{PaneStatus, ATTACH_STEP};

/// The `Loading` step a restarting pane shows.
pub const RESTART_STEP: &str = "Restarting";

/// How long a restart is waited for (the guest's own start wait is 90 s).
pub const RESTART_WAIT: Duration = Duration::from_secs(120);

/// Whether `status` is a restart under way.
pub fn is_restarting(status: &PaneStatus) -> bool {
    matches!(status, PaneStatus::Loading { step } if step == RESTART_STEP)
}

fn restarting() -> PaneStatus {
    PaneStatus::Loading {
        step: RESTART_STEP.into(),
    }
}

/// `sandbox`'s panes show Restarting ([`Workspace::begin_transition`]) and
/// `changed` tells the UI before `restart` is sent. A failed request gives
/// them their earlier status back (the caller reports the error). On
/// success the panes are returned for [`finish`].
pub fn requested_restart<T>(
    ws: &Workspace,
    sandbox: &str,
    changed: &dyn Fn(),
    restart: impl FnOnce() -> Result<T, ApiError>,
) -> Result<(T, Vec<(u32, PaneStatus)>), ApiError> {
    let panes = ws.begin_transition(sandbox, restarting());
    if !panes.is_empty() {
        changed();
    }
    match restart() {
        Ok(v) => Ok((v, panes)),
        Err(e) => {
            if ws.end_transition(&panes, &restarting(), |before| before.clone()) {
                changed();
            }
            Err(e)
        }
    }
}

/// The restart ended: `None` = the sandbox runs again, its panes reattach
/// their terminal; else they show `ended` (Stopped, or its start failure).
/// Only panes still Restarting change. `true` when any changed.
pub fn finish(ws: &Workspace, panes: &[(u32, PaneStatus)], ended: Option<PaneStatus>) -> bool {
    let next = ended.unwrap_or_else(|| PaneStatus::Loading {
        step: ATTACH_STEP.into(),
    });
    ws.end_transition(panes, &restarting(), |_| next.clone())
}

/// Where a restart is, from the sandbox's `state.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartPoll {
    /// The old run, or the new one still starting.
    Waiting,
    /// A new run is running.
    Back,
    /// The new run ended (stopped or failed).
    Ended,
}

/// Where a restart of the run that started at `before` (`None`: none was
/// running) is: a new run (`started_at` changed) that is `running`
/// (supervisor answering) is back; one that is stopped or failed ended.
pub fn poll(before: Option<&str>, state: Option<&SupervisorState>, running: bool) -> RestartPoll {
    let Some(state) = state else {
        return RestartPoll::Waiting;
    };
    if before == Some(state.started_at.as_str()) {
        return RestartPoll::Waiting;
    }
    match state.state {
        SandboxState::Running if running => RestartPoll::Back,
        SandboxState::Stopped | SandboxState::Error => RestartPoll::Ended,
        _ => RestartPoll::Waiting,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::NewPane;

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

    fn restarting() -> PaneStatus {
        PaneStatus::Loading {
            step: RESTART_STEP.into(),
        }
    }

    fn state(s: SandboxState, started_at: &str) -> SupervisorState {
        SupervisorState {
            sandbox_name: "box".into(),
            state: s,
            pid: None,
            exit_code: None,
            started_at: started_at.into(),
            config_hash: "h".into(),
            exited_at_ms: None,
            supervisor_pid: None,
            boot: None,
            failure: None,
        }
    }

    /// The panes show Restarting before the request is sent (the UI is
    /// told); a pane that is stopped, or of another sandbox, is left alone.
    #[test]
    fn a_restart_shows_restarting_before_it_is_sent() {
        let stopped = PaneStatus::Stopped {
            code: Some(0),
            failed: false,
            reason: None,
            startable: true,
        };
        let (ws, ids) = ws_with(&[
            ("box", PaneStatus::Connected),
            ("box", PaneStatus::Exited { code: None }),
            ("box", stopped.clone()),
            ("other", PaneStatus::Connected),
        ]);
        let told = std::cell::Cell::new(0);
        let changed = || told.set(told.get() + 1);
        let ((), panes) = requested_restart(&ws, "box", &changed, || {
            assert_eq!(status_of(&ws, ids[0]), restarting());
            assert_eq!(told.get(), 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(
            panes,
            vec![
                (ids[0], PaneStatus::Connected),
                (ids[1], PaneStatus::Exited { code: None })
            ]
        );
        assert_eq!(status_of(&ws, ids[1]), restarting());
        assert_eq!(status_of(&ws, ids[2]), stopped);
        assert_eq!(status_of(&ws, ids[3]), PaneStatus::Connected);

        // Back: the panes reattach their terminal.
        assert!(finish(&ws, &panes, None));
        let attach = PaneStatus::Loading {
            step: ATTACH_STEP.into(),
        };
        assert_eq!(status_of(&ws, ids[0]), attach);
        assert_eq!(status_of(&ws, ids[1]), attach);
    }

    /// It did not come back: the panes show what the sandbox says (Stopped
    /// or its failure). A refused request gives them their status back.
    #[test]
    fn a_restart_that_does_not_come_back_or_is_refused() {
        let failed = PaneStatus::Stopped {
            code: Some(1),
            failed: true,
            reason: Some("the guest agent never answered".into()),
            startable: true,
        };
        let (ws, ids) = ws_with(&[("box", PaneStatus::Connected)]);
        let ((), panes) = requested_restart(&ws, "box", &|| {}, || Ok(())).unwrap();
        assert!(finish(&ws, &panes, Some(failed.clone())));
        assert_eq!(status_of(&ws, ids[0]), failed);

        let (ws, ids) = ws_with(&[("box", PaneStatus::Connected)]);
        let err = requested_restart(&ws, "box", &|| {}, || {
            Err::<(), _>(ApiError::internal("restart already in progress"))
        })
        .unwrap_err();
        assert_eq!(err.message, "restart already in progress");
        assert_eq!(status_of(&ws, ids[0]), PaneStatus::Connected);
    }

    /// The sandbox is back once a new run (its `started_at` changed) is
    /// running; a new run that ended did not come back; the old run, or a
    /// new one still booting, is waited for.
    #[test]
    fn the_wait_reads_the_new_run() {
        let running = state(SandboxState::Running, "run-2");
        assert_eq!(poll(Some("run-1"), Some(&running), true), RestartPoll::Back);
        assert_eq!(
            poll(Some("run-1"), Some(&running), false),
            RestartPoll::Waiting
        );
        assert_eq!(
            poll(
                Some("run-1"),
                Some(&state(SandboxState::Running, "run-1")),
                true
            ),
            RestartPoll::Waiting
        );
        assert_eq!(
            poll(
                Some("run-1"),
                Some(&state(SandboxState::Starting, "run-2")),
                true
            ),
            RestartPoll::Waiting
        );
        assert_eq!(
            poll(
                Some("run-1"),
                Some(&state(SandboxState::Error, "run-2")),
                false
            ),
            RestartPoll::Ended
        );
        assert_eq!(poll(Some("run-1"), None, false), RestartPoll::Waiting);
        // No earlier run known (it was stopped): any running run is back.
        assert_eq!(poll(None, Some(&running), true), RestartPoll::Back);
    }
}
