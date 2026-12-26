//! A repository of the user's that a sandbox works in directly.
//!
//! It is the user's, but its `.git` is the agent's to write while the sandbox
//! lives, as a clone's is. So what the host must be able to rely on is noted
//! before the sandbox first starts ([`Start`]), everything else is read as in a
//! clone ([`CloneGit`]), and what is pushed is taken to a repository of the
//! app's own first ([`Take`]).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::bring::{bring_but, complete, Written};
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
    /// Where that is when it is a path from the repository to a folder on this
    /// computer: git means it from the repository it runs in, and a push runs in
    /// the app's. `None` too when the sandbox has that folder: hooks in it would
    /// run on the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_at: Option<PathBuf>,
    pub default_branch: String,
    /// The commit it was at.
    pub head: String,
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
    /// sandbox will have `folder`. `Err`: why the host can't work with it. In a
    /// process of its own where there is one: an earlier sandbox may have had
    /// the folder.
    pub fn of(folder: &Path, tree: &Path) -> Result<Self, String> {
        let job = Job::Start {
            folder: folder.to_path_buf(),
            tree: tree.to_path_buf(),
        };
        answer(job)
    }

    pub(crate) fn here(folder: &Path, tree: &Path) -> Result<Self, String> {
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
        let origin = text("remote.origin.url");
        let origin_at = origin
            .as_deref()
            .filter(|o| is_relative_path(o))
            .and_then(|o| real(&place.tree.join(o)).ok())
            .filter(|at| real(folder).is_ok_and(|folder| !at.starts_with(folder)));
        Ok(Self {
            place,
            worktree: repo.is_worktree(),
            origin,
            origin_at,
            default_branch,
            head: head.to_string(),
            branch,
            base: base.to_string(),
            lfs: lfs_servers(&repo),
            name: text("user.name"),
            email: text("user.email"),
        })
    }
}

/// Whether git takes the address `url` for a path from where it runs. By its rule
/// a colon before the first slash makes it another computer's or a drive's.
fn is_relative_path(url: &str) -> bool {
    let host = url
        .split(['/', '\\'])
        .next()
        .is_some_and(|first| first.contains(':'));
    !host && !Path::new(url).has_root()
}

/// What `job` answers as JSON.
fn answer<T: serde::de::DeserializeOwned>(job: Job) -> Result<T, String> {
    let said = job.done().into_result()?;
    let said = said.first().map(String::as_str).unwrap_or_default();
    serde_json::from_str(said).map_err(|e| format!("its answer: {e}"))
}

/// Why nothing is pushed when it is not what the user was shown.
pub const NEW_COMMITS: &str = "The branch has new commits. Look again";
pub const OTHER_FILES: &str = "The uncommitted files are not the same any more. Look again";

/// What the user was shown and agreed to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agreed {
    /// The commit the branch was at.
    pub head: String,
    /// [`CloneGit::fingerprint`] of the uncommitted files.
    pub state: String,
}

impl Agreed {
    /// `Err` when `head`, or what would be committed, is something else now.
    /// `state`: [`CloneGit::fingerprint`] of what would be committed now.
    pub(crate) fn still(&self, head: &str, state: Option<&str>) -> Result<(), String> {
        if self.head != head {
            return Err(NEW_COMMITS.to_string());
        }
        match state {
            Some(state) if state != self.state => Err(OTHER_FILES.to_string()),
            _ => Ok(()),
        }
    }
}

/// What was taken over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Taken {
    /// The commit, with the one that was made for it.
    pub head: String,
    /// The files that are not committed; none after a commit.
    pub uncommitted: Vec<String>,
    pub state: String,
}

/// A sandbox's clone, of which the app's repository has only what is new: it
/// reads all else in the user's ([`UserRepo::of_the_app`]).
#[derive(Debug, Serialize, Deserialize)]
pub struct OfClone {
    /// The user's repository.
    pub source: PathBuf,
    /// The branch that is taken, whatever the clone is on.
    pub branch: String,
}

/// Take the commit a folder of the user's is on, and what leads to it, to a
/// repository of the app's.
#[derive(Debug, Serialize, Deserialize)]
pub struct Take {
    pub place: Place,
    /// `None`: a folder of the user's.
    pub clone: Option<OfClone>,
    /// The commit it started from: taken over too, as [`BASE`].
    pub base: String,
    /// [`UserRepo::of_the_app`].
    pub into: PathBuf,
    /// The ref it gets there.
    pub name: String,
    /// The branch the folder must be on (`None`: on none).
    pub on: Option<String>,
    /// Message, name and e-mail of a commit of what is not committed, which
    /// the folder gets too.
    pub commit: Option<(String, String, String)>,
    /// Only if it is still this.
    pub agreed: Option<Agreed>,
}

impl Take {
    /// Do it, in a process of its own where there is one.
    pub fn done(self) -> Result<Taken, String> {
        answer(Job::Take(self))
    }

