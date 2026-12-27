//! Reading a console log while its supervisor writes it.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;

use nanosb_platform::fs::file_id;

/// What a log file has beyond what was read of it, each byte once.
pub struct LogTail {
    path: PathBuf,
    /// The file that is read, and how far. It keeps the name it had only until it is
    /// rotated.
    file: Option<File>,
    offset: u64,
    /// The beginning of a character whose rest is not written yet.
    partial: Vec<u8>,
}

impl LogTail {
    /// From its beginning.
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            file: None,
            offset: 0,
            partial: Vec::new(),
        }
    }

    /// From its last `n` bytes.
    pub fn last(path: PathBuf, n: u64) -> io::Result<Self> {
        let file = File::open(&path)?;
        Ok(Self {
            offset: file.metadata()?.len().saturating_sub(n),
            file: Some(file),
            ..Self::new(path)
        })
    }

    /// What was written since the last call. When the log was rotated meanwhile, this
    /// is the rest of the old file and then the new one's beginning.
    pub fn read(&mut self) -> io::Result<String> {
        // Looked at first: nothing is written to the old one after that.
        let now = File::open(&self.path);
        let mut whole = Vec::new();
        if let Some(mut old) = self.file.take() {
            self.offset = read_on(&mut old, self.offset, &mut whole)?;
            let other = |now: &File| match (file_id(now), file_id(&old)) {
                (Ok(now), Ok(old)) => now != old,
                _ => false,
            };
            if !now.as_ref().is_ok_and(other) {
                self.file = Some(old);
            }
        }
        if self.file.is_none() {
            // (There is none yet, or not for a moment.)
            if let Ok(mut new) = now {
                self.offset = read_on(&mut new, 0, &mut whole)?;
                self.file = Some(new);
            }
        }
        self.partial.append(&mut whole);
        let end = match std::str::from_utf8(&self.partial) {
            Err(e) if e.error_len().is_none() => e.valid_up_to(),
            // (No text at all: a wrong byte stands for itself.)
            _ => self.partial.len(),
        };
        let rest = self.partial.split_off(end);
        let new = std::mem::replace(&mut self.partial, rest);
        Ok(String::from_utf8_lossy(&new).into_owned())
    }
}

/// Add what `file` has from `offset` on to `out`, and return where it ended. A file
/// that is shorter by now begins anew.
fn read_on(file: &mut File, offset: u64, out: &mut Vec<u8>) -> io::Result<u64> {
    let from = match file.metadata()?.len() < offset {
        true => 0,
        false => offset,
    };
    file.seek(SeekFrom::Start(from))?;
    // It may grow meanwhile: what was read counts, not how long it was.
    Ok(from + file.read_to_end(out)? as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn a_log_that_grows_is_read_once() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("console.log");
        let mut log = std::fs::File::create(&path).unwrap();
        let mut tail = LogTail::new(path);
        let writer = std::thread::spawn(move || {
            let mut all = String::new();
            for i in 0..20_000 {
                let line = format!("line {i} \u{20ac}\n");
                all.push_str(&line);
                log.write_all(line.as_bytes()).unwrap();
            }
            all
        });
        let mut read = String::new();
        while !writer.is_finished() {
            read.push_str(&tail.read().unwrap());
        }
        let all = writer.join().unwrap();
        read.push_str(&tail.read().unwrap());
        assert!(read == all, "{} bytes of {}", read.len(), all.len());
    }

    #[test]
    fn a_character_is_shown_whole_and_a_new_file_from_its_beginning() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("console.log");
        let write = |bytes: &[u8]| std::fs::write(&path, bytes).unwrap();
        write(b"abc\xe2\x82");
        let mut tail = LogTail::last(path.clone(), 4).unwrap();
        assert_eq!(tail.read().unwrap(), "bc");
        write(b"abc\xe2\x82\xacd\xff.");
        assert_eq!(tail.read().unwrap(), "\u{20ac}d\u{fffd}.");
        assert_eq!(tail.read().unwrap(), "");
        write(b"new");
        assert_eq!(tail.read().unwrap(), "new");
    }
}
