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
//! start. Heavy generated folders ([`SKIP_DIRS`]) are left out, and at most
//! [`MAX_FILES`] files are recorded.
//!
//! A baseline taken before the sandbox starts ([`record_before_start`]) also
//! keeps a copy of each text file ([`KEEP_FILE`] each, [`KEEP_BYTES`] and
//! [`KEEP_FILES`] in all) in `folder-baseline/<sandbox>.files/` (0700, the
//! files 0600, a clone where the file system can), read by handle and never
//! through a link. A changed file then has its counts and a real diff, a
//! deleted one its old lines; a file with no copy is shown as it is now
//! ([`NO_EARLIER_COPY`]). Baselines from before keep that behaviour.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::commands::workspace::ChangedFile;
use crate::error::ApiError;
use crate::file_view::{self, FileContent, FileView};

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
/// How many changed files one listing works out counts for, and for how long.
pub const DIFF_FILES: usize = 300;
pub const DIFF_TIME: std::time::Duration = std::time::Duration::from_secs(2);
/// The largest file an earlier copy is kept of.
pub const KEEP_FILE: u64 = 1 << 20;
/// Earlier copies kept, at most, in bytes and in files.
pub const KEEP_BYTES: u64 = 200 << 20;
pub const KEEP_FILES: usize = 20_000;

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
    /// The files an earlier copy was kept of (none in a baseline from before).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub kept: BTreeSet<String>,
    /// Where the copies are (set when it is read).
    #[serde(skip)]
    pub copies: PathBuf,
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
            // A save the editor left behind is never a change.
            if name
                .to_string_lossy()
                .starts_with(crate::edit_file::SAVE_PREFIX)
            {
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
    nanosb_protocol::dir_of(&desktop_dir.join(BASELINE_DIR), &format!("{sandbox}.json"))
}

fn copies_path(desktop_dir: &Path, sandbox: &str) -> PathBuf {
    nanosb_protocol::dir_of(&desktop_dir.join(BASELINE_DIR), &format!("{sandbox}.files"))
}

/// Keep a copy of each text file of `scan` in `to`, within the limits; the
/// paths kept. A file that is not as it was scanned is not kept. Each folder
/// is opened once, on both sides.
pub fn keep(folder: &Path, scan: &Scan, to: &Path) -> BTreeSet<String> {
    use nanosb_platform::beneath::Dir;
    let mut kept = BTreeSet::new();
    let Ok(root) = Dir::open(folder) else {
        return kept;
    };
    if make_private_dir(to).is_err() {
        return kept;
    }
    let mut by_dir: BTreeMap<&str, Vec<(&str, &String, Stamp)>> = BTreeMap::new();
    for (path, stamp) in &scan.files {
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path.as_str()));
        by_dir.entry(dir).or_default().push((name, path, *stamp));
    }
    let mut bytes = 0u64;
    for (dir, files) in by_dir {
        let Ok(from) = root.walk(Path::new(dir)) else {
            continue;
        };
        let mut into: Option<Dir> = None;
        for (name, path, (size, mtime)) in files {
            if kept.len() >= KEEP_FILES || size > KEEP_FILE || bytes + size > KEEP_BYTES {
                continue;
            }
            // As it was scanned, and text: no NUL in its first 8 KiB.
            let Ok(f) = from.file(name) else { continue };
            if stamp_of_file(&f) != Some((size, mtime)) {
                continue;
            }
            let mut head = Vec::new();
            if std::io::Read::read_to_end(&mut std::io::Read::take(&f, 8192), &mut head).is_err()
                || head.contains(&0)
            {
                continue;
            }
            if into.is_none() {
                let at = to.join(dir);
                into = make_private_dir(&at).and_then(|()| Dir::open(&at)).ok();
            }
            let Some(into) = &into else { break };
            // From the file that was checked, not a second open of its name.
            if into.copy_from(f, name, KEEP_FILE).is_err() {
                continue;
            }
            let copied = into.file(name).ok();
            if copied
                .as_ref()
                .and_then(|c| c.metadata().ok())
                .map(|m| m.len())
                != Some(size)
            {
                let _ = into.remove(name);
                continue;
            }
            if let Some(c) = copied {
                private_file(&c);
            }
            bytes += size;
            kept.insert(path.clone());
        }
    }
    kept
}

