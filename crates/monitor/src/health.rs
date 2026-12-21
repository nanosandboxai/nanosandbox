//! Sensor health (design §6.8): heartbeat state per source, kept in memory;
//! only transitions reach the log as `sensor.gap` events.
//!
//! Pause and sleep awareness: timers use the monotonic clock ([`Instant`]),
//! which stops while the host sleeps on Linux and macOS, so a closed lid never
//! looks like a missed heartbeat. A paused VM (`SIGSTOP`) is reported with
//! [`Health::pause`] / [`Health::resume`]; the paused time is not counted.

use crate::event::{kind, RawEvent, Source};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

struct Watched {
    gap_after: Duration,
    last: Instant,
    /// Since when the source has been silent past `gap_after`, if it is.
    gap_since: Option<Instant>,
    next_frame: Option<u64>,
}

/// Heartbeat tracker for the sources that send them.
#[derive(Default)]
pub struct Health {
    sources: BTreeMap<String, Watched>,
    paused_at: Option<Instant>,
}

fn gap(source: &str) -> RawEvent {
    RawEvent::new(Source::Sensor, kind::SENSOR_GAP).field("source", source)
}

impl Health {
    /// Start expecting heartbeats from `source` at least every `gap_after`.
    pub fn watch(&mut self, source: &str, gap_after: Duration, now: Instant) {
        self.sources.insert(
            source.to_owned(),
            Watched {
                gap_after,
                last: now,
                gap_since: None,
                next_frame: None,
            },
        );
    }

    /// A heartbeat (or any frame) from `source`. `frame` is its sequence
    /// number when the source numbers its frames: a jump is a gap too.
    pub fn beat(
        &mut self,
        source: &str,
        frame: Option<u64>,
        now: Instant,
        out: &mut Vec<RawEvent>,
    ) {
        let Some(w) = self.sources.get_mut(source) else {
            return;
        };
        if let (Some(n), Some(expected)) = (frame, w.next_frame) {
            if n > expected {
                out.push(
                    gap(source)
                        .field("reason", "sequence")
                        .field("missed_frames", n - expected),
                );
            }
        }
        if let Some(n) = frame {
            w.next_frame = Some(n.saturating_add(1));
        }
        if let Some(since) = w.gap_since.take() {
            out.push(
                gap(source)
                    .field("reason", "heartbeat")
                    .field("state", "closed")
                    .field(
                        "silent_ms",
                        now.saturating_duration_since(since).as_millis() as u64,
                    ),
            );
        }
        w.last = now;
    }

    /// The VM was paused: stop every timer.
    pub fn pause(&mut self, now: Instant) {
        self.paused_at.get_or_insert(now);
    }

    /// The VM runs again: the paused time does not count as silence.
    pub fn resume(&mut self, now: Instant) {
        if let Some(at) = self.paused_at.take() {
            let paused = now.saturating_duration_since(at);
            for w in self.sources.values_mut() {
                w.last += paused;
            }
        }
    }

    /// Call periodically: opens a gap for each source silent past its limit.
    pub fn tick(&mut self, now: Instant, out: &mut Vec<RawEvent>) {
        if self.paused_at.is_some() {
            return;
        }
        for (name, w) in &mut self.sources {
            if w.gap_since.is_none() && now.saturating_duration_since(w.last) > w.gap_after {
                w.gap_since = Some(w.last + w.gap_after);
                out.push(
                    gap(name)
                        .field("reason", "heartbeat")
                        .field("state", "open")
                        .field("gap_after_ms", w.gap_after.as_millis() as u64),
                );
            }
        }
    }

    /// Stop tracking `source` (it stopped or died; that is logged elsewhere).
    pub fn forget(&mut self, source: &str) {
        self.sources.remove(source);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Map, Value};

    const SIX: Duration = Duration::from_secs(6);

    /// Moves the new events out of `out` into `log` as their field maps.
    fn drain(out: &mut Vec<RawEvent>, log: &mut Vec<Map<String, Value>>) {
        log.extend(out.drain(..).map(|e| e.into_parts().4));
    }

    fn states(log: &[Map<String, Value>]) -> Vec<String> {
        log.iter()
            .map(|f| {
                let s = |k: &str| f.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
                format!("{}:{}", s("reason"), s("state"))
            })
            .collect()
    }

    #[test]
    fn a_silent_source_opens_one_gap_and_a_beat_closes_it() {
        let t0 = Instant::now();
        let (mut h, mut out, mut log) = (Health::default(), Vec::new(), Vec::new());
        h.watch("proc", SIX, t0);
        h.beat("proc", None, t0 + Duration::from_secs(2), &mut out);
        h.tick(t0 + Duration::from_secs(7), &mut out);
        assert!(out.is_empty(), "within 6 s of the last beat");
        h.tick(t0 + Duration::from_secs(9), &mut out);
        h.tick(t0 + Duration::from_secs(20), &mut out);
        drain(&mut out, &mut log);
        assert_eq!(
            states(&log),
            ["heartbeat:open"],
            "only the transition is logged"
        );
        h.beat("proc", None, t0 + Duration::from_secs(21), &mut out);
        drain(&mut out, &mut log);
        assert_eq!(states(&log), ["heartbeat:open", "heartbeat:closed"]);
        assert_eq!(log[1]["silent_ms"], 13_000);
    }

    #[test]
    fn a_paused_vm_raises_no_gap() {
        let t0 = Instant::now();
        let (mut h, mut out, mut log) = (Health::default(), Vec::new(), Vec::new());
        h.watch("proc", SIX, t0);
        h.pause(t0 + Duration::from_secs(1));
        h.tick(t0 + Duration::from_secs(60), &mut out);
        h.resume(t0 + Duration::from_secs(61));
        h.tick(t0 + Duration::from_secs(64), &mut out);
        assert!(out.is_empty(), "paused time is not silence");
        // Silence after the resume still counts.
        h.tick(t0 + Duration::from_secs(68), &mut out);
        drain(&mut out, &mut log);
        assert_eq!(states(&log), ["heartbeat:open"]);
    }

    #[test]
    fn a_frame_sequence_jump_is_a_gap() {
        let t0 = Instant::now();
        let (mut h, mut out, mut log) = (Health::default(), Vec::new(), Vec::new());
        h.watch("proc", SIX, t0);
        h.beat("proc", Some(1), t0, &mut out);
        h.beat("proc", Some(2), t0, &mut out);
        h.beat("proc", Some(7), t0, &mut out);
        drain(&mut out, &mut log);
        assert_eq!(states(&log), ["sequence:"]);
        assert_eq!(log[0]["missed_frames"], 4);
        h.forget("proc");
        h.tick(t0 + Duration::from_secs(60), &mut out);
        assert!(out.is_empty(), "a forgotten source is not watched");
    }
}
