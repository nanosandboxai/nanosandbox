//! What the app is doing to a sandbox right now, laid over what the runtime
//! reports: the one place that decides a row's state
//! ([`crate::dto::SandboxRowState`]), so the Sandboxes table and drawer, the
//! Workspace's panes and panel, the palette and the counts all show the
//! same one.
//!
//! The runtime's `stop` / `kill` only ask the supervisor: they answer while
//! the sandbox still runs, and `list` says `running` until it has stopped.
//! So an action is recorded here before it is sent ([`Activities::begin`],
//! from [`crate::acting::with_activity`]) and its row shows
//! what is under way until the runtime's list says it happened:
//!
//! | Action | Shown | Until |
//! |---|---|---|
//! | Stop, Kill, Recreate (its stop) | `Stopping` | stopped, failed, gone, or a new run |
//! | Remove | `Stopping`, then `Removing` once stopped | gone (or the remove is refused) |
//! | Restart, Recreate (its create) | `Restarting` | the request answered |
//! | Start (a restart of a stopped one) | `Starting` | the request answered |
//! | Pause / Resume | `Pausing` / `Resuming` | the list says paused / running |
//! | Snapshot, Fork | `Snapshotting`, `Held` while the list says its VM is | the request answered |
//!
//! A refused or failed request is forgotten at once: the real state is back.
//! A stop (or restart) still under way after [`OVERDUE`] keeps its state
//! with `overdue` set, and Kill is offered again; so does a Pause or Resume
//! whose request is not answered within [`PAUSE_OVERDUE`].
//!
//! A Remove that succeeded takes its row away at once ([`Activities::removed`]):
//! a list begun before that no longer brings it back. A stop asked for before
//! the app was relaunched goes on showing ([`Activities::seed`]).
//!
//! Nothing is guessed about a sandbox the app did not act on, and a record
//! names the run it acts on: one started again under the same name (from the
//! TUI or the CLI, between two lists) never inherits an old `Stopping`.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::dto::{SandboxRow, SandboxRowState};
use crate::error::{ApiError, ApiErrorCode};

/// How long a stop or restart may take before its row offers Kill again (the
/// panes' grace for a requested stop).
pub const OVERDUE: Duration = crate::stopped::REQUESTED_STOP_GRACE;

/// How long an answered Pause or Resume waits for the list to confirm it.
/// The VM process is suspended asynchronously, but within milliseconds; a
/// runtime that does not report `paused` never confirms it, and its row
/// then shows what it does report.
pub const CONFIRM: Duration = Duration::from_secs(3);

/// How long an unanswered Pause or Resume keeps every other control off: the
/// supervisor answers at once, so after that it does not answer at all.
pub const PAUSE_OVERDUE: Duration = Duration::from_secs(5);

/// What the app asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Stop,
    Remove,
    /// A restart of a running sandbox, or the create half of a Recreate.
    Restart,
    /// A start of a stopped one.
    Start,
    Pause,
    Resume,
    /// A snapshot (also a fork's): over when it returned.
    Snapshot,
}

impl Activity {
    fn stops(self) -> bool {
        matches!(self, Activity::Stop | Activity::Remove)
    }

    fn starts(self) -> bool {
        matches!(self, Activity::Restart | Activity::Start)
    }

    fn pauses(self) -> bool {
        matches!(self, Activity::Pause | Activity::Resume)
    }
}

#[derive(Debug, Clone)]
struct Entry {
    id: u64,
    what: Activity,
    /// When it was asked for.
    asked: Instant,
    /// The request has not returned yet.
    in_flight: bool,
    /// The sandbox took it: when, and the [`Activities::generation`] then (a
    /// list read before it says nothing about it).
    sent: Option<(Instant, u64)>,
    /// The run it acts on (`started_at`), read before it was sent.
    run: Option<u64>,
}

/// The actions under way, by sandbox ([`crate::watchers::Watchers`] owns it).
#[derive(Debug, Default)]
pub struct Activities {
    entries: HashMap<String, Vec<Entry>>,
    next_id: u64,
    generation: u64,
    /// The generation each sandbox's last stop was asked for in.
    last_stop: HashMap<String, u64>,
    /// The generation each sandbox was removed in: older lists still have it.
    removed: HashMap<String, u64>,
}

