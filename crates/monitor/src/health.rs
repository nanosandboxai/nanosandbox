//! Sensor health (design §6.8): heartbeat state per source, kept in memory;
//! only transitions reach the log as `sensor.gap` events, and increases of a
//! source's lost count as `sensor.lost` events.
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
    /// The source's cumulative lost count already reported.
    lost: u64,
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
                lost: 0,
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

    /// Change how long `source` may stay silent (e.g. a longer limit until
    /// its first heartbeat). Keeps its frame sequence.
    pub fn set_gap_after(&mut self, source: &str, gap_after: Duration) {
        if let Some(w) = self.sources.get_mut(source) {
            w.gap_after = gap_after;
        }
    }

    /// Whether `source` is silent past its limit (a gap is open).
    pub fn silent(&self, source: &str) -> bool {
        self.sources
            .get(source)
            .is_some_and(|w| w.gap_since.is_some())
    }

    /// The cumulative count of records `source` could not deliver (a
    /// heartbeat's `lost`): each increase is one `sensor.lost` event
    /// (`reason: "kernel"`, `count`: the increase). A lower value adds
    /// nothing.
    pub fn lost(&mut self, source: &str, total: u64, out: &mut Vec<RawEvent>) {
        let Some(w) = self.sources.get_mut(source) else {
            return;
        };
        if total > w.lost {
            out.push(
                RawEvent::new(Source::Sensor, kind::SENSOR_LOST)
                    .field("source", source)
                    .field("reason", "kernel")
                    .field("count", total - w.lost),
            );
            w.lost = total;
        }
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
    fn lost_from_heartbeat_becomes_sensor_lost() {
        let t0 = Instant::now();
        let (mut h, mut out) = (Health::default(), Vec::new());
        h.lost("proc", 5, &mut out);
        assert!(out.is_empty(), "an unwatched source reports nothing");
        h.watch("proc", SIX, t0);
        h.lost("proc", 0, &mut out);
        assert!(out.is_empty());
        h.lost("proc", 3, &mut out);
        h.lost("proc", 3, &mut out);
        h.lost("proc", 10, &mut out);
        // The count is cumulative: a lower value adds nothing.
        h.lost("proc", 4, &mut out);
        h.lost("proc", 11, &mut out);
        let evs: Vec<_> = out.into_iter().map(|e| e.into_parts()).collect();
        assert!(evs.iter().all(|e| e.1 == kind::SENSOR_LOST));
        let counts: Vec<_> = evs.iter().map(|e| e.4["count"].clone()).collect();
        assert_eq!(counts, [3, 7, 1]);
        assert_eq!(evs[0].4["source"], "proc");
        assert_eq!(evs[0].4["reason"], "kernel");
    }

    #[test]
    fn the_gap_limit_can_change_and_silence_is_visible() {
        let t0 = Instant::now();
        let (mut h, mut out, mut log) = (Health::default(), Vec::new(), Vec::new());
        assert!(!h.silent("proc"));
        h.watch("proc", Duration::from_secs(30), t0);
        h.beat("proc", Some(1), t0, &mut out);
        h.tick(t0 + Duration::from_secs(10), &mut out);
        assert!(
            out.is_empty() && !h.silent("proc"),
            "within the start limit"
        );
        h.set_gap_after("proc", SIX);
        h.beat("proc", Some(2), t0 + Duration::from_secs(10), &mut out);
        h.tick(t0 + Duration::from_secs(17), &mut out);
        assert!(h.silent("proc"));
        drain(&mut out, &mut log);
        assert_eq!(states(&log), ["heartbeat:open"], "the sequence kept going");
        h.beat("proc", Some(3), t0 + Duration::from_secs(18), &mut out);
        assert!(!h.silent("proc"));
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
