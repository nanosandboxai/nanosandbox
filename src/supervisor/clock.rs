//! The guest's clock follows the host's: a guest does not notice that its host slept,
//! and goes on hours late (certificates and tokens fail then). The supervisor tells
//! the guest's agent the time when it begins, every minute, and as soon as it sees
//! that the host slept, that its clock was set, or that the paused VM goes on. The
//! guest sets its own when that is off by more than a second.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use runtime::exec::{ExecClient, ExecError};
use tracing::{debug, info, warn};

/// How often the guest is told the time.
const EVERY: Duration = Duration::from_secs(60);
/// How often this looks whether the host slept, and whether the VM is paused.
const LOOK: Duration = Duration::from_secs(1);
/// How long the guest may take to answer.
const WITHIN: Duration = Duration::from_secs(5);
/// How soon it is told again when it did not answer (it is starting again, or has too
/// many connections), or too late: what it was told may have been old by then.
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

    /// Told at the next look, whatever the clocks say.
    fn at_once(&mut self) {
        self.next = None;
    }

    fn told(&mut self, steady: Instant, in_time: bool) {
        self.next = Some(steady + if in_time { EVERY } else { AGAIN });
    }
}

/// Who tells the guest behind `exec` the time.
struct Follower {
    exec: PathBuf,
    schedule: Schedule,
    /// Shared with the attempt that is under way. One can outlast [`WITHIN`]: nothing
    /// ends a connect to a VM that takes no connections.
    under_way: Arc<()>,
    told_error: bool,
}

impl Follower {
    fn new(exec: PathBuf, wall: SystemTime, steady: Instant) -> Self {
        Self {
            exec,
            schedule: Schedule::new(wall, steady),
            under_way: Arc::new(()),
            told_error: false,
        }
    }

    /// One look, every [`LOOK`]: whether to go on. A paused VM is asked nothing, and is
    /// told the time as soon as it goes on.
    fn look(&mut self, wall: SystemTime, steady: Instant, paused: bool) -> bool {
        let due = self.schedule.due(wall, steady);
        if paused || (due && Arc::strong_count(&self.under_way) > 1) {
            self.schedule.at_once();
            return true;
        }
        !due || self.tell()
    }

    fn tell(&mut self) -> bool {
        let start = Instant::now();
        let under_way = self.under_way.clone();
        let answer = ExecClient::new(&self.exec).within(WITHIN, move |client| {
            let _under_way = under_way;
            client.tell_time()
        });
        let in_time = match &answer {
            Ok(done) => {
                if done.set {
                    info!("the guest's clock was {} ms off and is set", done.off_ms);
                }
                if let Some(e) = done.error.as_ref().filter(|_| !self.told_error) {
                    self.told_error = true;
                    warn!(
                        "the guest's clock is {} ms off and can't be set: {e}",
                        done.off_ms
                    );
                }
                !done.late && start.elapsed() < PROMPT
            }
            Err(e) if e.is_unknown_request() => {
                info!("the guest's agent does not set the clock: {e}");
                return false;
            }
            Err(e) => {
                debug!("the guest was not told the time: {e}");
                // (An agent without the frames for it is not asked more often.)
                matches!(e, ExecError::Unsupported(_))
            }
        };
        self.schedule.told(Instant::now(), in_time);
        true
    }
}

