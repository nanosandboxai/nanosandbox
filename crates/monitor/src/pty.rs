//! Capped terminal log: redacted PTY bytes, one file per session.

use crate::redact::Redacted;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

/// Default cap for one terminal session log (32 MiB).
pub const DEFAULT_PTY_SESSION_BYTES: u64 = 33_554_432;

const TRUNCATED_MARKER: &[u8] = b"\n[pty.truncated]\n";

/// Appends redacted terminal bytes to `<dir>/pty-<session>.log` up to a cap.
pub struct PtyLogWriter {
    file: File,
    len: u64,
    max_bytes: u64,
    truncated: bool,
}

fn valid_session(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

impl PtyLogWriter {
    /// Opens `<dir>/pty-<session>.log` (0600, append). `session` must match
    /// `[A-Za-z0-9_-]{1,64}`, else `InvalidInput`. `dir` must exist.
    pub fn open(dir: &Path, session: &str, max_bytes: u64) -> io::Result<Self> {
        if !valid_session(session) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid terminal session id",
            ));
        }
        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.open(dir.join(format!("pty-{session}.log")))?;
        let len = file.metadata()?.len();
        Ok(Self {
            file,
            len,
            max_bytes,
            truncated: false,
        })
    }

    /// Appends redacted bytes. Returns `Ok(false)` once the cap is reached: the
    /// first refused append writes `\n[pty.truncated]\n` and nothing follows it.
    /// A chunk that does not fit whole is refused whole.
    pub fn append(&mut self, bytes: Redacted<Vec<u8>>) -> io::Result<bool> {
        if self.truncated {
            return Ok(false);
        }
        let data = bytes.inner();
        if self.len.saturating_add(data.len() as u64) > self.max_bytes {
            self.write_exact(TRUNCATED_MARKER)?;
            self.truncated = true;
            return Ok(false);
        }
        self.write_exact(data)?;
        Ok(true)
    }

    /// One `write_all`; a failed write is rolled back so the length stays true.
    fn write_exact(&mut self, data: &[u8]) -> io::Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        if let Err(e) = self.file.write_all(data) {
            let _ = self.file.set_len(self.len);
            return Err(e);
        }
        self.len += data.len() as u64;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Redactor;

    #[test]
    fn pty_log_is_capped_and_name_checked() {
        let d = tempfile::tempdir().unwrap();
        let r = std::sync::Arc::new(Redactor::new([7u8; 32]));
        assert!(PtyLogWriter::open(d.path(), "../x", 100).is_err());
        let mut w = PtyLogWriter::open(d.path(), "s1", 100).unwrap();
        let chunk = |r: &std::sync::Arc<Redactor>| {
            let mut s = r.stream();
            let _ = s.push(&[b'a'; 60]);
            s.finish()
        };
        assert!(w.append(chunk(&r)).unwrap());
        assert!(!w.append(chunk(&r)).unwrap());
        assert!(!w.append(chunk(&r)).unwrap());
        let body = std::fs::read_to_string(d.path().join("pty-s1.log")).unwrap();
        assert_eq!(body.matches("[pty.truncated]").count(), 1);
        assert!(body.len() < 200);
    }

    #[test]
    fn session_names_are_validated() {
        let d = tempfile::tempdir().unwrap();
        for bad in ["", "a/b", "a.b", "a b", &"x".repeat(65)] {
            let e = PtyLogWriter::open(d.path(), bad, 10).err().unwrap();
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{bad:?}");
        }
        assert!(PtyLogWriter::open(d.path(), &"x".repeat(64), 10).is_ok());
        assert!(PtyLogWriter::open(d.path(), "A_b-9", 10).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn pty_log_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        PtyLogWriter::open(d.path(), "s", 10).unwrap();
        let m = std::fs::metadata(d.path().join("pty-s.log")).unwrap();
        assert_eq!(m.permissions().mode() & 0o777, 0o600);
    }
}
