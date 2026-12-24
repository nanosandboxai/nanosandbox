//! Hash-chained, rotating activity log writer. The only door to disk for events.
//!
//! Layout of the activity directory (mode 0700, files 0600):
//!
//! - `activity.jsonl`: the active file; rotated to `activity.<first_seq>.jsonl`.
//! - `critical.jsonl`: byte-identical copy of every critical line (see
//!   [`is_critical`]); retention never deletes it, and it stops growing at
//!   [`CRITICAL_MAX_BYTES`].
//! - `head.json`: `{"ep","last_seq","last_hash"}`, written atomically after every
//!   rotation, on [`ActivityWriter::sync`] and on drop.
//! - `critical.through`: the highest seq whose critical status is handled (every
//!   critical line up to it is in `critical.jsonl`); written after every
//!   rotation, on sync and on drop, and only after `critical.jsonl` is synced.
//! - `head.json.tmp`, `critical.through.tmp`: temp files of the atomic writes
//!   above; renamed over their target, so a leftover one is stale and ignorable.
//! - `.lock`: advisory `flock`, held for the writer's lifetime. On non-unix
//!   targets the lock is NOT enforced.
//!
//! Once the primary line is written, `append` succeeds. A failed copy to
//! `critical.jsonl` is queued in memory and retried before the next append and
//! before any retention deletion (retention never deletes a segment holding a
//! pending critical line); [`ActivityWriter::critical_degraded`] turns (and stays)
//! true. `open` reconciles `critical.jsonl` against the log, so a crash between
//! the two writes is repaired. A failed `head.json` write during rotation is
//! retried at the next rotation, `sync` or drop; `sync` reports it.

use crate::event::{kind, CleanEvent, Origin, Source, SCHEMA_VERSION};
use crate::redact::Redacted;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Arc;

/// Default cap for all files of one activity directory (256 MiB).
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 268_435_456;
/// Default size at which the active file rotates (16 MiB).
pub const DEFAULT_SEGMENT_BYTES: u64 = 16_777_216;
pub const ACTIVE_FILE: &str = "activity.jsonl";
pub const CRITICAL_FILE: &str = "critical.jsonl";
pub const HEAD_FILE: &str = "head.json";
const LOCK_FILE: &str = ".lock";
/// Highest log seq whose critical status is fully handled (see `reconcile_critical`).
pub const THROUGH_FILE: &str = "critical.through";
/// Cap on critical lines queued in memory while `critical.jsonl` is failing.
pub const MAX_PENDING_CRITICAL: usize = 4096;
/// `critical.jsonl` receives no more copies once it reaches this size (32 MiB).
pub const CRITICAL_MAX_BYTES: u64 = 33_554_432;
/// `prev` of the first line ever written.
pub const GENESIS_PREV: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// `activity.<first_seq, 20 digits zero-padded>.jsonl`
pub fn segment_file_name(first_seq: u64) -> String {
    format!("activity.{first_seq:020}.jsonl")
}

pub(crate) fn is_segment_name(name: &str) -> bool {
    name.strip_prefix("activity.")
        .and_then(|r| r.strip_suffix(".jsonl"))
        .is_some_and(|d| d.len() == 20 && d.bytes().all(|b| b.is_ascii_digit()))
}

/// Kinds whose lines are also copied to `critical.jsonl`.
pub fn is_critical(kind: &str) -> bool {
    kind.starts_with("sensor.")
        || kind.starts_with("coverage.")
        || kind.starts_with("detect.")
        || matches!(
            kind,
            "proc.tamper"
                | "proc.priv"
                | "monitor.config"
                | "redaction.error"
                | "log.retention"
                | "export.dropped"
        )
}

pub struct WriterOptions {
    pub segment_bytes: u64,
    pub max_total_bytes: u64,
    pub clock: Box<dyn Fn() -> DateTime<Utc> + Send>,
    /// Epoch id for this open; None = 8 random hex chars. Tests set it.
    pub epoch: Option<String>,
}

impl Default for WriterOptions {
    fn default() -> Self {
        Self {
            segment_bytes: DEFAULT_SEGMENT_BYTES,
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
            clock: Box::new(Utc::now),
            epoch: None,
        }
    }
}

fn private_options() -> OpenOptions {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut o = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o
}

#[cfg(unix)]
fn lock_exclusive(f: &File) -> io::Result<()> {
    use std::os::unix::io::AsRawFd;
    // SAFETY: plain syscall on a valid open fd.
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(unix))]
fn lock_exclusive(_f: &File) -> io::Result<()> {
    Ok(())
}

fn sha_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_owned())
}

fn json_str(s: &str) -> io::Result<String> {
    serde_json::to_string(s).map_err(io::Error::other)
}

fn fmt_ts(ts: DateTime<Utc>) -> String {
    ts.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Length of the prefix of `bytes` that ends in a newline.
fn complete_prefix(bytes: &[u8]) -> usize {
    bytes.iter().rposition(|b| *b == b'\n').map_or(0, |p| p + 1)
}

fn first_and_last_line(complete: &[u8]) -> Option<(&[u8], &[u8])> {
    let body = complete.strip_suffix(b"\n")?;
    let first = body.split(|b| *b == b'\n').next()?;
    let last = body.rsplit(|b| *b == b'\n').next()?;
    Some((first, last))
}

fn parse_seq(line: &[u8]) -> io::Result<u64> {
    let v: Value = serde_json::from_slice(line).map_err(|_| invalid("unparseable log line"))?;
    v.get("seq")
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid("log line has no seq"))
}