/// Why `what` is refused on the sandbox shown as `row`: the rules its
/// buttons follow (`desktop/src/sandboxes.ts` `blocked`; the two are checked
/// against one table, `desktop/tests/control-cases.json`). What is under way
/// is [`Activities::begin`]'s to judge. A running row takes a Resume: a pause
/// from the CLI since the last list, or one an older runtime does not report,
/// still says running.
pub fn blocked(what: Activity, row: &SandboxRow) -> Option<String> {
    use SandboxRowState as S;
    let name = &row.name;
    let why = match (row.state, what) {
        (S::Paused, Activity::Pause) => "is already paused",
        // Its VM is on hold for the copy; a stop or a restart goes ahead.
        (S::Snapshotting | S::Held, Activity::Pause | Activity::Resume | Activity::Snapshot) => {
            "is being snapshotted"
        }
        (S::Starting, Activity::Pause | Activity::Resume) => "is starting",
        (S::Starting, Activity::Restart | Activity::Start) => "is starting",
        (S::Stopped | S::Error, Activity::Pause | Activity::Resume | Activity::Stop) => {
            "is not running"
        }
        _ => return None,
    };
    Some(format!("{name} {why}"))
}

/// Whether the runtime says the sandbox is not running.
fn terminal(state: SandboxRowState) -> bool {
    matches!(state, SandboxRowState::Stopped | SandboxRowState::Error)
}

fn conflict(msg: String) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

impl Activities {
    /// Goes up whenever something is recorded: read it before listing, and
    /// hand it to [`Activities::settle`] with that list.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Record that the app asks for `what` on `name`, whose supervisor
    /// answers (`alive`) or not, in its run `run`. `Conflict` while another
    /// action is under way that does not allow it.
    pub fn begin(
        &mut self,
        name: &str,
        what: Activity,
        alive: bool,
        run: Option<u64>,
        now: Instant,
    ) -> Result<u64, ApiError> {
        self.allow(name, what, alive, now)?;
        Ok(self.follow(name, what, run, now))
    }

    /// [`Activities::begin`]'s refusal, recording nothing.
    pub fn allow(
        &mut self,
        name: &str,
        what: Activity,
        alive: bool,
        now: Instant,
    ) -> Result<(), ApiError> {
        let Some(entries) = self.entries.get_mut(name) else {
            return Ok(());
        };
        // It has stopped, only no list said so yet.
        if !alive {
            entries.retain(|e| e.in_flight || !e.what.stops());
        }
        let overdue = overdue(entries, now);
        let refused = entries
            .iter()
            .filter(|e| e.in_flight || !e.what.pauses())
            .find_map(|e| match e.what {
                Activity::Remove if e.in_flight => Some("is being removed"),
                // A stop that outlived its grace takes another Kill.
                Activity::Stop | Activity::Remove if what.stops() && overdue => None,
                Activity::Stop | Activity::Remove => Some("is stopping"),
                Activity::Restart if what.stops() && overdue => None,
                Activity::Restart => Some("is restarting"),
                // A starting sandbox can be stopped.
                Activity::Start if what.stops() => None,
                Activity::Start => Some("is starting"),
                // The supervisor does not answer: a Kill stops it by force.
                Activity::Pause | Activity::Resume if what.stops() && overdue => None,
                Activity::Pause => Some("is being paused"),
                Activity::Resume => Some("is being resumed"),
                // It goes ahead, and the snapshot is discarded.
                Activity::Snapshot if what.stops() || what.starts() => None,
                Activity::Snapshot => Some("is being snapshotted"),
            });
        if let Some(why) = refused {
            let refused = conflict(format!("{name} {why}. Try again in a moment."));
            return Err(refused);
        }
        Ok(())
    }

