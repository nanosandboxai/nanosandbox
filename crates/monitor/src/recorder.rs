//! Non-blocking front door to the activity log.
//!
//! Collectors call [`RecorderHandle::record`] from hot paths; it never blocks.
//! Order: per-source token bucket (before redaction, so a limited event costs
//! nothing), redaction on the caller's thread (the queue never holds raw events),
//! depth admission, `try_send` into a bounded queue drained by one writer thread.
//!
//! Admission by depth: low-priority kinds stop at 3/4 of the queue, ordinary kinds
//! at 7/8, critical kinds other than `sensor.*` at 15/16, and `sensor.*` health
//! events may use the whole queue (a cheap `proc.tamper` flood cannot crowd them
//! out). `queue_events` is clamped to at least [`MIN_QUEUE_EVENTS`].
//!
//! Every drop is counted per source and reported as a `sensor.lost` event, so a
//! flood is itself evidence.

use std::io;
#[cfg(test)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::event::{kind, CleanEvent, RawEvent, Source};
use crate::redact::{Redacted, Redactor};
use crate::writer::{is_critical, ActivityWriter};

pub const DEFAULT_QUEUE_EVENTS: usize = 8192;
/// `queue_events` is clamped up to this, so the priority tiers have room.
pub const MIN_QUEUE_EVENTS: usize = 16;

const SOURCES: [Source; 8] = [
    Source::Exec,
    Source::Pty,
    Source::Net,
    Source::Fs,
    Source::Proc,
    Source::Sensor,
    Source::Detect,
    Source::Host,
];

const REPORT_INTERVAL: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(50);

fn src_index(s: Source) -> usize {
    match s {
        Source::Exec => 0,
        Source::Pty => 1,
        Source::Net => 2,
        Source::Fs => 3,
        Source::Proc => 4,
        Source::Sensor => 5,
        Source::Detect => 6,
        Source::Host => 7,
    }
}

fn src_name(s: Source) -> &'static str {
    match s {
        Source::Exec => "exec",
        Source::Pty => "pty",
        Source::Net => "net",
        Source::Fs => "fs",
        Source::Proc => "proc",
        Source::Sensor => "sensor",
        Source::Detect => "detect",
        Source::Host => "host",
    }
}

/// Low-value kinds dropped first under pressure.
pub fn is_low_priority(kind: &str) -> bool {
    matches!(kind, "pty.chunk" | "fs.open" | "fs.release")
}

pub struct RecorderOptions {
    pub queue_events: usize,
    /// Per-source steady rate (events/s). Critical kinds are exempt.
    pub per_source_rate: u32,
    /// Per-source burst size (token bucket capacity).
    pub per_source_burst: u32,
}

impl Default for RecorderOptions {
    fn default() -> Self {
        Self {
            queue_events: DEFAULT_QUEUE_EVENTS,
            per_source_rate: 5_000,
            per_source_burst: 10_000,
        }
    }
}

/// Token bucket with an explicit clock so it can be tested deterministically.
struct Bucket {
    tokens: f64,
    last: Instant,
}

impl Bucket {
    fn new(burst: u32, now: Instant) -> Self {
        Self {
            tokens: f64::from(burst),
            last: now,
        }
    }