    pub(crate) fn here(&self) -> Result<Taken, String> {
        let into = UserRepo::of(&self.into, Some(&self.place.tree))?;
        if CloneGit::open_at(&self.place)?.repo()?.is_shallow() {
            return Err(SHALLOW.to_string());
        }
        let git = match &self.clone {
            None => CloneGit::open_at_to_save(&self.place, &into)?,
            Some(c) => {
                let source = UserRepo::of(&c.source, Some(&self.place.tree))?;
                CloneGit::open_to_save(&self.place.tree, &source)?
            }
        };
        if self.clone.is_none() && git.branch() != self.on.as_deref() {
            return Err(format!(
                "the folder is on {} now",
                git.branch().unwrap_or("no branch")
            ));
        }
        let at = || -> Result<(String, git2::Oid), String> {
            if let Some(c) = &self.clone {
                let tip = git
                    .branch_tip(&c.branch)
                    .ok_or_else(|| format!("its clone has no branch {}", c.branch))?;
                return Ok((format!("refs/heads/{}", c.branch), tip));
            }
            let head = git.repo()?.head().ok().and_then(|h| h.target());
            let from = match git.branch() {
                Some(b) => format!("refs/heads/{b}"),
                None => "HEAD".to_string(),
            };
            Ok((from, head.ok_or("it has no commit yet")?))
        };
        let (_, shown) = at()?;
        let mut paths = git.uncommitted()?;
        let state = git.fingerprint(&paths)?;
        if let Some(agreed) = &self.agreed {
            let all = self.commit.as_ref().map(|_| &*state);
            agreed.still(&shown.to_string(), all)?;
        }
        let mut committed = false;
        if let Some((message, name, email)) = &self.commit {
            if let Some(what) = git.in_the_middle_of() {
                return Err(format!(
                    "the folder is in the middle of {what}. Finish it first"
                ));
            }
            refuse_filtered(&git, &paths)?;
            committed = git
                .commit_paths(&paths, message, name, email)
                .map_err(|e| format!("the uncommitted changes could not be committed: {e}"))?
                .is_some();
            paths.clear();
        }
        let (from, head) = at()?;
        let target = into.open()?;
        let base = git2::Oid::from_str(&self.base).map_err(|e| e.message().to_string())?;
        let mut wanted = Vec::new();
        // (Of a clone it is the user's own, which is not copied nor looked at
        // again.)
        if target.find_commit(base).is_err() {
            git.repo()?
                .reference(BASE, base, true, "")
                .map_err(|_| "the commit it started from is not there any more".to_string())?;
            wanted.push((BASE.to_string(), base));
        } else {
            set_base(&target, base)?;
        }
        let was = target.refname_to_id(&self.name).ok();
        if was != Some(head) {
            wanted.push((from, head));
        }
        // Contents in Git LFS are looked for only in what is new since the start
        // that was noted: the user's own history may have none of them here.
        if wanted.is_empty() {
            complete(&target, &git, &[head], &[&self.name], Some(base))?;
        } else {
            let held = bring_but(&target, &git, &wanted, &|_| false, Some(base))?;
            set_base(&target, base)?;
            crate::project::write_ref(&target, &self.name, head, was)?;
            let written = Written {
                name: self.name.clone(),
                id: head,
                was,
            };
            held.settled(&[written])?;
        }
        if committed {
            git.write_back(false)
                .map_err(|e| format!("the folder could not be told of the commit: {e}"))?;
        }
        Ok(Taken {
            head: head.to_string(),
            state: match committed {
                true => git.fingerprint(&[])?,
                false => state,
            },
            uncommitted: paths
                .iter()
                .map(|p| String::from_utf8_lossy(p).into_owned())
                .collect(),
        })
    }
}

/// Where the branch started, in the app's repository.
pub const BASE: &str = "refs/nanosb/base";

fn set_base(target: &git2::Repository, base: git2::Oid) -> Result<(), String> {
    target
        .reference(BASE, base, true, "nanosb: where the branch started")
        .map(|_| ())
        .map_err(|e| e.message().to_string())
}

/// `Err` when a file that would be committed is one git stores in another form
/// than it has in the folder (encrypted, say): the programs that do that are
/// not run here, and it would be committed as it is.
fn refuse_filtered(git: &CloneGit, paths: &[Vec<u8>]) -> Result<(), String> {
    use git2::{AttrCheckFlags, AttrValue};
    let repo = git.repo()?;
    for path in paths {
        let shown = String::from_utf8_lossy(path).into_owned();
        let path =
            path_of(path).ok_or_else(|| format!("{shown} is not a name this computer can read"))?;
        // One that is deleted has no content.
        if git.work_tree().join(&path).symlink_metadata().is_err() {
            continue;
        }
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

/// [`lfs_servers`] of the user's repository `repo`.
pub fn lfs_servers_of(repo: &UserRepo) -> Vec<(String, String)> {
    repo.open().map(|r| lfs_servers(&r)).unwrap_or_default()
}

/// Where the user's own settings send the contents of Git LFS files: those of
/// their repository and account, else those that go with their HEAD
/// (`.lfsconfig`). Empty: where git sends the commits.
pub(crate) fn lfs_servers(repo: &git2::Repository) -> Vec<(String, String)> {
    let names = [
        "lfs.url",
        "lfs.pushurl",
        "remote.origin.lfsurl",
        "remote.origin.lfspushurl",
    ];
    let read = |mut config: git2::Config| -> Option<Vec<(String, String)>> {
        let config = config.snapshot().ok()?;
        let one = |name: &&str| {
            let value = config.get_string(name).ok()?;
            let good = !value.trim().is_empty() && !value.chars().any(char::is_control);
            good.then(|| (name.to_string(), value.trim().to_string()))
        };
        Some(names.iter().filter_map(one).collect())
    };
    let committed = || {
        let tree = repo.head().ok()?.peel_to_tree().ok()?;
        let file = tree.get_path(Path::new(".lfsconfig")).ok()?;
        let blob = repo.find_blob(file.id()).ok()?;
        let copy = tempfile::NamedTempFile::new().ok()?;
        std::fs::write(copy.path(), blob.content()).ok()?;
        read(git2::Config::open(copy.path()).ok()?)
    };
    // As git-lfs: what is set wins over what is committed, name by name.
    let mut out = repo.config().ok().and_then(read).unwrap_or_default();
    for (name, value) in committed().unwrap_or_default() {
        if !out.iter().any(|(n, _)| *n == name) {
            out.push((name, value));
        }
    }
    out
}

#[cfg(all(test, unix))]
#[path = "folder_repo_tests.rs"]
mod tests;
