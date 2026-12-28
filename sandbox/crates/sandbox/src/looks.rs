//! Looks at a clone that come by themselves (a list of changed files that
//! follows the agent, a poll for new commits): one at a time for each clone,
//! and after one that hit a limit none for a while.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long a look waits for the one before it, which has limits of its own.
const TURN: Duration = Duration::from_secs(120);

/// How long nothing looks after the first look that hit a limit, and after
/// each one that follows.
const WAITS: [Duration; 2] = [Duration::from_secs(60), Duration::from_secs(300)];

/// After this long without one, the next counts as the first.
const FORGOTTEN: Duration = Duration::from_secs(20 * 60);

#[derive(Debug, Default)]
struct State {
    busy: bool,
    /// Looks that hit a limit, the last one, and why.
    hits: usize,
    last: Option<(Instant, String)>,
}

impl State {
    fn wait(&self, now: Instant) -> Option<(Duration, &str)> {
        let (at, why) = self.last.as_ref()?;
        let wait = WAITS[self.hits.clamp(1, WAITS.len()) - 1];
        let left = (*at + wait).checked_duration_since(now)?;
        (!left.is_zero()).then_some((left, why))
    }

    fn says(&self, now: Instant) -> Option<String> {
        let (left, why) = self.wait(now)?;
        // (A second gone is no minute less.)
        let minutes = (left.as_secs() + 1).div_ceil(60);
        Some(format!("{why}; it is looked at again in {minutes} min"))
    }
}

static ALL: Mutex<Option<HashMap<PathBuf, State>>> = Mutex::new(None);
static FREED: Condvar = Condvar::new();

/// `clone` by the one name it has.
fn key(clone: &Path) -> PathBuf {
    clone.canonicalize().unwrap_or_else(|_| clone.to_path_buf())
}

fn all() -> MutexGuard<'static, Option<HashMap<PathBuf, State>>> {
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}

/// The right to look at a clone, until it is dropped.
#[derive(Debug)]
pub(crate) struct Turn(PathBuf);

impl Turn {
    /// Wait for it. `Err`: why there is none now.
    pub fn of(clone: &Path) -> Result<Self, String> {
        let until = Instant::now() + TURN;
        let clone = key(clone);
        let mut held = all();
        loop {
            let now = Instant::now();
            let state = held
                .get_or_insert_default()
                .entry(clone.clone())
                .or_default();
            if let Some(why) = state.says(now) {
                return Err(why);
            }
            if !state.busy {
                state.busy = true;
                return Ok(Self(clone));
            }
            let Some(left) = until.checked_duration_since(now) else {
                return Err("another look at it takes very long".to_string());
            };
            held = FREED
                .wait_timeout(held, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

impl Turn {
    /// To take `clone` away: wait until no look at it, or at a clone in it, is
    /// under way, up to `within`, and let none begin. `None`: one still is.
    pub fn to_remove(clone: &Path, within: Duration) -> Option<Self> {
        let until = Instant::now() + within;
        let clone = key(clone);
        let mut held = all();
        loop {
            let states = held.get_or_insert_default();
            if !states
                .iter()
                .any(|(at, s)| s.busy && at.starts_with(&clone))
            {
                states.entry(clone.clone()).or_default().busy = true;
                return Some(Self(clone));
            }
            let left = until.checked_duration_since(Instant::now())?;
            held = FREED
                .wait_timeout(held, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut held = all();
        if let Some(states) = held.as_mut() {
            if let Some(state) = states.get_mut(&self.0) {
                state.busy = false;
                if state.last.is_none() {
                    states.remove(&self.0);
                }
            }
        }
        drop(held);
        FREED.notify_all();
    }
}

/// A look at `clone` hit a limit: the next ones wait.
pub fn hit_a_limit(clone: &Path, why: &str) {
    let now = Instant::now();
    let mut held = all();
    let state = held.get_or_insert_default().entry(key(clone)).or_default();
    // Several commands of one look count once.
    if state.wait(now).is_some() {
        return;
    }
    let recent = |at: &Instant| now.duration_since(*at) < FORGOTTEN;
    if !state.last.as_ref().is_some_and(|(at, _)| recent(at)) {
        state.hits = 0;
    }
    state.hits += 1;
    state.last = Some((now, why.to_string()));
}

/// Why nothing looks at `clone` for a while, and for how long.
pub fn waiting(clone: &Path) -> Option<String> {
    let clone = key(clone);
    let held = all();
    held.as_ref()?.get(&clone)?.says(Instant::now())
}

/// Look at `clone` again now: the user asks for it.
pub fn no_wait(clone: &Path) {
    let clone = key(clone);
    if let Some(state) = all().as_mut().and_then(|s| s.get_mut(&clone)) {
        (state.last, state.hits) = (None, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn one_look_at_a_time_for_each_clone() {
        let (a, b) = (Path::new("/looks/a"), Path::new("/looks/b"));
        let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    let _turn = Turn::of(a).unwrap();
                    let n = now.fetch_add(1, Ordering::SeqCst) + 1;
                    most.fetch_max(n, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(10));
                    now.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        assert_eq!(most.load(Ordering::SeqCst), 1);
        let _a = Turn::of(a).unwrap();
        Turn::of(b).unwrap();
        assert!(!all().as_ref().unwrap().contains_key(b), "not kept");
    }

    #[test]
    fn after_a_limit_it_waits_longer_each_time() {
        let c = Path::new("/looks/c");
        let earlier = |by: Duration| {
            let mut held = all();
            let last = &mut held.as_mut().unwrap().get_mut(c).unwrap().last;
            last.as_mut().unwrap().0 -= by;
        };
        let why = || Turn::of(c).unwrap_err();
        assert!(waiting(c).is_none());
        let turn = Turn::of(c).unwrap();
        hit_a_limit(c, "it took too long");
        hit_a_limit(c, "again");
        drop(turn);
        assert_eq!(waiting(c), Some(why()));
        assert_eq!(why(), "it took too long; it is looked at again in 1 min");
        earlier(Duration::from_secs(61));
        assert!(waiting(c).is_none() && Turn::of(c).is_ok());
        hit_a_limit(c, "it took too long");
        assert!(why().ends_with("in 5 min"));
        earlier(Duration::from_secs(301));
        hit_a_limit(c, "x");
        assert!(why().ends_with("in 5 min"));
        // Long ago: as the first one.
        earlier(FORGOTTEN);
        hit_a_limit(c, "x");
        assert!(why().ends_with("in 1 min"));
        no_wait(c);
        assert!(Turn::of(c).is_ok());
    }
}
