//! Uploads closed log segments to cloud storage.

use crate::cursor::{check_sandbox_name, Cursor, MonitorHome};
use crate::segment::{self, FileId};
use crate::store::Target;
use crate::{sha_hex, ExportError};
use chrono::Utc;
use nanosb_monitor::{ActivityReader, ACTIVE_FILE, GENESIS_PREV};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A terminal recording is uploaded once it was not written for this long.
const PTY_QUIET: Duration = Duration::from_secs(120);

pub struct Archiver {
    pub target: Target,
    pub home: MonitorHome,
    pub sandboxes_root: PathBuf,
    pub labels: BTreeMap<String, String>,
    pub include_pty: bool,
}

#[derive(Debug, Clone, Default)]
pub struct PassOptions {
    /// Only this sandbox.
    pub sandbox: Option<String>,
    /// Also upload the file that is still being written.
    pub include_active: bool,
}

#[derive(Debug, Default)]
pub struct PassReport {
    pub segments: u64,
    pub recordings: u64,
    /// `(sandbox, error)`: one failure does not stop the others.
    pub errors: Vec<(String, ExportError)>,
}

/// Retention may delete a file at any moment; that is not a failure.
fn unless_gone<T>(r: io::Result<T>, path: &Path) -> Result<Option<T>, ExportError> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(ExportError::io(format!("read {}", path.display()), e)),
    }
}

/// Sandboxes under `root` that have an activity log, sorted by name.
pub fn discover(root: &Path) -> Result<Vec<String>, ExportError> {
    let Some(entries) = unless_gone(std::fs::read_dir(root), root)? else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for e in entries {
        let e = e.map_err(|e| ExportError::io(format!("read {}", root.display()), e))?;
        if let Ok(name) = e.file_name().into_string() {
            // `is_dir` on the entry itself: a symlink is not followed.
            if e.file_type().is_ok_and(|t| t.is_dir()) && is_log_dir(&e.path().join("activity")) {
                out.push(name);
            }
        }
    }
    out.sort();
    Ok(out)
}

fn is_log_dir(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
}

/// Log files not uploaded yet, oldest first.
pub fn pending(
    dir: &Path,
    cursor: &Cursor,
    include_active: bool,
) -> Result<Vec<(PathBuf, FileId)>, ExportError> {
    let mut out = Vec::new();
    for (path, id) in log_files(dir)? {
        let active = path.file_name().is_some_and(|n| n == ACTIVE_FILE);
        if (include_active || !active) && !cursor.uploaded.contains(&id) {
            out.push((path, id));
        }
    }
    Ok(out)
}

fn log_files(dir: &Path) -> Result<Vec<(PathBuf, FileId)>, ExportError> {
    let Some(reader) = unless_gone(ActivityReader::open(dir), dir)? else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for path in reader.segments() {
        if let Some(Some(id)) = unless_gone(FileId::of(path), path)? {
            out.push((path.clone(), id));
        }
    }
    Ok(out)
}

impl Archiver {
    /// One pass over all sandboxes.
    pub async fn run(&self, opts: &PassOptions) -> Result<PassReport, ExportError> {
        let names = match &opts.sandbox {
            Some(s) => {
                check_sandbox_name(s)?;
                if !is_log_dir(&self.activity_dir(s)) {
                    return Err(ExportError::Other(format!(
                        "sandbox '{s}' has no activity log"
                    )));
                }
                vec![s.clone()]
            }
            None => discover(&self.sandboxes_root)?,
        };
        let mut report = PassReport::default();
        for name in names {
            if let Err(e) = self.sandbox(&name, opts, &mut report).await {
                report.errors.push((name, e));
            }
        }
        Ok(report)
    }

    fn activity_dir(&self, sandbox: &str) -> PathBuf {
        nanosb_protocol::dir_of(&self.sandboxes_root, sandbox).join("activity")
    }

    async fn sandbox(
        &self,
        name: &str,
        opts: &PassOptions,
        report: &mut PassReport,
    ) -> Result<(), ExportError> {
        let mut cursor = match self.home.load(name)? {
            Some(c) if c.destination == self.target.destination => c,
            // New destination: everything still on disk goes there.
            _ => Cursor {
                destination: self.target.destination.clone(),
                ..Cursor::default()
            },
        };
        let before = cursor.clone();
        let result = self.upload_all(name, opts, &mut cursor, report).await;
        cursor.last_error = result.as_ref().err().map(ToString::to_string);
        if cursor != before {
            self.home.store(name, &cursor)?;
        }
        result
    }

