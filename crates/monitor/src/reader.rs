//! Reads the activity log back and checks its hash chain.
//!
//! Only `activity.jsonl` and rotated `activity.<n>.jsonl` segments are read;
//! `critical.jsonl`, `head.json`, PTY logs and the lock file are ignored. Files
//! are read line by line; a segment is never loaded whole.
//!
//! The anchor (`head.json`) is refreshed on rotation, sync and drop only, so
//! lines written after the last head write are not covered by it.

use crate::event::StoredEvent;
use crate::writer::{is_segment_name, ACTIVE_FILE, GENESIS_PREV, HEAD_FILE};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};

fn sha_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Line-by-line reader over one log file.
struct LineReader {
    inner: BufReader<File>,
    buf: Vec<u8>,
}

impl LineReader {
    fn open(path: &Path) -> io::Result<Self> {
        Ok(Self {
            inner: BufReader::new(File::open(path)?),
            buf: Vec::new(),
        })
    }

    /// Next line without its `\n`, and whether the `\n` was present (a line
    /// without it is a torn tail). `None` at end of file.
    fn next_line(&mut self) -> io::Result<Option<(&[u8], bool)>> {
        self.buf.clear();
        if self.inner.read_until(b'\n', &mut self.buf)? == 0 {
            return Ok(None);
        }
        let complete = self.buf.last() == Some(&b'\n');
        if complete {
            self.buf.pop();
        }
        Ok(Some((&self.buf, complete)))
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

/// Segment files oldest first, then the active file when it exists.
fn list_log_files(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut segs: Vec<String> = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        if let Ok(name) = e.file_name().into_string() {
            if is_segment_name(&name) && e.file_type()?.is_file() {
                segs.push(name);
            }
        }
    }
    segs.sort();
    let mut out: Vec<PathBuf> = segs.into_iter().map(|n| dir.join(n)).collect();
    let active = dir.join(ACTIVE_FILE);
    if active.is_file() {
        out.push(active);
    }
    Ok(out)
}

/// Reads events across rotated segments and the active file.
pub struct ActivityReader {
    files: Vec<PathBuf>,
}

impl ActivityReader {
    pub fn open(dir: &Path) -> io::Result<Self> {
        Ok(Self {
            files: list_log_files(dir)?,
        })
    }

    /// All events with seq >= from_seq, oldest first, across segments. A torn
    /// final line of the active file is skipped; a torn or unparseable line
    /// anywhere else yields an `InvalidData` error and iteration continues.
    pub fn iter_from(&self, from_seq: u64) -> impl Iterator<Item = io::Result<StoredEvent>> + '_ {
        EventIter {
            files: &self.files,
            next_file: 0,
            current: None,
            from_seq,
        }
    }

    /// Segment files oldest first, active file last.
    pub fn segments(&self) -> &[PathBuf] {
        &self.files
    }
}

struct EventIter<'a> {
    files: &'a [PathBuf],
    next_file: usize,
    current: Option<(LineReader, bool, u64, String)>, // reader, is_active, line no, name
    from_seq: u64,
}