/// `(seq, hash)` of the last complete line of a file, if any.
fn last_of_file(path: &Path) -> io::Result<Option<(u64, String)>> {
    let bytes = std::fs::read(path)?;
    let complete = &bytes[..complete_prefix(&bytes)];
    match first_and_last_line(complete) {
        Some((_, last)) => Ok(Some((parse_seq(last)?, sha_hex(last)))),
        None => Ok(None),
    }
}

struct Recovered {
    last: Option<(u64, String)>,
    /// First seq in the active file, when it holds lines.
    active_first_seq: Option<u64>,
}

/// Reads the directory to continue where a previous writer stopped. A torn tail
/// of the active file is truncated away.
fn recover(dir: &Path) -> io::Result<Recovered> {
    let active = dir.join(ACTIVE_FILE);
    match std::fs::read(&active) {
        Ok(bytes) => {
            let keep = complete_prefix(&bytes);
            if keep < bytes.len() {
                OpenOptions::new()
                    .write(true)
                    .open(&active)?
                    .set_len(keep as u64)?;
            }
            if let Some((first, last)) = first_and_last_line(&bytes[..keep]) {
                return Ok(Recovered {
                    last: Some((parse_seq(last)?, sha_hex(last))),
                    active_first_seq: Some(parse_seq(first)?),
                });
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut segs: Vec<String> = list_segments(dir)?;
    segs.sort();
    while let Some(name) = segs.pop() {
        if let Some(last) = last_of_file(&dir.join(name))? {
            return Ok(Recovered {
                last: Some(last),
                active_first_seq: None,
            });
        }
    }
    Ok(Recovered {
        last: None,
        active_first_seq: None,
    })
}

fn list_segments(dir: &Path) -> io::Result<Vec<String>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        if let Ok(name) = e.file_name().into_string() {
            if is_segment_name(&name) && e.file_type()?.is_file() {
                out.push(name);
            }
        }
    }
    Ok(out)
}

/// Sum of the sizes of all regular files in `dir`.
fn dir_total(dir: &Path) -> io::Result<u64> {
    let mut total = 0;
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let m = e.metadata()?;
        if m.is_file() {
            total += m.len();
        }
    }
    Ok(total)
}

fn random_epoch() -> io::Result<String> {
    let mut b = [0u8; 4];
    getrandom::fill(&mut b).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(hex::encode(b))
}

/// Single writer of one activity directory.
pub struct ActivityWriter {
    dir: PathBuf,
    opts: WriterOptions,
    ep: String,
    /// Held for its advisory lock; released when the writer drops.
    _lock: File,
    active: Option<File>,
    active_len: u64,
    active_first_seq: u64,
    critical: File,
    critical_len: u64,
    seq: u64,
    /// `(seq, hash)` of the last line written.
    last: Option<(u64, String)>,
    /// Critical lines (seq, line with `\n`) committed to the log but not yet
    /// copied to `critical.jsonl`, oldest first.
    pending_critical: Vec<(u64, String)>,
    critical_degraded: bool,
    head_stale: bool,
    reconcile_skipped: u64,
    /// Receives a copy of every stored line (live detection); never waited on.
    observer: Option<(SyncSender<String>, Arc<AtomicU64>)>,
    #[cfg(test)]
    reconcile_parsed: u64,
    #[cfg(test)]
    fail_critical: bool,
    #[cfg(test)]
    fail_head: bool,
    #[cfg(test)]
    fail_critical_sync: bool,
    #[cfg(test)]
    rotations: u64,
}

impl ActivityWriter {
    /// Creates `dir` (0700) if missing, takes the exclusive lock (a second writer
    /// gets `WouldBlock`) and resumes seq and prev from existing files.
    pub fn open(dir: &Path, opts: WriterOptions) -> io::Result<Self> {
        let mut b = std::fs::DirBuilder::new();
        b.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            b.mode(0o700);
        }
        b.create(dir)?;
        let lock = private_options()
            .create(true)
            .append(true)
            .open(dir.join(LOCK_FILE))?;
        lock_exclusive(&lock)?;