fn stamp_of_file(f: &std::fs::File) -> Option<Stamp> {
    let m = f.metadata().ok()?;
    let mtime = m
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))?;
    Some((m.len(), mtime))
}

fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn private_file(f: &std::fs::File) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = f.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = f;
}

/// Before `sandbox` starts in `folder`: record its baseline, unless one is
/// there, then keep the earlier copies in the background (the start doesn't
/// wait for them; a file the agent changes before its copy is made has none).
/// The whole folder is recorded, as the panel does; `repos`: Git
/// repositories in it, whose files get no copy (their changes come from
/// git). The copying, which answers how many were kept.
pub fn record_before_start(
    desktop_dir: &Path,
    sandbox: &str,
    folder: &Path,
    repos: &[String],
) -> Option<std::thread::JoinHandle<usize>> {
    let path = baseline_path(desktop_dir, sandbox);
    if read_saved(desktop_dir, sandbox, folder).is_some() {
        return None;
    }
    let copies = copies_path(desktop_dir, sandbox);
    let _ = std::fs::remove_dir_all(&copies);
    let mut taken = Baseline {
        version: 1,
        folder: folder.to_path_buf(),
        run: String::new(),
        scan: scan(folder, &[]),
        kept: BTreeSet::new(),
        copies: copies.clone(),
    };
    if let Err(e) = save(&path, &taken) {
        eprintln!("nanosb-desktop: folder baseline of {sandbox} not saved: {e}");
        return None;
    }
    let mut others = taken.scan.clone();
    others
        .files
        .retain(|p, _| !repos.iter().any(|r| p.starts_with(&format!("{r}/"))));
    let sandbox = sandbox.to_string();
    std::thread::Builder::new()
        .name("earlier-copies".into())
        .spawn(move || {
            taken.kept = keep(&taken.folder, &others, &copies);
            let n = taken.kept.len();
            // Unless the sandbox went meanwhile.
            if path.exists() {
                if let Err(e) = save(&path, &taken) {
                    eprintln!("nanosb-desktop: earlier copies of {sandbox} not noted: {e}");
                }
            } else {
                let _ = std::fs::remove_dir_all(&copies);
            }
            n
        })
        .ok()
}

fn read_saved(desktop_dir: &Path, sandbox: &str, folder: &Path) -> Option<Baseline> {
    let mut b = std::fs::read(baseline_path(desktop_dir, sandbox))
        .ok()
        .and_then(|b| serde_json::from_slice::<Baseline>(&b).ok())
        .filter(|b| b.version == 1 && b.folder == folder)?;
    b.copies = copies_path(desktop_dir, sandbox);
    Some(b)
}

