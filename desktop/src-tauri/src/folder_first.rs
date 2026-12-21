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

impl First {
    fn of(start: &Start, sure: bool) -> Self {
        Self {
            origin: start.origin.clone(),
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
/// is left; but of `sandbox`.
fn folders_of_others(desktop: &Path, sandbox: &str) -> Vec<PathBuf> {
    #[derive(Deserialize)]
    struct Of {
        folder: PathBuf,
    }
    let own = format!("{sandbox}.json");
    let mut out = Vec::new();
    for dir in [crate::folder_changes::BASELINE_DIR, crate::folder_git::DIR] {
        for file in std::fs::read_dir(desktop.join(dir))
            .into_iter()
            .flatten()
            .flatten()
        {
            if file.file_name() == *own {
                continue;
            }
            let read = std::fs::read(file.path()).ok();
            out.extend(
                read.and_then(|b| serde_json::from_slice::<Of>(&b).ok())
                    .map(|o| o.folder),
            );
        }
    }
    out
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
                .all(|p| !had.iter().any(|f| p.starts_with(f) || f.starts_with(p)));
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
    other(DoubtKind::LfsServer, first.lfs, now.lfs);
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

/// The user said that `start` is right.
pub fn accept(desktop: &Path, start: &Start) {
    change(desktop, |kept| {
        kept.repos.insert(key(start), First::of(start, true));
    });
}
