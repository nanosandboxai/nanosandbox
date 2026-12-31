//! Git in a folder of the user's that a sandbox works in directly.
//!
//! The agent can write the folder's `.git`, so its settings and hooks never run
//! on the host, and what decides where commits go is noted before the sandbox
//! first starts ([`note`]): for each repository in the folder its `origin`, its
//! default branch, and where the checked-out branch left that one, in
//! `$NANOSB_HOME/desktop/folder-git/<sandbox>.json` until the sandbox is
//! removed. The changes are read as a clone's are. A push takes the commits to a
//! bare repository of the app's own first (`folder-git-repos/<sandbox>/`, copied
//! when a pull request is first asked for) and goes from there, with the user's
//! own git and credentials, to the noted address, whatever the folder says by
//! then.

use std::path::{Path, PathBuf};

use nanosb_host::gitcmd::{At, UserRepo};
use sandbox::folder_repo::{Agreed, Start, Take, Taken};
use serde::{Deserialize, Serialize};

use crate::branch_changes as bc;
use crate::error::{ApiError, ApiErrorCode};
use crate::folder_first::{self, Doubt};

pub(crate) const DIR: &str = "folder-git";
const REPOS_DIR: &str = "folder-git-repos";
/// The most repositories looked for in a folder.
const MAX_REPOS: usize = 100;
/// Where the app's own repository keeps what the dialog shows.
pub const SEEN: &str = "refs/nanosb/seen";

/// Why a push or Create PR can't run for a repository whose start was never noted.
pub const NOT_NOTED: &str = "Only for sandboxes created with this version or later";

/// A repository in a folder, as noted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Noted {
    /// Its path in the folder, `""` when it is the folder.
    pub repo: String,
    /// `None`: git is not used for it, see `problem`.
    pub start: Option<Start>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// `<sandbox>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub version: u32,
    pub folder: PathBuf,
    pub repos: Vec<Noted>,
}

/// A folder's repository, and where the app takes its commits.
#[derive(Debug, Clone)]
pub struct FolderRepo {
    pub start: Start,
    own: PathBuf,
    /// The app's data folder.
    desktop: PathBuf,
}

fn file(desktop: &Path, sandbox: &str) -> PathBuf {
    nanosb_protocol::dir_of(&desktop.join(DIR), &format!("{sandbox}.json"))
}

/// The repositories in `folder`: itself, else its folders that are one (never
/// through a link, none with a name that starts with a dot).
pub fn repositories(folder: &Path) -> Vec<(String, PathBuf)> {
    let is_one = |p: &Path| p.join(".git").symlink_metadata().is_ok();
    if is_one(folder) {
        return vec![(String::new(), folder.to_path_buf())];
    }
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut out: Vec<_> = entries
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())))
        .filter(|(name, path)| !name.starts_with('.') && is_one(path))
        .collect();
    out.sort();
    out.truncate(MAX_REPOS);
    out
}

/// Note what `folder` is before `sandbox` has it (each of several folders has a name of
/// its own here, [`crate::sources::record_name`]). Not for a sandbox that is
/// there already (`sandboxes`: where they are), or is created `again` (a recreate,
/// a retry, which may have removed what was left of it): its agent had the
/// folder, so what was noted then stands, and nothing is noted later.
pub fn note(desktop: &Path, sandboxes: &Path, sandbox: &str, folder: &Path, again: bool) {
    let there = nanosb_protocol::dir_of(sandboxes, sandbox)
        .symlink_metadata()
        .is_ok();
    if again || there || noted(desktop, sandbox, folder).is_some() {
        return;
    }
    forget(desktop, sandbox);
    let one = |(repo, path): (String, PathBuf)| {
        let start = Start::of(folder, &path).and_then(|start| {
            // As the panel will do it: what git can't read now stays a list of
            // files.
            let files = bc::branch_files(&start.place, &start.base);
            files.map(|_| start).map_err(|e| e.message)
        });
        match start {
            Ok(start) => Noted {
                repo,
                start: Some(start),
                problem: None,
            },
            Err(why) => Noted {
                repo,
                start: None,
                problem: Some(why),
            },
        }
    };
    let record = Record {
        version: 1,
        folder: folder.to_path_buf(),
        repos: repositories(folder).into_iter().map(one).collect(),
    };
    let starts: Vec<&Start> = record
        .repos
        .iter()
        .filter_map(|r| r.start.as_ref())
        .collect();
    crate::folder_first::note(desktop, sandbox, folder, &starts);
    let written = serde_json::to_vec(&record)
        .map_err(std::io::Error::other)
        .and_then(|b| crate::sandbox_skills::write_atomic_mode(&file(desktop, sandbox), &b, 0o600));
    if let Err(e) = written {
        eprintln!(
            "nanosb-desktop: the repositories in the folder of {sandbox} were not noted: {e}"
        );
    }
}