    async fn upload_all(
        &self,
        name: &str,
        opts: &PassOptions,
        cursor: &mut Cursor,
        report: &mut PassReport,
    ) -> Result<(), ExportError> {
        let dir = self.activity_dir(name);
        // Files retention has deleted no longer need to be remembered. A file
        // that only grew keeps its first line, so its older states stay.
        let on_disk = log_files(&dir)?;
        cursor
            .uploaded
            .retain(|u| on_disk.iter().any(|(_, d)| d.first_line == u.first_line));

        for (path, id) in pending(&dir, cursor, opts.include_active)? {
            // Stop at the first failure: later segments must not be marked as
            // archived while an earlier one is missing.
            let Some(content) = unless_gone(segment::read_content(&path, &id), &path)? else {
                continue;
            };
            let uploaded = self.upload(name, &content, id, cursor).await?;
            self.home.store(name, cursor)?;
            report.segments += u64::from(uploaded);
        }
        if self.include_pty {
            self.recordings(name, &dir, opts, cursor, report).await?;
        }
        Ok(())
    }

    /// False when the segment was skipped because nothing in it is readable.
    async fn upload(
        &self,
        name: &str,
        content: &[u8],
        id: FileId,
        cursor: &mut Cursor,
    ) -> Result<bool, ExportError> {
        let regrown = cursor
            .uploaded
            .iter()
            .any(|u| u.first_line == id.first_line);
        let Some(mut b) = segment::bundle(name, &self.labels, content, false)? else {
            // Nothing in it came from the log writer. Remember it, so it cannot
            // hold up later segments; the next one is then marked `gap_before`.
            tracing::warn!(sandbox = name, "skipped an unreadable log segment");
            cursor.uploaded.push(id);
            cursor.unreadable += 1;
            return Ok(false);
        };
        let m = &mut b.manifest;
        m.gap_before = !regrown
            && m.prev != GENESIS_PREV
            && cursor.last_hash.as_deref() != Some(m.prev.as_str());
        for o in b.objects {
            self.target.put(&o.key, o.body).await?;
        }
        let m = b.manifest;
        let body = serde_json::to_vec_pretty(&m).map_err(|e| ExportError::Other(e.to_string()))?;
        self.target.put(&m.key(), body).await?;

        cursor.uploaded.push(id);
        cursor.last_seq = Some(m.last_seq);
        cursor.last_hash = Some(m.last_hash);
        cursor.segments += 1;
        cursor.gaps += u64::from(m.gap_before);
        cursor.last_success = Some(Utc::now());
        Ok(true)
    }

    async fn recordings(
        &self,
        name: &str,
        dir: &Path,
        opts: &PassOptions,
        cursor: &mut Cursor,
        report: &mut PassReport,
    ) -> Result<(), ExportError> {
        let Some(entries) = unless_gone(std::fs::read_dir(dir), dir)? else {
            return Ok(());
        };
        let mut seen = Vec::new();
        for e in entries {
            let e = e.map_err(|e| ExportError::io(format!("read {}", dir.display()), e))?;
            let Ok(file) = e.file_name().into_string() else {
                continue;
            };
            let Some(session) = file
                .strip_prefix("pty-")
                .and_then(|f| f.strip_suffix(".log"))
            else {
                continue;
            };
            let path = e.path();
            // `DirEntry::metadata` does not follow symlinks.
            let Some(meta) = unless_gone(e.metadata(), &path)? else {
                continue;
            };
            if !meta.is_file() || meta.len() == 0 {
                continue;
            }
            let quiet = meta
                .modified()
                .ok()
                .and_then(|m| m.elapsed().ok())
                .is_some_and(|age| age >= PTY_QUIET);
            let id = (file.clone(), meta.len());
            seen.push(file.clone());
            if cursor.pty.contains(&id) || !(quiet || opts.include_active) {
                continue;
            }
            let Some(bytes) = unless_gone(std::fs::read(&path), &path)? else {
                continue;
            };
            let key = format!(
                "pty/sandbox={}/{}-{}.log.zst",
                segment::key_part(name),
                segment::key_part(session),
                &sha_hex(&bytes)[..16]
            );
            self.target.put(&key, segment::compress(&bytes)?).await?;
            cursor.pty.retain(|(f, _)| *f != id.0);
            cursor.pty.push(id);
            cursor.last_success = Some(Utc::now());
            report.recordings += 1;
        }
        cursor.pty.retain(|(f, _)| seen.contains(f));
        Ok(())
    }
}
