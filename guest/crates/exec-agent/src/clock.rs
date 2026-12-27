//! The guest's clock, set by the host's: nothing else in the guest says how late it
//! is after the host slept. Only the host reaches this (`peer`).

use std::time::{Duration, Instant};

use nanosb_protocol::exec_v2::{Clock, ClockChecked};

/// What the clock may be off without being set: the way from the host takes time too.
const TOLERATED_MS: u64 = 1000;

/// Set the clock to the host's when it is off by more than a second. The host read
/// its own after `asked`, when it was answered here.
pub fn run(host: &Clock, asked: Instant) -> ClockChecked {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    check(now, host.unix_ms, asked.elapsed(), set)
}

fn check(
    now: u64,
    host: u64,
    on_the_way: Duration,
    set: impl FnOnce(u64) -> Result<(), String>,
) -> ClockChecked {
    let off_ms = (now as i64).wrapping_sub(host as i64);
    // It waited here while the guest was paused: setting it would step the clock back.
    if on_the_way > Duration::from_millis(TOLERATED_MS) {
        return ClockChecked {
            off_ms,
            late: true,
            ..ClockChecked::default()
        };
    }
    if off_ms.unsigned_abs() <= TOLERATED_MS {
        return ClockChecked {
            off_ms,
            ..ClockChecked::default()
        };
    }
    let error = set(host).err();
    ClockChecked {
        off_ms,
        set: error.is_none(),
        error,
        late: false,
    }
}

#[cfg(target_os = "linux")]
fn set(unix_ms: u64) -> Result<(), String> {
    // SAFETY: plain data; all-zero is a valid value.
    let mut time: libc::timespec = unsafe { std::mem::zeroed() };
    time.tv_sec = (unix_ms / 1000) as _;
    time.tv_nsec = (unix_ms % 1000 * 1_000_000) as _;
    // SAFETY: the call only reads `time`.
    match unsafe { libc::clock_settime(libc::CLOCK_REALTIME, &time) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error().to_string()),
    }
}

#[cfg(not(target_os = "linux"))]
fn set(_: u64) -> Result<(), String> {
    Err("not a guest".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clock_is_set_only_when_it_is_off_by_more_than_a_second() {
        const HOST: u64 = 1_800_000_000_000;
        for (now, off, sets) in [
            (HOST, 0, false),
            (HOST + 1000, 1000, false),
            (HOST - 1000, -1000, false),
            (HOST + 1001, 1001, true),
            (HOST - 3_600_000, -3_600_000, true),
            (0, -(HOST as i64), true),
        ] {
            let mut to = None;
            let done = check(now, HOST, Duration::from_millis(1000), |t| {
                to = Some(t);
                Ok(())
            });
            assert_eq!(to, sets.then_some(HOST), "{now}");
            assert_eq!((done.off_ms, done.set, done.error), (off, sets, None));
        }
        let failed = check(0, HOST, Duration::ZERO, |_| Err("not permitted".into()));
        assert!(!failed.set);
        assert_eq!(failed.error.as_deref(), Some("not permitted"));
    }

    /// The guest was paused for an hour with the message on its way: its clock went on.
    #[test]
    fn a_time_that_waited_is_not_set() {
        const HOST: u64 = 1_800_000_000_000;
        let waited = Duration::from_secs(3600);
        for now in [HOST + 3_600_000, HOST - 7_200_000] {
            let done = check(now, HOST, waited, |_| panic!("it was set"));
            assert!(done.late && !done.set && done.error.is_none(), "{done:?}");
        }
    }
}