/// Where the app's repository `name` for `sandbox` is.
pub fn own_repository(desktop: &Path, sandbox: &str, name: &str) -> PathBuf {
    let dir = nanosb_protocol::dir_of(&desktop.join(REPOS_DIR), sandbox);
    dir.join(format!("{name}.git"))
}

/// That repository, made if it is not there ([`UserRepo::of_the_app`]).
pub fn make_own(
    at: &Path,
    origin: &str,
    lfs: &[(String, String)],
    objects: Option<&UserRepo>,
) -> Result<UserRepo, String> {
    let made = (|| {
        crate::persist::refuse_linked_desktop(at)?;
        let dir = at.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        crate::fsio::make_private_dir(dir)
    })();
    made.map_err(|e| format!("a folder for the app's copy: {e}"))?;
    UserRepo::of_the_app(at, origin, lfs, objects)
}

/// What was noted for `sandbox` on `folder`.
pub fn noted(desktop: &Path, sandbox: &str, folder: &Path) -> Option<Record> {
    let file = file(desktop, sandbox);
    crate::persist::refuse_linked_desktop(&file).ok()?;
    let record: Record = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    (record.version == 1 && record.folder == folder).then_some(record)
}

/// The sandbox is gone.
pub fn forget(desktop: &Path, sandbox: &str) {
    let file = file(desktop, sandbox);
    if sandbox.is_empty() || crate::persist::refuse_linked_desktop(&file).is_err() {
        return;
    }
    let _ = std::fs::remove_file(file);
    let _ = std::fs::remove_dir_all(nanosb_protocol::dir_of(&desktop.join(REPOS_DIR), sandbox));
}

/// What is checked out in a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedOut {
    /// `None`: a commit, no branch.
    pub branch: Option<String>,
    /// A name to show for it.
    pub shown: String,
    /// The commit to compare it with.
    pub base: String,
}

impl FolderRepo {
    /// The repository `n` of `sandbox`'s record.
    pub fn new(desktop: &Path, sandbox: &str, n: usize, start: Start) -> Self {
        Self {
            start,
            own: own_repository(desktop, sandbox, &n.to_string()),
            desktop: desktop.to_path_buf(),
        }
    }

    /// The branch, and where it left the default one: as noted, or where
    /// another branch left the history of that.
    pub fn checked_out(&self) -> Result<CheckedOut, ApiError> {
        let git = crate::commands::workspace::open_clone(&self.start.place)?;
        let branch = git.branch().map(str::to_string);
        let shown = branch.clone().unwrap_or_else(|| {
            let id = git.head_id().map(|id| id.to_string()).unwrap_or_default();
            id.chars().take(7).collect()
        });
        let left = bc::git_out(At::Clone(&git), &["merge-base", &self.start.base, "HEAD"])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Ok(CheckedOut {
            branch,
            shown,
            base: left.unwrap_or_else(|| self.start.base.clone()),
        })
    }

    /// Whether what is pushed from `at` needs a branch name of its own: it is
    /// on the default branch, by the record or by what the remote says.
    pub fn needs_a_name(&self, at: &CheckedOut, remotes: Option<&str>) -> bool {
        at.branch
            .as_ref()
            .is_none_or(|b| self.is_default(b, remotes))
    }

    fn is_default(&self, name: &str, remotes: Option<&str>) -> bool {
        name.eq_ignore_ascii_case(&self.start.default_branch)
            || remotes.is_some_and(|r| name.eq_ignore_ascii_case(r))
    }

