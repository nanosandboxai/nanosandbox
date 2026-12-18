//! Control-socket transport hardening (epic #288: TTY-9 #297).
//!
//! The OS-specific parts live in `nanosb-platform`: the peer identity check
//! (`LocalStream::peer_is_same_user`: `SO_PEERCRED`/`getpeereid` on Unix,
//! the pipe client's token user on Windows) and the blocking accept that
//! wakes on connect (`LocalListener::accept`, see
//! `supervisor::serve_control_endpoint`).

use std::io::{self, BufRead};

/// Longest control-protocol line accepted (a request or attach input). A
/// client that sends more without a newline is disconnected instead of
/// growing the supervisor's memory without bound.
pub const MAX_CONTROL_LINE: usize = 1024 * 1024;

/// `BufRead::read_line`, but fails with `InvalidData` once a line exceeds
/// `max` bytes, without buffering more than that.
pub fn read_line_bounded<R: BufRead>(r: &mut R, buf: &mut String, max: usize) -> io::Result<usize> {
    let mut bytes = Vec::new();
    loop {
        let (done, used) = {
            let avail = match r.fill_buf() {
                Ok(a) => a,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if avail.is_empty() {
                (true, 0)
            } else {
                match avail.iter().position(|&b| b == b'\n') {
                    Some(i) => {
                        bytes.extend_from_slice(&avail[..=i]);
                        (true, i + 1)
                    }
                    None => {
                        bytes.extend_from_slice(avail);
                        (false, avail.len())
                    }
                }
            }
        };
        r.consume(used);
        if bytes.len() > max {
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
    let text = String::from_utf8(bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "control line is not UTF-8"))?;
    buf.push_str(&text);
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanosb_platform::local::{LocalListener, LocalStream};
    use std::io::BufReader;
    use std::time::{Duration, Instant};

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