    /// Record `what` as the next part of an action already under way (a
    /// Recreate's create after its stop): never refused; a stop before it
    /// shows first.
    pub fn follow(&mut self, name: &str, what: Activity, run: Option<u64>, now: Instant) -> u64 {
        self.next_id += 1;
        self.generation += 1;
        if what.stops() {
            self.last_stop.insert(name.to_string(), self.generation);
        }
        self.entries
            .entry(name.to_string())
            .or_default()
            .push(Entry {
                id: self.next_id,
                what,
                asked: now,
                in_flight: true,
                sent: None,
                run,
            });
        self.next_id
    }

    /// The sandbox took the stop of every request still in flight on `name`,
    /// while the request goes on (a Remove waits for the stop, saves and
    /// removes).
    pub fn stop_sent(&mut self, name: &str, now: Instant) {
        self.generation += 1;
        let generation = self.generation;
        for e in self.entries.get_mut(name).into_iter().flatten() {
            if e.in_flight && e.what.stops() && e.sent.is_none() {
                e.sent = Some((now, generation));
            }
        }
    }

    /// The request `id` returned. `took`: the sandbox took it, so the row
    /// waits for the list to show it; else it is forgotten, unless its stop
    /// was already sent ([`Activities::stop_sent`]).
    pub fn end(&mut self, name: &str, id: u64, took: bool, now: Instant) {
        self.generation += 1;
        let generation = self.generation;
        let Some(entries) = self.entries.get_mut(name) else {
            return;
        };
        if let Some(e) = entries.iter_mut().find(|e| e.id == id) {
            e.in_flight = false;
            if took && e.sent.is_none() {
                e.sent = Some((now, generation));
            }
        }
        entries.retain(|e| e.id != id || e.sent.is_some());
        if entries.is_empty() {
            self.entries.remove(name);
        }
    }

    /// Whether the app is removing `name` now (its stop included): its
    /// files are not saved meanwhile (`pane_file_save`).
    pub fn removing(&self, name: &str) -> bool {
        self.entries
            .get(name)
            .is_some_and(|es| es.iter().any(|e| e.what == Activity::Remove && e.in_flight))
    }

    /// `name` was removed: nothing is under way on it any more, and a list
    /// begun before now has it no longer ([`Activities::gone`]).
    pub fn removed(&mut self, name: &str) {
        self.generation += 1;
        self.entries.remove(name);
        self.last_stop.remove(name);
        self.removed.insert(name.to_string(), self.generation);
    }

    /// Whether a list begun at `generation` is older than `name`'s removal.
    pub fn gone(&self, name: &str, generation: u64) -> bool {
        self.removed.get(name).is_some_and(|g| *g > generation)
    }

    /// `name`'s run `run` was asked to stop `age` ago, before this launch.
    pub fn seed(&mut self, name: &str, run: u64, age: Duration, now: Instant) {
        if self.entries.contains_key(name) {
            return;
        }
        // A clock that does not go back that far (just booted): long ago.
        let sent = now.checked_sub(age).unwrap_or(now);
        let id = self.follow(name, Activity::Stop, Some(run), sent);
        let generation = self.generation;
        for e in self.entries.get_mut(name).into_iter().flatten() {
            if e.id == id {
                e.in_flight = false;
                // Any list may end it.
                e.sent = Some((sent, generation.saturating_sub(1)));
            }
        }
    }

    /// Whether a stop of `name` was asked for after `generation`.
    pub fn stop_asked_since(&self, name: &str, generation: u64) -> bool {
        self.last_stop.get(name).is_some_and(|g| *g > generation)
    }