    /// What to ask the user about before a push ([`folder_first`]).
    pub fn doubts(&self) -> Vec<Doubt> {
        folder_first::doubts(&self.desktop, &self.start)
    }

    pub(crate) fn desktop(&self) -> &Path {
        &self.desktop
    }

    /// They said yes.
    pub fn accept(&self) {
        folder_first::accept(&self.desktop, &self.start);
    }

    /// The app's repository, if it was made.
    pub fn made(&self) -> Option<UserRepo> {
        UserRepo::of(&self.own, None).ok()
    }

    /// The app's repository, made if it is not there.
    pub fn own(&self) -> Result<UserRepo, String> {
        let origin = self.start.origin.as_deref().unwrap_or_default();
        let origin = crate::local_origin::for_another(origin, &self.start.place.tree);
        make_own(&self.own, &origin, &self.start.lfs, None)
    }

    /// Take the commit the folder is on (still `at`) to `name` in the app's
    /// repository, with a commit of what is not committed first (message, name,
    /// e-mail), if it still is what was `agreed` to.
    pub fn take(
        &self,
        at: &CheckedOut,
        name: String,
        commit: Option<(String, String, String)>,
        agreed: Option<Agreed>,
    ) -> Result<(UserRepo, Taken), String> {
        let own = self.own()?;
        let taken = Take {
            clone: None,
            base: self.start.base.clone(),
            agreed,
            place: self.start.place.clone(),
            into: own.path().to_path_buf(),
            name,
            on: at.branch.clone(),
            commit,
        }
        .done()?;
        Ok((own, taken))
    }

    /// The branches a pull request can go to, the default one first: those the
    /// remote had when it was last asked, else the folder's own.
    pub fn bases(&self) -> Vec<String> {
        let first = self.start.default_branch.clone();
        let list = |at: &str| -> Vec<String> {
            let Ok(git) = crate::commands::workspace::open_clone(&self.start.place) else {
                return Vec::new();
            };
            let all = bc::git_out(
                At::Clone(&git),
                &["for-each-ref", "--count=1000", "--format=%(refname)", at],
            );
            let all = all.unwrap_or_default();
            let names = all.lines().filter_map(|r| r.strip_prefix(at));
            names
                .filter(|b| *b != "HEAD" && *b != first && !b.starts_with("nanosb/"))
                .filter(|b| nanosb_host::gitcmd::is_branch_name(b))
                .map(str::to_string)
                .collect()
        };
        let mut out = list("refs/remotes/origin/");
        if out.is_empty() {
            out = list("refs/heads/");
        }
        out.insert(0, first);
        out
    }

    /// The folder's `origin` as it is now, when that is another one than the
    /// noted.
    pub fn other_origin(&self) -> Option<String> {
        sandbox::clone_git::origin_of(&self.start.place)
            .filter(|now| Some(now) != self.start.origin.as_ref())
    }

    /// The name what is pushed from `at` gets: the branch's, or on the default
    /// branch `new`, else the one it was pushed under before (`known`).
    /// `remotes`: the default branch by the remote.
    pub fn name_for(
        &self,
        at: &CheckedOut,
        new: Option<&str>,
        known: Option<&str>,
        remotes: Option<&str>,
    ) -> Result<String, ApiError> {
        let refused = |why: String| ApiError::new(ApiErrorCode::Conflict, why);
        let name = match &at.branch {
            Some(b) if !self.needs_a_name(at, remotes) => b.clone(),
            _ => {
                let name = new.map(str::trim).filter(|n| !n.is_empty()).or(known);
                let name = name.ok_or_else(|| {
                    refused("Branch name: Enter a name for the new branch".to_string())
                })?;
                crate::validation::branch(name)
                    .map_err(|e| refused(format!("Branch name: {e}")))?;
                if self.is_default(name, remotes) {
                    return Err(refused(format!(
                        "Branch name: {name} is the default branch. Choose another name"
                    )));
                }
                name.to_string()
            }
        };
        match nanosb_host::gitcmd::is_branch_name(&name) {
            true => Ok(name),
            false => Err(refused("Not a valid branch name".to_string())),
        }
    }
}

#[cfg(test)]
#[path = "folder_git_tests.rs"]
pub(crate) mod tests;