        let rec = recover(dir)?;
        let ep = match &opts.epoch {
            Some(e) => e.clone(),
            None => random_epoch()?,
        };
        let seq = rec.last.as_ref().map_or(1, |(s, _)| s + 1);
        let active = private_options()
            .create(true)
            .append(true)
            .open(dir.join(ACTIVE_FILE))?;
        let active_len = active.metadata()?.len();
        let critical = private_options()
            .create(true)
            .append(true)
            .open(dir.join(CRITICAL_FILE))?;
        // Drop a torn tail, as for the active file.
        let cbytes = std::fs::read(dir.join(CRITICAL_FILE))?;
        let keep = complete_prefix(&cbytes);
        if keep < cbytes.len() {
            critical.set_len(keep as u64)?;
        }
        let critical_len = keep as u64;
        let mut this = Self {
            dir: dir.to_owned(),
            opts,
            ep,
            _lock: lock,
            active: Some(active),
            active_len,
            active_first_seq: rec.active_first_seq.unwrap_or(seq),
            critical,
            critical_len,
            seq,
            last: rec.last,
            pending_critical: Vec::new(),
            critical_degraded: false,
            head_stale: false,
            reconcile_skipped: 0,
            observer: None,
            #[cfg(test)]
            reconcile_parsed: 0,
            #[cfg(test)]
            fail_critical: false,
            #[cfg(test)]
            fail_head: false,
            #[cfg(test)]
            fail_critical_sync: false,
            #[cfg(test)]
            rotations: 0,
        };
        let through = std::fs::read_to_string(dir.join(THROUGH_FILE))
            .ok()
            .and_then(|t| t.trim().parse::<u64>().ok())
            .unwrap_or(0);
        this.reconcile_critical(&cbytes[..keep], through)?;
        this.head_stale = this.write_through().is_err();
        Ok(this)
    }

    /// Re-copies critical lines of the log that `critical.jsonl` lacks (a crash
    /// between the primary write and the copy). `cbytes` is the intact content
    /// of `critical.jsonl`; only lines above both its last seq and `through`
    /// (the persisted "handled through" marker) are examined. Unparseable or
    /// seq-less lines are skipped and counted.
    fn reconcile_critical(&mut self, cbytes: &[u8], through: u64) -> io::Result<()> {
        let crit_last = match first_and_last_line(cbytes) {
            Some((_, last)) => parse_seq(last).unwrap_or(0),
            None => 0,
        };
        let threshold = crit_last.max(through);
        if self.last.as_ref().is_none_or(|(s, _)| *s <= threshold) {
            return Ok(());
        }
        let mut files = list_segments(&self.dir)?;
        files.sort();
        files.push(ACTIVE_FILE.to_owned());
        let mut missing: Vec<String> = Vec::new(); // newest first
        'files: for name in files.iter().rev() {
            let bytes = match std::fs::read(self.dir.join(name)) {
                Ok(b) => b,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            let complete = &bytes[..complete_prefix(&bytes)];
            for line in complete.split_inclusive(|b| *b == b'\n').rev() {
                #[cfg(test)]
                {
                    self.reconcile_parsed += 1;
                }
                let body = &line[..line.len() - 1];
                let parsed = serde_json::from_slice::<Value>(body)
                    .ok()
                    .and_then(|v| Some((v.get("seq")?.as_u64()?, v)));
                let Some((seq, v)) = parsed else {
                    self.reconcile_skipped += 1;
                    continue;
                };
                if seq <= threshold {
                    break 'files;
                }
                if v.get("kind")
                    .and_then(Value::as_str)
                    .is_some_and(is_critical)
                {
                    if let Ok(l) = String::from_utf8(line.to_vec()) {
                        missing.push(l);
                    } else {
                        self.reconcile_skipped += 1;
                    }
                }
            }
        }
        for line in missing.into_iter().rev() {
            if self.critical_len >= CRITICAL_MAX_BYTES {
                break;
            }
            self.write_critical(line.as_bytes())?;
        }
        Ok(())
    }

    /// Lines skipped by the open-time reconcile because they did not parse.
    pub fn reconcile_skipped(&self) -> u64 {
        self.reconcile_skipped
    }

    /// True once a copy to `critical.jsonl` has failed (sticky for the life of
    /// this writer). Pending lines are retried on every append.
    pub fn critical_degraded(&self) -> bool {
        self.critical_degraded
    }

    /// Appends one event; returns its seq. On error the seq and `prev` are
    /// unchanged. A failed `critical.jsonl` copy is not an error (module docs).
    pub fn append(&mut self, ev: Redacted<CleanEvent>) -> io::Result<u64> {
        self.flush_critical();
        self.write_event(ev.inner(), true)
    }

    /// Send a copy of every line stored from now on to `tx`, without ever
    /// blocking: a line that does not fit is counted in `dropped` instead.
    pub fn set_observer(&mut self, tx: SyncSender<String>, dropped: Arc<AtomicU64>) {
        self.observer = Some((tx, dropped));
    }

    /// The per-open epoch id stamped on every event of this run (`ep`).
    pub fn epoch(&self) -> &str {
        &self.ep
    }

    pub fn next_seq(&self) -> u64 {
        self.seq
    }

    /// Flushes the log files to disk and refreshes `head.json`.
    pub fn sync(&mut self) -> io::Result<()> {
        self.flush_critical();
        if let Some(f) = &self.active {
            f.sync_data()?;
        }
        self.critical.sync_data()?;
        let r = self.write_head();
        self.head_stale = r.is_err();
        r
    }

    fn prev(&self) -> &str {
        self.last.as_ref().map_or(GENESIS_PREV, |(_, h)| h)
    }

    fn build_line(&self, ev: &CleanEvent, ts: DateTime<Utc>) -> io::Result<String> {
        let mut s = String::with_capacity(256);
        s.push_str(&format!(
            r#"{{"v":{SCHEMA_VERSION},"seq":{},"ep":{},"ts":"{}","src":{},"kind":{},"origin":{}"#,
            self.seq,
            json_str(&self.ep)?,
            fmt_ts(ts),
            serde_json::to_string(&ev.src()).map_err(io::Error::other)?,
            json_str(ev.kind())?,
            serde_json::to_string(&ev.origin()).map_err(io::Error::other)?,
        ));
        if let Some(g) = ev.guest_ts() {
            s.push_str(&format!(r#","gts":"{}""#, fmt_ts(g)));
        }
        for (k, v) in ev.fields() {
            s.push(',');
            s.push_str(&json_str(k)?);
            s.push(':');
            s.push_str(&serde_json::to_string(v).map_err(io::Error::other)?);
        }
        s.push_str(&format!(r#","prev":"{}"}}"#, self.prev()));
        Ok(s)
    }

    fn ensure_active(&mut self) -> io::Result<&mut File> {
        if self.active.is_none() {
            let f = private_options()
                .create(true)
                .append(true)
                .open(self.dir.join(ACTIVE_FILE))?;
            self.active_len = f.metadata()?.len();
            self.active = Some(f);
        }
        match self.active.as_mut() {
            Some(f) => Ok(f),
            None => Err(io::Error::other("active file unavailable")),
        }
    }

    /// `allow_rotate` is false for writer-generated events appended during
    /// retention, so they never re-enter rotation.
    fn write_event(&mut self, ev: &CleanEvent, allow_rotate: bool) -> io::Result<u64> {
        let ts = (self.opts.clock)();
        let mut line = self.build_line(ev, ts)?;
        if allow_rotate
            && self.active.is_some()
            && self.active_len > 0
            && self.active_len + line.len() as u64 + 1 > self.opts.segment_bytes
        {
            self.rotate()?;
            line = self.build_line(ev, ts)?;
        }
        let hash = sha_hex(line.as_bytes());
        line.push('\n');
        let before = self.active_len;
        let f = self.ensure_active()?;
        if let Err(e) = f.write_all(line.as_bytes()) {
            // Drop a partial line so the file stays whole.
            let _ = f.set_len(before);
            return Err(e);
        }
        let seq = self.seq;
        self.active_len += line.len() as u64;
        self.seq += 1;
        if let Some((tx, dropped)) = &self.observer {
            if tx.try_send(line.trim_end_matches('\n').to_owned()).is_err() {
                dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
        self.last = Some((seq, hash));
        if is_critical(ev.kind()) {
            if self.pending_critical.len() < MAX_PENDING_CRITICAL {
                self.pending_critical.push((seq, line));
            } else {
                self.critical_degraded = true; // dropped: queue is full
            }
            self.flush_critical();
        }
        Ok(seq)
    }

    /// One `write_all` to `critical.jsonl`; a failed write is rolled back.
    fn write_critical(&mut self, bytes: &[u8]) -> io::Result<()> {
        #[cfg(test)]
        if self.fail_critical {
            return Err(io::Error::other("injected critical failure"));
        }
        if let Err(e) = self.critical.write_all(bytes) {
            let _ = self.critical.set_len(self.critical_len);
            return Err(e);
        }
        self.critical_len += bytes.len() as u64;
        Ok(())
    }

    /// Copies pending critical lines in order; on failure keeps the rest queued
    /// and flags the writer degraded. Past the size cap, pending lines are dropped.
    fn flush_critical(&mut self) {
        let mut it = std::mem::take(&mut self.pending_critical).into_iter();
        while let Some((seq, line)) = it.next() {
            if self.critical_len >= CRITICAL_MAX_BYTES {
                return;
            }
            if self.write_critical(line.as_bytes()).is_err() {
                self.critical_degraded = true;
                self.pending_critical.push((seq, line));
                self.pending_critical.extend(it);
                return;
            }
        }
    }

    fn rotate(&mut self) -> io::Result<()> {
        let from = self.dir.join(ACTIVE_FILE);
        let to = self.dir.join(segment_file_name(self.active_first_seq));
        if to.exists() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "rotated segment already exists",
            ));
        }
        std::fs::rename(&from, &to)?;
        #[cfg(test)]
        {
            self.rotations += 1;
        }
        self.active = None;
        self.active_len = 0;
        self.active_first_seq = self.seq;
        self.ensure_active()?;
        self.apply_retention()?;
        // The event is not written yet and the rotation is done: a head failure
        // is recorded and retried, not reported as an append failure.
        self.head_stale = self.write_head().is_err();
        Ok(())
    }

    /// Deletes the oldest rotated segments while the directory exceeds
    /// `max_total_bytes`, recording each deletion as a `log.retention` event.
    fn apply_retention(&mut self) -> io::Result<()> {
        while dir_total(&self.dir)? > self.opts.max_total_bytes {
            self.flush_critical();
            let mut segs = list_segments(&self.dir)?;
            segs.sort();
            let Some(oldest) = segs.into_iter().next() else {
                break;
            };
            let path = self.dir.join(&oldest);
            let (through_seq, last_hash) = last_of_file(&path)?
                .ok_or_else(|| invalid("rotated segment has no complete line"))?;
            if self
                .pending_critical
                .first()
                .is_some_and(|(s, _)| *s <= through_seq)
            {
                break; // a critical line of this segment is not in critical.jsonl yet
            }
            std::fs::remove_file(&path)?;
            let mut fields = Map::new();
            fields.insert("through_seq".into(), Value::from(through_seq));
            fields.insert("last_hash".into(), Value::from(last_hash));
            let ev = CleanEvent::new(
                Source::Host,
                kind::LOG_RETENTION,
                Origin::Host,
                None,
                fields,
            );
            self.write_event(&ev, false)?;
        }
        Ok(())
    }

    /// Writes `head.json` atomically (temp file + rename).
    fn write_head(&self) -> io::Result<()> {
        #[cfg(test)]
        if self.fail_head {
            return Err(io::Error::other("injected head failure"));
        }
        let Some((seq, hash)) = &self.last else {
            return Ok(());
        };
        let body = serde_json::json!({"ep": self.ep, "last_seq": seq, "last_hash": hash});
        let tmp = self.dir.join("head.json.tmp");
        let mut f = private_options()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp)?;
        f.write_all(body.to_string().as_bytes())?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, self.dir.join(HEAD_FILE))?;
        self.write_through()
    }

    /// Persists the highest seq whose critical status is handled: everything
    /// before the oldest pending critical line (or the last seq when none is
    /// pending). Kept apart from `head.json` so its contract stays exact.
    fn write_through(&self) -> io::Result<()> {
        let Some((last, _)) = &self.last else {
            return Ok(());
        };
        // The marker must never run ahead of durable critical lines: a power
        // loss would otherwise leave lines that reconcile never re-copies.
        #[cfg(test)]
        if self.fail_critical_sync {
            return Err(io::Error::other("injected critical sync failure"));
        }
        self.critical.sync_data()?;
        let through = self
            .pending_critical
            .first()
            .map_or(*last, |(s, _)| s.saturating_sub(1));
        let tmp = self.dir.join("critical.through.tmp");
        let mut f = private_options()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp)?;
        f.write_all(through.to_string().as_bytes())?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, self.dir.join(THROUGH_FILE))
    }
}