/// The earlier copy of `path`, if one was kept (by handle, never a link).
pub(crate) fn earlier(base: &Baseline, path: &str) -> Option<String> {
    if !base.kept.contains(path) {
        return None;
    }
    let root = nanosb_platform::beneath::Dir::open(&base.copies).ok()?;
    let (dir, name) = root.parent(Path::new(path)).ok()?;
    let bytes = dir.read(name, KEEP_FILE).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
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
    if let Some(saved) = read_saved(desktop_dir, sandbox, folder) {
        return saved;
    }
    let taken = Baseline {
        version: 1,
        folder: folder.to_path_buf(),
        run: run.to_string(),
        scan: scan(folder, skip),
        kept: BTreeSet::new(),
        copies: copies_path(desktop_dir, sandbox),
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
    if !sandbox.is_empty() {
        let _ = std::fs::remove_dir_all(copies_path(desktop_dir, sandbox));
    }
}

/// [`compare`] with what is there now, but for the top-level folders `skip`.
fn differences(base: &Baseline, skip: &[String]) -> Vec<(&'static str, String, Option<u64>)> {
    let now = scan(&base.folder, skip);
    let mut all: Vec<_> = compare(&base.scan, &now)
        .into_iter()
        .map(|(status, path)| {
            let at = now
                .files
                .get(&path)
                .and_then(|(_, m)| u64::try_from(*m).ok());
            (status, path, at)
        })
        .collect();
    all.retain(|(_, path, _)| {
        let top = path.split_once('/').map(|(top, _)| top);
        !top.is_some_and(|top| skip.iter().any(|s| s == top))
    });
    all
}

/// The panel's list for a Folder pane: what changed since `base`, a new
/// text file with its line count. `skip`: top-level folders to leave out.
pub fn changed_files(base: &Baseline, skip: &[String]) -> Vec<ChangedFile> {
    // A listing works out at most this many diffs, in this long; past it a
    // changed file has no counts (the file view still has its diff).
    let started = std::time::Instant::now();
    let mut diffs = 0usize;
    differences(base, skip)
        .into_iter()
        .map(|(status, path, changed_ms)| {
            let now = || crate::commands::workspace::read_untracked(&base.folder, &path);
            let lines = |t: String| u32::try_from(t.lines().count()).unwrap_or(u32::MAX);
            let (added, removed) = match status {
                "A" => match now().map(lines) {
                    Some(n) => (Some(n), Some(0)),
                    None => (None, None),
                },
                "D" => match earlier(base, &path).map(lines) {
                    Some(n) => (Some(0), Some(n)),
                    None => (None, None),
                },
                _ if diffs >= DIFF_FILES || started.elapsed() > DIFF_TIME => (None, None),
                _ => match (earlier(base, &path), now()) {
                    (Some(old), Some(new)) => {
                        diffs += 1;
                        let c =
                            crate::line_diff::counts_until(&old, &new, Some(started + DIFF_TIME));
                        c.map_or((None, None), |(a, r)| (Some(a), Some(r)))
                    }
                    _ => (None, None),
                },
            };
            ChangedFile {
                status: status.to_string(),
                added,
                removed,
                changed_ms,
                path,
            }
        })
        .collect()
}

/// What the file view says over a changed file: no earlier copy was kept.
pub const NO_EARLIER_COPY: &str = "No earlier copy to compare with.";

/// One changed file of a folder for the file view (only a listed path is
/// read, by handle): a new file all added; a changed one against its earlier
/// copy, else as it is now with [`NO_EARLIER_COPY`]; a deleted one its old
/// lines, else [`DELETED_NOTE`].
pub fn file_view(
    base: &Baseline,
    path: &str,
    skip: &[String],
    whole: bool,
) -> Result<FileView, ApiError> {
    let files = changed_files(base, skip);
    let file = file_view::listed(&files, path)?;
    let read = || file_view::read_file(&base.folder, path, file_view::MAX_READ);
    let old = earlier(base, path);
    Ok(match file.status.as_str() {
        "D" => match old {
            Some(old) => FileView::of(file, file_view::all_as('-', old.as_bytes())),
            None => FileView::of(
                file,
                FileContent::Nothing {
                    why: DELETED_NOTE.to_string(),
                },
            ),
        },
        "A" => {
            let (size, bytes) = read()?;
            FileView::of(file, file_view::bytes_as('+', size, bytes))
        }
        _ => {
            let (size, bytes) = read()?;
            let text = bytes
                .as_deref()
                .filter(|b| !b.contains(&0) && file_view::picture_type(b).is_none())
                .map(String::from_utf8_lossy);
            if let (Some(old), Some(new)) = (&old, &text) {
                if let Some(content) = crate::line_diff::view(old, new, whole) {
                    return Ok(FileView::of(file, content));
                }
            }
            let mut view = FileView::of(file, file_view::bytes_as(' ', size, bytes));
            view.note = Some(NO_EARLIER_COPY.to_string());
            view
        }
    })
}

#[cfg(test)]
#[path = "folder_changes_tests.rs"]
mod tests;
