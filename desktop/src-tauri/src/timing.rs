//! Opt-in timing log for the performance budgets (`docs/desktop.md`).
//!
//! With `NANOSB_DESKTOP_TIMING=1` the app prints to stderr, as
//! `nanosb-desktop timing: <what> unix_ms=<wall clock> since_main_ms=<ms>`:
//! `main`, the first `app_bootstrap` call, each pane's first output byte, and
//! per keystroke the latency from the input reaching the core (`pty_input`)
//! to the pane's next output byte (`echo pane=<id> us=<µs>`). Off by default:
//! nothing is recorded or printed.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static ENABLED: OnceLock<bool> = OnceLock::new();
static START: OnceLock<Instant> = OnceLock::new();
static CLOCK: Mutex<Option<EchoClock>> = Mutex::new(None);
static BOOTSTRAPPED: OnceLock<()> = OnceLock::new();

/// Whether `NANOSB_DESKTOP_TIMING=1` is set (read once).
pub fn enabled() -> bool {
    *ENABLED.get_or_init(|| std::env::var("NANOSB_DESKTOP_TIMING").as_deref() == Ok("1"))
}

/// Call first thing in `main`: the reference for `since_main_ms`.
pub fn start() {
    START.get_or_init(Instant::now);
    mark("main");
}

/// Print one mark (when enabled).
pub fn mark(what: &str) {
    if !enabled() {
        return;
    }
    let unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let since = START.get().map(|s| s.elapsed()).unwrap_or_default();
    eprintln!("{}", line(what, unix_ms, since));
}

/// The first `app_bootstrap` call (later ones are not marked).
pub fn bootstrap() {
    if enabled() && BOOTSTRAPPED.set(()).is_ok() {
        mark("app_bootstrap");
    }
}

/// A keystroke for `pane` reached the core.
pub fn input(pane: u32) {
    if enabled() {
        with_clock(|c| c.input(pane, Instant::now()));
    }
}

/// `pane` produced output.
pub fn output(pane: u32) {
    if !enabled() {
        return;
    }
    let (first, echo) = with_clock(|c| c.output(pane, Instant::now()));
    if first {
        mark(&format!("first_output pane={pane}"));
    }
    if let Some(d) = echo {
        mark(&format!("echo pane={pane} us={}", d.as_micros()));
    }
}

fn with_clock<T>(f: impl FnOnce(&mut EchoClock) -> T) -> T {
    let mut guard = CLOCK.lock().unwrap_or_else(|p| p.into_inner());
    f(guard.get_or_insert_with(EchoClock::default))
}

/// One log line.
pub fn line(what: &str, unix_ms: u128, since_main: Duration) -> String {
    format!(
        "nanosb-desktop timing: {what} unix_ms={unix_ms} since_main_ms={:.1}",
        since_main.as_secs_f64() * 1000.0
    )
}

/// Keystroke → next output byte, per pane. The first keystroke after the
/// last output starts the clock (a burst of typing measures its first key).
#[derive(Debug, Default)]
pub struct EchoClock {
    pending: HashMap<u32, Instant>,
    seen: HashSet<u32>,
}

impl EchoClock {
    pub fn input(&mut self, pane: u32, now: Instant) {
        self.pending.entry(pane).or_insert(now);
    }

    /// `(first output of this pane, echo latency if a keystroke was pending)`.
    pub fn output(&mut self, pane: u32, now: Instant) -> (bool, Option<Duration>) {
        let first = self.seen.insert(pane);
        let echo = self
            .pending
            .remove(&pane)
            .map(|t| now.saturating_duration_since(t));
        (first, echo)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echo_clock_measures_first_key_to_next_output_per_pane() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut c = EchoClock::default();
        assert_eq!(c.output(1, ms(0)), (true, None));
        c.input(1, ms(10));
        c.input(1, ms(12)); // same burst: the clock keeps the first key
        c.input(2, ms(11));
        assert_eq!(c.output(1, ms(13)), (false, Some(Duration::from_millis(3))));
        assert_eq!(c.output(1, ms(14)), (false, None));
        assert_eq!(c.output(2, ms(20)), (true, Some(Duration::from_millis(9))));
    }

    #[test]
    fn line_format() {
        assert_eq!(
            line("main", 1234, Duration::from_micros(1500)),
            "nanosb-desktop timing: main unix_ms=1234 since_main_ms=1.5"
        );
    }
}
