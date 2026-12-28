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

/// What [`requested_restart`] needs from the app.
pub struct RestartHooks<'a> {
    /// Tell the UI the workspace changed.
    pub changed: &'a dyn Fn(),
    /// After a failed request: whether it was truly refused (the old run
    /// still runs, the restart never began).
    pub refused: &'a dyn Fn() -> bool,
    /// Panes a failed request that did begin leaves Restarting: watch the
    /// sandbox and [`finish`] them.
    pub watch_later: &'a dyn Fn(Vec<(u32, PaneStatus)>),
    /// The steps the panes show while it runs ([`crate::stopping::for_restart`]).
    pub steps: &'a dyn Fn() -> crate::startup::StartupProgress,
}

/// `sandbox`'s panes show Restarting ([`Workspace::begin_transition`]) and
/// the UI is told before `restart` is sent. On success the panes are
/// returned for [`finish`]. A failed request is returned for the caller to
/// report; if it was truly refused the panes get their earlier status back,
/// else (its VM was already stopped: a failed boot, a reply that timed out,
/// a stop meanwhile) they stay Restarting and go to `watch_later`.
pub fn requested_restart<T>(
    ws: &Workspace,
    sandbox: &str,
    hooks: &RestartHooks<'_>,
    restart: impl FnOnce() -> Result<T, ApiError>,
) -> Result<(T, Vec<(u32, PaneStatus)>), ApiError> {
    let panes = ws.begin_transition(sandbox, restarting());
    // Its steps from now on ([`crate::stopping`]).
    ws.set_stopping(&panes, (hooks.steps)());
    if !panes.is_empty() {
        (hooks.changed)();
    }
    match restart() {
        Ok(v) => Ok((v, panes)),
        Err(e) => {
            if panes.is_empty() {
                return Err(e);
            }
            if (hooks.refused)() {
                if ws.end_transition(&panes, &restarting(), |before| before.clone()) {
                    (hooks.changed)();
                }
            } else {
                (hooks.watch_later)(panes);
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
/// running) is, once its request returned: a stopped or failed sandbox
/// ended it (whatever run its state names: an older supervisor keeps the
/// first run's `started_at` in its final state); a new run (`started_at`
/// changed) that is `running` (supervisor answering) is back.
pub fn poll(before: Option<&str>, state: Option<&SupervisorState>, running: bool) -> RestartPoll {
    let Some(state) = state else {
        return RestartPoll::Waiting;
    };
    match state.state {
        SandboxState::Stopped | SandboxState::Error => RestartPoll::Ended,
        _ if before == Some(state.started_at.as_str()) => RestartPoll::Waiting,
        SandboxState::Running if running => RestartPoll::Back,
        _ => RestartPoll::Waiting,
    }
}

/// Whether a failed restart request was truly refused: the old run (that
/// started at `before`) still runs.
pub fn refused(before: Option<&str>, state: Option<&SupervisorState>, running: bool) -> bool {
    state.is_some_and(|s| {
        s.state == SandboxState::Running && before == Some(s.started_at.as_str()) && running
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::NewPane;

    /// The restart was refused (the old run still runs); nothing to watch.
    const QUIET: RestartHooks<'static> = RestartHooks {
        changed: &|| {},
        refused: &|| true,
        watch_later: &|_| {},
        steps: &|| crate::stopping::for_restart(0, false),
    };

    /// A restart that failed after it began (the VM was stopped: its boot
    /// failed, the reply timed out, a stop came in) does not show the panes
    /// Live over a dead terminal: they stay Restarting and are watched like
    /// a sent restart. Only one truly refused gets them back.
    #[test]
    fn a_restart_that_failed_after_it_began_is_watched_not_restored() {
        let (ws, ids) = ws_with(&[("box", PaneStatus::Connected)]);
        let later = std::cell::RefCell::new(Vec::new());
        let watch_later = |p: Vec<(u32, PaneStatus)>| later.borrow_mut().extend(p);
        let hooks = RestartHooks {
            refused: &|| false,
            watch_later: &watch_later,
            ..QUIET
        };
        requested_restart(&ws, "box", &hooks, || {
            Err::<(), _>(ApiError::internal("restart timed out"))
        })
        .unwrap_err();
        assert_eq!(status_of(&ws, ids[0]), restarting());
        assert_eq!(later.into_inner(), vec![(ids[0], PaneStatus::Connected)]);
    }

    /// The terminal's open finishing while the pane restarts does not mark
    /// it Live (nor Failed, when the reboot drops it): the restart reattaches.
    #[test]
    fn an_open_finishing_during_a_restart_does_not_change_the_pane() {
        let (ws, ids) = ws_with(&[("box", restarting())]);
        assert!(!ws.set_open_status(ids[0], PaneStatus::Connected));
        assert!(!ws.set_open_status(
            ids[0],
            PaneStatus::Error {
                msg: "not running".into()
            }
        ));
        assert_eq!(status_of(&ws, ids[0]), restarting());
    }

    /// A stop during a restart takes the restarting panes over (a requested
    /// stop, settled as such); the restart's end then leaves them alone.
    #[test]
    fn a_stop_during_a_restart_takes_the_panes_over() {
        let (ws, ids) = ws_with(&[("box", PaneStatus::Connected)]);
        let ((), restart) = requested_restart(&ws, "box", &QUIET, || Ok(())).unwrap();
        let stop = ws.begin_stopping("box");
        assert_eq!(stop, vec![(ids[0], restarting())]);
        assert_eq!(status_of(&ws, ids[0]), PaneStatus::Stopping);
        assert!(!finish(&ws, &restart, None));
        assert_eq!(status_of(&ws, ids[0]), PaneStatus::Stopping);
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
            supervisor_created: None,
            boot: None,
            failure: None,
            workload_ended: false,
            notices: Vec::new(),
            exec_ready: false,
            ending: false,
            ended_unseen: false,
            stop_asked: false,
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
        let hooks = RestartHooks {
            changed: &changed,
            ..QUIET
        };
        let ((), panes) = requested_restart(&ws, "box", &hooks, || {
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
        let ((), panes) = requested_restart(&ws, "box", &QUIET, || Ok(())).unwrap();
        assert!(finish(&ws, &panes, Some(failed.clone())));
        assert_eq!(status_of(&ws, ids[0]), failed);

        let (ws, ids) = ws_with(&[("box", PaneStatus::Connected)]);
        let err = requested_restart(&ws, "box", &QUIET, || {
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
        // Once the restart was sent, a stopped or failed sandbox ended it,
        // whatever run its state names (an older supervisor keeps the first
        // run's `started_at` in its final state; a stop during the reboot).
        for s in [SandboxState::Error, SandboxState::Stopped] {
            assert_eq!(
                poll(Some("run-1"), Some(&state(s, "run-1")), false),
                RestartPoll::Ended
            );
        }
        assert_eq!(poll(Some("run-1"), None, false), RestartPoll::Waiting);
        // No earlier run known (it was stopped): any running run is back.
        assert_eq!(poll(None, Some(&running), true), RestartPoll::Back);
    }
}
