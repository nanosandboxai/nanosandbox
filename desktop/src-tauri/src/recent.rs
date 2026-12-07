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

/// The recent projects in `file`, most recent first. Missing or unreadable →
/// none; bare strings (an older shape) read as `last_used_ms: 0`.
pub fn read(file: &Path) -> Vec<RecentProject> {
    let bytes = match std::fs::read(file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            eprintln!("nanosb-desktop: cannot read {}: {e}", file.display());
            return Vec::new();
        }
    };
    let items: Vec<serde_json::Value> = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => {
            eprintln!(
                "nanosb-desktop: {} is not a JSON array: {e}",
                file.display()
            );
            return Vec::new();
        }
    };
    items
        .into_iter()
        .filter_map(|v| match v {
            serde_json::Value::String(path) => Some(RecentProject {
                path,
                last_used_ms: 0,
            }),
            other => serde_json::from_value(other).ok(),
        })
        .collect()
}

/// Put `path` first in `file` (used at `now_ms`), dropping its older entry
/// and anything past [`MAX_RECENT`]. Atomic: tmp file, fsync, rename.
pub fn record(file: &Path, path: &str, now_ms: u64) -> std::io::Result<Vec<RecentProject>> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut list = read(file);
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
    fn the_reconcile_reader_accepts_the_written_shape() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("recent.json");
        record(&file, "/code/a", 1).unwrap();
        assert_eq!(read_recent_projects(&file), vec![PathBuf::from("/code/a")]);
    }
}
