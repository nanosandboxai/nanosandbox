//! What a folder's repositories were before any sandbox had them.
//!
//! A sandbox's record ([`crate::folder_git`]) is as good as the folder at that
//! moment, and a folder that had a sandbox before may say what that one's agent
//! wrote. So the first record of each repository is kept, for good, in
//! `$NANOSB_HOME/desktop/folder-first.json`, and Create PR asks when a later one
//! differs, or when there was a sandbox and no first record ([`doubts`]). What
//! the user says yes to is the one to compare with from then on ([`accept`]).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use nanosb_platform::path::is_in;
use sandbox::folder_repo::Start;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

const FILE: &str = "folder-first.json";

/// What Create PR asks about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum DoubtKind {
    /// The address it is pushed to is another one than before.
    Address,
    /// The server for files in Git LFS is.
    LfsServer,
    DefaultBranch,
    /// The folder had a sandbox, and nothing was noted before that.
    NoEarlierRecord,
    /// A branch of this name is on GitHub, and this app did not push it.
    BranchExists,
    /// The repository a sandbox's clone was made of was in a folder that a
    /// sandbox worked in directly: its settings and hooks may be that agent's.
    FolderHadSandbox,
}

/// One such thing, to be shown side by side and ticked.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct Doubt {
    pub kind: DoubtKind,
    /// Null: there was none, or it is not known.
    pub before: Option<String>,
    pub now: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct First {
    origin: Option<String>,
    /// Where the contents of files in Git LFS go, each setting.
    #[serde(default)]
    lfs_set: Vec<(String, String)>,
    lfs: Option<String>,
    default_branch: String,
    /// No sandbox had it before, or the user said that it is right.
    sure: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Kept {
    version: u32,
    /// Every folder a sandbox had.
    folders: Vec<PathBuf>,
    /// By the git directory: its worktrees have the same settings.
    repos: BTreeMap<String, First>,
}

/// Where the contents of files in Git LFS go, as git-lfs chooses it; `None`: to
/// the remote's own server.
pub fn lfs_server(set: &[(String, String)]) -> Option<String> {
    let names = [
        "lfs.pushurl",
        "lfs.url",
        "remote.origin.lfspushurl",
        "remote.origin.lfsurl",
    ];
    let one = |name: &str| set.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone());
    names.into_iter().find_map(one)
}

/// Every setting that names an LFS server, sorted.
fn lfs_settings(set: &[(String, String)]) -> Vec<(String, String)> {
    let mut all = set.to_vec();
    all.sort();
    all
}

/// Them as they are shown.
fn lfs_text(set: &[(String, String)]) -> Option<String> {
    let all = set
        .iter()
        .map(|(n, v)| format!("{n} = {}", crate::pull_request::without_secrets(v)));
    let all: Vec<String> = all.collect();
    (!all.is_empty()).then(|| all.join("; "))
}

impl First {
    fn of(start: &Start, sure: bool) -> Self {
        Self {
            origin: start.origin.clone(),
            lfs_set: lfs_settings(&start.lfs),
            lfs: lfs_server(&start.lfs),
            default_branch: start.default_branch.clone(),
            sure,
        }
    }
}

fn git_dir(start: &Start) -> PathBuf {
    match &start.place.git {
        Some(at) => at.under.join(&at.common),
        None => start.place.tree.join(".git"),
    }
}

fn key(start: &Start) -> String {
    // (Joined with nothing, a path ends with a separator.)
    let dir: PathBuf = git_dir(start).components().collect();
    dir.to_string_lossy().into_owned()
}

fn real(path: &Path) -> PathBuf {
    let real = path.canonicalize();
    real.map_or_else(
        |_| path.to_path_buf(),
        |p| nanosb_platform::path::simplify(&p),
    )
}

/// `Err`: there is one that can't be read, so nothing is known.
fn load(desktop: &Path) -> Result<Kept, String> {
    let file = desktop.join(FILE);
    crate::persist::refuse_linked_desktop(&file).map_err(|e| e.to_string())?;
    match std::fs::read(&file) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Kept::default()),
        Err(e) => Err(e.to_string()),
    }
}

fn change(desktop: &Path, by: impl FnOnce(&mut Kept)) {
    let done = (|| -> Result<(), String> {
        let _one = nanosb_host::lock::lock_exclusive(&desktop.join(format!("{FILE}.lock")))
            .map_err(|e| e.to_string())?;
        let mut kept = load(desktop)?;
        by(&mut kept);
        kept.version = 1;
        let bytes = serde_json::to_vec(&kept).map_err(|e| e.to_string())?;
        crate::sandbox_skills::write_atomic_mode(&desktop.join(FILE), &bytes, 0o600)
            .map_err(|e| e.to_string())
    })();
    // (What is not kept is asked about.)
    if let Err(e) = done {
        eprintln!("nanosb-desktop: {FILE} was not changed: {e}");
    }
}

/// The folders of sandboxes from before this file, as far as something of them
/// is left, of the app's and of others (the command line, the terminal app):
/// what their configs name, and the projects the app was used with; but of
/// `sandbox`.
fn folders_of_others(desktop: &Path, sandbox: &str) -> Vec<PathBuf> {
    let sandboxes = nanosb_host::supervisor::sandboxes_root();
    let home = crate::fsio::home_var().map(PathBuf::from);
    let users_folders = |p: &Path| {
        let nanosb = nanosb_host::supervisor::nanosb_home();
        home.as_ref().is_some_and(|h| p.starts_with(h) && p != h) && !p.starts_with(&nanosb)
    };
    let mut out: Vec<PathBuf> = nanosb_host::clone_ops::sandbox_config_texts(&sandboxes)
        .iter()
        .flat_map(|text| folders_in(text, &users_folders))
        .collect();
    let recent = desktop.join("recent.json");
    out.extend(
        crate::recent::read(&recent)
            .into_iter()
            .map(|r| r.path.into()),
    );
    // (One that can't be read says nothing here.)
    let records = folders_of_records(desktop).unwrap_or_default();
    let others = records.into_iter().filter(|(name, _)| name != sandbox);
    out.extend(others.map(|(_, folder)| folder));
    out
}

