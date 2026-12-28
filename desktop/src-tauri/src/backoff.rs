//! Retry pacing for start-up work that waits on the runtime (workspace
//! restore): exponential backoff, and one log line per state change instead
//! of one per attempt.

use std::time::Duration;

/// Delays that double from `first` up to `max`.
#[derive(Debug, Clone)]
pub struct Backoff {
    next: Duration,
    max: Duration,
}

impl Backoff {
    pub const fn new(first: Duration, max: Duration) -> Self {
        Self { next: first, max }
    }

    /// The delay before the next attempt; each call doubles the following one.
    pub fn next_delay(&mut self) -> Duration {
        let d = self.next;
        self.next = (self.next * 2).min(self.max);
        d
    }
}

/// Call `attempt` until it succeeds, sleeping `backoff`'s delays in between.
/// `attempt` fails with a one-line description of the state it found; `log`
/// is called only when that line differs from the previous attempt's, and
/// once more with `recovered` when it finally succeeds after a logged failure.
pub fn retry<T>(
    mut backoff: Backoff,
    recovered: &str,
    mut attempt: impl FnMut() -> Result<T, String>,
    mut sleep: impl FnMut(Duration),
    mut log: impl FnMut(&str),
) -> T {
    let mut last: Option<String> = None;
    loop {
        match attempt() {
            Ok(v) => {
                if last.is_some() {
                    log(recovered);
                }
                return v;
            }
            Err(state) => {
                if last.as_deref() != Some(state.as_str()) {
                    log(&state);
                    last = Some(state);
                }
                sleep(backoff.next_delay());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_backoff_grows_and_logs_once_per_change() {
        let mut outcomes = vec![
            Err("runtime unavailable: A"),
            Err("runtime unavailable: A"),
            Err("runtime unavailable: A"),
            Err("runtime unavailable: B"),
            Err("runtime unavailable: B"),
            Err("runtime unavailable: B"),
            Err("runtime unavailable: B"),
            Err("runtime unavailable: B"),
            Ok(7),
        ]
        .into_iter();
        let mut slept = Vec::new();
        let mut logged = Vec::new();
        let v = retry(
            Backoff::new(Duration::from_secs(1), Duration::from_secs(30)),
            "runtime reachable again",
            || outcomes.next().unwrap().map_err(str::to_string),
            |d| slept.push(d.as_secs()),
            |l| logged.push(l.to_string()),
        );
        assert_eq!(v, 7);
        assert_eq!(slept, vec![1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(
            logged,
            vec![
                "runtime unavailable: A",
                "runtime unavailable: B",
                "runtime reachable again"
            ]
        );
    }

    #[test]
    fn first_try_success_sleeps_and_logs_nothing() {
        let mut slept = 0;
        let mut logged = 0;
        let v = retry(
            Backoff::new(Duration::from_secs(1), Duration::from_secs(30)),
            "recovered",
            || Ok::<_, String>("ok"),
            |_| slept += 1,
            |_| logged += 1,
        );
        assert_eq!((v, slept, logged), ("ok", 0, 0));
    }
}
