//! What the row shows around a request, seen from inside it: the action is
//! recorded and sent to the frontend before the request runs.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use super::*;
use crate::commands::workspace::Workspace;
use crate::dto::{SandboxRow, SandboxRowState as S};
use crate::error::ApiErrorCode;

#[derive(Clone)]
struct App(Rc<Inner>);

struct Inner {
    watchers: Watchers,
    /// Every row state, or "gone", the frontend was sent.
    sent: RefCell<Vec<String>>,
    alive: Cell<bool>,
}

impl Host for App {
    fn watchers(&self) -> impl std::ops::Deref<Target = Watchers> {
        &self.0.watchers
    }
    fn emit(&self, patch: &SandboxesPatch) {
        let mut sent = self.0.sent.borrow_mut();
        sent.extend(patch.upserted.iter().map(|r| format!("{:?}", r.state)));
        sent.extend(patch.removed.iter().map(|_| "gone".to_string()));
    }
    fn alive(&self, _: &str) -> bool {
        self.0.alive.get()
    }
    fn run(&self, _: &str) -> Option<u64> {
        Some(1)
    }
}

fn row(state: S) -> SandboxRow {
    SandboxRow {
        name: "web".into(),
        image: "img".into(),
        agent: None,
        model: None,
        state,
        overdue: false,
        exit_code: None,
        ports: Vec::new(),
        project: None,
        branch: None,
        started_at_ms: Some(1),
        labels: BTreeMap::new(),
    }
}

impl App {
    fn new(state: S) -> Self {
        let app = App(Rc::new(Inner {
            watchers: Watchers::default(),
            sent: RefCell::default(),
            alive: Cell::new(!matches!(state, S::Stopped | S::Error)),
        }));
        app.0.watchers.set_baseline(vec![row(state)], 0);
        app
    }
    fn shown(&self) -> Option<S> {
        self.0.watchers.shown("web").map(|r| r.state)
    }
    fn sent(&self) -> Vec<String> {
        self.0.sent.borrow().clone()
    }
    fn list(&self, rows: Vec<SandboxRow>) {
        let w = &self.0.watchers;
        let patch = w.advance(rows, w.generation());
        self.emit(&patch);
    }
}

fn busy() -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, "busy")
}

/// The row is Stopping, at the frontend too, before the stop is sent; the
/// ack changes nothing; the list ends it.
#[test]
fn an_action_is_recorded_and_sent_to_the_frontend_before_the_request() {
    let app = App::new(S::Running);
    with_activity(&app, "web", Activity::Stop, || {
        assert_eq!(app.shown(), Some(S::Stopping));
        assert_eq!(app.sent(), ["Stopping"]);
        Ok(())
    })
    .unwrap();
    assert_eq!(app.shown(), Some(S::Stopping), "acknowledged");
    app.list(vec![row(S::Running)]);
    app.list(vec![row(S::Stopped)]);
    assert_eq!(app.sent(), ["Stopping", "Stopped"]);
}

/// Refused: the real state, at the frontend too, when it returns. A panic
/// counts as refused.
#[test]
fn a_refused_request_is_forgotten_when_it_returns() {
    let app = App::new(S::Running);
    assert!(with_activity(&app, "web", Activity::Pause, || Err::<(), _>(busy())).is_err());
    assert_eq!(app.sent(), ["Pausing", "Running"]);
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = with_activity(
            &app,
            "web",
            Activity::Restart,
            || -> Result<(), ApiError> { panic!("bug") },
        );
    }));
    assert!(r.is_err());
    assert_eq!(app.shown(), Some(S::Running));
    // Failed, but the sandbox did stop: the next list says so, not "running".
    let r = with_activity(&app, "web", Activity::Stop, || {
        app.0.alive.set(false);
        Err::<(), _>(busy())
    });
    assert!(r.is_err());
    assert_eq!(app.shown(), Some(S::Stopping));
}

/// What the state does not allow is refused before anything is sent or
/// shown: the same for a typed command as for a button.
#[test]
fn a_request_the_state_does_not_allow_never_runs() {
    for (state, what, why) in [
        (S::Paused, Activity::Pause, "web is already paused."),
        (S::Running, Activity::Resume, "web is not paused."),
        (S::Starting, Activity::Restart, "web is starting."),
        (S::Stopped, Activity::Pause, "web is not running."),
    ] {
        let app = App::new(state);
        let e = with_activity(&app, "web", what, || -> Result<(), ApiError> {
            panic!("sent")
        })
        .unwrap_err();
        assert_eq!((e.code, e.message.as_str()), (ApiErrorCode::Conflict, why));
        assert!(app.sent().is_empty());
    }
    let app = App::new(S::Running);
    with_activity(&app, "web", Activity::Stop, || {
        let e = with_activity(&app, "web", Activity::Pause, || Ok(())).unwrap_err();
        assert!(e.message.starts_with("web is stopping"), "{}", e.message);
        Ok(())
    })
    .unwrap();
    // The list is behind: it stopped since. A Start is not "already running".
    let app = App::new(S::Running);
    app.0.alive.set(false);
    with_activity(&app, "web", Activity::Start, || Ok(())).unwrap();
}

