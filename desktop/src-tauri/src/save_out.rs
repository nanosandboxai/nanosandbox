//! Save to a folder (sketch 3l / 3m): copy a group of a sandbox with no
//! project out of the guest into a folder on this computer.
//!
//! The files come from a fresh listing ([`guest_files`]), each read whole
//! through the protocol's `FsRead` after an `FsStat` that refuses a link or a
//! folder, and stat'ed again afterwards: a file that changed meanwhile is
//! left out and named. They are written with [`Dir`] (no link followed, a
//! name that is already there refused) into a folder beside the destination,
//! which is moved into place at the end, so a stop halfway leaves nothing
//! half done. A destination that has files gets only new ones and, when
//! asked to ([`Mode::Replace`]), those that differ; without that the answer
//! names what differs and nothing is written. Nothing there is ever deleted.
//! Limits: [`MAX_BYTES`], [`MAX_FILES`], [`MAX_FILE`] per file, and the free
//! disk.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use nanosb_client::SandboxClient;
use nanosb_platform::beneath::{Dir, Kind};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::error::{ApiError, ApiErrorCode};
use crate::guest_files::{Found, Listing};
use crate::repos::OTHER_FILES;

/// Why a file that is there and unchanged did not come whole.
pub const OLD_AGENT: &str =
    "the sandbox did not send it whole: restart the sandbox, then save again";

/// The most bytes one save copies.
pub const MAX_BYTES: u64 = 2 << 30;
/// The most files one save copies.
pub const MAX_FILES: usize = 50_000;
/// The largest file copied (it is read in one piece).
pub const MAX_FILE: u64 = 256 << 20;
/// Free space kept beyond what is copied.
const SPARE: u64 = 64 << 20;

/// A file that was not copied, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct Skipped {
    pub path: String,
    pub why: String,
}

/// What a save did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SaveResult {
    /// The folder the files are in.
    pub dest: String,
    /// Files written (new, or replaced).
    pub saved: u32,
    /// Files that were there already, the same.
    pub same: u32,
    pub skipped: Vec<Skipped>,
    /// The destination has these files, different: nothing was written.
    pub differs: Vec<String>,
    /// Hidden and generated folders and files that were not copied.
    pub left_out: Vec<String>,
    /// Said beside it: a folder of that name was there, so it got another.
    pub note: Option<String>,
}

/// The folder a group is saved as: its own name, the sandbox's for the files
/// directly in the home.
pub fn folder_name(sandbox: &str, group: &str) -> String {
    match group {
        OTHER_FILES | "" => format!("{sandbox} files"),
        g => g.to_string(),
    }
}

/// Why this computer can't hold `name`, or `None`.
pub fn unfit(name: &str) -> Option<&'static str> {
    if cfg!(windows) {
        let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
        let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
            || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.len() == 4
                && stem.as_bytes()[3].is_ascii_digit());
        if reserved {
            return Some("a name Windows keeps for itself");
        }
        if name.ends_with('.') || name.ends_with(' ') {
            return Some("a name that ends in a dot or a space");
        }
        if name
            .chars()
            .any(|c| c < ' ' || matches!(c, '<' | '>' | ':' | '"' | '\\' | '|' | '?' | '*'))
        {
            return Some("a character Windows doesn't allow in a name");
        }
    }
    None
}

/// The files of `group` in `listing`.
pub fn of_group<'a>(listing: &'a Listing, group: &str) -> Vec<&'a Found> {
    listing
        .files
        .iter()
        .filter(|f| match f.path.split_once('/') {
            Some((top, _)) => top == group,
            None => group == OTHER_FILES,
        })
        .collect()
}

/// The path of `f` inside the saved folder.
fn inside(f: &Found, group: &str) -> String {
    match group {
        OTHER_FILES => f.path.clone(),
        g => f.path[g.len() + 1..].to_string(),
    }
}

/// Where the guest's bytes come from (the protocol, or a test's files).
pub trait Source {
    /// Kind, size, change time and whether it may run.
    fn stat(&self, path: &str) -> Result<Stat, String>;
    /// Its first `size` bytes (its whole content, by its stat).
    fn read(&self, path: &str, size: u64) -> Result<Vec<u8>, String>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    pub file: bool,
    pub size: u64,
    pub modified_ms: Option<u64>,
    pub exec: bool,
}

