//! Changed files of a Folder pane: what changed in the folder since the
//! sandbox started.
//!
//! A Folder pane works directly in the user's folder (no clone, no branch),
//! which may not be a git repository, so there is no git history to compare
//! with. Instead the app records a **baseline** when it first sees the
//! sandbox: every file's size and modification time ([`scan`]), saved as
//! `$NANOSB_HOME/desktop/folder-baseline/<sandbox>.json`. It lasts the
//! sandbox's whole life: a restart, Stop / Start or an app restart keep it,
//! so the list still shows what the sandbox changed before; it goes when the
//! sandbox is removed ([`forget`]; Kill only stops it). The panel's list is then the
//! difference ([`compare`]): `A` new, `M` changed, `D` deleted since the
//! start. A new text file previews as `+` lines, a changed one as it is
//! now (no earlier copy is kept to diff against), and a deleted one says so
//! ([`FileDiff::note`]). Heavy generated folders ([`SKIP_DIRS`]) are left
//! out, and at most [`MAX_FILES`] files are recorded.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::commands::workspace::{ChangedFile, FileDiff};
use crate::error::{ApiError, ApiErrorCode};

/// Where the baselines live, under the app's data folder.
pub const BASELINE_DIR: &str = "folder-baseline";
/// Folders never recorded or listed (generated, or git's own).
pub const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    ".next",
    ".cache",
    ".gradle",
    ".terraform",
];
/// The most files a baseline records; past it the list says it is partial.
pub const MAX_FILES: usize = 50_000;

/// The preview of a file that is gone.
pub const DELETED_NOTE: &str = "Deleted since the sandbox started.";

/// One file as recorded: size in bytes and modification time (ms since the epoch).
pub type Stamp = (u64, i64);

/// A folder's files at one moment (relative paths with `/`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scan {
    pub files: BTreeMap<String, Stamp>,
    /// [`MAX_FILES`] was reached: files past it are not recorded.
    pub truncated: bool,
}

/// A saved baseline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Baseline {
    pub version: u32,
    pub folder: PathBuf,
    /// The run it was taken in (`state.json` `started_at`; empty when
    /// unknown). For the record only: later runs keep the baseline.
    #[serde(default)]
    pub run: String,
    #[serde(flatten)]
    pub scan: Scan,
}

/// Record `folder`'s files: regular files and symlinks (never followed),
/// [`SKIP_DIRS`] left out at any depth, and the top-level folders `skip`, at
/// most [`MAX_FILES`].
pub fn scan(folder: &Path, skip: &[String]) -> Scan {
    let mut out = Scan::default();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(folder.join(&rel)) else {
            continue;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name();
            let Ok(meta) = e.path().symlink_metadata() else {
                continue;
            };
            let child = rel.join(&name);
            if meta.is_dir() {
                let left_out = rel.as_os_str().is_empty() && skip.iter().any(|s| name == **s);
                if !left_out && !SKIP_DIRS.iter().any(|s| name == *s) {
                    stack.push(child);
                }
                continue;
            }
            if out.files.len() >= MAX_FILES {
                out.truncated = true;
                return out;
            }
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
                .unwrap_or(0);
            let key = child
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            out.files.insert(key, (meta.len(), mtime));
        }
    }
    out
}

/// `(status, path)` of what changed from `base` to `now`, sorted by path:
/// `A` new, `M` another size or modification time, `D` gone. With a
/// truncated baseline a file past its end would read as new: only files
/// both scans could see are compared then, plus the baseline's deletions.
pub fn compare(base: &Scan, now: &Scan) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    for (path, stamp) in &now.files {
        match base.files.get(path) {
            None if !base.truncated => out.push(("A", path.clone())),
            None => {}
            Some(old) if old != stamp => out.push(("M", path.clone())),
            Some(_) => {}
        }
    }
    for path in base.files.keys() {
        if !now.files.contains_key(path) && !now.truncated {
            out.push(("D", path.clone()));
        }
    }
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}