/// A Remove ends with no row, at once: not Stopping, and an older list that
/// still has it does not bring it back; a new sandbox of that name does.
#[test]
fn a_removed_sandbox_is_gone_when_the_remove_returns() {
    let app = App::new(S::Running);
    let w = &app.0.watchers;
    let before = w.generation();
    with_activity(&app, "web", Activity::Remove, || {
        w.stop_sent("web");
        app.list(vec![row(S::Running)]);
        app.list(vec![row(S::Stopped)]);
        Ok(())
    })
    .unwrap();
    assert_eq!(app.shown(), None);
    assert_eq!(app.sent(), ["Stopping", "Removing", "gone"]);
    let late = w.advance(vec![row(S::Stopped)], before);
    assert!(late.is_empty(), "{late:?}");
    app.list(vec![row(S::Starting)]);
    assert_eq!(app.shown(), Some(S::Starting));
    // Refused: still there, as it is.
    let app = App::new(S::Stopped);
    assert!(with_activity(&app, "web", Activity::Remove, || Err::<(), _>(busy())).is_err());
    assert_eq!(app.sent(), ["Removing", "Stopped"]);
}

/// Kill (Close pane) on a stopped sandbox: nothing stops, so nothing is
/// shown; unless its work is saved, when no Start may be offered.
#[test]
fn closing_a_stopped_sandbox_does_not_flash_stopping() {
    let app = App::new(S::Stopped);
    with_stop(&app, "web", Activity::Stop, false, || Ok(())).unwrap();
    assert!(app.sent().is_empty());
    with_stop(&app, "web", Activity::Stop, true, || {
        assert_eq!(app.shown(), Some(S::Stopping));
        Ok(())
    })
    .unwrap();
}

/// A whole requested stop as the app runs it: the row and the panes say
/// Stopping before it is sent; a refused one gives both back.
#[test]
fn a_requested_stop_marks_row_and_panes_before_it_is_sent() {
    use crate::store::{NewPane, PaneMode, PaneStatus};
    for refuse in [false, true] {
        let app = App::new(S::Running);
        let ws = Workspace::default();
        let id = ws.add(
            NewPane {
                sandbox: "web".into(),
                agent: Some("claude".into()),
                display_name: None,
                model: None,
                project: None,
                branch: None,
                folder: false,
                mode: PaneMode::Interactive,
            },
            None,
        );
        ws.set_status(id, PaneStatus::Connected);
        let hooks = crate::stopped::StopHooks {
            changed: &|| {},
            session_open: &|_| true,
            settle_later: &|_| {},
            record: &|| {},
        };
        let r = with_stop(&app, "web", Activity::Stop, false, || {
            let stop = || {
                assert_eq!(app.shown(), Some(S::Stopping));
                assert_eq!(ws.status_of(id), Some(PaneStatus::Stopping));
                if refuse {
                    Err(busy())
                } else {
                    Ok(())
                }
            };
            crate::stopped::requested_stop(&ws, "web", &hooks, stop, || None)
        });
        assert_eq!(r.is_err(), refuse);
        let (row, pane) = if refuse {
            (S::Running, PaneStatus::Connected)
        } else {
            (S::Stopping, PaneStatus::Stopping)
        };
        assert_eq!((app.shown(), ws.status_of(id)), (Some(row), Some(pane)));
    }
}

/// Recreate: Stopping, then Restarting until the new sandbox runs, or the
/// real state when its create never starts.
#[test]
fn recreating_holds_the_row_until_it_ends() {
    let app = App::new(S::Running);
    with_activity(&app, "web", Activity::Stop, || Ok(())).unwrap();
    let acting = Acting::recreating(&app, "web");
    app.list(vec![row(S::Stopped)]);
    assert_eq!(app.shown(), Some(S::Restarting));
    drop(acting);
    assert_eq!(app.shown(), Some(S::Stopped));
    assert_eq!(app.sent(), ["Stopping", "Restarting", "Stopped"]);
}
