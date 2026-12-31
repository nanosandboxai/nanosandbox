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
pub(crate) struct App(Rc<Inner>);

struct Inner {
    name: String,
    watchers: Watchers,
    /// Every row state, or "gone", the frontend was sent.
    sent: RefCell<Vec<String>>,
    alive: Cell<bool>,
    /// The stops recorded in the sandbox.
    marked: Cell<u32>,
    /// Runs when one is.
    on_mark: RefCell<Box<dyn Fn()>>,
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
    fn mark_stop(&self, name: &str) {
        assert_eq!(name, self.0.name);
        self.0.marked.set(self.0.marked.get() + 1);
        (self.0.on_mark.borrow())();
    }
}

fn row(state: S) -> SandboxRow {
    SandboxRow {
        project_id: None,
        folders: Vec::new(),
        name: "web".into(),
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
        started_at_ms: Some(1),
        labels: BTreeMap::new(),
    }
}

impl App {
    fn new(state: S) -> Self {
        Self::named("web", state)
    }
    pub(crate) fn named(name: &str, state: S) -> Self {
        let app = App(Rc::new(Inner {
            name: name.to_string(),
            watchers: Watchers::default(),
            sent: RefCell::default(),
            alive: Cell::new(!matches!(state, S::Stopped | S::Error)),
            marked: Cell::new(0),
            on_mark: RefCell::new(Box::new(|| {})),
        }));
        let row = SandboxRow {
            name: name.to_string(),
            ..row(state)
        };
        app.0
            .watchers
            .set_baseline(vec![row], app.0.watchers.begin_list());
        app
    }
    pub(crate) fn shown(&self) -> Option<S> {
        self.0.watchers.shown(&self.0.name).map(|r| r.state)
    }
    fn sent(&self) -> Vec<String> {
        self.0.sent.borrow().clone()
    }
    /// How many stops were recorded in the sandbox.
    pub(crate) fn marked(&self) -> u32 {
        self.0.marked.get()
    }
    pub(crate) fn on_mark(&self, f: impl Fn() + 'static) {
        *self.0.on_mark.borrow_mut() = Box::new(f);
    }
    fn list(&self, rows: Vec<SandboxRow>) {
        let w = &self.0.watchers;
        let patch = w.advance(rows, w.begin_list());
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
    // A row that says Running may be paused: Resume goes through.
    let app = App::new(S::Running);
    with_activity(&app, "web", Activity::Resume, || Ok(())).unwrap();
    // The list is behind: it stopped since. A Start is not "already running".
    let app = App::new(S::Running);
    app.0.alive.set(false);
    with_activity(&app, "web", Activity::Start, || Ok(())).unwrap();
}

/// A snapshot shows from before it is asked for until it returned; a stop goes
/// ahead meanwhile, a Pause and a second one do not.
#[test]
fn a_snapshot_shows_while_it_is_taken() {
    let app = App::new(S::Running);
    with_activity(&app, "web", Activity::Snapshot, || {
        assert_eq!(app.shown(), Some(S::Snapshotting));
        // On hold only while the runtime says so.
        app.list(vec![row(S::Held)]);
        assert_eq!(app.shown(), Some(S::Held));
        app.list(vec![row(S::Snapshotting)]);
        for what in [Activity::Pause, Activity::Resume, Activity::Snapshot] {
            let e = with_activity(&app, "web", what, || Ok(())).unwrap_err();
            assert!(
                e.message.starts_with("web is being snapshotted"),
                "{}",
                e.message
            );
        }
        Ok(())
    })
    .unwrap();
    app.list(vec![row(S::Running)]);
    assert_eq!(
        app.sent(),
        ["Snapshotting", "Held", "Snapshotting", "Running"]
    );
    let r = with_activity(&app, "web", Activity::Snapshot, || {
        with_activity(&app, "web", Activity::Stop, || Ok(())).unwrap();
        assert_eq!(app.shown(), Some(S::Stopping));
        Err::<(), _>(busy())
    });
    assert!(r.is_err());
    assert_eq!(app.shown(), Some(S::Stopping));
    // A stopped one stays as it is.
    let app = App::new(S::Stopped);
    with_activity(&app, "web", Activity::Snapshot, || Ok(())).unwrap();
    assert!(app.sent().is_empty());
}

/// A Remove ends with no row, at once: not Stopping, and an older list that
/// still has it does not bring it back; a new sandbox of that name does.
#[test]
fn a_removed_sandbox_is_gone_when_the_remove_returns() {
    let app = App::new(S::Running);
    let w = &app.0.watchers;
    let before = w.begin_list();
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
                project_id: None,
                folders: Vec::new(),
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

/// The runtime of a Remove: `stop` and `wait_stopped` answer as told.
struct FakeRemove {
    app: App,
    stop: Result<(), ApiError>,
    wait: Result<(), ApiError>,
}

impl crate::remove::RemoveOps for FakeRemove {
    fn state(&self, _: &str) -> Result<S, ApiError> {
        Ok(if self.app.0.alive.get() {
            S::Running
        } else {
            S::Stopped
        })
    }
    fn stop(&self, _: &str) -> Result<(), ApiError> {
        assert_eq!(self.app.marked(), 0, "recorded before it was taken");
        self.stop.clone()
    }
    fn wait_stopped(&self, _: &str, _: std::time::Duration) -> Result<(), ApiError> {
        assert_eq!(self.app.marked(), 1, "recorded once taken");
        self.wait.clone()?;
        self.app.0.alive.set(false);
        Ok(())
    }
    fn remove(&self, _: &str) -> Result<(), ApiError> {
        Ok(())
    }
}

/// A Remove through the ops the app gives it: a stop the sandbox took is
/// recorded then, once, and its row goes on saying Stopping however the
/// remove ends; a refused one records nothing and the real state is back.
#[test]
fn a_remove_tells_the_row_and_the_sandbox_once_its_stop_is_taken() {
    let remove = |stop, wait| {
        let app = App::new(S::Running);
        let ops = FakeRemove {
            app: app.clone(),
            stop,
            wait,
        };
        let taken = StopTaken::new(&app, "web");
        let r = with_stop(&app, "web", Activity::Remove, true, || {
            let telling = TellingOps {
                ops: &ops,
                taken: &taken,
            };
            let mut save = || {
                app.list(vec![row(S::Stopped)]);
                assert_eq!(app.shown(), Some(S::Removing));
                Ok(())
            };
            crate::remove::stop_and_remove(&telling, "web", crate::remove::STOP_WAIT, &mut save)
        });
        if r.is_ok() {
            // What `requested_stop` does with any stop that returned.
            taken.record();
        }
        (r.is_ok(), app)
    };
    let (ok, app) = remove(Ok(()), Ok(()));
    assert!(ok);
    assert_eq!((app.shown(), app.marked()), (None, 1));
    assert_eq!(app.sent(), ["Stopping", "Removing", "gone"]);

    let (ok, app) = remove(Ok(()), Err(busy()));
    assert!(!ok);
    app.list(vec![row(S::Running)]);
    assert_eq!((app.shown(), app.marked()), (Some(S::Stopping), 1));

    let (ok, app) = remove(Err(busy()), Ok(()));
    assert!(!ok);
    assert_eq!((app.shown(), app.marked()), (Some(S::Running), 0));
}
