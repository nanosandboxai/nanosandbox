//! The terminal fast path: guest PTY output → UTF-8 carry → coalescing buffer
//! → WebView channel.
//!
//! One [`Bridge`] per terminal pane. [`Bridge::run`] owns the calling (reader)
//! thread: it pulls output from the exec-pty stream, keeps any incomplete
//! trailing UTF-8 sequence until the next chunk ([`Utf8Carry`]), and appends to
//! a shared buffer. A flusher thread hands that buffer to the [`PtySink`] at
//! most once per [`FLUSH_INTERVAL`] (sooner once it holds [`FLUSH_BYTES`]):
//! output after a quiet spell goes out at once, so a keystroke's echo is not
//! held back, while a burst of tiny PTY reads becomes a few large IPC messages.
//!
//! Memory is bounded on both sides of the flusher:
//! - the bridge buffer never exceeds [`MAX_BUFFERED`]: the reader blocks (and
//!   with it the socket, the supervisor and the guest PTY) until it drains;
//! - bytes sent but not yet acknowledged by the WebView ([`Bridge::ack`]) are
//!   "in flight". Above [`LAG_THRESHOLD`] the flusher drops to one flush per
//!   [`LAG_FLUSH_INTERVAL`]; above [`MAX_IN_FLIGHT`] it stops flushing until
//!   acks arrive, so the WebView's backlog cannot grow without bound either.

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Flush as soon as the buffer holds this much.
pub const FLUSH_BYTES: usize = 64 * 1024;
/// At most one flush per this interval (below [`FLUSH_BYTES`]); the first
/// output after a quiet spell is flushed at once.
pub const FLUSH_INTERVAL: Duration = Duration::from_millis(8);
/// The bridge buffer's hard cap; the reader blocks above it.
pub const MAX_BUFFERED: usize = 8 * 1024 * 1024;
/// In-flight bytes above which the WebView counts as lagging.
pub const LAG_THRESHOLD: u64 = 8 * 1024 * 1024;
/// Flush cadence while the WebView lags.
pub const LAG_FLUSH_INTERVAL: Duration = Duration::from_millis(16);
/// In-flight bytes above which flushing pauses until the WebView acks.
pub const MAX_IN_FLIGHT: u64 = 64 * 1024 * 1024;

/// Keeps an incomplete trailing UTF-8 sequence back until the next chunk, so
/// a multi-byte character split across reads is delivered whole.
///
/// Invalid bytes are passed through untouched (the terminal renders them);
/// only a *valid-looking but unfinished* sequence at the very end is held.
#[derive(Debug, Default)]
pub struct Utf8Carry {
    tail: Vec<u8>,
}

impl Utf8Carry {
    /// Append `chunk` to any carried bytes and return everything up to the
    /// last complete character.
    pub fn push(&mut self, chunk: Vec<u8>) -> Vec<u8> {
        let mut data = if self.tail.is_empty() {
            chunk
        } else {
            let mut d = std::mem::take(&mut self.tail);
            d.extend_from_slice(&chunk);
            d
        };
        let keep = incomplete_suffix_len(&data);
        self.tail = data.split_off(data.len() - keep);
        data
    }

    /// The bytes still held (at end of stream they are flushed as-is).
    pub fn finish(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.tail)
    }
}

/// Length of an unfinished UTF-8 sequence at the end of `b` (0 if none).
fn incomplete_suffix_len(b: &[u8]) -> usize {
    for back in 1..=b.len().min(3) {
        let byte = b[b.len() - back];
        if byte & 0xC0 == 0x80 {
            continue; // continuation byte: keep looking for the lead
        }
        let need = match byte {
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => return 0, // ASCII or an invalid lead: nothing to wait for
        };
        return if back < need { back } else { 0 };
    }
    0
}

/// One item pulled from the PTY stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PtyItem {
    /// Output bytes.
    Data(Vec<u8>),
    /// The stream ended: the process's exit code (if it exited), and why the
    /// stream failed (if it did).
    End {
        code: Option<i32>,
        error: Option<String>,
    },
}