    fn take(&mut self, rate: u32, burst: u32, now: Instant) -> bool {
        let dt = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = self.last.max(now);
        self.tokens = (self.tokens + dt * f64::from(rate)).min(f64::from(burst));
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// High bit of `Shared::state`: set once by shutdown. The low bits count `record`
/// calls in progress. Merging the two lets `record` refuse after close without
/// touching the count, so the count only falls once closed.
const CLOSED: u64 = 1 << 63;

struct InflightGuard<'a>(&'a AtomicU64);

impl Drop for InflightGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Shared {
    redactor: Arc<Redactor>,
    tx: SyncSender<Redacted<CleanEvent>>,
    depth: AtomicUsize,
    state: AtomicU64,
    #[cfg(test)]
    paused: AtomicBool,
    #[cfg(test)]
    hold: AtomicBool,
    #[cfg(test)]
    parked: AtomicBool,
    low_limit: usize,
    ordinary_limit: usize,
    critical_limit: usize,
    capacity: usize,
    rate: u32,
    burst: u32,
    buckets: [Mutex<Bucket>; 8],
    dropped: [AtomicU64; 8],
    limited: [AtomicU64; 8],
}

impl Shared {
    fn is_closed(&self) -> bool {
        self.state.load(Ordering::SeqCst) & CLOSED != 0
    }
}

/// Cheap to clone; what collectors hold.
#[derive(Clone)]
pub struct RecorderHandle {
    shared: Arc<Shared>,
}

impl RecorderHandle {
    /// Never blocks. Returns false when the event was dropped.
    pub fn record(&self, ev: RawEvent) -> bool {
        let s = &*self.shared;
        // Enter only while CLOSED is clear; a refused call leaves the count alone.
        // The writer, once it sees CLOSED, waits for the count to reach zero before
        // its final drain, so an accepted event is always drained.
        let mut cur = s.state.load(Ordering::SeqCst);
        loop {
            if cur & CLOSED != 0 {
                return false;
            }
            match s
                .state
                .compare_exchange_weak(cur, cur + 1, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => break,
                Err(c) => cur = c,
            }
        }
        let _guard = InflightGuard(&s.state);
        let idx = src_index(ev.src());
        let kind = ev.kind();
        let critical = is_critical(kind);
        // Rate limit before redaction: a limited event costs no redaction.
        if !critical {
            let ok = {
                let mut b = s.buckets[idx].lock().unwrap_or_else(|p| p.into_inner());
                b.take(s.rate, s.burst, Instant::now())
            };
            if !ok {
                s.limited[idx].fetch_add(1, Ordering::Relaxed);
                return false;
            }
        }
        let limit = if kind.starts_with("sensor.") {
            s.capacity
        } else if critical {
            s.critical_limit
        } else if is_low_priority(kind) {
            s.low_limit
        } else {
            s.ordinary_limit
        };
        // Redact on the caller's thread: the queue never holds raw events.
        let clean = s.redactor.apply(ev);
        // fetch_add first so concurrent callers cannot all pass the same check.
        let prev = s.depth.fetch_add(1, Ordering::AcqRel);
        if prev >= limit {
            s.depth.fetch_sub(1, Ordering::AcqRel);
            s.dropped[idx].fetch_add(1, Ordering::Relaxed);
            return false;
        }
        #[cfg(test)]
        if s.hold.load(Ordering::SeqCst) {
            s.parked.store(true, Ordering::SeqCst);
            while s.hold.load(Ordering::SeqCst) {
                std::thread::yield_now();
            }
        }
        if s.tx.try_send(clean).is_err() {
            s.depth.fetch_sub(1, Ordering::AcqRel);
            s.dropped[idx].fetch_add(1, Ordering::Relaxed);
            return false;
        }
        true
    }

    pub fn redactor(&self) -> &Arc<Redactor> {
        &self.shared.redactor
    }

    #[cfg(test)]
    pub(crate) fn pause_writer(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Release);
    }
}

pub struct Recorder {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<io::Result<()>>>,
}

impl Recorder {
    pub fn start(
        writer: ActivityWriter,
        redactor: Arc<Redactor>,
        opts: RecorderOptions,
    ) -> (Self, RecorderHandle) {
        let capacity = opts.queue_events.max(MIN_QUEUE_EVENTS);
        let (tx, rx) = sync_channel(capacity);
        let now = Instant::now();
        let shared = Arc::new(Shared {
            redactor,
            tx,
            depth: AtomicUsize::new(0),
            state: AtomicU64::new(0),
            #[cfg(test)]
            paused: AtomicBool::new(false),
            #[cfg(test)]
            hold: AtomicBool::new(false),
            #[cfg(test)]
            parked: AtomicBool::new(false),
            low_limit: capacity - capacity / 4,
            ordinary_limit: capacity - capacity / 8,
            critical_limit: capacity - capacity / 16,
            capacity,
            rate: opts.per_source_rate,
            burst: opts.per_source_burst,
            buckets: std::array::from_fn(|_| Mutex::new(Bucket::new(opts.per_source_burst, now))),
            dropped: std::array::from_fn(|_| AtomicU64::new(0)),
            limited: std::array::from_fn(|_| AtomicU64::new(0)),
        });
        let t_shared = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("nanosb-monitor-recorder".into())
            .spawn(move || writer_loop(writer, rx, t_shared))
            .expect("spawn recorder thread");
        let handle = RecorderHandle {
            shared: Arc::clone(&shared),
        };
        (
            Self {
                shared,
                thread: Some(thread),
            },
            handle,
        )
    }

