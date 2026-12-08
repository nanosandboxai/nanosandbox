//! Recent projects: `$NANOSB_HOME/desktop/recent.json`, an array of
//! `{ "path": string, "last_used_ms": number }`, most recent first, at most
//! [`MAX_RECENT`] entries. Written atomically on every successful create;
//! read by the New agent sheet, the empty Workspace and the orphan-clone
//! reconcile ([`crate::persist::read_recent_projects`] accepts this shape).

use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// How many projects `recent.json` keeps.
pub const MAX_RECENT: usize = 20;

/// One recently used project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct RecentProject {
    /// Host path of the project.
    pub path: String,
    /// Unix epoch milliseconds of the last create in it (0 = unknown).
    #[serde(default)]
    #[ts(type = "number")]
    pub last_used_ms: u64,
}

/// Serializes this process's read-modify-write of `recent.json`.
static WRITE_LOCK: Mutex<()> = Mutex::new(());

/// The recent projects in `file`, most recent first. Missing → none; an
/// unreadable or unparseable file → none, with a warning (see
/// [`record`], which backs such a file up before writing). Bare strings (an
/// older shape) read as `last_used_ms: 0`.
pub fn read(file: &Path) -> Vec<RecentProject> {
    match read_checked(file) {
        Ok(list) => list,
        Err(e) => {
            eprintln!("nanosb-desktop: cannot read {}: {e}", file.display());
            Vec::new()
        }
    }
}

/// Like [`read`], but an existing file that cannot be read or is not a JSON
/// array is an error (missing is `Ok(empty)`).
fn read_checked(file: &Path) -> Result<Vec<RecentProject>, String> {
    let bytes = match std::fs::read(file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let items: Vec<serde_json::Value> =
        serde_json::from_slice(&bytes).map_err(|e| format!("not a JSON array: {e}"))?;
    Ok(items
        .into_iter()
        .filter_map(|v| match v {
            serde_json::Value::String(path) => Some(RecentProject {
                path,
                last_used_ms: 0,
            }),
            other => serde_json::from_value(other).ok(),
        })
        .collect())
}

/// `recent.json` → `recent.json.bak`.
fn backup_path(file: &Path) -> std::path::PathBuf {
    let mut name = file.file_name().unwrap_or_default().to_os_string();
    name.push(".bak");
    file.with_file_name(name)
}

/// Put `path` first in `file` (used at `now_ms`), dropping its older entry
/// and anything past [`MAX_RECENT`]. Atomic: tmp file, fsync, rename. A
/// file that cannot be read or parsed is never overwritten silently: it is
/// moved to `recent.json.bak` (replacing an older backup) with a warning,
/// and the new list starts empty (like `workspace.json`'s handling).
pub fn record(file: &Path, path: &str, now_ms: u64) -> std::io::Result<Vec<RecentProject>> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut list = match read_checked(file) {
        Ok(list) => list,
        Err(e) => {
            let bak = backup_path(file);
            std::fs::rename(file, &bak)?;
            eprintln!(
                "nanosb-desktop: {} was unreadable ({e}); moved it to {} and started a new list",
                file.display(),
                bak.display()
            );
            Vec::new()
        }
    };
    list.retain(|r| r.path != path);
    list.insert(
        0,
        RecentProject {
            path: path.to_string(),
            last_used_ms: now_ms,
        },
    );
    list.truncate(MAX_RECENT);
    write_atomic(file, &list)?;
    Ok(list)
}

/// Remove `path` from `file` (`/projects forget`); `true` when it was
/// there. A file that cannot be read or parsed is an error and is left
/// alone.
pub fn forget(file: &Path, path: &str) -> std::io::Result<bool> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut list = read_checked(file).map_err(std::io::Error::other)?;
    let before = list.len();
    let canonical = std::fs::canonicalize(path).ok();
    list.retain(|r| {
        r.path != path && (canonical.is_none() || std::fs::canonicalize(&r.path).ok() != canonical)
    });
    if list.len() == before {
        return Ok(false);
    }
    write_atomic(file, &list)?;
    Ok(true)
}