/// The guest, through the runtime.
pub struct Guest<'a> {
    pub client: &'a SandboxClient,
    pub sandbox: &'a str,
}

impl Source for Guest<'_> {
    fn stat(&self, path: &str) -> Result<Stat, String> {
        let s = self
            .client
            .sandbox(self.sandbox.to_string())
            .fs_stat(path)
            .map_err(|e| e.to_string())?;
        Ok(Stat {
            file: !s.is_dir && !s.is_symlink,
            size: s.size,
            modified_ms: s.modified_ms,
            exec: s.mode.is_some_and(|m| m & 0o111 != 0),
        })
    }

    fn read(&self, path: &str, size: u64) -> Result<Vec<u8>, String> {
        // Exactly its size: an older guest agent answers nothing to a range
        // past the end of the file.
        self.client
            .sandbox(self.sandbox.to_string())
            .fs_read_range(path, 0, size)
            .map_err(|e| e.to_string())
    }
}

/// Progress: bytes copied of all.
pub type Progress<'a> = dyn Fn(u64, u64) + 'a;

/// What a group's saved copy was: each file's size and change time, to tell
/// later whether it changed since.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    pub dest: String,
    pub saved_ms: u64,
    pub files: BTreeMap<String, (u64, u64)>,
    /// The folder the app made ([`identity`]): only that one is written into
    /// again.
    #[serde(default)]
    pub made: Option<Made>,
}

/// Which folder `dir` is: its file id (device and inode; Windows: the
/// volume and the file id from its handle) and its birth time, never through
/// a link.
pub fn identity(dir: &Path) -> Option<Made> {
    let m = std::fs::symlink_metadata(dir).ok()?;
    if !m.is_dir() {
        return None;
    }
    let (volume, id) = nanosb_platform::fs::path_file_id(dir).ok()?;
    let born = m
        .created()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos() as u64);
    Some(Made { volume, id, born })
}

/// What [`identity`] tells of a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Made {
    pub volume: u64,
    pub id: [u8; 16],
    pub born: u64,
}

/// Whether `group` is a group a listing can have: one plain, visible name,
/// or [`OTHER_FILES`].
pub fn valid_group(group: &str) -> bool {
    group == OTHER_FILES
        || (!group.is_empty()
            && !group.starts_with('.')
            && !group.contains(['/', '\\', '\0'])
            && unfit(group).is_none())
}

/// Where in `parent` the folder `name` is written: a new folder, or the one
/// the app made the last time (`previous`); a folder of that name of any
/// other origin gets `<name> 2`, `<name> 3` …. The name, and whether it is
/// there already (the app's own).
fn destination(
    top: &Dir,
    parent: &Path,
    name: &str,
    previous: Option<&Saved>,
) -> Option<(String, bool)> {
    for n in 1..=100 {
        let candidate = match n {
            1 => name.to_string(),
            n => format!("{name} {n}"),
        };
        match top.kind(&candidate) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some((candidate, false)),
            Ok(Kind::Dir) => {
                let path = parent.join(&candidate);
                let ours = previous.is_some_and(|p| {
                    Path::new(&p.dest) == path && p.made.is_some() && p.made == identity(&path)
                });
                if ours {
                    return Some((candidate, true));
                }
            }
            _ => {}
        }
    }
    None
}

