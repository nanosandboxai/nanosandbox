//! The guest's clock, set by the host's: nothing else in the guest says how late it
//! is after the host slept. Only the host reaches this (`peer`).

use nanosb_protocol::exec_v2::{Clock, ClockChecked};

/// What the clock may be off without being set: the way from the host takes time too.
const TOLERATED_MS: u64 = 1000;

/// Set the clock to the host's when it is off by more than a second.
pub fn run(host: &Clock) -> ClockChecked {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    check(now, host.unix_ms, set)
}

fn check(now: u64, host: u64, set: impl FnOnce(u64) -> Result<(), String>) -> ClockChecked {
    let off_ms = (now as i64).wrapping_sub(host as i64);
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
            let done = check(now, HOST, |t| {
                to = Some(t);
                Ok(())
            });
            assert_eq!(to, sets.then_some(HOST), "{now}");
            assert_eq!((done.off_ms, done.set, done.error), (off, sets, None));
        }
        let failed = check(0, HOST, |_| Err("not permitted".into()));
        assert!(!failed.set);
        assert_eq!(failed.error.as_deref(), Some("not permitted"));
    }
}