impl Iterator for EventIter<'_> {
    type Item = io::Result<StoredEvent>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let Some((reader, is_active, line_no, name)) = self.current.as_mut() else {
                let path = self.files.get(self.next_file)?;
                self.next_file += 1;
                match LineReader::open(path) {
                    Ok(r) => {
                        let is_active = path.file_name().is_some_and(|n| n == ACTIVE_FILE);
                        self.current = Some((r, is_active, 0, file_name(path)));
                    }
                    Err(e) => return Some(Err(e)),
                }
                continue;
            };
            let is_active = *is_active;
            match reader.next_line() {
                Err(e) => {
                    self.current = None;
                    return Some(Err(e));
                }
                Ok(None) => self.current = None,
                Ok(Some((line, complete))) => {
                    *line_no += 1;
                    if !complete && is_active {
                        continue; // torn tail: the writer truncates it on reopen
                    }
                    let parsed = if complete {
                        serde_json::from_slice::<StoredEvent>(line).ok()
                    } else {
                        None
                    };
                    match parsed {
                        Some(ev) if ev.seq >= self.from_seq => return Some(Ok(ev)),
                        Some(_) => {}
                        None => {
                            return Some(Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                format!("unparseable log line {line_no} in {name}"),
                            )))
                        }
                    }
                }
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ChainBreak {
    /// `prev` does not match the hash of the previous line.
    BadPrev {
        seq: u64,
    },
    SeqGap {
        after: u64,
        found: u64,
    },
    Unparseable {
        file: String,
        line: u64,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum AnchorCheck {
    Missing,
    Matches,
    Mismatch,
}

#[derive(Debug, PartialEq, Eq)]
pub struct VerifyReport {
    pub first_seq: Option<u64>,
    pub last_seq: Option<u64>,
    pub events: u64,
    /// True when the oldest line's prev is `GENESIS_PREV` (nothing was rotated away).
    pub complete_from_genesis: bool,
    /// Is the line at `head.json`'s `last_seq` present with the recorded hash?
    /// Catches tail truncation below the head, which the chain alone cannot. The
    /// log may extend past the head (a live writer), but lines written after the
    /// last head write cannot be protected by the anchor.
    pub anchor: AnchorCheck,
    pub breaks: Vec<ChainBreak>,
}

/// Checks the hash chain of `activity*.jsonl` in `dir`. The oldest surviving
/// line is the starting point (retention may have removed its predecessor).
/// Every break is reported; verification does not stop at the first.
pub fn verify(dir: &Path) -> io::Result<VerifyReport> {
    let mut report = VerifyReport {
        first_seq: None,
        last_seq: None,
        events: 0,
        complete_from_genesis: false,
        anchor: AnchorCheck::Missing,
        breaks: Vec::new(),
    };
    let mut started = false;
    // Hash of the last complete line seen, and the seq of the last parsed event.
    let mut last_hash: Option<String> = None;
    let mut last_seq: Option<u64> = None;
    let head = read_head(dir)?;
    // Hash of the line whose seq equals the head's `last_seq`, if present.
    let mut head_line_hash: Option<String> = None;

    for path in list_log_files(dir)? {
        let is_active = path.file_name().is_some_and(|n| n == ACTIVE_FILE);
        let name = file_name(&path);
        let mut reader = LineReader::open(&path)?;
        let mut line_no = 0u64;
        while let Some((line, complete)) = reader.next_line()? {
            line_no += 1;
            if !complete && is_active {
                continue; // torn tail of the active file
            }
            let hash = sha_hex(line);
            let parsed = if complete {
                serde_json::from_slice::<StoredEvent>(line).ok()
            } else {
                None
            };
            let Some(ev) = parsed else {
                report.breaks.push(ChainBreak::Unparseable {
                    file: name.clone(),
                    line: line_no,
                });
                // Resynchronise on this line's hash; its seq is unknown.
                started = true;
                last_hash = Some(hash);
                last_seq = None;
                continue;
            };
            if started {
                if last_hash.as_deref() != Some(ev.prev.as_str()) {
                    report.breaks.push(ChainBreak::BadPrev { seq: ev.seq });
                }
                if let Some(ls) = last_seq {
                    if ev.seq != ls.wrapping_add(1) {
                        report.breaks.push(ChainBreak::SeqGap {
                            after: ls,
                            found: ev.seq,
                        });
                    }
                }
            } else {
                started = true;
                report.complete_from_genesis = ev.prev == GENESIS_PREV;
            }
            if report.first_seq.is_none() {
                report.first_seq = Some(ev.seq);
            }
            report.events += 1;
            last_hash = Some(hash);
            last_seq = Some(ev.seq);
            if head.as_ref().is_some_and(|(hs, _)| *hs == ev.seq) {
                head_line_hash = last_hash.clone();
            }
            report.last_seq = Some(ev.seq);
        }
    }

    report.anchor = match head {
        None => AnchorCheck::Missing,
        Some((_, hh)) if head_line_hash.as_deref() == Some(hh.as_str()) => AnchorCheck::Matches,
        Some(_) => AnchorCheck::Mismatch,
    };
    Ok(report)
}

/// `(last_seq, last_hash)` from `head.json`; `None` when absent or unusable.
fn read_head(dir: &Path) -> io::Result<Option<(u64, String)>> {
    let bytes = match std::fs::read(dir.join(HEAD_FILE)) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let head: Option<serde_json::Value> = serde_json::from_slice(&bytes).ok();
    Ok(head.and_then(|h| {
        Some((
            h.get("last_seq")?.as_u64()?,
            h.get("last_hash")?.as_str()?.to_owned(),
        ))
    }))
}

/// For anything that prints event fields to a terminal: C0 (except `\t`), DEL and
/// C1 control characters become `\u{..}` escapes; everything else is unchanged.
pub fn sanitize_for_display(s: &str) -> Cow<'_, str> {
    fn needs_escape(c: char) -> bool {
        c.is_control() && c != '\t'
    }
    if !s.chars().any(needs_escape) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        if needs_escape(c) {
            out.push_str(&format!("\\u{{{:x}}}", c as u32));
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::writer::tests::{ev, fixed_clock, lines};
    use crate::writer::{segment_file_name, ActivityWriter, WriterOptions};

    fn filled(n: u64, seg: u64, max: u64) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let mut w = ActivityWriter::open(
            d.path(),
            WriterOptions {
                segment_bytes: seg,
                max_total_bytes: max,
                ..fixed_clock()
            },
        )
        .unwrap();
        for i in 1..=n {
            w.append(ev(i)).unwrap();
        }
        d
    }

    #[test]
    fn iterates_across_segments_in_order() {
        let d = filled(10, 600, u64::MAX);
        let r = ActivityReader::open(d.path()).unwrap();
        let seqs: Vec<u64> = r.iter_from(4).map(|e| e.unwrap().seq).collect();
        assert_eq!(seqs, (4..=10).collect::<Vec<_>>());
        assert!(r.segments().len() > 1);
        assert!(r.segments().last().unwrap().ends_with(ACTIVE_FILE));
    }

    #[test]
    fn clean_log_verifies() {
        let d = filled(10, 600, u64::MAX);
        assert_eq!(
            verify(d.path()).unwrap(),
            VerifyReport {
                first_seq: Some(1),
                last_seq: Some(10),
                events: 10,
                complete_from_genesis: true,
                anchor: AnchorCheck::Matches,
                breaks: vec![]
            }
        );
    }

    #[test]
    fn retention_is_not_a_break() {
        let d = filled(40, 600, 2000);
        let rep = verify(d.path()).unwrap();
        assert!(rep.breaks.is_empty());
        assert!(!rep.complete_from_genesis);
        // log.retention events take seqs too, so the last seq is past 40.
        assert!(rep.last_seq.unwrap() >= 40);
        assert_eq!(rep.anchor, AnchorCheck::Matches);
    }

    #[test]
    fn edited_line_is_detected() {
        let d = filled(5, u64::MAX, u64::MAX);
        let p = d.path().join(ACTIVE_FILE);
        let s = std::fs::read_to_string(&p)
            .unwrap()
            .replacen(r#""n":3"#, r#""n":99"#, 1);
        std::fs::write(&p, s).unwrap();
        assert_eq!(
            verify(d.path()).unwrap().breaks,
            vec![ChainBreak::BadPrev { seq: 4 }]
        );
    }

    #[test]
    fn deleted_line_is_detected() {
        let d = filled(5, u64::MAX, u64::MAX);
        let p = d.path().join(ACTIVE_FILE);
        let kept: Vec<_> = std::fs::read_to_string(&p)
            .unwrap()
            .lines()
            .enumerate()
            .filter(|(i, _)| *i != 2)
            .map(|(_, l)| l.to_owned())
            .collect();
        std::fs::write(&p, kept.join("\n") + "\n").unwrap();
        let b = verify(d.path()).unwrap().breaks;
        assert!(b.contains(&ChainBreak::SeqGap { after: 2, found: 4 }));
    }

    #[test]
    fn tail_truncation_is_caught_by_the_anchor() {
        let d = filled(5, u64::MAX, u64::MAX);
        let p = d.path().join(ACTIVE_FILE);
        let kept: Vec<_> = std::fs::read_to_string(&p)
            .unwrap()
            .lines()
            .take(3)
            .map(str::to_owned)
            .collect();
        std::fs::write(&p, kept.join("\n") + "\n").unwrap();
        let rep = verify(d.path()).unwrap();
        assert!(rep.breaks.is_empty());
        assert_eq!(rep.anchor, AnchorCheck::Mismatch);
    }

    #[test]
    fn display_sanitising() {
        assert_eq!(sanitize_for_display("a\tb"), "a\tb");
        assert_eq!(
            sanitize_for_display("x\u{1b}]52;c;AAAA\u{7}y\u{9b}z"),
            "x\\u{1b}]52;c;AAAA\\u{7}y\\u{9b}z"
        );
        assert!(matches!(sanitize_for_display("plain é"), Cow::Borrowed(_)));
        assert_eq!(sanitize_for_display("a\nb\u{7f}"), "a\\u{a}b\\u{7f}");
    }

    #[test]
    fn empty_dir_verifies_as_empty() {
        let d = tempfile::tempdir().unwrap();
        let rep = verify(d.path()).unwrap();
        assert_eq!((rep.events, rep.first_seq, rep.breaks.len()), (0, None, 0));
        assert_eq!(rep.anchor, AnchorCheck::Missing);
    }

    #[test]
    fn swapped_lines_are_detected() {
        let d = filled(5, u64::MAX, u64::MAX);
        let p = d.path().join(ACTIVE_FILE);
        let mut l = lines(&p);
        l.swap(1, 2);
        std::fs::write(&p, l.join("\n") + "\n").unwrap();
        let b = verify(d.path()).unwrap().breaks;
        assert!(b.contains(&ChainBreak::BadPrev { seq: 3 }));
        assert!(b.contains(&ChainBreak::SeqGap { after: 3, found: 2 }));
    }

    #[test]
    fn missing_middle_segment_is_a_gap() {
        let d = filled(10, 600, u64::MAX);
        let r = ActivityReader::open(d.path()).unwrap();
        assert!(r.segments().len() >= 3);
        std::fs::remove_file(&r.segments()[1]).unwrap();
        let rep = verify(d.path()).unwrap();
        assert!(rep.complete_from_genesis);
        assert!(rep
            .breaks
            .iter()
            .any(|b| matches!(b, ChainBreak::SeqGap { .. })));
        assert!(rep
            .breaks
            .iter()
            .any(|b| matches!(b, ChainBreak::BadPrev { .. })));
    }

    #[test]
    fn empty_active_file_with_only_segments() {
        let d = filled(3, 50, u64::MAX);
        let active = d.path().join(ACTIVE_FILE);
        std::fs::rename(&active, d.path().join(segment_file_name(3))).unwrap();
        std::fs::write(&active, b"").unwrap();
        let rep = verify(d.path()).unwrap();
        assert_eq!((rep.events, rep.last_seq), (3, Some(3)));
        assert!(rep.breaks.is_empty());
        assert_eq!(rep.anchor, AnchorCheck::Matches);
        let r = ActivityReader::open(d.path()).unwrap();
        assert_eq!(r.iter_from(1).count(), 3);
    }

    #[test]
    fn head_pointing_past_the_end_mismatches() {
        let d = filled(3, u64::MAX, u64::MAX);
        let head = std::fs::read_to_string(d.path().join(HEAD_FILE)).unwrap();
        let edited = head.replace(r#""last_seq":3"#, r#""last_seq":9"#);
        assert_ne!(head, edited);
        std::fs::write(d.path().join(HEAD_FILE), edited).unwrap();
        assert_eq!(verify(d.path()).unwrap().anchor, AnchorCheck::Mismatch);
    }

    #[test]
    fn live_log_past_the_head_still_matches() {
        let d = tempfile::tempdir().unwrap();
        let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
        for i in 1..=3 {
            w.append(ev(i)).unwrap();
        }
        w.sync().unwrap();
        w.append(ev(4)).unwrap();
        w.append(ev(5)).unwrap();
        let rep = verify(d.path()).unwrap();
        assert_eq!((rep.last_seq, rep.anchor), (Some(5), AnchorCheck::Matches));
        assert!(rep.breaks.is_empty());
    }

    #[test]
    fn editing_the_line_at_the_head_mismatches() {
        let d = filled(5, u64::MAX, u64::MAX);
        let p = d.path().join(ACTIVE_FILE);
        let s = std::fs::read_to_string(&p)
            .unwrap()
            .replacen(r#""n":5"#, r#""n":99"#, 1);
        std::fs::write(&p, s).unwrap();
        let rep = verify(d.path()).unwrap();
        assert!(rep.breaks.is_empty(), "nothing follows the edited line");
        assert_eq!(rep.anchor, AnchorCheck::Mismatch);
    }

    #[test]
    fn missing_or_garbled_head() {
        let d = filled(3, u64::MAX, u64::MAX);
        std::fs::write(d.path().join(HEAD_FILE), b"nope").unwrap();
        assert_eq!(verify(d.path()).unwrap().anchor, AnchorCheck::Missing);
        std::fs::remove_file(d.path().join(HEAD_FILE)).unwrap();
        assert_eq!(verify(d.path()).unwrap().anchor, AnchorCheck::Missing);
    }

    #[test]
    fn torn_tail_of_active_is_ignored_but_torn_elsewhere_is_unparseable() {
        use std::io::Write;
        let d = filled(3, u64::MAX, u64::MAX);
        let active = d.path().join(ACTIVE_FILE);
        std::fs::OpenOptions::new()
            .append(true)
            .open(&active)
            .unwrap()
            .write_all(br#"{"v":1,"seq":4,"ts":"20"#)
            .unwrap();
        let rep = verify(d.path()).unwrap();
        assert!(rep.breaks.is_empty());
        assert_eq!(rep.anchor, AnchorCheck::Matches);
        let r = ActivityReader::open(d.path()).unwrap();
        assert_eq!(r.iter_from(1).filter(Result::is_ok).count(), 3);
        assert!(r.iter_from(1).all(|e| e.is_ok()));

        // Same torn line in the middle of the file.
        let l = lines(&active);
        std::fs::write(
            &active,
            format!("{}\n{{\"v\":1,\"seq\n{}\n{}\n", l[0], l[1], l[2]),
        )
        .unwrap();
        let b = verify(d.path()).unwrap().breaks;
        assert!(b.contains(&ChainBreak::Unparseable {
            file: ACTIVE_FILE.into(),
            line: 2
        }));
        let r = ActivityReader::open(d.path()).unwrap();
        assert_eq!(r.iter_from(1).filter(Result::is_err).count(), 1);
    }

    #[test]
    fn only_activity_files_are_read() {
        let d = filled(2, u64::MAX, u64::MAX);
        std::fs::write(d.path().join("pty-s1.log"), b"garbage\n").unwrap();
        let r = ActivityReader::open(d.path()).unwrap();
        assert_eq!(r.segments().len(), 1);
        assert!(verify(d.path()).unwrap().breaks.is_empty());
    }
}