fn write_atomic(file: &Path, list: &[RecentProject]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = file.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let json = serde_json::to_vec_pretty(list)?;
    let tmp = dir.join(format!(".recent.json.{}.tmp", std::process::id()));
    let result = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(&json)?;
        f.sync_all()?;
        std::fs::rename(&tmp, file)?;
        std::fs::File::open(dir)?.sync_all()
    })();
    if result.is_err() {
        // Best effort: the write's own error is what matters.
        std::fs::remove_file(&tmp).ok();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persist::read_recent_projects;
    use std::path::PathBuf;

    #[test]
    fn record_roundtrips_most_recent_first() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("desktop").join("recent.json");
        record(&file, "/code/a", 1).unwrap();
        record(&file, "/code/b", 2).unwrap();
        let list = record(&file, "/code/a", 3).unwrap();
        let expected = vec![
            RecentProject {
                path: "/code/a".into(),
                last_used_ms: 3,
            },
            RecentProject {
                path: "/code/b".into(),
                last_used_ms: 2,
            },
        ];
        assert_eq!(list, expected);
        assert_eq!(read(&file), expected, "what was written reads back");
        // The on-disk shape is exactly `[{ path, last_used_ms }]`.
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(
            raw,
            serde_json::json!([
                {"path": "/code/a", "last_used_ms": 3},
                {"path": "/code/b", "last_used_ms": 2}
            ])
        );
    }

    #[test]
    fn record_keeps_at_most_twenty() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("recent.json");
        for i in 0..25u64 {
            record(&file, &format!("/p/{i}"), i).unwrap();
        }
        let list = read(&file);
        assert_eq!(list.len(), MAX_RECENT);
        assert_eq!(list[0].path, "/p/24");
        assert_eq!(list[MAX_RECENT - 1].path, "/p/5", "the oldest fell off");
    }

    #[test]
    fn read_is_tolerant() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("recent.json");
        assert!(read(&file).is_empty(), "absent is fine");
        std::fs::write(&file, r#"["/old", {"path": "/new", "last_used_ms": 9}, 5]"#).unwrap();
        assert_eq!(
            read(&file),
            vec![
                RecentProject {
                    path: "/old".into(),
                    last_used_ms: 0
                },
                RecentProject {
                    path: "/new".into(),
                    last_used_ms: 9
                }
            ]
        );
        std::fs::write(&file, "not json").unwrap();
        assert!(read(&file).is_empty());
    }

    #[test]
    fn record_backs_up_unparseable_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("recent.json");
        let bak = dir.path().join("recent.json.bak");
        std::fs::write(&bak, "an older backup").unwrap();
        std::fs::write(&file, "{ not json").unwrap();

        let list = record(&file, "/code/a", 7).unwrap();
        assert_eq!(list.len(), 1);
        // The unreadable history is kept aside (replacing the older backup),
        // not overwritten.
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), "{ not json");
        assert_eq!(read(&file), list);

        // A readable file is updated in place; the backup is left alone.
        record(&file, "/code/b", 8).unwrap();
        assert_eq!(read(&file).len(), 2);
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), "{ not json");
    }

    #[test]
    fn the_reconcile_reader_accepts_the_written_shape() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("recent.json");
        record(&file, "/code/a", 1).unwrap();
        assert_eq!(read_recent_projects(&file), vec![PathBuf::from("/code/a")]);
    }

    #[test]
    fn forget_removes_an_entry_and_never_clobbers_a_bad_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("recent.json");
        assert!(
            !forget(&file, "/a").unwrap(),
            "missing file: nothing to forget"
        );
        record(&file, "/a", 1).unwrap();
        record(&file, "/b", 2).unwrap();
        assert!(forget(&file, "/a").unwrap());
        assert_eq!(
            read(&file)
                .iter()
                .map(|r| r.path.as_str())
                .collect::<Vec<_>>(),
            vec!["/b"]
        );
        assert!(!forget(&file, "/a").unwrap());
        std::fs::write(&file, "{not json").unwrap();
        assert!(forget(&file, "/b").is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{not json");
    }
}