impl Drop for ActivityWriter {
    fn drop(&mut self) {
        // Best effort: Drop cannot report an error.
        self.flush_critical();
        let _ = self.write_head();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn observer_gets_every_stored_line_and_counts_overflow() {
        let d = tempfile::tempdir().unwrap();
        let r = crate::Redactor::with_random_key();
        let mut w = ActivityWriter::open(d.path(), WriterOptions::default()).unwrap();
        let (tx, rx) = std::sync::mpsc::sync_channel(2);
        let dropped = Arc::new(AtomicU64::new(0));
        w.set_observer(tx, dropped.clone());
        for i in 0..3 {
            w.append(r.apply(crate::RawEvent::new(Source::Exec, "exec.request").field("n", i)))
                .unwrap();
        }
        let got: Vec<crate::StoredEvent> = rx
            .try_iter()
            .map(|l| serde_json::from_str(&l).unwrap())
            .collect();
        let seqs: Vec<u64> = got.iter().map(|e| e.seq).collect();
        let first = w.next_seq() - 3;
        assert_eq!(seqs, vec![first, first + 1], "lines arrive whole, in order");
        assert_eq!(dropped.load(Ordering::Relaxed), 1, "the third did not fit");
    }
    use crate::{kind, RawEvent, Redactor, Source};

    pub(crate) fn ev(n: u64) -> Redacted<CleanEvent> {
        Redactor::new([7u8; 32]).apply(
            RawEvent::new(Source::Proc, kind::PROC_EXEC)
                .field("n", n)
                .field("pad", "x".repeat(100)),
        )
    }
    pub(crate) fn fixed_clock() -> WriterOptions {
        WriterOptions {
            clock: Box::new(|| "2026-12-13T10:22:31.482Z".parse().unwrap()),
            epoch: Some("testep01".into()),
            ..Default::default()
        }
    }
    pub(crate) fn lines(p: &std::path::Path) -> Vec<String> {
        std::fs::read_to_string(p)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }
    pub(crate) fn sha(s: &str) -> String {
        use sha2::Digest;
        hex::encode(sha2::Sha256::digest(s.as_bytes()))
    }

    #[test]
    fn first_line_layout_and_chain() {
        let d = tempfile::tempdir().unwrap();
        let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
        assert_eq!(w.append(ev(1)).unwrap(), 1);
        assert_eq!(w.append(ev(2)).unwrap(), 2);
        let l = lines(&d.path().join(ACTIVE_FILE));
        assert!(l[0].starts_with(r#"{"v":1,"seq":1,"ep":"testep01","ts":"2026-12-13T10:22:31.482Z","src":"proc","kind":"proc.exec","origin":"host","#));
        assert!(l[0].ends_with(&format!(r#""prev":"{GENESIS_PREV}"}}"#)));
        assert!(l[1].ends_with(&format!(r#""prev":"{}"}}"#, sha(&l[0]))));
    }

    #[test]
    fn gts_follows_origin_when_present() {
        let d = tempfile::tempdir().unwrap();
        let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
        let gts = "2026-12-13T10:22:30.001Z".parse().unwrap();
        let e = Redactor::new([7u8; 32]).apply(
            RawEvent::new(Source::Proc, kind::PROC_EXEC)
                .guest_origin()
                .guest_ts(gts)
                .field("n", 1),
        );
        w.append(e).unwrap();
        let l = lines(&d.path().join(ACTIVE_FILE));
        assert!(l[0].contains(r#""origin":"guest","gts":"2026-12-13T10:22:30.001Z","n":1,"prev""#));
        w.append(ev(2)).unwrap();
        assert!(!lines(&d.path().join(ACTIVE_FILE))[1].contains("gts"));
    }

    #[cfg(unix)]
    #[test]
    fn permissions_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("activity");
        let mut w = ActivityWriter::open(&dir, fixed_clock()).unwrap();
        w.append(ev(1)).unwrap();
        w.sync().unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        for f in [ACTIVE_FILE, CRITICAL_FILE, HEAD_FILE, ".lock"] {
            assert_eq!(
                std::fs::metadata(dir.join(f)).unwrap().permissions().mode() & 0o777,
                0o600,
                "{f}"
            );
        }
    }

    #[test]
    fn rotation_names_segments_and_keeps_chain() {
        let d = tempfile::tempdir().unwrap();
        let mut w = ActivityWriter::open(
            d.path(),
            WriterOptions {
                segment_bytes: 600,
                ..fixed_clock()
            },
        )
        .unwrap();
        for n in 1..=10 {
            w.append(ev(n)).unwrap();
        }
        let first = d.path().join(segment_file_name(1));
        assert!(first.exists());
        assert_eq!(segment_file_name(1), "activity.00000000000000000001.jsonl");
        let mut all = Vec::new();
        let mut names: Vec<_> = std::fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.starts_with("activity"))
            .collect();
        names.sort();
        for n in &names {
            all.extend(lines(&d.path().join(n)));
        }
        assert_eq!(all.len(), 10);
        for i in 1..all.len() {
            assert!(all[i].contains(&format!(r#""prev":"{}""#, sha(&all[i - 1]))));
        }
    }

    #[test]
    fn oversize_line_gets_its_own_segment() {
        let d = tempfile::tempdir().unwrap();
        let mut w = ActivityWriter::open(
            d.path(),
            WriterOptions {
                segment_bytes: 50,
                ..fixed_clock()
            },
        )
        .unwrap();
        for n in 1..=3 {
            w.append(ev(n)).unwrap();
        }
        assert_eq!(lines(&d.path().join(ACTIVE_FILE)).len(), 1);
        assert_eq!(lines(&d.path().join(segment_file_name(1))).len(), 1);
        assert_eq!(lines(&d.path().join(segment_file_name(2))).len(), 1);
    }

    #[test]
    fn retention_drops_oldest_rotated_segments_only() {
        let d = tempfile::tempdir().unwrap();
        let mut w = ActivityWriter::open(
            d.path(),
            WriterOptions {
                segment_bytes: 600,
                max_total_bytes: 2000,
                ..fixed_clock()
            },
        )
        .unwrap();
        for n in 1..=40 {
            w.append(ev(n)).unwrap();
        }
        let total: u64 = std::fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap())
            .filter(|e| e.file_name().to_string_lossy().starts_with("activity"))
            .map(|e| e.metadata().unwrap().len())
            .sum();
        assert!(total <= 2000 + 900);
        assert!(!d.path().join(segment_file_name(1)).exists());
        assert!(d.path().join(ACTIVE_FILE).exists());
    }

    #[test]
    fn retention_counts_every_file_but_deletes_only_segments() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("pty-s1.log"), vec![b'z'; 3000]).unwrap();
        let mut w = ActivityWriter::open(
            d.path(),
            WriterOptions {
                segment_bytes: 600,
                max_total_bytes: 2000,
                ..fixed_clock()
            },
        )
        .unwrap();
        for n in 1..=12 {
            w.append(ev(n)).unwrap();
        }
        assert!(d.path().join("pty-s1.log").exists());
        assert!(d.path().join(CRITICAL_FILE).exists());
        assert!(!d.path().join(segment_file_name(1)).exists());
    }

    #[test]
    fn reopen_continues_seq_and_chain() {
        let d = tempfile::tempdir().unwrap();
        {
            let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
            w.append(ev(1)).unwrap();
            w.append(ev(2)).unwrap();
        }
        let mut w = ActivityWriter::open(
            d.path(),
            WriterOptions {
                epoch: Some("testep02".into()),
                ..fixed_clock()
            },
        )
        .unwrap();
        assert_eq!(w.next_seq(), 3);
        w.append(ev(3)).unwrap();
        let l = lines(&d.path().join(ACTIVE_FILE));
        assert!(l[2].contains(&format!(r#""prev":"{}""#, sha(&l[1]))));
    }

    #[test]
    fn reopen_after_rotation_with_empty_active_uses_segment() {
        let d = tempfile::tempdir().unwrap();
        {
            let mut w = ActivityWriter::open(
                d.path(),
                WriterOptions {
                    segment_bytes: 600,
                    ..fixed_clock()
                },
            )
            .unwrap();
            for n in 1..=5 {
                w.append(ev(n)).unwrap();
            }
        }
        std::fs::write(d.path().join(ACTIVE_FILE), b"").unwrap();
        let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
        let next = w.next_seq();
        assert!(next > 1);
        assert_eq!(w.append(ev(9)).unwrap(), next);
        let l = lines(&d.path().join(ACTIVE_FILE));
        assert_eq!(l.len(), 1);
        assert!(l[0].contains(&format!(r#""seq":{next},"#)));
    }

    #[test]
    fn reopen_after_torn_last_line() {
        let d = tempfile::tempdir().unwrap();
        {
            let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
            w.append(ev(1)).unwrap();
        }
        use std::io::Write;
        std::fs::OpenOptions::new()
            .append(true)
            .open(d.path().join(ACTIVE_FILE))
            .unwrap()
            .write_all(br#"{"v":1,"seq":2,"ts":"20"#)
            .unwrap();
        let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
        assert_eq!(w.append(ev(2)).unwrap(), 2);
        let l = lines(&d.path().join(ACTIVE_FILE));
        assert_eq!(l.len(), 2);
        assert!(l[1].contains(&format!(r#""prev":"{}""#, sha(&l[0]))));
    }

    #[cfg(unix)]
    #[test]
    fn failed_append_does_not_advance_seq() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("a");
        let mut w = ActivityWriter::open(
            &dir,
            WriterOptions {
                segment_bytes: 300,
                ..fixed_clock()
            },
        )
        .unwrap();
        w.append(ev(1)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(w.append(ev(2)).is_err());
        assert_eq!(w.next_seq(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn second_writer_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let _w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
        assert_eq!(
            ActivityWriter::open(d.path(), fixed_clock())
                .err()
                .unwrap()
                .kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[cfg(unix)]
    #[test]
    fn lock_is_released_on_drop() {
        let d = tempfile::tempdir().unwrap();
        drop(ActivityWriter::open(d.path(), fixed_clock()).unwrap());
        assert!(ActivityWriter::open(d.path(), fixed_clock()).is_ok());
    }

    #[test]
    fn critical_events_survive_retention_and_retention_is_logged() {
        let d = tempfile::tempdir().unwrap();
        let red = Redactor::new([7u8; 32]);
        let mut w = ActivityWriter::open(
            d.path(),
            WriterOptions {
                segment_bytes: 600,
                max_total_bytes: 2000,
                ..fixed_clock()
            },
        )
        .unwrap();
        w.append(red.apply(RawEvent::new(Source::Proc, kind::PROC_TAMPER).field("what", "ptrace")))
            .unwrap();
        for n in 1..=60 {
            w.append(ev(n)).unwrap();
        }
        assert!(!d.path().join(segment_file_name(1)).exists());
        let crit = lines(&d.path().join("critical.jsonl"));
        assert!(crit[0].contains(r#""kind":"proc.tamper""#) && crit[0].contains(r#""seq":1,"#));
        assert!(crit
            .iter()
            .any(|l| l.contains(r#""kind":"log.retention""#) && l.contains(r#""through_seq":"#)));
        assert!(crit.iter().all(|l| !l.contains(r#""kind":"proc.exec""#)));
    }

    #[test]
    fn retention_event_names_last_line_of_deleted_segment() {
        let d = tempfile::tempdir().unwrap();
        let mut w = ActivityWriter::open(
            d.path(),
            WriterOptions {
                segment_bytes: 600,
                max_total_bytes: 2000,
                ..fixed_clock()
            },
        )
        .unwrap();
        let mut seg_lines = Vec::new();
        for n in 1..=40 {
            w.append(ev(n)).unwrap();
            if seg_lines.is_empty() {
                if let Ok(s) = std::fs::read_to_string(d.path().join(segment_file_name(1))) {
                    seg_lines = s.lines().map(str::to_owned).collect();
                }
            }
        }
        let crit = lines(&d.path().join(CRITICAL_FILE));
        let first = crit
            .iter()
            .find(|l| l.contains(r#""kind":"log.retention""#))
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(first).unwrap();
        let last = seg_lines.last().unwrap();
        let lv: serde_json::Value = serde_json::from_str(last).unwrap();
        assert_eq!(v["through_seq"], lv["seq"]);
        assert_eq!(v["last_hash"], sha(last));
        assert_eq!(v["src"], "host");
    }

    #[test]
    fn head_anchor_tracks_last_line() {
        let d = tempfile::tempdir().unwrap();
        let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
        w.append(ev(1)).unwrap();
        w.append(ev(2)).unwrap();
        w.sync().unwrap();
        let head: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(d.path().join("head.json")).unwrap())
                .unwrap();
        let l = lines(&d.path().join(ACTIVE_FILE));
        assert_eq!(
            head,
            serde_json::json!({"ep": "testep01", "last_seq": 2, "last_hash": sha(&l[1])})
        );
    }

    #[test]
    fn head_anchor_written_on_drop_and_rotation() {
        let d = tempfile::tempdir().unwrap();
        {
            let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
            w.append(ev(1)).unwrap();
        }
        let head: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(d.path().join("head.json")).unwrap())
                .unwrap();
        assert_eq!(head["last_seq"], 1);
        assert!(!d.path().join("head.json.tmp").exists());
    }

    #[test]
    fn critical_classification() {
        for k in [
            "sensor.gap",
            "coverage.missing",
            "detect.finding",
            "proc.tamper",
            "proc.priv",
            "monitor.config",
            "redaction.error",
            "log.retention",
            "export.dropped",
        ] {
            assert!(is_critical(k), "{k}");
        }
        for k in ["proc.exec", "net.dns", "pty.chunk", "exec.exit"] {
            assert!(!is_critical(k), "{k}");
        }
    }

    #[test]
    fn critical_copy_failure_is_not_an_append_error() {
        let d = tempfile::tempdir().unwrap();
        let red = Redactor::new([7u8; 32]);
        let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
        w.fail_critical = true;
        let crit = |what: &'static str| {
            red.apply(RawEvent::new(Source::Proc, kind::PROC_TAMPER).field("what", what))
        };
        assert_eq!(w.append(crit("a")).unwrap(), 1);
        assert_eq!(w.next_seq(), 2);
        assert!(w.critical_degraded());
        assert!(lines(&d.path().join(CRITICAL_FILE)).is_empty());
        w.fail_critical = false;
        assert_eq!(w.append(crit("b")).unwrap(), 2);
        assert!(w.critical_degraded(), "flag is sticky");
        let c = lines(&d.path().join(CRITICAL_FILE));
        assert_eq!(c.len(), 2);
        assert!(c[0].contains(r#""seq":1,"#) && c[1].contains(r#""seq":2,"#));
        let act = lines(&d.path().join(ACTIVE_FILE));
        assert_eq!(c, act);
    }

    #[test]
    fn critical_through_is_not_written_when_critical_sync_fails() {
        let d = tempfile::tempdir().unwrap();
        let red = Redactor::new([7u8; 32]);
        let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
        w.append(ev(1)).unwrap();
        w.sync().unwrap();
        let before = std::fs::read_to_string(d.path().join(THROUGH_FILE)).unwrap();
        w.append(red.apply(RawEvent::new(Source::Proc, kind::PROC_TAMPER).field("w", "1")))
            .unwrap();
        w.fail_critical_sync = true;
        assert!(
            w.sync().is_err(),
            "an unsynced critical file must not advance the marker"
        );
        let after = std::fs::read_to_string(d.path().join(THROUGH_FILE)).unwrap();
        assert_eq!(before, after);
        w.fail_critical_sync = false;
        w.sync().unwrap();
        let after = std::fs::read_to_string(d.path().join(THROUGH_FILE)).unwrap();
        assert_eq!(after, "2");
    }

    #[test]
    fn open_reconciles_critical_lines_missed_by_a_crash() {
        let d = tempfile::tempdir().unwrap();
        let red = Redactor::new([7u8; 32]);
        {
            let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
            w.append(red.apply(RawEvent::new(Source::Proc, kind::PROC_TAMPER).field("w", "1")))
                .unwrap();
            w.append(ev(2)).unwrap();
            w.fail_critical = true;
            w.append(red.apply(RawEvent::new(Source::Proc, kind::PROC_PRIV).field("w", "2")))
                .unwrap();
            w.append(ev(4)).unwrap();
            assert_eq!(lines(&d.path().join(CRITICAL_FILE)).len(), 1);
        }
        let _w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
        let c = lines(&d.path().join(CRITICAL_FILE));
        assert_eq!(c.len(), 2);
        assert!(c[1].contains(r#""kind":"proc.priv""#) && c[1].contains(r#""seq":3,"#));
        let act = lines(&d.path().join(ACTIVE_FILE));
        assert_eq!(c[1], act[2]);
        drop(_w);
        let _w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
        assert_eq!(
            lines(&d.path().join(CRITICAL_FILE)).len(),
            2,
            "exactly once"
        );
    }

    #[test]
    fn torn_critical_tail_is_truncated_on_open() {
        let d = tempfile::tempdir().unwrap();
        let red = Redactor::new([7u8; 32]);
        {
            let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
            w.append(red.apply(RawEvent::new(Source::Proc, kind::PROC_TAMPER).field("w", "1")))
                .unwrap();
        }
        use std::io::Write;
        std::fs::OpenOptions::new()
            .append(true)
            .open(d.path().join(CRITICAL_FILE))
            .unwrap()
            .write_all(br#"{"v":1,"seq":2,"ts":"20"#)
            .unwrap();
        let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
        w.append(red.apply(RawEvent::new(Source::Proc, kind::PROC_PRIV).field("w", "2")))
            .unwrap();
        let c = lines(&d.path().join(CRITICAL_FILE));
        assert_eq!(c.len(), 2);
        for l in &c {
            serde_json::from_str::<serde_json::Value>(l).unwrap();
        }
        assert!(c[1].contains(r#""seq":2,"#));
    }

    #[test]
    fn retention_keeps_segments_with_pending_critical_lines() {
        let d = tempfile::tempdir().unwrap();
        let red = Redactor::new([7u8; 32]);
        let mut w = ActivityWriter::open(
            d.path(),
            WriterOptions {
                segment_bytes: 600,
                max_total_bytes: 2000,
                ..fixed_clock()
            },
        )
        .unwrap();
        w.fail_critical = true;
        w.append(red.apply(RawEvent::new(Source::Proc, kind::PROC_TAMPER).field("w", "1")))
            .unwrap();
        for n in 1..=40 {
            w.append(ev(n)).unwrap();
        }
        assert!(d.path().join(segment_file_name(1)).exists());
        w.fail_critical = false;
        for n in 41..=80 {
            w.append(ev(n)).unwrap();
        }
        assert!(!d.path().join(segment_file_name(1)).exists());
        let c = lines(&d.path().join(CRITICAL_FILE));
        assert_eq!(c.iter().filter(|l| l.contains("proc.tamper")).count(), 1);
    }

    #[test]
    fn head_write_failure_during_rotation_does_not_fail_append() {
        let d = tempfile::tempdir().unwrap();
        let mut w = ActivityWriter::open(
            d.path(),
            WriterOptions {
                segment_bytes: 600,
                ..fixed_clock()
            },
        )
        .unwrap();
        w.fail_head = true;
        for n in 1..=10 {
            w.append(ev(n)).unwrap();
        }
        assert!(w.head_stale);
        assert_eq!(w.next_seq(), 11);
        assert!(w.sync().is_err());
        w.fail_head = false;
        w.sync().unwrap();
        assert!(!w.head_stale);
        let head: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(d.path().join(HEAD_FILE)).unwrap())
                .unwrap();
        assert_eq!(head["last_seq"], 10);
    }

    #[test]
    fn retention_event_never_triggers_a_second_rotation() {
        let d = tempfile::tempdir().unwrap();
        let mut w = ActivityWriter::open(
            d.path(),
            WriterOptions {
                segment_bytes: 300,
                max_total_bytes: 1000,
                ..fixed_clock()
            },
        )
        .unwrap();
        let mut retained = false;
        for n in 1..=60 {
            let before = w.rotations;
            w.append(ev(n)).unwrap();
            assert!(w.rotations - before <= 1, "append {n}");
        }
        for l in lines(&d.path().join(CRITICAL_FILE)) {
            retained |= l.contains("log.retention");
        }
        assert!(retained);
    }

    fn crit_ev(red: &Redactor, w: &'static str) -> Redacted<CleanEvent> {
        red.apply(RawEvent::new(Source::Proc, kind::PROC_TAMPER).field("w", w))
    }

    #[test]
    fn reopen_scans_only_the_tail_after_a_clean_close() {
        let d = tempfile::tempdir().unwrap();
        {
            let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
            for n in 1..=200 {
                w.append(ev(n)).unwrap();
            }
        }
        let w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
        assert!(w.reconcile_parsed <= 2, "parsed {}", w.reconcile_parsed);
        drop(w);
        // Missing marker: one full scan, then the marker is recorded again.
        std::fs::remove_file(d.path().join(THROUGH_FILE)).unwrap();
        let w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
        assert_eq!(w.reconcile_parsed, 200);
        drop(w);
        let w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
        assert!(w.reconcile_parsed <= 2);
    }

    #[test]
    fn reconcile_skips_unparseable_lines() {
        let d = tempfile::tempdir().unwrap();
        {
            let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
            for n in 1..=3 {
                w.append(ev(n)).unwrap();
            }
        }
        std::fs::remove_file(d.path().join(THROUGH_FILE)).unwrap();
        let l = lines(&d.path().join(ACTIVE_FILE));
        let body = format!("{}\nnot json\n{}\n{{\"x\":1}}\n{}\n", l[0], l[1], l[2]);
        std::fs::write(d.path().join(ACTIVE_FILE), body).unwrap();
        let w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
        assert_eq!(w.reconcile_skipped(), 2);
    }

    #[test]
    fn pending_critical_is_bounded_and_sync_flushes_it() {
        let d = tempfile::tempdir().unwrap();
        let red = Redactor::new([7u8; 32]);
        let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
        w.fail_critical = true;
        for _ in 0..(MAX_PENDING_CRITICAL + 10) {
            w.append(crit_ev(&red, "x")).unwrap();
        }
        assert_eq!(w.pending_critical.len(), MAX_PENDING_CRITICAL);
        assert!(w.critical_degraded());
        w.fail_critical = false;
        w.sync().unwrap();
        assert!(w.pending_critical.is_empty());
        assert_eq!(
            lines(&d.path().join(CRITICAL_FILE)).len(),
            MAX_PENDING_CRITICAL
        );
    }
}