fn baseline_path(desktop_dir: &Path, sandbox: &str) -> PathBuf {
    desktop_dir
        .join(BASELINE_DIR)
        .join(format!("{sandbox}.json"))
}

/// The baseline of `sandbox` on `folder`: the saved one (whatever run it
/// was taken in), else a new [`scan`] recorded as taken in `run`, saved
/// (0600, written atomically). A save that fails still answers the new
/// baseline. `skip`: top-level folders to leave out of a new one.
pub fn baseline(
    desktop_dir: &Path,
    sandbox: &str,
    folder: &Path,
    run: &str,
    skip: &[String],
) -> Baseline {
    let path = baseline_path(desktop_dir, sandbox);
    if let Some(saved) = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Baseline>(&b).ok())
        .filter(|b| b.version == 1 && b.folder == folder)
    {
        return saved;
    }
    let taken = Baseline {
        version: 1,
        folder: folder.to_path_buf(),
        run: run.to_string(),
        scan: scan(folder, skip),
    };
    if let Err(e) = save(&path, &taken) {
        eprintln!("nanosb-desktop: folder baseline of {sandbox} not saved: {e}");
    }
    taken
}

fn save(path: &Path, b: &Baseline) -> std::io::Result<()> {
    use std::io::Write;
    crate::persist::refuse_linked_desktop(path)?;
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp)?;
    f.write_all(&serde_json::to_vec(b).map_err(std::io::Error::other)?)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// Forget `sandbox`'s baseline (it was removed).
pub fn forget(desktop_dir: &Path, sandbox: &str) {
    let _ = std::fs::remove_file(baseline_path(desktop_dir, sandbox));
}

/// [`compare`] with what is there now, but for the top-level folders `skip`.
fn differences(base: &Baseline, skip: &[String]) -> Vec<(&'static str, String)> {
    let mut all = compare(&base.scan, &scan(&base.folder, skip));
    all.retain(|(_, path)| {
        let top = path.split_once('/').map(|(top, _)| top);
        !top.is_some_and(|top| skip.iter().any(|s| s == top))
    });
    all
}

/// The panel's list for a Folder pane: what changed since `base`, a new
/// text file with its line count. `skip`: top-level folders to leave out.
pub fn changed_files(base: &Baseline, skip: &[String]) -> Vec<ChangedFile> {
    differences(base, skip)
        .into_iter()
        .map(|(status, path)| {
            let added = (status == "A")
                .then(|| crate::commands::workspace::read_untracked(&base.folder, &path))
                .flatten()
                .map(|t| u32::try_from(t.lines().count()).unwrap_or(u32::MAX));
            ChangedFile {
                status: status.to_string(),
                removed: added.map(|_| 0),
                added,
                path,
            }
        })
        .collect()
}

/// The preview of one changed file of a Folder pane (only a listed path is read).
pub fn file_diff(base: &Baseline, path: &str, skip: &[String]) -> Result<FileDiff, ApiError> {
    let status = differences(base, skip)
        .into_iter()
        .find(|(_, p)| p == path)
        .map(|(s, _)| s)
        .ok_or_else(|| {
            ApiError::new(
                ApiErrorCode::NotFound,
                format!("{path} has not changed since the sandbox started"),
            )
        })?;
    let note = |text: &str| FileDiff {
        lines: Vec::new(),
        truncated: false,
        binary: false,
        folder: false,
        note: Some(text.to_string()),
    };
    // A new file as `+` lines; a changed one as it is now (context lines:
    // there is no earlier copy to diff against).
    let lines = |prefix: char| match crate::commands::workspace::read_untracked(&base.folder, path)
    {
        Some(text) => {
            crate::commands::workspace::preview(text.lines().map(|l| format!("{prefix}{l}")))
        }
        None => FileDiff {
            lines: Vec::new(),
            truncated: false,
            binary: true,
            folder: false,
            note: None,
        },
    };
    Ok(match status {
        "A" => lines('+'),
        "D" => note(DELETED_NOTE),
        _ => lines(' '),
    })
}

#[cfg(test)]
#[path = "folder_changes_tests.rs"]
mod tests;
