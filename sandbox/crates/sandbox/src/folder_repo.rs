//! A repository of the user's that a sandbox works in directly.
//!
//! It is the user's, but its `.git` is the agent's to write while the sandbox
//! lives, as a clone's is. So what the host must be able to rely on is noted
//! before the sandbox first starts ([`Start`]), everything else is read as in a
//! clone ([`CloneGit`]), and what is pushed is taken to a repository of the
//! app's own first ([`Take`]).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::bring::bring;
use crate::clone_git::{path_of, CloneGit, GitAt, Place};
use crate::clone_worker::Job;
use crate::user_repo::UserRepo;

/// Why nothing can be taken from a shallow clone: libgit2 neither fetches from
/// one nor leaves the notes of where its history ends.
pub const SHALLOW: &str =
    "its history is cut short (a shallow clone). Run git fetch --unshallow in it first";

/// What a repository was before a sandbox had it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Start {
    pub place: Place,
    /// It is an extra git worktree.
    pub worktree: bool,
    /// The address of its `origin`, as it is written in its settings.
    pub origin: Option<String>,
    pub default_branch: String,
    /// `None`: it was on a commit, not on a branch.
    pub branch: Option<String>,
    /// The commit where that left the default branch.
    pub base: String,
    /// Where the user's settings and their own commits send the contents of files
    /// in Git LFS (`lfs.url` and the like); empty: where the commits go.
    #[serde(default)]
    pub lfs: Vec<(String, String)>,
    /// Who commits there.
    pub name: Option<String>,
    pub email: Option<String>,
}

impl Start {
    /// The repository at `tree`, which is `folder` or a folder in it; the
    /// sandbox will have `folder`. `Err`: why the host can't work with it.
    pub fn of(folder: &Path, tree: &Path) -> Result<Self, String> {
        let real = |p: &Path| {
            p.canonicalize()
                .map(|p| nanosb_platform::path::simplify(&p))
                .map_err(|e| format!("{}: {e}", p.display()))
        };
        let own = UserRepo::of(tree, None)?;
        let tree = own.path().to_path_buf();
        let repo = own.open()?;
        let e = |e: git2::Error| e.message().to_string();
        if repo.is_bare() {
            return Err("it has no files of its own".to_string());
        }
        let config = repo.config().and_then(|mut c| c.snapshot()).map_err(e)?;
        if config.get_bool("core.sparseCheckout").unwrap_or(false) {
            return Err("only a part of it is checked out (a sparse checkout)".to_string());
        }
        let text = |name: &str| {
            let value = config.get_string(name).ok()?;
            let value = value.trim();
            let good = !value.is_empty() && !value.chars().any(char::is_control);
            good.then(|| value.to_string())
        };

        let head = match repo.head() {
            Ok(h) => h.peel_to_commit().map_err(e)?.id(),
            Err(x) if x.code() == git2::ErrorCode::UnbornBranch => {
                return Err("it has no commit yet".to_string())
            }
            Err(x) => return Err(e(x)),
        };
        let points_to = |name: &str, below: &str| {
            let r = repo.find_reference(name).ok()?;
            let to = String::from_utf8(r.symbolic_target_bytes()?.to_vec()).ok()?;
            to.strip_prefix(below).map(str::to_string)
        };
        let branch = points_to("HEAD", "refs/heads/");
        let tip = |name: &str| {
            ["refs/remotes/origin/", "refs/heads/"]
                .iter()
                .find_map(|at| repo.find_reference(&format!("{at}{name}")).ok())
                .and_then(|r| r.peel_to_commit().ok())
                .map(|c| c.id())
        };
        let default_branch = points_to("refs/remotes/origin/HEAD", "refs/remotes/origin/")
            .or_else(|| {
                let usual = ["main", "master"].into_iter();
                usual.map(str::to_string).find(|b| tip(b).is_some())
            })
            .or_else(|| branch.clone())
            .ok_or("it is on no branch")?;
        let base = tip(&default_branch)
            .and_then(|tip| repo.merge_base(head, tip).ok())
            .unwrap_or(head);

        let common = real(repo.commondir())?;
        let git = real(repo.path())?;
        let plain = tree.join(".git");
        let in_it = plain.symlink_metadata().is_ok_and(|m| m.is_dir()) && git == plain;
        let place = Place {
            git: match in_it {
                true => None,
                false => {
                    let own = git
                        .strip_prefix(&common)
                        .map_err(|_| "its git directory is in two places".to_string())?;
                    // It says so itself: a `.git` file alone could name any.
                    let back = match own.as_os_str().is_empty() {
                        true => config.get_string("core.worktree").ok(),
                        false => std::fs::read_to_string(git.join("gitdir")).ok(),
                    };
                    let back = back.and_then(|b| real(&git.join(b.trim())).ok());
                    let leads_back = match own.as_os_str().is_empty() {
                        true => back.as_ref() == Some(&tree),
                        false => back.as_ref() == Some(&plain),
                    };
                    if !leads_back {
                        return Err("its git directory belongs to another folder".to_string());
                    }
                    // What is in the sandbox's folder is reached from there, step
                    // by step.
                    let folder = real(folder)?;
                    let (under, rel) = match common.strip_prefix(&folder) {
                        Ok(rel) => (folder.clone(), rel.to_path_buf()),
                        Err(_) => (common.clone(), PathBuf::new()),
                    };
                    Some(GitAt {
                        under,
                        common: rel,
                        own: own.to_path_buf(),
                    })
                }
            },
            tree,
        };
        CloneGit::look_at(&place)?;
        Ok(Self {
            place,
            worktree: repo.is_worktree(),
            origin: text("remote.origin.url"),
            default_branch,
            branch,
            base: base.to_string(),
            lfs: crate::lfs_in::servers(&repo),
            name: text("user.name"),
            email: text("user.email"),
        })
    }
}

