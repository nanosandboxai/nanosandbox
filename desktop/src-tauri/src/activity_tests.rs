//! The state a row shows while the app acts on its sandbox.

use super::*;
use std::collections::BTreeMap;
use SandboxRowState as S;

fn row(state: S, run: Option<u64>) -> SandboxRow {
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
        started_at_ms: run,
        labels: BTreeMap::new(),
    }
}

/// An [`Activities`], the runtime's row, and a clock.
struct World {
    acts: Activities,
    real: Option<SandboxRow>,
    now: Instant,
}

impl World {
    fn new(state: S) -> Self {
        Self {
            acts: Activities::default(),
            real: Some(row(state, Some(1))),
            now: Instant::now(),
        }
    }
    fn real(&mut self, state: S, run: u64) {
        self.real = Some(row(state, Some(run)));
    }
    /// A list read now, then what the row shows.
    fn list(&mut self) -> Option<(S, bool)> {
        let generation = self.acts.generation();
        let rows: Vec<_> = self.real.iter().cloned().collect();
        self.acts.settle(&rows, generation, self.now);
        self.shown()
    }
    fn shown(&self) -> Option<(S, bool)> {
        let r = self.acts.show(self.real.as_ref()?, self.now);
        Some((r.state, r.overdue))
    }
    fn begin(&mut self, what: Activity) -> Result<u64, ApiError> {
        let alive = self
            .real
            .as_ref()
            .is_some_and(|r| !matches!(r.state, S::Stopped | S::Error));
        let run = self.real.as_ref().and_then(|r| r.started_at_ms);
        self.acts.begin("web", what, alive, run, self.now)
    }
    /// Asked for and acknowledged.
    fn done(&mut self, what: Activity) -> u64 {
        let id = self.begin(what).unwrap();
        self.acts.end("web", id, true, self.now);
        id
    }
    fn wait(&mut self, d: Duration) {
        self.now += d;
    }
}

const OK: Option<(S, bool)> = Some((S::Running, false));
const STOPPING: Option<(S, bool)> = Some((S::Stopping, false));

/// Kill and Stop are acknowledged while the sandbox still runs: the row
/// says Stopping from the click, through the ack and every list that still
/// says running, until one says it stopped (or failed, or it is gone).
#[test]
fn a_stop_shows_stopping_until_the_sandbox_stopped() {
    for end in [Some(S::Stopped), Some(S::Error), None] {
        let mut w = World::new(S::Running);
        let id = w.begin(Activity::Stop).unwrap();
        assert_eq!(w.shown(), STOPPING, "before the request is sent");
        w.acts.end("web", id, true, w.now);
        for _ in 0..5 {
            w.wait(Duration::from_secs(1));
            assert_eq!(w.list(), STOPPING, "acknowledged, still running");
            assert!(w.acts.awaited(w.now), "listed faster meanwhile");
        }
        match end {
            Some(s) => w.real(s, 1),
            None => w.real = None,
        }
        assert_eq!(w.list(), end.map(|s| (s, false)));
        assert!(!w.acts.awaited(w.now));
    }
}

/// A list begun before the stop was sent says nothing about it, even one
/// that reads stopped (it was started a moment ago).
#[test]
fn a_list_older_than_the_stop_does_not_end_it() {
    let mut w = World::new(S::Running);
    let before = w.acts.generation();
    w.done(Activity::Stop);
    w.acts.settle(&[row(S::Stopped, Some(0))], before, w.now);
    w.acts.settle(&[], before, w.now);
    assert_eq!(w.list(), STOPPING);
}

/// A refused or failed request puts the real state back at once.
#[test]
fn a_refused_action_shows_the_real_state_again() {
    for what in [
        Activity::Stop,
        Activity::Remove,
        Activity::Restart,
        Activity::Pause,
    ] {
        let mut w = World::new(S::Running);
        let id = w.begin(what).unwrap();
        assert_ne!(w.shown(), OK, "{what:?}");
        w.acts.end("web", id, false, w.now);
        assert_eq!(w.shown(), OK, "{what:?}");
        assert!(!w.acts.awaited(w.now));
    }
}

/// A stop that outlives the grace stays Stopping and offers Kill again; the
/// new Kill starts a new grace, and the end still shows.
#[test]
fn an_overdue_stop_takes_another_kill() {
    let mut w = World::new(S::Running);
    w.done(Activity::Stop);
    assert!(w.begin(Activity::Stop).is_err(), "already stopping");
    w.wait(OVERDUE);
    assert_eq!(w.list(), Some((S::Stopping, true)));
    assert!(!w.acts.awaited(w.now), "back to the normal poll");
    for what in [Activity::Pause, Activity::Restart] {
        assert!(w.begin(what).is_err(), "{what:?} never while stopping");
    }
    w.done(Activity::Stop);
    assert_eq!(w.list(), STOPPING);
    w.real(S::Stopped, 1);
    assert_eq!(w.list(), Some((S::Stopped, false)));
}

