//! Control-socket transport hardening (epic #288: TTY-9 #297).
//!
//! The OS-specific parts live in `nanosb-platform`: the peer identity check
//! (`LocalStream::peer_is_same_user`: `SO_PEERCRED`/`getpeereid` on Unix,
//! the pipe client's token user on Windows) and the blocking accept that
//! wakes on connect (`LocalListener::accept`, see
//! `supervisor::serve_control_endpoint`).

use std::io::{self, BufRead};
use std::time::{Duration, Instant};

/// Longest control-protocol line accepted (a request or attach input). A
/// client that sends more without a newline is disconnected instead of
/// growing the supervisor's memory without bound.
pub const MAX_CONTROL_LINE: usize = 1024 * 1024;

/// Longest request of the versioned protocol: a whole file of 12 MB in an
/// `fs_write` (base64), or as much input for an `exec`.
pub const MAX_REQUEST_LINE: usize = 16 * 1024 * 1024;

/// How much of either end of a line that can't be taken is kept.
pub const KEPT: usize = 64;

/// How long a line that has begun is waited for when the stream's read
/// timeout fires before its newline; past it the timeout is returned (and
/// the part read is lost).
pub const MID_LINE_WAIT: Duration = Duration::from_secs(30);

/// `BufRead::read_line`, but fails with `InvalidData` once a line exceeds
/// `max` bytes, without buffering more than that. A read timeout
/// (`WouldBlock` / `TimedOut`) before any byte of the line is returned, so
/// a caller can poll; once the line has begun it waits for the rest (up to
/// [`MID_LINE_WAIT`]) instead of dropping the part read.
pub fn read_line_bounded<R: BufRead>(r: &mut R, buf: &mut String, max: usize) -> io::Result<usize> {
    read_line_waiting(r, buf, max, MID_LINE_WAIT, false)
}

/// [`read_line_bounded`] for a client that is told what is wrong: a line longer
/// than `max` is read to its end, and not kept, before the `InvalidData`, so the
/// next one can be read. (Hung up on while it still writes, the client would only
/// see a broken connection.) `buf` then has its first and its last [`KEPT`] bytes,
/// which tell what it was.
pub fn read_request_line<R: BufRead>(r: &mut R, buf: &mut String, max: usize) -> io::Result<usize> {
    read_line_waiting(r, buf, max, MID_LINE_WAIT, true)
}

fn read_line_waiting<R: BufRead>(
    r: &mut R,
    buf: &mut String,
    max: usize,
    mid_line: Duration,
    to_its_end: bool,
) -> io::Result<usize> {
    let mut bytes = Vec::new();
    // The first bytes of one that is too long; `bytes` then has its last ones.
    let mut head: Option<Vec<u8>> = None;
    let mut begun: Option<Instant> = None;
    loop {
        let (done, used) = {
            let avail = match r.fill_buf() {
                Ok(a) => a,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) && begun.is_some_and(|t| t.elapsed() < mid_line) =>
                {
                    continue
                }
                Err(e) => return Err(e),
            };
            if avail.is_empty() {
                (true, 0)
            } else {
                let end = avail.iter().position(|&b| b == b'\n');
                let used = end.map_or(avail.len(), |i| i + 1);
                bytes.extend_from_slice(&avail[..used]);
                (end.is_some(), used)
            }
        };
        r.consume(used);
        if used > 0 && begun.is_none() {
            begun = Some(Instant::now());
        }
        if head.is_none() && bytes.len() > max {
            head = Some(bytes[..bytes.len().min(KEPT)].to_vec());
        }
        if let Some(head) = head.as_ref() {
            // (A new one: the memory of the line goes.)
            bytes = bytes[bytes.len().saturating_sub(KEPT)..].to_vec();
            if !done && to_its_end {
                continue;
            }
            if to_its_end {
                keep(buf, head, &bytes);
            }
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("control line longer than {max} bytes"),
            ));
        }
        if done {
            break;
        }
    }
    let n = bytes.len();
    match String::from_utf8(bytes) {
        Ok(text) => buf.push_str(&text),
        Err(e) => {
            if to_its_end {
                let line = e.as_bytes();
                keep(buf, line, &line[n.saturating_sub(KEPT)..]);
            }
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "control line is not UTF-8",
            ));
        }
    }
    Ok(n)
}