    /// Drains the queue, writes a final `sensor.lost` if needed, syncs, joins the
    /// thread. Returns the first writer error seen, if any. A `record` racing with
    /// shutdown either returns true and is drained, or returns false (refused
    /// after close, or counted as a drop and reported).
    pub fn shutdown(mut self) -> io::Result<()> {
        self.shared.state.fetch_or(CLOSED, Ordering::SeqCst);
        match self.thread.take() {
            Some(t) => t
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("recorder thread panicked"))),
            None => Ok(()),
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if let Some(t) = self.thread.take() {
            self.shared.state.fetch_or(CLOSED, Ordering::SeqCst);
            let _ = t.join();
        }
    }
}

fn writer_loop(
    mut writer: ActivityWriter,
    rx: Receiver<Redacted<CleanEvent>>,
    s: Arc<Shared>,
) -> io::Result<()> {
    let mut first_err: Option<io::Error> = None;
    let mut last_report = Instant::now();
    let note = |e: io::Error, slot: &mut Option<io::Error>| {
        if slot.is_none() {
            *slot = Some(e);
        }
    };

    let write = |w: &mut ActivityWriter, ev: Redacted<CleanEvent>, err: &mut Option<io::Error>| {
        let idx = src_index(ev.inner().src());
        if let Err(e) = w.append(ev) {
            s.dropped[idx].fetch_add(1, Ordering::Relaxed);
            note(e, err);
        }
    };

    loop {
        #[cfg(test)]
        if s.paused.load(Ordering::Acquire) && !s.is_closed() {
            std::thread::sleep(Duration::from_millis(1));
            continue;
        }
        match rx.recv_timeout(POLL) {
            Ok(ev) => {
                s.depth.fetch_sub(1, Ordering::AcqRel);
                write(&mut writer, ev, &mut first_err);
            }
            Err(RecvTimeoutError::Timeout) => {
                if s.is_closed() {
                    break;
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if last_report.elapsed() >= REPORT_INTERVAL {
            report_lost(&mut writer, &s, &mut first_err);
            last_report = Instant::now();
        }
        if s.is_closed() {
            break;
        }
    }
    // Wait for `record` calls that began before the CLOSED bit was visible to
    // them (the in-flight count in `state` drains to zero).
    while s.state.load(Ordering::SeqCst) & !CLOSED != 0 {
        std::thread::yield_now();
    }
    // Drain whatever is still queued, then the final report and sync.
    while let Ok(ev) = rx.try_recv() {
        s.depth.fetch_sub(1, Ordering::AcqRel);
        write(&mut writer, ev, &mut first_err);
    }
    report_lost(&mut writer, &s, &mut first_err);
    if let Err(e) = writer.sync() {
        if first_err.is_none() {
            first_err = Some(e);
        }
    }
    match first_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

fn report_lost(w: &mut ActivityWriter, s: &Shared, first_err: &mut Option<io::Error>) {
    let mut dropped = [0u64; 8];
    let mut limited = [0u64; 8];
    let mut any = false;
    for i in 0..8 {
        dropped[i] = s.dropped[i].swap(0, Ordering::AcqRel);
        limited[i] = s.limited[i].swap(0, Ordering::AcqRel);
        any |= dropped[i] != 0 || limited[i] != 0;
    }
    if !any {
        return;
    }
    let map = |counts: &[u64; 8]| -> Value {
        let mut m = Map::new();
        for (i, n) in counts.iter().enumerate() {
            if *n != 0 {
                m.insert(src_name(SOURCES[i]).to_string(), Value::from(*n));
            }
        }
        Value::Object(m)
    };
    let mut raw = RawEvent::new(Source::Sensor, kind::SENSOR_LOST).field("source", "host");
    if dropped.iter().any(|n| *n != 0) {
        raw = raw.field("dropped", map(&dropped));
    }
    if limited.iter().any(|n| *n != 0) {
        raw = raw.field("rate_limited", map(&limited));
    }
    let ev = s.redactor.apply(raw);
    if let Err(e) = w.append(ev) {
        // Keep the evidence of the drops: put the counts back for the next report.
        for i in 0..8 {
            s.dropped[i].fetch_add(dropped[i], Ordering::Relaxed);
            s.limited[i].fetch_add(limited[i], Ordering::Relaxed);
        }
        if first_err.is_none() {
            *first_err = Some(e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::{verify, ActivityReader};
    use crate::writer::{WriterOptions, ACTIVE_FILE};

    fn setup(queue: usize) -> (tempfile::TempDir, Recorder, RecorderHandle) {
        let d = tempfile::tempdir().unwrap();
        let w = ActivityWriter::open(d.path(), WriterOptions::default()).unwrap();
        let opts = RecorderOptions {
            queue_events: queue,
            per_source_rate: u32::MAX,
            per_source_burst: u32::MAX,
        };
        let (r, h) = Recorder::start(w, Arc::new(Redactor::new([7u8; 32])), opts);
        (d, r, h)
    }
    fn kinds(d: &tempfile::TempDir) -> Vec<String> {
        ActivityReader::open(d.path())
            .unwrap()
            .iter_from(0)
            .map(|e| e.unwrap().kind)
            .collect()
    }

    #[test]
    fn events_arrive_in_order_and_redacted() {
        let (d, r, h) = setup(64);
        h.redactor().add_secret("known-secret-xyz");
        for n in 0..20u64 {
            assert!(h.record(
                RawEvent::new(Source::Proc, kind::PROC_EXEC)
                    .field("n", n)
                    .field("s", "known-secret-xyz")
            ));
        }
        r.shutdown().unwrap();
        let evs: Vec<_> = ActivityReader::open(d.path())
            .unwrap()
            .iter_from(0)
            .map(|e| e.unwrap())
            .collect();
        assert_eq!(
            evs.iter()
                .map(|e| e.fields["n"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            (0..20).collect::<Vec<_>>()
        );
        assert!(std::fs::read_to_string(d.path().join(ACTIVE_FILE))
            .unwrap()
            .find("known-secret")
            .is_none());
        assert!(verify(d.path()).unwrap().breaks.is_empty());
    }

    #[test]
    fn overflow_drops_and_reports_sensor_lost() {
        let (d, r, h) = setup(8);
        h.pause_writer(true);
        let mut dropped = 0;
        for n in 0..50_000u64 {
            if !h.record(RawEvent::new(Source::Fs, kind::FS_OPEN).field("n", n)) {
                dropped += 1;
            }
        }
        h.pause_writer(false);
        r.shutdown().unwrap();
        assert!(dropped >= 50_000 - 12);
        let evs: Vec<_> = ActivityReader::open(d.path())
            .unwrap()
            .iter_from(0)
            .map(|e| e.unwrap())
            .collect();
        let lost: u64 = evs
            .iter()
            .filter(|e| e.kind == "sensor.lost")
            .map(|e| e.fields["dropped"]["fs"].as_u64().unwrap())
            .sum();
        assert_eq!(lost, dropped);
        assert_eq!(
            evs.iter().filter(|e| e.kind == "fs.open").count() as u64,
            50_000 - dropped
        );
    }

    #[test]
    fn record_never_blocks() {
        let (_d, r, h) = setup(4);
        let t = std::time::Instant::now();
        for n in 0..100_000u64 {
            h.record(RawEvent::new(Source::Pty, kind::PTY_CHUNK).field("n", n));
        }
        assert!(t.elapsed() < std::time::Duration::from_secs(5));
        r.shutdown().unwrap();
    }

    #[test]
    fn critical_events_get_the_reserved_slots() {
        let (d, r, h) = setup(16);
        h.pause_writer(true);
        for n in 0..1000u64 {
            h.record(RawEvent::new(Source::Proc, kind::PROC_EXEC).field("n", n));
        }
        assert!(!h.record(RawEvent::new(Source::Proc, kind::PROC_EXEC)));
        assert!(h.record(RawEvent::new(Source::Proc, kind::PROC_TAMPER).field("what", "ptrace")));
        h.pause_writer(false);
        r.shutdown().unwrap();
        assert!(kinds(&d).iter().any(|k| k == "proc.tamper"));
    }

    #[test]
    fn per_source_rate_limit_is_reported() {
        let d = tempfile::tempdir().unwrap();
        let w = ActivityWriter::open(d.path(), WriterOptions::default()).unwrap();
        let opts = RecorderOptions {
            queue_events: 4096,
            per_source_rate: 10,
            per_source_burst: 100,
        };
        let (r, h) = Recorder::start(w, Arc::new(Redactor::new([7u8; 32])), opts);
        let accepted = (0..1000u64)
            .filter(|n| h.record(RawEvent::new(Source::Proc, kind::PROC_EXEC).field("n", *n)))
            .count();
        assert!(h.record(RawEvent::new(Source::Sensor, kind::SENSOR_GAP))); // critical: exempt
        r.shutdown().unwrap();
        assert!((100..=120).contains(&accepted));
        let evs: Vec<_> = ActivityReader::open(d.path())
            .unwrap()
            .iter_from(0)
            .map(|e| e.unwrap())
            .collect();
        let limited: u64 = evs
            .iter()
            .filter(|e| e.kind == "sensor.lost")
            .filter_map(|e| e.fields.get("rate_limited"))
            .map(|m| m["proc"].as_u64().unwrap())
            .sum();
        assert_eq!(limited as usize, 1000 - accepted);
    }

    #[test]
    fn non_sensor_critical_flood_cannot_crowd_out_sensor_events() {
        let (_d, r, h) = setup(16);
        h.pause_writer(true);
        let mut accepted = 0;
        while h.record(RawEvent::new(Source::Proc, kind::PROC_TAMPER).field("what", "x")) {
            accepted += 1;
            assert!(accepted <= 16);
        }
        assert!(accepted < 16);
        assert!(h.record(RawEvent::new(Source::Sensor, kind::SENSOR_GAP)));
        h.pause_writer(false);
        r.shutdown().unwrap();
    }

    #[test]
    fn tiny_queue_is_clamped_to_sixteen() {
        let (_d, r, h) = setup(1);
        h.pause_writer(true);
        let n = (0..100u64)
            .filter(|n| h.record(RawEvent::new(Source::Proc, kind::PROC_EXEC).field("n", *n)))
            .count();
        assert_eq!(n, 14);
        h.pause_writer(false);
        r.shutdown().unwrap();
    }

    #[test]
    fn rate_limited_events_are_not_redacted() {
        let d = tempfile::tempdir().unwrap();
        let w = ActivityWriter::open(d.path(), WriterOptions::default()).unwrap();
        let opts = RecorderOptions {
            queue_events: 64,
            per_source_rate: 0,
            per_source_burst: 0,
        };
        let red = Arc::new(Redactor::new([7u8; 32]));
        let (r, h) = Recorder::start(w, Arc::clone(&red), opts);
        let before = red.stats();
        for _ in 0..10 {
            assert!(!h.record(RawEvent::new(Source::Proc, kind::PROC_EXEC).field("a", "b")));
        }
        assert_eq!(red.stats(), before);
        r.shutdown().unwrap();
    }

    fn race(queue: usize, threads: usize) {
        let (d, r, h) = setup(queue);
        let trues = Arc::new(AtomicU64::new(0));
        let falses = Arc::new(AtomicU64::new(0));
        let ts: Vec<_> = (0..threads)
            .map(|_| {
                let (h, t, f) = (h.clone(), Arc::clone(&trues), Arc::clone(&falses));
                std::thread::spawn(move || {
                    for n in 0..20_000u64 {
                        if h.record(RawEvent::new(Source::Net, kind::NET_DNS).field("n", n)) {
                            t.fetch_add(1, Ordering::SeqCst);
                        } else {
                            f.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                })
            })
            .collect();
        std::thread::sleep(Duration::from_millis(2));
        r.shutdown().unwrap();
        for t in ts {
            t.join().unwrap();
        }
        let evs: Vec<_> = ActivityReader::open(d.path())
            .unwrap()
            .iter_from(0)
            .map(|e| e.unwrap())
            .collect();
        let written = evs.iter().filter(|e| e.kind == "net.dns").count() as u64;
        let lost: u64 = evs
            .iter()
            .filter(|e| e.kind == "sensor.lost")
            .map(|e| e.fields["dropped"]["net"].as_u64().unwrap_or(0))
            .sum();
        let (t, f) = (trues.load(Ordering::SeqCst), falses.load(Ordering::SeqCst));
        // Every accepted event is in the log; every reported drop was a refusal.
        assert_eq!(written, t, "an accepted event is missing or extra");
        // Refusals are either counted drops (reported) or post-close refusals
        // (not counted anywhere); the reported drops can never exceed refusals.
        assert!(lost <= f, "reported more drops than refusals");
        assert_eq!(t + f, threads as u64 * 20_000);
    }

    #[test]
    fn shutdown_race_never_loses_an_accepted_event() {
        race(65_536, 4);
        race(16, 4);
    }

    #[test]
    fn shutdown_waits_for_a_record_in_flight() {
        let (d, r, h) = setup(16);
        h.shared.hold.store(true, Ordering::SeqCst);
        let h2 = h.clone();
        let rec =
            std::thread::spawn(move || h2.record(RawEvent::new(Source::Proc, kind::PROC_EXEC)));
        while !h.shared.parked.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }
        let done = Arc::new(AtomicBool::new(false));
        let d2 = Arc::clone(&done);
        let sd = std::thread::spawn(move || {
            let r = r.shutdown();
            d2.store(true, Ordering::SeqCst);
            r
        });
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !done.load(Ordering::SeqCst),
            "shutdown returned with a record in flight"
        );
        h.shared.hold.store(false, Ordering::SeqCst);
        assert!(rec.join().unwrap());
        sd.join().unwrap().unwrap();
        assert_eq!(kinds(&d), vec!["proc.exec"]);
    }

    #[test]
    fn shutdown_terminates_under_continuous_recording() {
        let (d, r, h) = setup(64);
        let stop = Arc::new(AtomicBool::new(false));
        let trues = Arc::new(AtomicU64::new(0));
        let ts: Vec<_> = (0..32)
            .map(|_| {
                let (h, stop, t) = (h.clone(), Arc::clone(&stop), Arc::clone(&trues));
                std::thread::spawn(move || {
                    while !stop.load(Ordering::SeqCst) {
                        if h.record(RawEvent::new(Source::Net, kind::NET_DNS)) {
                            t.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                })
            })
            .collect();
        std::thread::sleep(Duration::from_millis(20));
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(r.shutdown());
        });
        let res = rx.recv_timeout(Duration::from_secs(2));
        stop.store(true, Ordering::SeqCst);
        for t in ts {
            t.join().unwrap();
        }
        res.expect("shutdown did not finish within 2s").unwrap();
        let written = kinds(&d).iter().filter(|k| *k == "net.dns").count() as u64;
        assert_eq!(written, trues.load(Ordering::SeqCst));
    }

    #[test]
    fn low_priority_rule() {
        assert!(
            is_low_priority("pty.chunk")
                && is_low_priority("fs.open")
                && is_low_priority("fs.release")
        );
        assert!(!is_low_priority("proc.exec") && !is_low_priority("sensor.gap"));
    }

    #[test]
    fn token_bucket_is_deterministic_with_explicit_clock() {
        let t0 = Instant::now();
        let mut b = Bucket::new(3, t0);
        assert!(b.take(2, 3, t0) && b.take(2, 3, t0) && b.take(2, 3, t0));
        assert!(!b.take(2, 3, t0));
        assert!(b.take(2, 3, t0 + Duration::from_millis(500))); // 1 token refilled
        assert!(!b.take(2, 3, t0 + Duration::from_millis(500)));
        // refill is capped at burst
        let late = t0 + Duration::from_secs(100);
        assert!(b.take(2, 3, late) && b.take(2, 3, late) && b.take(2, 3, late));
        assert!(!b.take(2, 3, late));
    }

    #[test]
    fn shutdown_completes_with_live_handles_and_record_after_is_false() {
        let (d, r, h) = setup(16);
        let h2 = h.clone();
        assert!(h.record(RawEvent::new(Source::Proc, kind::PROC_EXEC)));
        r.shutdown().unwrap();
        assert!(!h2.record(RawEvent::new(Source::Proc, kind::PROC_EXEC)));
        assert_eq!(kinds(&d), vec!["proc.exec"]);
    }

    #[test]
    fn concurrent_recorders_account_for_every_event() {
        let (d, r, h) = setup(64);
        let accepted = Arc::new(AtomicU64::new(0));
        let ts: Vec<_> = (0..8)
            .map(|_| {
                let h = h.clone();
                let a = Arc::clone(&accepted);
                std::thread::spawn(move || {
                    for n in 0..5_000u64 {
                        if h.record(RawEvent::new(Source::Net, kind::NET_DNS).field("n", n)) {
                            a.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                })
            })
            .collect();
        for t in ts {
            t.join().unwrap();
        }
        r.shutdown().unwrap();
        let evs: Vec<_> = ActivityReader::open(d.path())
            .unwrap()
            .iter_from(0)
            .map(|e| e.unwrap())
            .collect();
        let written = evs.iter().filter(|e| e.kind == "net.dns").count() as u64;
        let lost: u64 = evs
            .iter()
            .filter(|e| e.kind == "sensor.lost")
            .map(|e| e.fields["dropped"]["net"].as_u64().unwrap_or(0))
            .sum();
        assert_eq!(written, accepted.load(Ordering::Relaxed));
        assert_eq!(written + lost, 40_000);
    }
}
