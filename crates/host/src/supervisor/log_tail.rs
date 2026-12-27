//! Reading a console log while its supervisor writes it.

use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;

/// What a log file has beyond what was read of it, each byte once.
pub struct LogTail {
    path: PathBuf,
    offset: u64,
    /// The beginning of a character whose rest is not written yet.
    partial: Vec<u8>,
}

impl LogTail {
    /// From its beginning.
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            offset: 0,
            partial: Vec::new(),
        }
    }

    /// From its last `n` bytes.
    pub fn last(path: PathBuf, n: u64) -> io::Result<Self> {
        let len = std::fs::metadata(&path)?.len();
        Ok(Self {
            offset: len.saturating_sub(n),
            ..Self::new(path)
        })
    }

    /// What was written since the last call. A file that is shorter by now was
    /// rotated: it is read from its beginning.
    pub fn read(&mut self) -> io::Result<String> {
        let mut file = std::fs::File::open(&self.path)?;
        if file.metadata()?.len() < self.offset {
            self.offset = 0;
            self.partial.clear();
        }
        file.seek(SeekFrom::Start(self.offset))?;
        // It may grow meanwhile: what was read counts, not how long it was.
        let read = file.read_to_end(&mut self.partial)?;
        self.offset += read as u64;
        let whole = match std::str::from_utf8(&self.partial) {
            Err(e) if e.error_len().is_none() => e.valid_up_to(),
            // (No text at all: a wrong byte stands for itself.)
            _ => self.partial.len(),
        };
        let rest = self.partial.split_off(whole);
        let new = std::mem::replace(&mut self.partial, rest);
        Ok(String::from_utf8_lossy(&new).into_owned())
    }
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