/// Stopped outside the app, crashed or exited by itself: shown as it is,
/// never Stopping.
#[test]
fn a_sandbox_the_app_did_not_stop_never_shows_stopping() {
    let mut w = World::new(S::Running);
    assert_eq!(w.list(), OK);
    w.real(S::Error, 1);
    assert_eq!(w.list(), Some((S::Error, false)));
}

/// Stopped and started again (TUI, CLI) between two lists: the new run is
/// not Stopping.
#[test]
fn a_new_run_does_not_inherit_an_old_stopping() {
    let mut w = World::new(S::Running);
    w.done(Activity::Stop);
    assert_eq!(w.list(), STOPPING);
    w.real(S::Running, 2);
    assert_eq!(w.list(), OK);
}

/// Started again from the app before a list said it stopped (the pane reads
/// its state file): the Start is not refused and nothing says Stopping.
#[test]
fn a_start_right_after_a_stop_replaces_it() {
    let mut w = World::new(S::Running);
    w.done(Activity::Stop);
    let before = w.acts.generation();
    let id = w
        .acts
        .begin("web", Activity::Start, false, Some(1), w.now)
        .expect("it has stopped");
    w.real(S::Stopped, 1);
    assert_eq!(w.shown(), Some((S::Starting, false)));
    w.real(S::Starting, 2);
    assert_eq!(w.list(), Some((S::Starting, false)));
    // A starting sandbox can be killed; its Start then failing is no news.
    let kill = w.begin(Activity::Stop).unwrap();
    assert_eq!(w.shown(), STOPPING);
    assert!(w.acts.stop_asked_since("web", before));
    assert!(!w.acts.stop_asked_since("web", w.acts.generation()));
    w.acts.end("web", id, false, w.now);
    w.acts.end("web", kill, true, w.now);
    assert_eq!(w.list(), STOPPING);
    w.real(S::Stopped, 2);
    assert_eq!(w.list(), Some((S::Stopped, false)));
}

/// Remove: Stopping while the sandbox stops, Removing while its work is
/// saved and it is removed; a stop that was sent but timed out stays
/// Stopping (with Kill) although the remove was refused.
#[test]
fn a_remove_stops_then_removes() {
    let mut w = World::new(S::Running);
    w.begin(Activity::Remove).unwrap();
    w.acts.stop_sent("web", w.now);
    assert_eq!(w.list(), STOPPING);
    w.real(S::Stopped, 1);
    assert_eq!(w.list(), Some((S::Removing, false)));
    assert!(w.begin(Activity::Start).is_err(), "not while it is removed");
    // Removed: nothing is left of it, whatever an older list says, and a new
    // sandbox of the same name begins clean.
    let old = w.acts.generation();
    w.acts.removed("web");
    assert!(w.acts.gone("web", old));
    assert!(!w.acts.awaited(w.now));
    w.real(S::Starting, 2);
    assert_eq!(w.shown(), Some((S::Starting, false)));
    assert!(!w.acts.gone("web", w.acts.generation()));

    let mut w = World::new(S::Running);
    let id = w.begin(Activity::Remove).unwrap();
    w.acts.stop_sent("web", w.now);
    w.wait(OVERDUE);
    // No Kill while the remove still runs: it would be refused.
    assert_eq!(w.list(), STOPPING);
    assert!(w.begin(Activity::Stop).is_err());
    w.acts.end("web", id, false, w.now);
    assert_eq!(w.list(), Some((S::Stopping, true)));
    assert!(w.begin(Activity::Stop).is_ok());
    // A stopped one is only removed; a refusal puts Stopped back.
    let mut w = World::new(S::Stopped);
    let id = w.begin(Activity::Remove).unwrap();
    assert_eq!(w.shown(), Some((S::Removing, false)));
    w.acts.end("web", id, false, w.now);
    assert_eq!(w.shown(), Some((S::Stopped, false)));
}

/// Restarting until the request answers (it runs again), whatever the list
/// says meanwhile; no other action until then, Kill once it is overdue.
#[test]
fn a_restart_shows_restarting_until_it_runs() {
    let mut w = World::new(S::Running);
    let id = w.begin(Activity::Restart).unwrap();
    for (state, run) in [(S::Running, 1), (S::Starting, 2), (S::Running, 2)] {
        w.real(state, run);
        assert_eq!(w.list(), Some((S::Restarting, false)), "{state:?}");
        assert!(w.begin(Activity::Stop).is_err());
    }
    w.wait(OVERDUE);
    assert_eq!(w.list(), Some((S::Restarting, true)));
    let kill = w.begin(Activity::Stop).unwrap();
    w.acts.end("web", kill, false, w.now);
    w.acts.end("web", id, true, w.now);
    assert_eq!(w.list(), OK);
}

