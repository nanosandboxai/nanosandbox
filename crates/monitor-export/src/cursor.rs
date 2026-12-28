//! Exporter state on the host: `~/.nanosandbox/monitor/`.

use crate::segment::FileId;
use crate::ExportError;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// `~/.nanosandbox/monitor/`
pub struct MonitorHome {
    dir: PathBuf,
}

/// Progress of the object-store sink for one sandbox.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    /// Where the entries below were uploaded to.
    pub destination: String,
    /// Uploaded log files that still exist on this host.
    pub uploaded: Vec<FileId>,
    /// Uploaded terminal recordings that still exist: name and size.
    #[serde(default)]
    pub pty: Vec<(String, u64)>,
    /// Newest archived event.
    pub last_seq: Option<u64>,
    pub last_hash: Option<String>,
    pub segments: u64,
    /// Times the log did not continue where the archive stopped.
    pub gaps: u64,
    /// Segments skipped because no line in them could be read.
    #[serde(default)]
    pub unreadable: u64,
    pub last_success: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}

fn private(o: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o
}

/// A sandbox name is one path component.
pub fn check_sandbox_name(name: &str) -> Result<(), ExportError> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
        return Err(ExportError::Other("invalid sandbox name".into()));
    }
    Ok(())
}

impl MonitorHome {
    /// Creates `dir` (0700) when needed.
    pub fn open(dir: &Path) -> Result<Self, ExportError> {
        let home = Self {
            dir: dir.to_owned(),
        };
        let cursors = home.cursor_dir();
        let mut b = std::fs::DirBuilder::new();
        b.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            b.mode(0o700);
        }
        b.create(&cursors)
            .map_err(|e| ExportError::io(format!("create {}", cursors.display()), e))?;
        Ok(home)
    }

    fn cursor_dir(&self) -> PathBuf {
        self.dir.join("cursors").join("object_store")
    }

    fn cursor_path(&self, sandbox: &str) -> Result<PathBuf, ExportError> {
        check_sandbox_name(sandbox)?;
        Ok(self.cursor_dir().join(format!("{sandbox}.json")))
    }

    /// `None` when there is no cursor yet. An unreadable cursor is an error:
    /// silently starting over would hide lost state.
    pub fn load(&self, sandbox: &str) -> Result<Option<Cursor>, ExportError> {
        let path = self.cursor_path(sandbox)?;
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(ExportError::io(format!("read {}", path.display()), e)),
        };
        serde_json::from_slice(&bytes).map(Some).map_err(|e| {
            ExportError::Other(format!(
                "damaged cursor {} ({e}); delete it to upload this sandbox again",
                path.display()
            ))
        })
    }

    /// Atomic: temp file, then rename.
    pub fn store(&self, sandbox: &str, c: &Cursor) -> Result<(), ExportError> {
        let path = self.cursor_path(sandbox)?;
        let tmp = path.with_extension("json.tmp");
        let write = || -> std::io::Result<()> {
            let mut f =
                private(OpenOptions::new().create(true).write(true).truncate(true)).open(&tmp)?;
            f.write_all(&serde_json::to_vec_pretty(c).map_err(std::io::Error::other)?)?;
            f.sync_all()?;
            std::fs::rename(&tmp, &path)
        };
        write().map_err(|e| ExportError::io(format!("write {}", path.display()), e))
    }

    /// Every sandbox with a cursor, sorted by name.
    pub fn sandboxes(&self) -> Result<Vec<String>, ExportError> {
        let dir = self.cursor_dir();
        let err = |e| ExportError::io(format!("read {}", dir.display()), e);
        let mut out = Vec::new();
        for e in std::fs::read_dir(&dir).map_err(err)? {
            let name = e.map_err(err)?.file_name();
            if let Some(n) = name.to_str().and_then(|n| n.strip_suffix(".json")) {
                out.push(n.to_owned());
            }
        }
        out.sort();
        Ok(out)
    }

    fn lock_file(&self, name: &str) -> Result<File, ExportError> {
        let path = self.dir.join(name);
        private(OpenOptions::new().create(true).write(true).truncate(false))
            .open(&path)
            .map_err(|e| ExportError::io(format!("open {}", path.display()), e))
    }

    /// Held by `monitor serve`: one exporter per host.
    pub fn lock_serve(&self) -> Result<File, ExportError> {
        let f = self.lock_file("serve.lock")?;
        match f.try_lock() {
            Ok(()) => Ok(f),
            Err(TryLockError::WouldBlock) => Err(ExportError::Other(
                "another `nanosb monitor serve` is already running".into(),
            )),
            Err(TryLockError::Error(e)) => Err(ExportError::io("lock serve.lock", e)),
        }
    }

    /// Held during one upload pass, so `monitor upload` can run next to `serve`.
    pub async fn lock_pass(&self, wait: Duration) -> Result<File, ExportError> {
        let f = self.lock_file("pass.lock")?;
        let start = Instant::now();
        loop {
            match f.try_lock() {
                Ok(()) => return Ok(f),
                Err(TryLockError::WouldBlock) if start.elapsed() < wait => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(ExportError::Other(
                        "another upload is still running; try again later".into(),
                    ))
                }
                Err(TryLockError::Error(e)) => {
                    return Err(ExportError::io("lock pass.lock", e));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_roundtrips_and_damage_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        let h = MonitorHome::open(d.path()).unwrap();
        assert_eq!(h.load("a").unwrap(), None);
        let c = Cursor {
            last_seq: Some(4),
            ..Cursor::default()
        };
        h.store("a", &c).unwrap();
        assert_eq!(h.load("a").unwrap(), Some(c));
        assert_eq!(h.sandboxes().unwrap(), ["a"]);
        std::fs::write(h.cursor_path("a").unwrap(), "{").unwrap();
        assert!(h.load("a").is_err());
    }

    #[test]
    fn names_cannot_leave_the_cursor_directory() {
        for n in ["", ".", "..", "../x", "a/b", "a\\b"] {
            assert!(check_sandbox_name(n).is_err(), "{n}");
        }
        assert!(check_sandbox_name("my-box_1.2").is_ok());
    }

    #[tokio::test]
    async fn locks_exclude_each_other() {
        let d = tempfile::tempdir().unwrap();
        let h = MonitorHome::open(d.path()).unwrap();
        let s = h.lock_serve().unwrap();
        assert!(h.lock_serve().is_err());
        let p = h.lock_pass(Duration::ZERO).await.unwrap();
        assert!(h.lock_pass(Duration::ZERO).await.is_err());
        drop((s, p));
        assert!(h.lock_serve().is_ok());
        assert!(h.lock_pass(Duration::ZERO).await.is_ok());
    }
}