/// Copy `files` (under the guest `home`) of `group` into `parent`, as the
/// folder [`folder_name`].
#[allow(clippy::too_many_arguments)]
pub fn save(
    from: &dyn Source,
    home: &str,
    sandbox: &str,
    group: &str,
    files: &[&Found],
    parent: &Path,
    previous: Option<&Saved>,
    agreed: &[String],
    budget: u64,
    cancel: &AtomicBool,
    progress: &Progress<'_>,
) -> Result<(SaveResult, Saved), ApiError> {
    let conflict = |m: String| ApiError::new(ApiErrorCode::Conflict, m);
    if files.len() > MAX_FILES {
        return Err(conflict(format!(
            "More than {MAX_FILES} files: copy them from the sandbox another way."
        )));
    }
    // What the guest says first; each file's own size is checked again below.
    let total: u64 = files
        .iter()
        .filter_map(|f| f.size)
        .fold(0u64, u64::saturating_add);
    if total > budget {
        return Err(conflict(
            "More than 2 GB: copy them from the sandbox another way.".into(),
        ));
    }
    if let Some(free) = nanosb_platform::sys::disk_free_bytes(parent) {
        if free < total.saturating_add(SPARE) {
            return Err(conflict(format!(
                "Not enough free disk in {}: {} MB are needed.",
                parent.display(),
                total.saturating_add(SPARE) >> 20
            )));
        }
    }
    if !valid_group(group) {
        return Err(conflict(format!(
            "{group} is not a folder of the sandbox's files."
        )));
    }
    let wanted = folder_name(sandbox, group);
    if let Some(why) = unfit(&wanted) {
        return Err(conflict(format!("{wanted} can't be a folder here: {why}.")));
    }
    let top = Dir::open(parent).map_err(|e| conflict(format!("{}: {e}", parent.display())))?;
    let (name, _) = destination(&top, parent, &wanted, previous).ok_or_else(|| {
        conflict(format!(
            "{wanted} and 99 more names are taken in {}.",
            parent.display()
        ))
    })?;
    let staging = format!(".{name}.saving-{}", std::process::id());
    let _ = std::fs::remove_dir_all(parent.join(&staging));
    let stage = top
        .make_dir(&staging)
        .map_err(|e| conflict(format!("Can't write in {}: {e}", parent.display())))?;
    // The staging folder's handle goes first: Windows can neither rename
    // nor remove a folder a `Dir` holds open.
    let cleanup = |stage: Dir| {
        drop(stage);
        let _ = std::fs::remove_dir_all(parent.join(&staging));
    };
    let mut out = SaveResult {
        dest: parent.join(&name).display().to_string(),
        saved: 0,
        same: 0,
        skipped: Vec::new(),
        differs: Vec::new(),
        left_out: Vec::new(),
        note: (name != wanted)
            .then(|| format!("A folder named {wanted} was there already: saved as {name}.")),
    };
    let mut record = Saved {
        dest: out.dest.clone(),
        saved_ms: now_ms(),
        files: BTreeMap::new(),
        made: None,
    };
    let mut written: Vec<String> = Vec::new();
    let mut done = 0u64;
    let home = home.trim_end_matches('/');
    for f in files {
        if cancel.load(Ordering::Relaxed) {
            cleanup(stage);
            return Err(conflict("Cancelled: nothing was saved.".into()));
        }
        let rel = inside(f, group);
        let skip = |why: &str| Skipped {
            path: f.path.clone(),
            why: why.to_string(),
        };
        if rel.split('/').any(|c| c.is_empty() || c.starts_with('.')) {
            out.skipped.push(skip("hidden: not copied"));
            continue;
        }
        if let Some(why) = rel.split('/').find_map(unfit) {
            out.skipped.push(skip(why));
            continue;
        }
        let full = format!("{home}/{}", f.path);
        let before = match from.stat(&full) {
            Ok(s) if s.file => s,
            Ok(_) => {
                out.skipped.push(skip("a link or a folder now: not copied"));
                continue;
            }
            Err(e) => {
                out.skipped.push(skip(&format!("can't be read: {e}")));
                continue;
            }
        };
        if before.size > MAX_FILE {
            out.skipped.push(skip("larger than 256 MB: not copied"));
            continue;
        }
        // By the sizes the files have now, not those the listing said.
        if done.checked_add(before.size).is_none_or(|n| n > budget) {
            cleanup(stage);
            return Err(conflict(
                "More than 2 GB: copy them from the sandbox another way.".into(),
            ));
        }
        let free = nanosb_platform::sys::disk_free_bytes(parent);
        if free.is_some_and(|free| free < before.size.saturating_add(SPARE)) {
            cleanup(stage);
            return Err(conflict(format!(
                "Not enough free disk in {}: nothing was saved.",
                parent.display()
            )));
        }
        let bytes = match from.read(&full, before.size) {
            Ok(b) => b,
            Err(e) => {
                out.skipped.push(skip(&format!("can't be read: {e}")));
                continue;
            }
        };
        let after = from.stat(&full).ok();
        if after != Some(before) {
            out.skipped
                .push(skip("changed while it was copied: save again"));
            continue;
        }
        // The same file, yet not all of it came: the sandbox's agent is older
        // than the app.
        if bytes.len() as u64 != before.size {
            out.skipped.push(skip(OLD_AGENT));
            continue;
        }
        match write(&stage, &rel, &bytes) {
            Ok(()) => {
                written.push(rel);
                record.files.insert(
                    f.path.clone(),
                    (before.size, before.modified_ms.unwrap_or(0) / 1000),
                );
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => out
                .skipped
                .push(skip("another name is the same one on this computer")),
            Err(e) => {
                cleanup(stage);
                return Err(conflict(format!("Not saved: {e}")));
            }
        }
        done += before.size;
        progress(done, total);
    }
    // In place: the whole folder at once, or file by file into one that is there.
    match top.kind(&name) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            drop(stage);
            top.rename(&staging, &name)
                .map_err(|e| conflict(format!("Not saved: {e}")))?;
            out.saved = written.len() as u32;
            record.made = identity(&parent.join(&name));
        }
        Ok(Kind::Dir) => {
            let there = top
                .dir(&name)
                .map_err(|e| conflict(format!("Not saved: {e}")))?;
            let mut new = Vec::new();
            for rel in &written {
                match compare(&stage, &there, rel) {
                    Ok(Same::Yes) => out.same += 1,
                    Ok(Same::Missing) => new.push(rel.clone()),
                    Ok(Same::Differs) => out.differs.push(rel.clone()),
                    Err(e) => out.skipped.push(Skipped {
                        path: rel.clone(),
                        why: format!("its copy there can't be read: {e}"),
                    }),
                }
            }
            // Only what the user agreed to is replaced.
            if out.differs.iter().any(|d| !agreed.contains(d)) {
                cleanup(stage);
                out.same = 0;
                return Ok((out, record));
            }
            record.made = previous.and_then(|p| p.made);
            let replace = std::mem::take(&mut out.differs);
            for rel in new.into_iter().chain(replace) {
                let bytes =
                    read_rel(&stage, &rel).map_err(|e| conflict(format!("Not saved: {e}")))?;
                put(&there, &rel, &bytes).map_err(|e| conflict(format!("Not saved: {e}")))?;
                out.saved += 1;
            }
            cleanup(stage);
        }
        Ok(_) => {
            cleanup(stage);
            return Err(conflict(format!(
                "{} is there and is not a folder: choose another.",
                parent.join(&name).display()
            )));
        }
        Err(e) => {
            cleanup(stage);
            return Err(conflict(format!("Not saved: {e}")));
        }
    }
    Ok((out, record))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The folder `rel`'s file is in, made below `root` as needed, and its name.
