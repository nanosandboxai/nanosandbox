//! What a running process has used so far: its CPU time and the memory it holds.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A process's CPU time (user and system, all its threads) since it started, and its
/// resident memory in bytes (0 where that is not known).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub cpu: Duration,
    pub memory: u64,
}

/// `None` when the process is gone or the system does not say.
pub fn of(pid: i32) -> Option<Usage> {
    u32::try_from(pid)
        .ok()
        .filter(|pid| *pid > 0)
        .and_then(imp::of)
}

/// How busy a process is between two looks at it.
#[derive(Debug, Default)]
pub struct CpuMeter(Mutex<Option<Look>>);

#[derive(Debug, Clone, Copy)]
struct Look {
    pid: i32,
    at: Instant,
    cpu: Duration,
    percent: f64,
}

impl CpuMeter {
    /// Looks closer together than this say what the last one said.
    const LEAST: Duration = Duration::from_millis(200);

    pub const fn new() -> Self {
        Self(Mutex::new(None))
    }

    /// Percent of one CPU since the last look at the same process: 200 is two CPUs
    /// fully busy. The first look says 0.
    pub fn percent(&self, pid: i32, cpu: Duration, at: Instant) -> f64 {
        let mut last = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut now = Look {
            pid,
            at,
            cpu,
            percent: 0.0,
        };
        if let Some(l) = last.filter(|l| l.pid == pid) {
            let past = at.saturating_duration_since(l.at);
            if past < Self::LEAST {
                return l.percent;
            }
            now.percent = cpu.saturating_sub(l.cpu).as_secs_f64() / past.as_secs_f64() * 100.0;
        }
        *last = Some(now);
        now.percent
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::Usage;
    use std::time::Duration;

    pub fn of(pid: u32) -> Option<Usage> {
        // SAFETY: plain data; all-zero is a valid value.
        let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
        // SAFETY: the buffer is of the flavour asked for.
        let got = unsafe {
            libc::proc_pid_rusage(
                pid as i32,
                libc::RUSAGE_INFO_V2,
                (&mut info as *mut libc::rusage_info_v2).cast(),
            )
        };
        if got != 0 {
            return None;
        }
        // The times are in ticks of the system's clock: 24 million a second on Apple silicon.
        let (numer, denom) = timebase()?;
        let ticks = u128::from(info.ri_user_time) + u128::from(info.ri_system_time);
        let nanos = ticks * u128::from(numer) / u128::from(denom);
        Some(Usage {
            cpu: Duration::from_nanos(u64::try_from(nanos).ok()?),
            memory: info.ri_resident_size,
        })
    }

    fn timebase() -> Option<(u32, u32)> {
        #[repr(C)]
        struct Timebase {
            numer: u32,
            denom: u32,
        }
        extern "C" {
            fn mach_timebase_info(info: *mut Timebase) -> libc::c_int;
        }
        let mut t = Timebase { numer: 0, denom: 0 };
        // SAFETY: it only writes to `t`.
        let got = unsafe { mach_timebase_info(&mut t) };
        (got == 0 && t.denom != 0).then_some((t.numer, t.denom))
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::Usage;
    use std::time::Duration;

    pub fn of(pid: u32) -> Option<Usage> {
        let read = |file: &str| std::fs::read_to_string(format!("/proc/{pid}/{file}")).ok();
        let stat = read("stat")?;
        // After the name, which may have anything in it.
        let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
        let ticks = fields.get(11)?.parse::<u64>().ok()? + fields.get(12)?.parse::<u64>().ok()?;
        let pages: u64 = read("statm")?.split_whitespace().nth(1)?.parse().ok()?;
        Some(Usage {
            cpu: Duration::from_secs_f64(ticks as f64 / system(libc::_SC_CLK_TCK)? as f64),
            memory: pages * system(libc::_SC_PAGESIZE)?,
        })
    }

    fn system(what: libc::c_int) -> Option<u64> {
        // SAFETY: takes no pointer.
        let n = unsafe { libc::sysconf(what) };
        u64::try_from(n).ok().filter(|n| *n > 0)
    }
}

#[cfg(windows)]
mod imp {
    use super::Usage;

    pub fn of(pid: u32) -> Option<Usage> {
        let cpu = crate::process_windows::ProcessHandle::open(pid as i32)
            .and_then(|p| p.cpu_time())
            .ok()?;
        Some(Usage { cpu, memory: 0 })
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
mod imp {
    pub fn of(_: u32) -> Option<super::Usage> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_meter_says_what_was_used_between_two_looks() {
        let m = CpuMeter::new();
        let (t, s) = (Instant::now(), Duration::from_secs(1));
        // An hour of work before the first look says nothing about now.
        assert_eq!(m.percent(7, 3600 * s, t), 0.0);
        assert_eq!(m.percent(7, 3602 * s, t + s), 200.0);
        // Too soon to tell: as before.
        let soon = t + s + Duration::from_millis(50);
        assert_eq!(m.percent(7, 3602 * s, soon), 200.0);
        assert_eq!(m.percent(7, 3602 * s, t + 3 * s), 0.0);
        // Another process starts anew.
        assert_eq!(m.percent(8, 5 * s, t + 4 * s), 0.0);
        assert_eq!(m.percent(8, 5 * s + s / 2, t + 5 * s), 50.0);
    }

    #[test]
    fn a_busy_thread_is_one_cpu_at_most_and_more_than_nothing() {
        let me = std::process::id() as i32;
        let (a, t) = (of(me).unwrap(), Instant::now());
        // Work, not time: a busy computer gives this thread less of it.
        let mut x = 1u64;
        while t.elapsed() < Duration::from_millis(300) {
            x = std::hint::black_box(x.wrapping_mul(31));
        }
        let used = of(me).unwrap().cpu - a.cpu;
        assert!(used > Duration::from_millis(5), "{used:?}");
        // The other tests of this process run beside it.
        let cpus = std::thread::available_parallelism().unwrap().get() as u32;
        assert!(
            used <= t.elapsed() * cpus + Duration::from_millis(50),
            "{used:?}"
        );
        #[cfg(unix)]
        assert!(a.memory > 1 << 20);
        assert_eq!((of(0), of(-1)), (None, None));
    }
}