    /// Forget what `rows` (the runtime's list, begun at `generation`) shows
    /// has happened.
    pub fn settle(&mut self, rows: &[SandboxRow], generation: u64, now: Instant) {
        self.removed.retain(|_, g| *g > generation);
        self.entries.retain(|name, entries| {
            let row = rows.iter().find(|r| &r.name == name);
            entries.retain(|e| {
                let Some((sent, at)) = e.sent.filter(|_| !e.in_flight) else {
                    return true;
                };
                if at > generation {
                    return true;
                }
                let Some(row) = row else { return false };
                let done = terminal(row.state)
                    || match e.what {
                        Activity::Stop | Activity::Remove => {
                            // A new run: the one it stopped is over.
                            e.run.is_some()
                                && row.started_at_ms.is_some()
                                && e.run != row.started_at_ms
                        }
                        Activity::Start | Activity::Restart | Activity::Snapshot => true,
                        Activity::Pause => row.state == SandboxRowState::Paused,
                        Activity::Resume => row.state != SandboxRowState::Paused,
                    };
                !(done || (e.what.pauses() && now.duration_since(sent) >= CONFIRM))
            });
            !entries.is_empty()
        });
    }

    /// `row` as the app shows it: the runtime's state, or what is under way.
    pub fn show(&self, row: &SandboxRow, now: Instant) -> SandboxRow {
        let mut shown = row.clone();
        let Some(entries) = self.entries.get(&row.name) else {
            return shown;
        };
        let ended = terminal(row.state);
        let find = |f: fn(Activity) -> bool| entries.iter().rev().find(|e| f(e.what));
        if find(Activity::stops).is_some() {
            let removing = entries
                .iter()
                .any(|e| e.what == Activity::Remove && e.in_flight);
            if ended && removing {
                shown.state = SandboxRowState::Removing;
            } else {
                shown.state = SandboxRowState::Stopping;
                // Stopped, its work still being saved: nothing left to kill.
                shown.overdue = !ended && overdue(entries, now);
            }
        } else if let Some(e) = find(Activity::starts) {
            if e.what == Activity::Restart {
                shown.state = SandboxRowState::Restarting;
                shown.overdue = overdue(entries, now);
            } else if ended {
                shown.state = SandboxRowState::Starting;
                // The old run's: its uptime and exit are not this one's.
                shown.started_at_ms = None;
                shown.exit_code = None;
            }
        } else if entries.iter().any(|e| e.what == Activity::Snapshot) && !ended {
            if row.state != SandboxRowState::Held {
                shown.state = SandboxRowState::Snapshotting;
            }
        } else if let Some(e) = find(Activity::pauses).filter(|_| !ended) {
            shown.state = if e.what == Activity::Pause {
                SandboxRowState::Pausing
            } else {
                SandboxRowState::Resuming
            };
            shown.overdue = overdue(entries, now);
        }
        shown
    }

    /// Whether anything is under way whose end should show soon (the watcher
    /// then lists faster); an overdue stop no longer counts, nor a snapshot.
    pub fn awaited(&self, now: Instant) -> bool {
        self.entries
            .values()
            .any(|es| !overdue(es, now) && es.iter().any(|e| e.what != Activity::Snapshot))
    }

    /// Whether the app is taking a snapshot.
    pub fn snapshotting(&self) -> bool {
        let mut all = self.entries.values().flatten();
        all.any(|e| e.what == Activity::Snapshot)
    }
}

/// Whether every stop in `entries` (with none, every restart; with none,
/// every unanswered pause) is past its grace, counted from when the sandbox
/// took it. Never while a Remove runs: it gives up by itself, and no Kill is
/// taken meanwhile.
fn overdue(entries: &[Entry], now: Instant) -> bool {
    if entries
        .iter()
        .any(|e| e.what == Activity::Remove && e.in_flight)
    {
        return false;
    }
    let of = |f: fn(Activity) -> bool, grace: Duration| {
        let mut since = entries
            .iter()
            .filter(|e| f(e.what))
            .map(|e| match (e.what, e.sent) {
                // Not answered yet: a restart answers only once it is back.
                (_, None) => e.asked,
                (_, Some((sent, _))) => sent,
            })
            .peekable();
        since
            .peek()
            .is_some()
            .then(|| since.all(|t| now.duration_since(t) >= grace))
    };
    of(Activity::stops, OVERDUE)
        .or_else(|| of(Activity::starts, OVERDUE))
        .or_else(|| of(Activity::pauses, PAUSE_OVERDUE))
        .unwrap_or(false)
}

#[cfg(test)]
#[path = "activity_tests.rs"]
mod tests;