fn folder_of<'a>(root: &Dir, rel: &'a str) -> std::io::Result<(Dir, &'a str)> {
    let mut parts: Vec<&str> = rel.split('/').collect();
    let name = parts.pop().unwrap_or("");
    let mut at = root.walk(Path::new(""))?;
    for p in parts {
        at = at.make_dir(p)?;
    }
    Ok((at, name))
}

/// A new file `rel` below `root` (never executable: the user decides that).
fn write(root: &Dir, rel: &str, bytes: &[u8]) -> std::io::Result<()> {
    let (dir, name) = folder_of(root, rel)?;
    dir.create(name, bytes)
}

/// `rel` below `root`, new or over what was there (by a rename in its folder).
fn put(root: &Dir, rel: &str, bytes: &[u8]) -> std::io::Result<()> {
    let (dir, name) = folder_of(root, rel)?;
    let tmp = format!(".{name}.saving-{}", std::process::id());
    let _ = dir.remove(&tmp);
    dir.create(&tmp, bytes)?;
    dir.rename(&tmp, name)
}

fn read_rel(root: &Dir, rel: &str) -> std::io::Result<Vec<u8>> {
    let dir = root.walk(Path::new(rel).parent().unwrap_or(Path::new("")))?;
    let name = Path::new(rel).file_name().unwrap_or(OsStr::new(""));
    dir.read(name, MAX_FILE)
}

enum Same {
    Yes,
    Missing,
    Differs,
}

fn compare(stage: &Dir, there: &Dir, rel: &str) -> std::io::Result<Same> {
    let parent = Path::new(rel).parent().unwrap_or(Path::new(""));
    let name = Path::new(rel).file_name().unwrap_or(OsStr::new(""));
    let dir = match there.walk(parent) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Same::Missing),
        Err(e) => return Err(e),
    };
    match dir.kind(name) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Same::Missing),
        Err(e) => return Err(e),
        Ok(Kind::File { .. }) => {}
        // A link or a folder of that name: it is not replaced.
        Ok(_) => return Ok(Same::Differs),
    }
    let theirs = dir.read(name, MAX_FILE)?;
    let ours = read_rel(stage, rel)?;
    Ok(if theirs == ours {
        Same::Yes
    } else {
        Same::Differs
    })
}