/// What a sandbox's config names as host folders: every string in it that is a
/// full path to a folder.
/// `users`: whether a path is one of the user's folders (in their home, none of
/// the app's).
pub(crate) fn folders_in(text: &str, users: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    // (The config files are one JSON document each, one after the other.)
    let all = serde_json::Deserializer::from_str(text).into_iter::<serde_json::Value>();
    let mut todo: Vec<serde_json::Value> = all.flatten().collect();
    while let Some(v) = todo.pop() {
        match v {
            serde_json::Value::String(s) if Path::new(&s).is_absolute() => {
                let p = PathBuf::from(s);
                if users(&p) && p.is_dir() {
                    out.push(p);
                }
            }
            serde_json::Value::Array(a) => todo.extend(a),
            serde_json::Value::Object(o) => todo.extend(o.into_iter().map(|(_, v)| v)),
            _ => {}
        }
    }
    out
}

/// The folders of the app's sandboxes by their records, which go with them: the
/// sandbox and its folder. `Err`: one can't be read.
pub(crate) fn folders_of_records(desktop: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    #[derive(Deserialize)]
    struct Of {
        folder: PathBuf,
    }
    let mut out = Vec::new();
    for dir in [crate::folder_changes::BASELINE_DIR, crate::folder_git::DIR] {
        let dir = desktop.join(dir);
        let failed = |at: &Path, e: &dyn std::fmt::Display| format!("{}: {e}", at.display());
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(failed(&dir, &e)),
        };
        for entry in entries {
            let file = entry.map_err(|e| failed(&dir, &e))?.path();
            if file.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let name = file.file_stem().unwrap_or_default().to_string_lossy();
            let read = std::fs::read(&file).map_err(|e| failed(&file, &e))?;
            let of: Of = serde_json::from_slice(&read).map_err(|e| failed(&file, &e))?;
            out.push((name.into_owned(), of.folder));
        }
    }
    Ok(out)
}

/// Every folder a sandbox of the app's ever worked in directly. `Err`: it is not
/// known.
pub(crate) fn folders_ever(desktop: &Path) -> Result<Vec<PathBuf>, String> {
    Ok(load(desktop)?.folders)
}

/// `sandbox` gets `folder`, with the repositories `starts` in it.
pub fn note(desktop: &Path, sandbox: &str, folder: &Path, starts: &[&Start]) {
    let folder = real(folder);
    let mut had: Vec<PathBuf> = folders_of_others(desktop, sandbox);
    had.iter_mut().for_each(|f| *f = real(f));
    change(desktop, |kept| {
        had.extend(kept.folders.iter().cloned());
        for start in starts {
            let sure = [start.place.tree.clone(), git_dir(start)]
                .iter()
                .all(|p| !had.iter().any(|f| is_in(p, f) || is_in(f, p)));
            kept.repos
                .entry(key(start))
                .or_insert_with(|| First::of(start, sure));
        }
        if !kept.folders.contains(&folder) {
            kept.folders.push(folder);
        }
    });
}

/// What to ask about `start` before anything is pushed.
pub fn doubts(desktop: &Path, start: &Start) -> Vec<Doubt> {
    let now = First::of(start, true);
    let unknown = Doubt {
        kind: DoubtKind::NoEarlierRecord,
        before: None,
        now: now.origin.clone(),
    };
    let first = load(desktop)
        .ok()
        .and_then(|k| k.repos.get(&key(start)).cloned());
    let Some(first) = first else {
        return vec![unknown];
    };
    let mut out = Vec::new();
    let mut other = |kind, before: Option<String>, now: Option<String>| {
        if before != now {
            out.push(Doubt { kind, before, now });
        }
    };
    other(DoubtKind::Address, first.origin, now.origin);
    // (Older records have only the one that is used.)
    match first.lfs_set.is_empty() && first.lfs.is_some() {
        true => other(DoubtKind::LfsServer, first.lfs, now.lfs),
        false => other(
            DoubtKind::LfsServer,
            lfs_text(&first.lfs_set),
            lfs_text(&now.lfs_set),
        ),
    }
    other(
        DoubtKind::DefaultBranch,
        Some(first.default_branch),
        Some(now.default_branch),
    );
    if !first.sure {
        out.push(unknown);
    }
    out
}

/// What to ask before a push from the user's repository `source`, in which a
/// clone was made: whether a sandbox had a folder it is in.
pub fn clone_doubts(desktop: &Path, source: &Path) -> Vec<Doubt> {
    let source = real(source);
    let folders = match load(desktop) {
        Ok(kept) => kept.folders,
        // (Not known: asked.)
        Err(_) => vec![source.clone()],
    };
    let had = folders
        .iter()
        .find(|f| is_in(&source, f) || is_in(f, &source));
    had.map(|f| Doubt {
        kind: DoubtKind::FolderHadSandbox,
        before: None,
        now: Some(f.display().to_string()),
    })
    .into_iter()
    .collect()
}

/// The user said that `start` is right.
pub fn accept(desktop: &Path, start: &Start) {
    change(desktop, |kept| {
        kept.repos.insert(key(start), First::of(start, true));
    });
}