/// Where flushed output goes (the pane's IPC channel in the app).
pub trait PtySink: Send + 'static {
    /// Deliver one coalesced batch. An `Err` means the consumer is gone; the
    /// bridge stops.
    fn send(&mut self, bytes: Vec<u8>) -> Result<(), String>;
}

/// Counters for tests and the synthetic bench.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BridgeStats {
    /// Largest the bridge buffer ever got.
    pub max_buffered: usize,
    /// Batches handed to the sink.
    pub sends: u64,
    /// Bytes handed to the sink.
    pub sent: u64,
    /// Bytes the consumer acknowledged.
    pub acked: u64,
}

#[derive(Default)]
struct State {
    buf: Vec<u8>,
    last_flush: Option<Instant>,
    /// The reader has pushed everything it will.
    eof: bool,
    /// Stop now: close requested or the sink failed.
    stopped: bool,
    stats: BridgeStats,
}

struct Shared {
    state: Mutex<State>,
    cv: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// A pane's output bridge. Cheap to clone; clones share one buffer.
#[derive(Clone)]
pub struct Bridge {
    shared: Arc<Shared>,
}

impl Default for Bridge {
    fn default() -> Self {
        Self::new()
    }
}

impl Bridge {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(State::default()),
                cv: Condvar::new(),
            }),
        }
    }

    /// The consumer finished processing `bytes` more bytes.
    pub fn ack(&self, bytes: u64) {
        let mut st = self.shared.lock();
        st.stats.acked = (st.stats.acked + bytes).min(st.stats.sent);
        self.shared.cv.notify_all();
    }

    /// The consumer has processed `total` bytes since the bridge started.
    /// Cumulative, so a lost or reordered ack cannot permanently shrink the
    /// in-flight headroom: the next one resyncs it (the max wins).
    pub fn ack_total(&self, total: u64) {
        let mut st = self.shared.lock();
        st.stats.acked = st.stats.acked.max(total.min(st.stats.sent));
        self.shared.cv.notify_all();
    }

    /// Stop delivering: buffered output is dropped and [`Bridge::run`]
    /// returns at the next chunk it pulls.
    pub fn stop(&self) {
        self.shared.lock().stopped = true;
        self.shared.cv.notify_all();
    }

    pub fn stats(&self) -> BridgeStats {
        self.shared.lock().stats
    }

    /// Pump `next` (blocking; one PTY item per call) into `sink` until the
    /// stream ends or the bridge is stopped. Returns the end item, or `None`
    /// when stopped first. Remaining output is flushed before returning.
    pub fn run(
        &self,
        mut next: impl FnMut() -> PtyItem,
        sink: impl PtySink,
    ) -> std::io::Result<Option<PtyItem>> {
        let shared = Arc::clone(&self.shared);
        let flusher = std::thread::Builder::new()
            .name("pty-flush".into())
            .spawn(move || flush_loop(&shared, sink))?;
        let mut carry = Utf8Carry::default();
        let end = loop {
            match next() {
                PtyItem::Data(chunk) => {
                    if !self.push(&carry.push(chunk)) {
                        break None;
                    }
                }
                end @ PtyItem::End { .. } => {
                    self.push(&carry.finish());
                    break Some(end);
                }
            }
        };
        self.shared.lock().eof = true;
        self.shared.cv.notify_all();
        if flusher.join().is_err() {
            return Err(std::io::Error::other("pty flusher panicked"));
        }
        Ok(end)
    }

    /// Append `bytes`, blocking while the buffer is full. `false` once stopped.
    fn push(&self, bytes: &[u8]) -> bool {
        for piece in bytes.chunks(FLUSH_BYTES) {
            let mut st = self.shared.lock();
            while !st.stopped && st.buf.len() + piece.len() > MAX_BUFFERED {
                st = self.shared.cv.wait(st).unwrap_or_else(|p| p.into_inner());
            }
            if st.stopped {
                return false;
            }
            st.buf.extend_from_slice(piece);
            st.stats.max_buffered = st.stats.max_buffered.max(st.buf.len());
            self.shared.cv.notify_all();
        }
        !self.shared.lock().stopped
    }
}