// ── what was saved, kept with the sandbox ──────────────────────────────────

#[derive(Debug, Default, Serialize, Deserialize)]
struct Record {
    version: u32,
    groups: BTreeMap<String, Saved>,
}

fn record_path(desktop: &Path, sandbox: &str) -> PathBuf {
    nanosb_protocol::dir_of(&desktop.join("saved-files"), &format!("{sandbox}.json"))
}

fn load(desktop: &Path, sandbox: &str) -> Record {
    std::fs::read(record_path(desktop, sandbox))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Keep that `group` of `sandbox` was saved as `saved`.
pub fn remember(desktop: &Path, sandbox: &str, group: &str, saved: Saved) -> std::io::Result<()> {
    let mut r = load(desktop, sandbox);
    r.version = 1;
    r.groups.insert(group.to_string(), saved);
    let path = record_path(desktop, sandbox);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_vec_pretty(&r).map_err(std::io::Error::other)?;
    crate::sandbox_skills::write_atomic_mode(&path, &text, 0o600)
}

/// Where `group` of `sandbox` was saved last.
pub fn last(desktop: &Path, sandbox: &str, group: &str) -> Option<Saved> {
    load(desktop, sandbox).groups.remove(group)
}

/// Forget what `sandbox` saved (it is removed).
pub fn forget(desktop: &Path, sandbox: &str) {
    let _ = std::fs::remove_file(record_path(desktop, sandbox));
}

/// Whether `files` of a group are not all in `saved` as they are now.
pub fn changed_since(saved: Option<&Saved>, files: &[&Found]) -> bool {
    let Some(saved) = saved else { return true };
    files.iter().any(|f| {
        saved.files.get(&f.path) != Some(&(f.size.unwrap_or(u64::MAX), f.mtime.unwrap_or(0)))
    })
}

/// The groups of `listing` with files that were never saved or changed since.
pub fn unsaved(desktop: &Path, sandbox: &str, listing: &Listing) -> Vec<String> {
    let record = load(desktop, sandbox);
    let mut groups: HashMap<String, Vec<&Found>> = HashMap::new();
    for f in &listing.files {
        let top = f.path.split_once('/').map_or(OTHER_FILES, |(t, _)| t);
        groups.entry(top.to_string()).or_default().push(f);
    }
    let mut out: Vec<String> = groups
        .into_iter()
        .filter(|(g, files)| changed_since(record.groups.get(g), files))
        .map(|(g, _)| g)
        .collect();
    out.sort();
    out
}

/// A sandbox with files only in it, before it is removed (3n / 3n′).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct UnsavedFiles {
    pub sandbox: String,
    /// Its groups with files never saved or changed since: name and file count.
    pub groups: Vec<UnsavedGroup>,
    /// It could not be asked (stopped, or no answer in 5 s): its files may be lost.
    pub unknown: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct UnsavedGroup {
    pub group: String,
    pub name: String,
    pub files: u32,
}

/// What a remove of `sandbox` loses, from its `listing` (none: not known).
pub fn unsaved_of(
    desktop: &Path,
    sandbox: &str,
    listing: Option<&Listing>,
) -> Option<UnsavedFiles> {
    let Some(listing) = listing else {
        return Some(UnsavedFiles {
            sandbox: sandbox.to_string(),
            groups: Vec::new(),
            unknown: true,
        });
    };
    let groups: Vec<UnsavedGroup> = unsaved(desktop, sandbox, listing)
        .into_iter()
        .map(|g| UnsavedGroup {
            files: of_group(listing, &g).len() as u32,
            name: match g.as_str() {
                OTHER_FILES => crate::repos::OTHER_NAME.to_string(),
                _ => g.clone(),
            },
            group: g,
        })
        .collect();
    (!groups.is_empty()).then(|| UnsavedFiles {
        sandbox: sandbox.to_string(),
        groups,
        unknown: false,
    })
}

#[cfg(test)]
#[path = "save_out_tests.rs"]
mod tests;