/// Tell the guest behind `exec` the time while `running`, but not while its VM is
/// `paused`. Ends by itself when its agent is of a version that does not know the
/// request.
pub fn follow(exec: PathBuf, running: Arc<AtomicBool>, paused: impl Fn() -> bool + Send + 'static) {
    let work = move || {
        let mut follower = Follower::new(exec, SystemTime::now(), Instant::now());
        while running.load(Ordering::SeqCst)
            && follower.look(SystemTime::now(), Instant::now(), paused())
        {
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
    use nanosb_platform::local::{LocalListener, LocalStream};
    use nanosb_protocol::exec_v2::{self, kind};
    use std::io::{Read, Write};

    /// Accept one connection and take its hello.
    fn greeted(listener: &LocalListener) -> LocalStream {
        let mut s = listener.accept().unwrap();
        let mut len = [0u8; 4];
        s.read_exact(&mut len).unwrap();
        let mut hello = vec![0; u32::from_le_bytes(len) as usize];
        s.read_exact(&mut hello).unwrap();
        s
    }

    fn say(s: &mut LocalStream, v: &serde_json::Value) {
        let body = serde_json::to_vec(v).unwrap();
        s.write_all(&(body.len() as u32).to_le_bytes()).unwrap();
        s.write_all(&body).unwrap();
    }

    /// Take the time, and give `answer`.
    fn clock(listener: &LocalListener, answer: &[u8]) {
        let mut s = greeted(listener);
        say(
            &mut s,
            &serde_json::to_value(exec_v2::HelloAck::v2()).unwrap(),
        );
        let mut head = [0u8; exec_v2::HEADER_LEN];
        s.read_exact(&mut head).unwrap();
        assert_eq!(head[0], kind::CLOCK);
        s.write_all(answer).unwrap();
        // Until the client has read it.
        let _ = s.read_to_end(&mut Vec::new());
    }

    fn follower(dir: &std::path::Path) -> (LocalListener, Follower, SystemTime, Instant) {
        let path = dir.join("e.sock");
        let listener = LocalListener::bind(&path).unwrap();
        let (wall, steady) = (SystemTime::now(), Instant::now());
        (listener, Follower::new(path, wall, steady), wall, steady)
    }

    /// Only an agent that does not know the request is not asked again: one with too
    /// many connections has fewer later.
    #[test]
    fn a_busy_agent_is_asked_again() {
        let tmp = tempfile::tempdir().unwrap();
        let (listener, mut f, wall, steady) = follower(tmp.path());
        let agent = std::thread::spawn(move || {
            let busy = "exec agent busy: too many connections";
            let busy = serde_json::json!({ "type": "error", "message": busy });
            say(&mut greeted(&listener), &busy);
            let refused = serde_json::json!({ "message": "bad payload" });
            clock(&listener, &exec_v2::encode_json(kind::ERROR, &refused));
            let done = exec_v2::ClockChecked::default();
            clock(&listener, &exec_v2::encode_json(kind::CLOCK_CHECKED, &done));
            let older = serde_json::json!({ "message": "unknown frame kind 0x34" });
            clock(&listener, &exec_v2::encode_json(kind::ERROR, &older));
        });
        let secs = Duration::from_secs;
        for i in 0..2 {
            let at = secs(10 * i);
            assert!(f.look(wall + at, steady + at, false), "{i}");
            let next = f.schedule.next.unwrap();
            assert!(next < Instant::now() + AGAIN + secs(1), "{i}: soon");
        }
        assert!(f.look(wall + secs(20), steady + secs(20), false));
        assert!(f.schedule.next.unwrap() > Instant::now() + EVERY / 2);
        assert!(!f.look(wall + secs(100), steady + secs(100), false));
        agent.join().unwrap();
    }

    /// A paused VM gets no connection, and the time at once when it goes on.
    #[test]
    fn a_paused_guest_is_told_when_it_goes_on() {
        let tmp = tempfile::tempdir().unwrap();
        let (listener, mut f, wall, steady) = follower(tmp.path());
        f.schedule.told(steady, true);
        let secs = Duration::from_secs;
        // (A connection would wait for its answer.)
        let start = Instant::now();
        for i in 1..300 {
            assert!(f.look(wall + secs(i), steady + secs(i), true));
        }
        assert!(start.elapsed() < WITHIN, "it was asked");
        let agent = std::thread::spawn(move || {
            let done = exec_v2::ClockChecked::default();
            clock(&listener, &exec_v2::encode_json(kind::CLOCK_CHECKED, &done));
        });
        f.schedule.told(steady + secs(299), true);
        assert!(f.look(wall + secs(300), steady + secs(300), true));
        assert!(f.look(wall + secs(301), steady + secs(301), false));
        agent.join().unwrap();
    }

    /// While an attempt still hangs no other one is begun.
    #[test]
    fn one_attempt_at_a_time() {
        let tmp = tempfile::tempdir().unwrap();
        let (listener, mut f, wall, steady) = follower(tmp.path());
        let hangs = f.under_way.clone();
        let start = Instant::now();
        for i in 0..200 {
            let at = Duration::from_secs(i);
            assert!(f.look(wall + at, steady + at, false));
        }
        assert!(start.elapsed() < WITHIN, "it was asked");
        drop(hangs);
        let agent = std::thread::spawn(move || {
            let done = exec_v2::ClockChecked::default();
            clock(&listener, &exec_v2::encode_json(kind::CLOCK_CHECKED, &done));
        });
        let at = Duration::from_secs(200);
        assert!(f.look(wall + at, steady + at, false));
        agent.join().unwrap();
        assert_eq!(Arc::strong_count(&f.under_way), 1);
    }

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
