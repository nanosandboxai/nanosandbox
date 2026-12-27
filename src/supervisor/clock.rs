//! The guest's clock follows the host's: a guest does not notice that its host slept,
//! and goes on hours late (certificates and tokens fail then). The supervisor tells
//! the guest's agent the time when it begins, every minute, and as soon as it sees
//! that the host slept or that its clock was set. The guest sets its own when that
//! is off by more than a second.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use runtime::exec::{ExecClient, ExecError};
use tracing::{debug, info, warn};

/// How often the guest is told the time.
const EVERY: Duration = Duration::from_secs(60);
/// How often this looks whether the host slept.
const LOOK: Duration = Duration::from_secs(1);
/// How long the guest may take to answer.
const WITHIN: Duration = Duration::from_secs(5);
/// How soon it is told again when it did not answer (it is paused, or starting
/// again), or too late: what it was told may have been old by then.
const AGAIN: Duration = Duration::from_secs(5);
/// An answer after this says that the time was old when the guest got it.
const PROMPT: Duration = Duration::from_millis(500);

/// When the guest is to be told the time.
struct Schedule {
    /// The clocks at the last look.
    seen: (SystemTime, Instant),
    /// Told next after this; at once when it is `None`.
    next: Option<Instant>,
}

impl Schedule {
    fn new(wall: SystemTime, steady: Instant) -> Self {
        Self {
            seen: (wall, steady),
            next: None,
        }
    }

    /// One look at the clocks, every [`LOOK`]. After a sleep more time has gone by
    /// than that on the wall clock; the steady one counts it on Windows only.
    fn due(&mut self, wall: SystemTime, steady: Instant) -> bool {
        let steps = steady.saturating_duration_since(self.seen.1);
        let went = wall.duration_since(self.seen.0);
        self.seen = (wall, steady);
        let jumped = match went {
            Ok(went) => went.abs_diff(steps) > Duration::from_secs(1),
            Err(_) => true,
        };
        jumped || steps > LOOK * 15 || self.next.is_none_or(|next| steady >= next)
    }

    fn told(&mut self, steady: Instant, in_time: bool) {
        self.next = Some(steady + if in_time { EVERY } else { AGAIN });
    }
}

/// Tell the guest behind `exec` the time while `running`. Ends by itself when its
/// agent is of a version that does not know the request.
pub fn follow(exec: PathBuf, running: Arc<AtomicBool>) {
    let work = move || {
        let mut schedule = Schedule::new(SystemTime::now(), Instant::now());
        let mut told_error = false;
        while running.load(Ordering::SeqCst) {
            if schedule.due(SystemTime::now(), Instant::now()) {
                let start = Instant::now();
                let answer = ExecClient::new(&exec).within(WITHIN, |client| client.tell_time());
                match &answer {
                    Ok(done) => {
                        if done.set {
                            info!("the guest's clock was {} ms off and is set", done.off_ms);
                        }
                        if let Some(e) = done.error.as_ref().filter(|_| !told_error) {
                            told_error = true;
                            warn!(
                                "the guest's clock is {} ms off and can't be set: {e}",
                                done.off_ms
                            );
                        }
                    }
                    Err(e @ (ExecError::Agent(_) | ExecError::Unsupported(_))) => {
                        info!("the guest's agent does not set the clock: {e}");
                        return;
                    }
                    Err(e) => debug!("the guest was not told the time: {e}"),
                }
                let in_time = answer.is_ok() && start.elapsed() < PROMPT;
                schedule.told(Instant::now(), in_time);
            }
            std::thread::sleep(LOOK);
        }
    };
    if let Err(e) = std::thread::Builder::new()
        .name("guest-clock".into())
        .spawn(work)
    {
        warn!("the guest's clock is not followed: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guest_is_told_every_minute_and_after_a_sleep() {
        let (wall, steady) = (SystemTime::now(), Instant::now());
        let secs = Duration::from_secs;
        let mut s = Schedule::new(wall, steady);
        assert!(s.due(wall, steady), "when it begins");
        s.told(steady, true);
        for i in 1..60 {
            assert!(!s.due(wall + secs(i), steady + secs(i)), "{i}");
        }
        assert!(s.due(wall + secs(60), steady + secs(60)));
        // It did not answer, or late.
        s.told(steady + secs(60), false);
        assert!(!s.due(wall + secs(61), steady + secs(61)));
        assert!(s.due(wall + secs(65), steady + secs(65)));
        s.told(steady + secs(65), true);

        // Asleep for an hour: macOS and Linux stop the steady clock, Windows does not.
        assert!(s.due(wall + secs(3666), steady + secs(66)));
        s.told(steady + secs(66), true);
        assert!(!s.due(wall + secs(3667), steady + secs(67)));
        assert!(s.due(wall + secs(7267), steady + secs(3667)));
        s.told(steady + secs(3667), true);
        // The host's clock is set back.
        assert!(s.due(wall, steady + secs(3668)));
    }
}