/// Take the commit a folder of the user's is on, and what leads to it, to a
/// repository of the app's.
#[derive(Debug, Serialize, Deserialize)]
pub struct Take {
    pub place: Place,
    /// [`UserRepo::of_the_app`].
    pub into: PathBuf,
    /// The ref it gets there.
    pub name: String,
    /// The branch the folder must be on (`None`: on none).
    pub on: Option<String>,
    /// Message, name and e-mail of a commit of what is not committed, which
    /// the folder gets too.
    pub commit: Option<(String, String, String)>,
}

impl Take {
    /// Do it, in a process of its own where there is one.
    pub fn done(self) -> Result<(), String> {
        Job::Take(self).done().into_result().map(|_| ())
    }

    pub(crate) fn here(&self) -> Result<(), String> {
        let into = UserRepo::of(&self.into, Some(&self.place.tree))?;
        if CloneGit::open_at(&self.place)?.repo()?.is_shallow() {
            return Err(SHALLOW.to_string());
        }
        let git = CloneGit::open_at_to_save(&self.place, &into)?;
        if git.branch() != self.on.as_deref() {
            return Err(format!(
                "the folder is on {} now",
                git.branch().unwrap_or("no branch")
            ));
        }
        if let Some((message, name, email)) = &self.commit {
            if let Some(what) = git.in_the_middle_of() {
                return Err(format!(
                    "the folder is in the middle of {what}. Finish it first"
                ));
            }
            refuse_filtered(&git)?;
            git.commit_all(message, name, email)
                .map_err(|e| format!("the uncommitted changes could not be committed: {e}"))?;
        }
        let head = git.repo()?;
        let head = head
            .head()
            .ok()
            .and_then(|h| h.target())
            .ok_or("it has no commit yet")?;
        let target = into.open()?;
        let was = target.refname_to_id(&self.name).ok();
        if was != Some(head) {
            let from = match git.branch() {
                Some(b) => format!("refs/heads/{b}"),
                None => "HEAD".to_string(),
            };
            let _held = bring(&target, &git, &[(from, head)], None)?;
            crate::project::write_ref(&target, &self.name, head, was)?;
        }
        if self.commit.is_some() {
            git.write_back(false)
                .map_err(|e| format!("the folder could not be told of the commit: {e}"))?;
        }
        Ok(())
    }
}

/// `Err` when a file that would be committed is one git stores in another form
/// than it has in the folder (encrypted, say): the programs that do that are
/// not run here, and it would be committed as it is.
fn refuse_filtered(git: &CloneGit) -> Result<(), String> {
    use git2::{AttrCheckFlags, AttrValue};
    let repo = git.repo()?;
    let mut options = git2::StatusOptions::new();
    options
        .include_untracked(true)
        .recurse_untracked_dirs(true)
        .exclude_submodules(true);
    let changed = repo
        .statuses(Some(&mut options))
        .map_err(|e| format!("its status: {e}"))?;
    for file in changed.iter() {
        if file.status().is_wt_deleted() || file.status().is_index_deleted() {
            continue;
        }
        let shown = String::from_utf8_lossy(file.path_bytes()).into_owned();
        let path = path_of(file.path_bytes())
            .ok_or_else(|| format!("{shown} is not a name this computer can read"))?;
        let value = repo
            .get_attr_bytes(&path, "filter", AttrCheckFlags::FILE_THEN_INDEX)
            .ok()
            .flatten();
        if let AttrValue::Bytes(filter) = AttrValue::always_bytes(value) {
            return Err(format!(
                "{shown} is stored through the git filter {}, which the app doesn't run. Commit it yourself first",
                String::from_utf8_lossy(filter)
            ));
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
#[path = "folder_repo_tests.rs"]
mod tests;