fn keep(buf: &mut String, head: &[u8], tail: &[u8]) {
    buf.push_str(&String::from_utf8_lossy(&head[..head.len().min(KEPT)]));
    buf.push_str(&String::from_utf8_lossy(tail));
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanosb_platform::local::{LocalListener, LocalStream};
    use std::collections::VecDeque;
    use std::io::{BufReader, Read};

    #[test]
    fn read_line_bounded_reads_normal_line() {
        let mut r = BufReader::new(&b"{\"type\":\"ping\"}\nrest"[..]);
        let mut line = String::new();
        assert_eq!(read_line_bounded(&mut r, &mut line, 64).unwrap(), 16);
        assert_eq!(line, "{\"type\":\"ping\"}\n");
        line.clear();
        assert_eq!(read_line_bounded(&mut r, &mut line, 64).unwrap(), 4);
        assert_eq!(line, "rest");
        line.clear();
        assert_eq!(read_line_bounded(&mut r, &mut line, 64).unwrap(), 0);
    }

    #[test]
    fn read_line_bounded_rejects_overlong_line() {
        let big = vec![b'a'; 2 * 1024 * 1024];
        let mut r = BufReader::new(&big[..]);
        let mut line = String::new();
        let err = read_line_bounded(&mut r, &mut line, MAX_CONTROL_LINE).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(line.is_empty());
    }

    /// A request that is too long is read over, and the one behind it is read.
    #[test]
    fn a_request_behind_one_that_is_too_long_is_read() {
        for long in [65, 8 * 1024 * 1024] {
            let mut lines = vec![b'a'; long];
            lines.extend_from_slice(b"\nnext\n");
            let mut r = BufReader::new(&lines[..]);
            let mut line = String::new();
            let err = read_request_line(&mut r, &mut line, 64).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            assert_eq!(line, "a".repeat(2 * KEPT - 1) + "\n");
            line.clear();
            assert_eq!(read_request_line(&mut r, &mut line, 64).unwrap(), 5);
            assert_eq!(line, "next\n");
        }
    }

    /// Reads `steps` in turn: bytes, or a read timeout.
    struct Steps(VecDeque<Option<&'static [u8]>>);

    impl Read for Steps {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            match self.0.pop_front() {
                None => Ok(0),
                Some(None) => Err(io::Error::new(io::ErrorKind::WouldBlock, "timed out")),
                Some(Some(b)) => {
                    out[..b.len()].copy_from_slice(b);
                    Ok(b.len())
                }
            }
        }
    }

    #[test]
    fn a_timeout_inside_a_line_keeps_what_was_read() {
        let steps = [
            None,
            Some(&b"{\"data\":\"ab"[..]),
            None,
            None,
            Some(&b"cd\"}\nnext"[..]),
        ];
        let mut r = BufReader::new(Steps(steps.into_iter().collect()));
        let mut line = String::new();
        // Before the line begins, the timeout is the caller's (it polls).
        let err = read_line_bounded(&mut r, &mut line, 64).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
        assert!(line.is_empty());
        // Once it has begun, the rest is waited for: nothing is lost.
        assert_eq!(read_line_bounded(&mut r, &mut line, 64).unwrap(), 16);
        assert_eq!(line, "{\"data\":\"abcd\"}\n");
        line.clear();
        assert_eq!(read_line_bounded(&mut r, &mut line, 64).unwrap(), 4);
        assert_eq!(line, "next");
    }

    #[test]
    fn a_line_that_stalls_past_the_wait_gives_the_timeout() {
        let steps = [Some(&b"half"[..]), None];
        let mut r = BufReader::new(Steps(steps.into_iter().collect()));
        let mut line = String::new();
        let err = read_line_waiting(&mut r, &mut line, 64, Duration::ZERO, false).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
    }

    /// A connect is accepted at once (blocking accept, no polling
    /// interval): p95 under 5 ms, as with the old poll(2) wait (TTY-4 #292).
    #[test]
    fn connect_wakes_accept_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.sock");
        let listener = LocalListener::bind(&path).unwrap();
        let mut samples = Vec::new();
        for _ in 0..50 {
            let t0 = Instant::now();
            let _c = LocalStream::connect(&path).unwrap();
            let _s = listener.accept().unwrap();
            samples.push(t0.elapsed());
        }
        samples.sort();
        // Was 0-50 ms with the old non-blocking accept + sleep loop.
        assert!(
            samples[47] < Duration::from_millis(5),
            "p95 {:?}",
            samples[47]
        );
    }
}