/// When the buffered output is due, or `None` to wait for acks first.
fn due_at(st: &State, now: Instant) -> Option<Instant> {
    let in_flight = st.stats.sent - st.stats.acked;
    if in_flight > MAX_IN_FLIGHT {
        return None;
    }
    if in_flight > LAG_THRESHOLD {
        return Some(st.last_flush.map_or(now, |t| t + LAG_FLUSH_INTERVAL));
    }
    if st.eof || st.buf.len() >= FLUSH_BYTES {
        return Some(now);
    }
    // Leading edge: output after a quiet spell (a keystroke's echo) goes out
    // at once; within FLUSH_INTERVAL of the last flush it waits for the rest
    // of that frame, so a burst still coalesces to one flush per interval.
    Some(match st.last_flush {
        Some(t) if now < t + FLUSH_INTERVAL => t + FLUSH_INTERVAL,
        _ => now,
    })
}

fn flush_loop(shared: &Shared, mut sink: impl PtySink) {
    let mut st = shared.lock();
    loop {
        if st.stopped {
            return;
        }
        if st.buf.is_empty() {
            if st.eof {
                return;
            }
            st = shared.cv.wait(st).unwrap_or_else(|p| p.into_inner());
            continue;
        }
        let now = Instant::now();
        match due_at(&st, now) {
            None => st = shared.cv.wait(st).unwrap_or_else(|p| p.into_inner()),
            Some(due) if due > now => {
                st = shared
                    .cv
                    .wait_timeout(st, due - now)
                    .unwrap_or_else(|p| p.into_inner())
                    .0;
            }
            Some(_) => {
                let batch = std::mem::take(&mut st.buf);
                st.last_flush = Some(now);
                st.stats.sends += 1;
                st.stats.sent += batch.len() as u64;
                shared.cv.notify_all(); // room for the reader
                drop(st);
                let failed = sink.send(batch).is_err();
                st = shared.lock();
                if failed {
                    st.stopped = true;
                    shared.cv.notify_all();
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Records every batch; optionally acks each one after `delay_per_mib`.
    struct Recorder {
        batches: Arc<Mutex<Vec<usize>>>,
        hash: Arc<AtomicU64>,
        ack: Option<(Bridge, Duration)>,
    }

    impl Recorder {
        fn new(ack: Option<(Bridge, Duration)>) -> (Self, Arc<Mutex<Vec<usize>>>, Arc<AtomicU64>) {
            let batches = Arc::new(Mutex::new(Vec::new()));
            let hash = Arc::new(AtomicU64::new(FNV_OFFSET));
            (
                Self {
                    batches: Arc::clone(&batches),
                    hash: Arc::clone(&hash),
                    ack,
                },
                batches,
                hash,
            )
        }
    }

    impl PtySink for Recorder {
        fn send(&mut self, bytes: Vec<u8>) -> Result<(), String> {
            let h = fnv(self.hash.load(Ordering::Relaxed), &bytes);
            self.hash.store(h, Ordering::Relaxed);
            self.batches.lock().unwrap().push(bytes.len());
            if let Some((bridge, per_mib)) = &self.ack {
                std::thread::sleep(per_mib.mul_f64(bytes.len() as f64 / (1024.0 * 1024.0)));
                bridge.ack(bytes.len() as u64);
            }
            Ok(())
        }
    }

    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    fn fnv(mut h: u64, bytes: &[u8]) -> u64 {
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h
    }

    /// A source of `total` bytes in `chunk`-sized reads; chunk `k` is filled
    /// with `k % 251`, so reordering or loss changes the hash.
    fn synthetic(total: usize, chunk: usize) -> impl FnMut() -> PtyItem {
        let mut produced = 0;
        let mut k = 0usize;
        move || {
            if produced >= total {
                return PtyItem::End {
                    code: Some(0),
                    error: None,
                };
            }
            let n = chunk.min(total - produced);
            produced += n;
            k += 1;
            PtyItem::Data(vec![((k - 1) % 251) as u8; n])
        }
    }

    /// The hash [`Recorder`] ends with after receiving all of [`synthetic`].
    fn synthetic_hash(total: usize, chunk: usize) -> u64 {
        let mut h = FNV_OFFSET;
        let (mut produced, mut k) = (0, 0usize);
        while produced < total {
            let n = chunk.min(total - produced);
            h = fnv(h, &vec![(k % 251) as u8; n]);
            produced += n;
            k += 1;
        }
        h
    }

    #[test]
    fn utf8_carry_joins_split_sequence() {
        let mut carry = Utf8Carry::default();
        let mut out = carry.push(b"a\xe2\x94".to_vec());
        assert_eq!(out, b"a", "the split sequence is held back");
        out.extend(carry.push(b"\x80b".to_vec()));
        out.extend(carry.finish());
        assert_eq!(String::from_utf8(out).unwrap(), "a─b");
    }

    #[test]
    fn utf8_carry_passes_complete_and_invalid_bytes_through() {
        let mut carry = Utf8Carry::default();
        assert_eq!(carry.push("─".as_bytes().to_vec()), "─".as_bytes());
        // A stray continuation byte and an invalid lead are not "unfinished".
        assert_eq!(carry.push(b"x\x80".to_vec()), b"x\x80");
        assert_eq!(carry.push(b"y\xff".to_vec()), b"y\xff");
        // A 4-byte emoji split 1 + 3.
        let crab = "🦀".as_bytes();
        assert!(carry.push(crab[..1].to_vec()).is_empty());
        assert_eq!(carry.push(crab[1..].to_vec()), crab);
        assert!(carry.finish().is_empty());
    }

    /// Regression: the first byte after a quiet spell waited FLUSH_INTERVAL,
    /// which put every keystroke echo at ≥ 8 ms (the budget is 5 ms p95).
    #[test]
    fn output_after_a_quiet_spell_is_due_at_once() {
        let now = Instant::now();
        let st = |last_flush| State {
            buf: vec![b'x'],
            last_flush,
            ..State::default()
        };
        assert_eq!(due_at(&st(None), now), Some(now));
        let long_ago = now - FLUSH_INTERVAL * 2;
        assert_eq!(due_at(&st(Some(long_ago)), now), Some(now));
        // Within a frame of the last flush it waits for the frame to end.
        let just_now = now - Duration::from_millis(1);
        assert_eq!(
            due_at(&st(Some(just_now)), now),
            Some(just_now + FLUSH_INTERVAL)
        );
    }

    #[test]
    fn coalesces_small_chunks() {
        let bridge = Bridge::new();
        let (sink, batches, _) = Recorder::new(None);
        // How long the 1000 reads took to push (first read → the call after
        // the last push), so the bound below follows the frames that really
        // elapsed instead of assuming they all fit in one.
        let pushing = Arc::new(Mutex::new(Duration::ZERO));
        let pushing_w = Arc::clone(&pushing);
        let mut started: Option<Instant> = None;
        let mut i = 0;
        let next = move || {
            i += 1;
            if i <= 1000 {
                started.get_or_insert_with(Instant::now);
                PtyItem::Data(vec![b'x'; 10])
            } else {
                if i == 1001 {
                    *pushing_w.lock().unwrap() = started.map(|t| t.elapsed()).unwrap_or_default();
                }
                // Stay open past the flush interval, so the timer (not EOF)
                // decides when the 1000 reads go out.
                std::thread::sleep(FLUSH_INTERVAL * 3);
                PtyItem::End {
                    code: Some(0),
                    error: None,
                }
            }
        };
        let end = bridge.run(next, sink).unwrap();
        assert_eq!(
            end,
            Some(PtyItem::End {
                code: Some(0),
                error: None
            })
        );
        let batches = batches.lock().unwrap();
        // At most one flush per FLUSH_INTERVAL: the leading-edge flush, one
        // per frame the pushing spanned, and the remainder after it. Without
        // coalescing this would be ~1000 sends.
        let frames = pushing.lock().unwrap().as_nanos() / FLUSH_INTERVAL.as_nanos() + 1;
        let bound = 1 + frames as usize + 1;
        assert!(
            batches.len() <= bound && batches.len() < 100,
            "{} sends (bound {bound}): {batches:?}",
            batches.len()
        );
        assert_eq!(batches.iter().sum::<usize>(), 10_000);
    }

    #[test]
    fn flushes_at_the_size_threshold_without_waiting() {
        let bridge = Bridge::new();
        let (sink, batches, _) = Recorder::new(None);
        let mut sent = false;
        let next = move || {
            if !sent {
                sent = true;
                PtyItem::Data(vec![b'x'; FLUSH_BYTES])
            } else {
                std::thread::sleep(Duration::from_millis(200));
                PtyItem::End {
                    code: None,
                    error: None,
                }
            }
        };
        let started = Instant::now();
        let probe = bridge.clone();
        let watcher = std::thread::spawn(move || {
            while probe.stats().sends == 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
            started.elapsed()
        });
        bridge.run(next, sink).unwrap();
        assert!(watcher.join().unwrap() < Duration::from_millis(100));
        assert_eq!(*batches.lock().unwrap(), vec![FLUSH_BYTES]);
    }

    #[test]
    fn burst_memory_is_bounded() {
        const TOTAL: usize = 200 * 1024 * 1024;
        let bridge = Bridge::new();
        // A slow consumer: ~200 MiB/s, acking each batch once "rendered".
        let (sink, batches, hash) = Recorder::new(Some((bridge.clone(), Duration::from_millis(5))));
        let (next, expected) = (synthetic(TOTAL, 4096), synthetic_hash(TOTAL, 4096));
        bridge.run(next, sink).unwrap();
        let stats = bridge.stats();
        assert!(
            stats.max_buffered <= MAX_BUFFERED,
            "bridge buffer reached {} bytes",
            stats.max_buffered
        );
        assert_eq!(stats.sent, TOTAL as u64);
        assert_eq!(batches.lock().unwrap().iter().sum::<usize>(), TOTAL);
        assert_eq!(
            hash.load(Ordering::Relaxed),
            expected,
            "bytes lost or reordered"
        );
    }

    #[test]
    fn unacked_output_pauses_at_the_in_flight_cap() {
        let bridge = Bridge::new();
        let (sink, _, _) = Recorder::new(None); // never acks
        let next = synthetic(usize::MAX, 64 * 1024);
        let runner = {
            let bridge = bridge.clone();
            std::thread::spawn(move || bridge.run(next, sink).unwrap())
        };
        // Wait until the flusher has hit the cap and the reader is blocked.
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let s = bridge.stats();
            if s.sent > MAX_IN_FLIGHT && s.max_buffered + FLUSH_BYTES > MAX_BUFFERED {
                break;
            }
            assert!(Instant::now() < deadline, "never reached the cap: {s:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
        let before = bridge.stats();
        std::thread::sleep(Duration::from_millis(100));
        let after = bridge.stats();
        assert_eq!(before.sent, after.sent, "flushed past the in-flight cap");
        assert!(after.sent <= MAX_IN_FLIGHT + MAX_BUFFERED as u64);
        assert!(after.max_buffered <= MAX_BUFFERED);
        // Acks resume delivery; stop ends the run.
        bridge.ack(after.sent);
        let deadline = Instant::now() + Duration::from_secs(5);
        while bridge.stats().sent == after.sent {
            assert!(Instant::now() < deadline, "acks did not resume flushing");
            std::thread::sleep(Duration::from_millis(2));
        }
        bridge.stop();
        assert_eq!(runner.join().unwrap(), None);
    }

    #[test]
    fn cumulative_ack_resyncs_after_a_lost_ack() {
        let bridge = Bridge::new();
        let (sink, _, _) = Recorder::new(None);
        bridge.run(synthetic(300_000, 4096), sink).unwrap();
        let sent = bridge.stats().sent;
        assert_eq!(sent, 300_000);
        bridge.ack_total(100_000);
        // The ack for the next 100 000 bytes is lost; the following one
        // carries the cumulative total, so headroom is fully restored.
        bridge.ack_total(300_000);
        assert_eq!(bridge.stats().acked, 300_000);
        // A stale (reordered) total never shrinks it.
        bridge.ack_total(100_000);
        assert_eq!(bridge.stats().acked, 300_000);
        // A total past what was sent is clamped.
        bridge.ack_total(u64::MAX);
        assert_eq!(bridge.stats().acked, sent);
    }

    #[test]
    fn a_failing_sink_stops_the_bridge() {
        struct Gone;
        impl PtySink for Gone {
            fn send(&mut self, _: Vec<u8>) -> Result<(), String> {
                Err("webview closed".into())
            }
        }
        let bridge = Bridge::new();
        let next = synthetic(usize::MAX, 64 * 1024);
        assert_eq!(bridge.run(next, Gone).unwrap(), None);
    }

    /// Synthetic throughput: 200 MiB of 4 KiB reads (the guest agent's read
    /// size) through the bridge. Two consumers: one that acks immediately
    /// (bridge overhead only) and one that hashes every byte (~1 GB/s, a
    /// stand-in for a busy consumer). `cargo test -p nanosb-desktop --release
    /// --lib -- --ignored bench_synthetic_200mb --nocapture`; results are
    /// recorded in desktop/bench/pty.md.
    #[test]
    #[ignore = "benchmark; run explicitly"]
    fn bench_synthetic_200mb() {
        const TOTAL: usize = 200 * 1024 * 1024;
        struct Acking(Bridge, Arc<Mutex<Vec<usize>>>);
        impl PtySink for Acking {
            fn send(&mut self, bytes: Vec<u8>) -> Result<(), String> {
                self.1.lock().unwrap().push(bytes.len());
                self.0.ack(bytes.len() as u64);
                Ok(())
            }
        }
        let report = |label: &str, secs: f64, bridge: &Bridge, n: usize| {
            println!(
                "bench[{label}]: {} MiB in {:.3}s = {:.0} MiB/s; {} sends (avg {} KiB); max buffer {} KiB",
                TOTAL / (1024 * 1024),
                secs,
                TOTAL as f64 / (1024.0 * 1024.0) / secs,
                n,
                TOTAL / n.max(1) / 1024,
                bridge.stats().max_buffered / 1024
            );
        };

        let bridge = Bridge::new();
        let batches = Arc::new(Mutex::new(Vec::new()));
        let started = Instant::now();
        bridge
            .run(
                synthetic(TOTAL, 4096),
                Acking(bridge.clone(), Arc::clone(&batches)),
            )
            .unwrap();
        let secs = started.elapsed().as_secs_f64();
        assert_eq!(bridge.stats().sent, TOTAL as u64);
        report("ack", secs, &bridge, batches.lock().unwrap().len());

        let bridge = Bridge::new();
        let (sink, batches, hash) = Recorder::new(Some((bridge.clone(), Duration::ZERO)));
        let started = Instant::now();
        bridge.run(synthetic(TOTAL, 4096), sink).unwrap();
        let secs = started.elapsed().as_secs_f64();
        assert_eq!(hash.load(Ordering::Relaxed), synthetic_hash(TOTAL, 4096));
        report("hash", secs, &bridge, batches.lock().unwrap().len());
    }
}