/// Recreate: its stop, then its create, with no moment in between that
/// offers Start or Remove.
#[test]
fn a_recreate_goes_from_stopping_to_restarting() {
    let mut w = World::new(S::Running);
    w.done(Activity::Stop);
    let create = w.acts.follow("web", Activity::Restart, Some(1), w.now);
    assert_eq!(w.list(), STOPPING);
    w.real(S::Stopped, 1);
    assert_eq!(w.list(), Some((S::Restarting, false)));
    w.real(S::Starting, 2);
    assert_eq!(w.list(), Some((S::Restarting, false)));
    w.real(S::Running, 2);
    w.acts.end("web", create, true, w.now);
    assert_eq!(w.list(), OK);
}

/// Pausing until the list says paused; a runtime that never reports it goes
/// back to what it does report.
#[test]
fn pause_and_resume_wait_for_the_list() {
    let mut w = World::new(S::Running);
    w.done(Activity::Pause);
    assert_eq!(w.list(), Some((S::Pausing, false)), "not suspended yet");
    w.real(S::Paused, 1);
    assert_eq!(w.list(), Some((S::Paused, false)));
    w.done(Activity::Resume);
    assert_eq!(w.list(), Some((S::Resuming, false)));
    w.real(S::Running, 1);
    assert_eq!(w.list(), OK);

    // An older helper: `paused` never comes.
    w.done(Activity::Pause);
    w.wait(CONFIRM);
    assert_eq!(w.list(), OK);
    // A paused one can be stopped.
    w.real(S::Paused, 1);
    w.done(Activity::Stop);
    assert_eq!(w.list(), STOPPING);
}

/// A supervisor that answers neither: Kill is the way out.
#[test]
fn an_unanswered_pause_takes_a_kill() {
    for what in [Activity::Pause, Activity::Resume] {
        let mut w = World::new(S::Running);
        w.begin(what).unwrap();
        assert!(w.begin(Activity::Stop).is_err());
        w.wait(PAUSE_OVERDUE);
        assert_eq!(w.list().map(|s| s.1), Some(true), "{what:?}");
        assert!(w.begin(Activity::Restart).is_err());
        w.begin(Activity::Stop).unwrap();
        assert_eq!(w.shown(), STOPPING);
    }
}

/// A stop asked for before the app was relaunched: still Stopping, its
/// grace counted from when it was asked; over once the list says so.
#[test]
fn a_stop_from_before_the_launch_goes_on() {
    // Past the grace by 10 s (the grace is longer on Windows).
    let late_age = OVERDUE + Duration::from_secs(10);
    for (age, late) in [(Duration::from_secs(3), false), (late_age, true)] {
        let mut w = World::new(S::Running);
        // The test's clock must reach back that far.
        w.now += late_age + Duration::from_secs(20);
        w.acts.seed("web", 1, age, w.now);
        assert_eq!(w.list(), Some((S::Stopping, late)));
        w.real(S::Stopped, 1);
        assert_eq!(w.list(), Some((S::Stopped, false)));
    }
    let mut w = World::new(S::Running);
    w.acts.seed("web", 1, Duration::ZERO, w.now);
    w.real(S::Running, 2);
    assert_eq!(w.list(), OK, "another run");
}

/// The core refuses what the buttons do not offer: one table for both
/// (`desktop/src/sandboxes.ts` `blocked`, `desktop/tests/sandbox-states.test.ts`).
#[test]
fn typed_commands_follow_the_buttons_rules() {
    let cases: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("../../tests/control-cases.json")).unwrap();
    assert!(cases.len() > 20);
    for c in &cases {
        let state = match c["state"].as_str().unwrap() {
            "starting" => S::Starting,
            "running" => S::Running,
            "paused" => S::Paused,
            "snapshotting" => S::Snapshotting,
            "held" => S::Held,
            "stopped" => S::Stopped,
            "error" => S::Error,
            other => panic!("{other}"),
        };
        let what = match c["control"].as_str().unwrap() {
            "pause" => Activity::Pause,
            "resume" => Activity::Resume,
            "restart" => Activity::Restart,
            "stop" => Activity::Stop,
            "remove" => Activity::Remove,
            other => panic!("{other}"),
        };
        let why = blocked(what, &row(state, None));
        assert_eq!(why.as_deref(), c["why"].as_str(), "{c}");
    }
}

/// While the app removes a sandbox (its stop included) its files are not
/// saved: the editor's Save asks [`Activities::removing`].
#[test]
fn a_remove_under_way_is_known_until_it_ends() {
    let mut w = World::new(S::Running);
    assert!(!w.acts.removing("web"));
    w.done(Activity::Stop);
    assert!(!w.acts.removing("web"), "a stop is no remove");
    let mut w = World::new(S::Running);
    let id = w.begin(Activity::Remove).unwrap();
    assert!(w.acts.removing("web"));
    w.acts.stop_sent("web", w.now);
    w.real(S::Stopped, 1);
    w.list();
    assert!(w.acts.removing("web"));
    assert!(!w.acts.removing("other"));
    // Refused or failed: its files can be saved again.
    w.acts.end("web", id, false, w.now);
    assert!(!w.acts.removing("web"));
}
