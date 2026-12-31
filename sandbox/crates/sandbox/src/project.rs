//! Project mount management via git clone --local.
//!
//! This module detects git repository layouts within a project directory,
//! creates isolated local clones for sandbox sessions, and manages their lifecycle
//! including auto-commit on teardown.
//!
//! We use `git clone --local` instead of `git worktree` because worktrees create
//! a `.git` FILE containing an absolute host path (`gitdir: /host/path/...`) which
//! doesn't resolve inside a VM mounted via VirtioFS. Local clones create a proper
//! `.git` directory that works in any filesystem namespace.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::process::Command;
use tracing::warn;

use crate::bring::{bring, bring_but, complete, Written};
use crate::clone_git::{self, CloneGit, Vm};
use crate::clone_worker::{self, Answer, Job, Problem};
use crate::folder_repo::Agreed;
use crate::lfs::{self, Store};
use crate::user_repo::UserRepo;

/// Generic `.gitignore` written into a non-git source directory before the initial snapshot.
///
/// Applied only when the source directory has no `.gitignore` already.
/// Covers all major language ecosystems to keep build artifacts, dependencies,
/// and secrets out of the initial commit and out of sandbox sync-back.
pub const DEFAULT_GITIGNORE: &str = "\
# Node.js\n\
node_modules/\n\
.npm/\n\
*.tsbuildinfo\n\
bower_components/\n\
npm-debug.log*\n\
yarn-debug.log*\n\
yarn-error.log*\n\
\n\
# Python\n\
__pycache__/\n\
*.pyc\n\
*.pyo\n\
*.pyd\n\
.venv/\n\
venv/\n\
env/\n\
ENV/\n\
.eggs/\n\
*.egg-info/\n\
.tox/\n\
.pytest_cache/\n\
.mypy_cache/\n\
.ruff_cache/\n\
.coverage\n\
htmlcov/\n\
pip-log.txt\n\
\n\
# Rust\n\
target/\n\
\n\
# Java / Maven / Gradle\n\
*.class\n\
*.jar\n\
*.war\n\
*.ear\n\
target/\n\
build/\n\
.gradle/\n\
.m2/\n\
\n\
# Go\n\
vendor/\n\
bin/\n\
\n\
# Ruby\n\
.bundle/\n\
\n\
# PHP\n\
vendor/\n\
\n\
# C / C++\n\
*.o\n\
*.a\n\
*.so\n\
*.dylib\n\
\n\
# .NET / C#\n\
bin/\n\
obj/\n\
.vs/\n\
*.user\n\
packages/\n\
\n\
# Swift / Xcode\n\
Pods/\n\
DerivedData/\n\
*.xcuserstate\n\
\n\
# Elixir\n\
_build/\n\
deps/\n\
*.beam\n\
\n\
# Dart / Flutter\n\
.dart_tool/\n\
.pub-cache/\n\
\n\
# Frontend frameworks\n\
.next/\n\
out/\n\
.nuxt/\n\
.output/\n\
.svelte-kit/\n\
.astro/\n\
dist/\n\
.vite/\n\
.cache/\n\
\n\
# Build output\n\
build/\n\
out/\n\
tmp/\n\
temp/\n\
\n\
# Test / Coverage\n\
coverage/\n\
.nyc_output/\n\
*.lcov\n\
test-results/\n\
junit.xml\n\
\n\
# Terraform\n\
.terraform/\n\
*.tfstate\n\
*.tfstate.backup\n\
*.tfvars\n\
\n\
# Secrets & environment\n\
.env\n\
.env.local\n\
.env.*.local\n\
*.pem\n\
*.key\n\
credentials.json\n\
secrets.json\n\
secrets.yml\n\
\n\
# OS — macOS\n\
.DS_Store\n\
._*\n\
.AppleDouble\n\
\n\
# OS — Windows\n\
Thumbs.db\n\
Desktop.ini\n\
$RECYCLE.BIN/\n\
NTUSER.DAT*\n\
ntuser.dat*\n\
AppData/\n\
\n\
# Windows user profile dirs (when project path is ~)\n\
Documents/\n\
Downloads/\n\
Pictures/\n\
Videos/\n\
Music/\n\
Favorites/\n\
Links/\n\
Saved Games/\n\
Searches/\n\
Contacts/\n\
3D Objects/\n\
OneDrive/\n\
\n\
# IDE / Editor\n\
.idea/\n\
.vscode/\n\
*.swp\n\
*.swo\n\
*~\n\
*.iml\n\
.sublime-project\n\
.sublime-workspace\n\
";

pub use runtime_config::AGENT_STATE_EXCLUDES;

/// How the project directory maps to git repos.
#[derive(Debug, Clone, PartialEq)]
pub enum ProjectLayout {
    /// The project directory itself is a git repository.
    SingleRepo {
        /// Path to the repository root.
        repo_path: PathBuf,
        /// The currently checked-out branch.
        current_branch: String,
    },
    /// The project directory contains multiple git repositories.
    MultiRepo {
        /// Git repositories found as immediate children.
        repos: Vec<GitRepo>,
        /// Non-git items (files/dirs without .git) in the project directory.
        loose_items: Vec<PathBuf>,
    },
    /// No git repositories found.
    NoGit,
}

/// A git repository discovered within a project directory.
#[derive(Debug, Clone, PartialEq)]
pub struct GitRepo {
    /// Path relative to the project directory.
    pub relative_path: PathBuf,
    /// Absolute path to the repository.
    pub absolute_path: PathBuf,
    /// The branch the clone starts from: the currently checked-out one, but for
    /// [`BranchStrategy::From`].
    pub current_branch: String,
}

/// Strategy for naming the worktree branch.
#[derive(Debug, Clone)]
pub enum BranchStrategy {
    /// Automatically generate a branch name from the sandbox ID.
    Auto,
    /// Use a specific branch name.
    Named(String),
    /// Use a specific branch name and resume it: when the source repo has
    /// the branch's saved ref (`refs/nanosb/<id>`, where teardown fetched
    /// the work back), the clone's branch starts at that commit instead of
    /// HEAD, so the saved commits are in the new clone and the next
    /// fetch-back only moves the ref forward. Without the ref it is
    /// [`BranchStrategy::Named`]. Opt-in (the desktop's recreate); the
    /// name is used as is (no `-2` suffix).
    Resume(String),
    /// Resume a multi-repo project's branches, each sub-repo on its own
    /// recorded name (`(absolute repo path, branch)`, as
    /// [`ProjectMount::created_branches`] holds them): a sub-repo whose
    /// branch got a `-2` suffix resumes, and later writes back to, its own
    /// `refs/nanosb/<name>`, never the base name's (another sandbox's). A
    /// sub-repo with no recorded name, or a project that is not multi-repo,
    /// is an error. Opt-in (the desktop's recreate).
    ResumeEach(Vec<(PathBuf, String)>),
    /// Another strategy, in which the repositories named here (`(absolute repo
    /// path, ref in it)`) start from that ref instead of HEAD: the work of a
    /// branch that is resumed goes before it.
    From(Box<BranchStrategy>, Vec<(PathBuf, String)>),
}

impl BranchStrategy {
    /// The branch name for `short_id`, and whether to resume it. For
    /// [`BranchStrategy::ResumeEach`], the first recorded name (each
    /// sub-repo's own comes from [`BranchStrategy::repo_branch`]).
    fn branch(&self, short_id: &str) -> (String, bool) {
        match self {
            BranchStrategy::Auto => (format!("nanosb/{}", short_id), false),
            BranchStrategy::Named(name) => (name.clone(), false),
            BranchStrategy::Resume(name) => (name.clone(), true),
            BranchStrategy::ResumeEach(repos) => (
                repos.first().map(|(_, b)| b.clone()).unwrap_or_default(),
                true,
            ),
            BranchStrategy::From(how, _) => how.branch(short_id),
        }
    }

    /// The ref that the clone of `repo` starts from; `None`: its HEAD.
    fn start(&self, repo: &Path) -> Option<&str> {
        let BranchStrategy::From(_, starts) = self else {
            return None;
        };
        let one = starts.iter().find(|(path, _)| path == repo);
        one.map(|(_, start)| start.as_str())
    }

    /// What `repo` was started from, as [`GitRepo::current_branch`] has it.
    fn started(&self, repo: &Path, current: &str) -> String {
        let name = self.start(repo).map(|start| {
            let heads = start.strip_prefix("refs/heads/");
            let remote = || start.strip_prefix("refs/remotes/")?.split_once('/');
            heads.or_else(|| Some(remote()?.1)).unwrap_or(start)
        });
        name.unwrap_or(current).to_string()
    }

    /// The branch `repo` of a multi-repo project works on: its recorded
    /// name for [`BranchStrategy::ResumeEach`] (an error without one), the
    /// base name when resuming, else the base name made unique in that
    /// repo (`-2`, `-3`, …) when `unique`.
    fn repo_branch(&self, repo: &GitRepo, base: &str, unique: bool) -> Result<String, String> {
        match self {
            BranchStrategy::ResumeEach(repos) => repos
                .iter()
                .find(|(path, _)| path == &repo.absolute_path)
                .map(|(_, b)| b.clone())
                .ok_or_else(|| {
                    format!(
                        "no recorded branch for the repository {}",
                        repo.relative_path.display()
                    )
                }),
            BranchStrategy::Resume(_) => Ok(base.to_string()),
            BranchStrategy::From(how, _) => how.repo_branch(repo, base, unique),
            _ if unique => Ok(resolve_branch_name(&repo.absolute_path, base)),
            _ => Ok(base.to_string()),
        }
    }

    /// [`BranchStrategy::ResumeEach`] only applies to a multi-repo project.
    fn check_layout(&self, layout: &ProjectLayout) -> Result<(), String> {
        match (self, layout) {
            (BranchStrategy::From(how, _), _) => how.check_layout(layout),
            (BranchStrategy::ResumeEach(_), ProjectLayout::MultiRepo { .. }) => Ok(()),
            (BranchStrategy::ResumeEach(_), _) => Err(
                "per-repository branches only apply to a project with several repositories"
                    .to_string(),
            ),
            _ => Ok(()),
        }
    }
}

/// Manages project directory mounting into sandboxes via git local clones.
#[derive(Debug, Clone)]
pub struct ProjectMount {
    /// The original project source path.
    pub source_path: PathBuf,
    /// Detected git layout of the project.
    pub layout: ProjectLayout,
    /// Base directory for created clones (inside .nanosb/worktrees/).
    pub worktree_base: Option<PathBuf>,
    /// Branches created during setup, as (repo_path, branch_name) pairs.
    pub created_branches: Vec<(PathBuf, String)>,
    /// Deferred branch info: (repo_path, branch_name) — set when setup_deferred() is used.
    /// Consumed by create_source_branch_and_fetch().
    pub deferred_branch: Option<(PathBuf, String)>,
    /// A multi-repo project's top-level files not copied into the clone
    /// base at setup, with the reason. Empty for other layouts, before
    /// setup, and for a mount restored from disk.
    pub skipped_loose: Vec<SkippedLooseItem>,
}

// ── Helpers ──────────────────────────────────────────────────────────

/// Get the current branch name, or `Ok(None)` for a repo with no commits yet (unborn HEAD).
fn git_current_branch(repo_path: &Path) -> Result<Option<String>, String> {
    let repo = git2::Repository::open(repo_path).map_err(|e| {
        let msg = format!("git2 open failed: {}", e);
        warn!("git_current_branch: {} (repo={})", msg, repo_path.display());
        msg
    })?;
    let head_result = repo.head();
    match head_result {
        Ok(head) => Ok(Some(head.shorthand().unwrap_or("HEAD").to_string())),
        Err(e) if e.code() == git2::ErrorCode::UnbornBranch => Ok(None),
        Err(e) => {
            let msg = format!("git2 head failed: {}", e);
            warn!("git_current_branch: {} (repo={})", msg, repo_path.display());
            Err(msg)
        }
    }
}

/// Append the agent-state exclude block to `<clone>/.git/info/exclude` so git
/// skips the agent-state mounts nested inside the workspace home. Idempotent;
/// best-effort.
fn write_agent_state_excludes(clone: &Path) {
    let done = crate::clone_git::edit_exclude(clone, Path::new(""), |mut text| {
        if text.contains("keep git out of the agent-state") {
            return None;
        }
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(AGENT_STATE_EXCLUDES);
        Some(text)
    });
    if let Err(e) = done {
        warn!("excludes of {}: {e}", clone.display());
    }
}

/// Keep git out of the empty files that single-file mounts need as their place
/// in a project's clone: `targets` are the mounts' guest paths, the clone (or a
/// multi-repo project's folder of clones) is mounted at `guest_root`. A file
/// the project has itself is not touched. Best-effort.
pub fn exclude_file_mounts(clone: &Path, guest_root: &str, targets: &[&str]) {
    for target in targets {
        let Ok(rel) = Path::new(target).strip_prefix(guest_root) else {
            continue;
        };
        let place = clone.join(rel);
        if rel.as_os_str().is_empty() || place.symlink_metadata().is_ok() {
            continue;
        }
        // The repository it lands in: the nearest one above, in the clone.
        let Some(repo) = place
            .ancestors()
            .skip(1)
            .take_while(|d| d.starts_with(clone))
            .find(|d| d.join(".git").is_dir())
        else {
            continue;
        };
        let Ok(inside) = place.strip_prefix(repo) else {
            continue;
        };
        // Anchored, with what is special in a pattern escaped.
        let mut line = String::from("/");
        for c in inside.to_string_lossy().replace('\\', "/").chars() {
            if matches!(c, '*' | '?' | '[' | ' ') {
                line.push('\\');
            }
            line.push(c);
        }
        let Ok(at) = repo.strip_prefix(clone) else {
            continue;
        };
        let done = crate::clone_git::edit_exclude(clone, at, |mut text| {
            if text.lines().any(|l| l == line) {
                return None;
            }
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&line);
            text.push('\n');
            Some(text)
        });
        if let Err(e) = done {
            warn!("excludes of {}: {e}", clone.display());
        }
    }
}

/// The commit a resumed branch starts at: the source's `refs/nanosb/<id>`
/// for `branch_name`, fetched into the clone (`None` when the source has no
/// such ref).
fn resume_commit(
    cloned: &git2::Repository,
    repo_path: &Path,
    branch_name: &str,
) -> Result<Option<git2::Oid>, String> {
    let saved = branch_to_nanosb_ref(branch_name);
    fetch_ref(cloned, repo_path, &saved, &saved)
}

/// The commit of `from` in the source repo, fetched into the clone as `to`; `None`
/// when the source has no such ref.
fn fetch_ref(
    cloned: &git2::Repository,
    repo_path: &Path,
    from: &str,
    to: &str,
) -> Result<Option<git2::Oid>, String> {
    let source =
        git2::Repository::open(repo_path).map_err(|e| format!("git2 open source failed: {}", e))?;
    if source.find_reference(from).is_err() {
        return Ok(None);
    }
    let mut remote = cloned
        .remote_anonymous(repo_path.to_string_lossy().as_ref())
        .map_err(|e| format!("git2 remote_anonymous failed: {}", e))?;
    let refspec = format!("+{from}:{to}");
    remote.fetch(&[&refspec], None, None).map_err(|e| {
        let msg = format!("git2 fetch of {} failed: {}", from, e);
        warn!("fetch_ref: {} (repo={})", msg, repo_path.display());
        msg
    })?;
    let oid = cloned
        .find_reference(to)
        .and_then(|r| r.peel_to_commit())
        .map(|c| c.id())
        .map_err(|e| format!("git2 resolve {} failed: {}", to, e))?;
    Ok(Some(oid))
}

/// The commit a clone's new branch starts at: the resumed branch's saved
/// commit, else the clone's HEAD.
fn start_commit<'r>(
    cloned: &'r git2::Repository,
    repo_path: &Path,
    branch_name: &str,
    resume: bool,
    start: Option<&str>,
) -> Result<git2::Commit<'r>, String> {
    if resume {
        if let Some(oid) = resume_commit(cloned, repo_path, branch_name)? {
            return cloned
                .find_commit(oid)
                .map_err(|e| format!("git2 find commit failed: {}", e));
        }
    }
    if let Some(start) = start {
        // Only for the fetch: the agent is not shown it.
        let here = "refs/nanosb-start";
        let oid = fetch_ref(cloned, repo_path, start, here)?.ok_or_else(|| {
            let name = start.rsplit_once("origin/").map(|(_, name)| name);
            let name = name.or(start.strip_prefix("refs/heads/")).unwrap_or(start);
            format!("The repository has no branch {name}")
        })?;
        if let Ok(mut fetched) = cloned.find_reference(here) {
            let _ = fetched.delete();
        }
        return cloned
            .find_commit(oid)
            .map_err(|e| format!("git2 find commit failed: {}", e));
    }
    cloned
        .head()
        .and_then(|h| h.peel_to_commit())
        .map_err(|e| format!("git2 head commit failed: {}", e))
}

/// Take Windows' read-only attribute off the files in the folders of `objects`.
#[cfg(windows)]
#[allow(clippy::permissions_set_readonly_false)]
fn make_writable(objects: &Path) -> std::io::Result<()> {
    for dir in std::fs::read_dir(objects)?.flatten() {
        if !dir.path().is_dir() {
            continue;
        }
        for file in std::fs::read_dir(dir.path())?.flatten() {
            let mut mode = file.metadata()?.permissions();
            if mode.readonly() {
                mode.set_readonly(false);
                std::fs::set_permissions(file.path(), mode)?;
            }
        }
    }
    Ok(())
}

/// Give a new clone objects of its own. git makes them second names of the
/// source repository's files, and the agent, who owns its clone, could write
/// to those. A copy costs no space where the file system shares it (APFS,
/// Btrfs, XFS). Objects the source keeps in another place, which the guest does
/// not have, are copied in.
fn own_objects(objects: &Path) -> std::io::Result<()> {
    let list = objects.join("info").join("alternates");
    let mut others = vec![objects.to_path_buf()];
    let mut n = 0;
    while let Some(from) = others.get(n).cloned() {
        n += 1;
        let more = std::fs::read_to_string(from.join("info").join("alternates"));
        for line in more.unwrap_or_default().lines() {
            let line = line.trim();
            let dir = from.join(line);
            if !line.is_empty() && !line.starts_with('#') && !others.contains(&dir) {
                others.push(dir);
            }
        }
        // libgit2 never links a local clone's objects on Windows (its
        // `can_link` is false there): they are copies already, and read-only
        // ones, which a rename could not replace, nor the guest's git delete
        // when it packs them.
        #[cfg(windows)]
        if n == 1 {
            make_writable(&from)?;
            continue;
        }
        for dir in std::fs::read_dir(&from)?.flatten() {
            let name = dir.file_name();
            if name == "info" || !dir.path().is_dir() {
                continue;
            }
            let to = objects.join(&name);
            std::fs::create_dir_all(&to)?;
            for file in std::fs::read_dir(dir.path())?.flatten() {
                let to = to.join(file.file_name());
                if !file.path().is_file() || (n > 1 && to.exists()) {
                    continue;
                }
                let tmp = to.with_extension("nanosb-copy");
                std::fs::copy(file.path(), &tmp)?;
                std::fs::rename(&tmp, &to)?;
            }
        }
    }
    match std::fs::remove_file(&list) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Clone `repo_path` to `clone_path`, its files not checked out yet, with the
/// settings that git in the guest needs for them: it has none of the user's.
/// Line ends stay as the project has them in git (Git for Windows turns them to
/// CRLF, which the guest's git takes for a change of every file, and which a
/// script does not run with); a `.gitattributes` still counts.
fn clone_for_guest(repo_path: &Path, clone_path: &Path) -> Result<git2::Repository, git2::Error> {
    // As the share makes its folders when the sandbox starts, but before the
    // files are written: two names that differ only in case are two files.
    #[cfg(windows)]
    let case_sensitive = std::fs::create_dir_all(clone_path)
        .and_then(|()| nanosb_platform::fs::make_case_sensitive(clone_path))
        .map_err(|e| warn!("{}: not case-sensitive: {e}", clone_path.display()))
        .is_ok();
    let mut no_files = git2::build::CheckoutBuilder::new();
    no_files.dry_run();
    let cloned = git2::build::RepoBuilder::new()
        .with_checkout(no_files)
        .clone(repo_path.to_string_lossy().as_ref(), clone_path)?;
    let mut own = cloned.config()?.open_level(git2::ConfigLevel::Local)?;
    own.set_str("core.autocrlf", "false")?;
    own.set_str("core.eol", "lf")?;
    #[cfg(windows)]
    own.set_bool("core.ignorecase", !case_sensitive)?;
    // Opened again: one that is open remembers the settings before.
    git2::Repository::open(clone_path)
}

/// Create a local clone of a repository on a new branch.
///
/// 1. Clones from HEAD (no branch created in source repo)
/// 2. Creates the branch locally in the clone
///
/// The clone has a real `.git` directory (not a gitdir file), so git works
/// correctly even when mounted into a VM via VirtioFS.
///
/// The source repo is NEVER modified — no branch is created there.
fn git_clone_local(
    repo_path: &Path,
    clone_path: &Path,
    branch_name: &str,
    resume: bool,
    start: Option<&str>,
) -> Result<Vec<SkippedLooseItem>, String> {
    // Clone from current HEAD (default branch) — no source branch created.
    let cloned = clone_for_guest(repo_path, clone_path).map_err(|e| {
        let msg = format!("git2 clone failed: {}", e);
        warn!(
            "git_clone_local: {} (repo={}, clone={})",
            msg,
            repo_path.display(),
            clone_path.display()
        );
        msg
    })?;

    own_objects(&clone_path.join(".git").join("objects"))
        .map_err(|e| format!("copying the project's objects failed: {e}"))?;
    cut_as(repo_path, clone_path)?;

    // Create and checkout a new branch in the clone (at the saved commit
    // when resuming).
    let head_commit =
        start_commit(&cloned, repo_path, branch_name, resume, start).map_err(|msg| {
            warn!("git_clone_local: {} (clone={})", msg, clone_path.display());
            msg
        })?;
    // (A fetch took it away again.)
    cut_as(repo_path, clone_path)?;
    let branch = cloned
        .branch(branch_name, &head_commit, false)
        .map_err(|e| {
            let msg = format!("git2 branch create failed: {}", e);
            warn!(
                "git_clone_local: {} (clone={}, branch={})",
                msg,
                clone_path.display(),
                branch_name
            );
            msg
        })?;
    let branch_ref = branch.into_reference();
    cloned
        .set_head(branch_ref.name().unwrap_or("refs/heads/main"))
        .map_err(|e| {
            let msg = format!("git2 set_head failed: {}", e);
            warn!("git_clone_local: {} (branch={})", msg, branch_name);
            msg
        })?;
    cloned
        .checkout_head(Some(git2::build::CheckoutBuilder::default().force()))
        .map_err(|e| {
            let msg = format!("git2 checkout failed: {}", e);
            warn!("git_clone_local: {} (branch={})", msg, branch_name);
            msg
        })?;

    write_agent_state_excludes(clone_path);
    let left = give_lfs_contents(&cloned, repo_path, true, LFS_COPY_MAX);
    clone_git::fit_for_guest(&cloned)?;
    left
}

/// Create a local clone from the current HEAD without creating a named branch in source.
///
/// The clone gets its own local branch named `branch_name`, but no branch
/// is created in the source repo. This keeps the source repo untouched
/// until the user explicitly syncs.
fn git_clone_local_from_head(
    repo_path: &Path,
    clone_path: &Path,
    branch_name: &str,
    resume: bool,
    start: Option<&str>,
) -> Result<Vec<SkippedLooseItem>, String> {
    // Clone from current HEAD (default branch).
    let cloned = clone_for_guest(repo_path, clone_path).map_err(|e| {
        let msg = format!("git2 clone failed: {}", e);
        warn!(
            "git_clone_local_from_head: {} (repo={}, clone={})",
            msg,
            repo_path.display(),
            clone_path.display()
        );
        msg
    })?;

    own_objects(&clone_path.join(".git").join("objects"))
        .map_err(|e| format!("copying the project's objects failed: {e}"))?;
    cut_as(repo_path, clone_path)?;

    // Create and checkout a new branch in the clone (at the saved commit
    // when resuming).
    let head_commit =
        start_commit(&cloned, repo_path, branch_name, resume, start).map_err(|msg| {
            warn!(
                "git_clone_local_from_head: {} (clone={})",
                msg,
                clone_path.display()
            );
            msg
        })?;
    // (A fetch took it away again.)
    cut_as(repo_path, clone_path)?;
    let branch = cloned
        .branch(branch_name, &head_commit, false)
        .map_err(|e| {
            let msg = format!("git2 branch create failed: {}", e);
            warn!(
                "git_clone_local_from_head: {} (clone={}, branch={})",
                msg,
                clone_path.display(),
                branch_name
            );
            msg
        })?;
    let branch_ref = branch.into_reference();
    cloned
        .set_head(branch_ref.name().unwrap_or("refs/heads/main"))
        .map_err(|e| {
            let msg = format!("git2 set_head failed: {}", e);
            warn!(
                "git_clone_local_from_head: {} (branch={})",
                msg, branch_name
            );
            msg
        })?;
    cloned
        .checkout_head(Some(git2::build::CheckoutBuilder::default().force()))
        .map_err(|e| {
            let msg = format!("git2 checkout failed: {}", e);
            warn!(
                "git_clone_local_from_head: {} (branch={})",
                msg, branch_name
            );
            msg
        })?;

    write_agent_state_excludes(clone_path);
    let left = give_lfs_contents(&cloned, repo_path, true, LFS_COPY_MAX);
    clone_git::fit_for_guest(&cloned)?;
    left
}

/// How much space the contents of files in Git LFS may take in a new clone where
/// the file system can't share them with the project's.
pub const LFS_COPY_MAX: u64 = 2 << 30;

/// Have the history of `clone` end where that of the project at `source` does:
/// libgit2 leaves git's list of that out, and git then misses what is before.
fn cut_as(source: &Path, clone: &Path) -> Result<(), String> {
    let source = git2::Repository::open(source).map_err(|e| e.to_string())?;
    let from = source.commondir().join("shallow");
    if !from.exists() {
        return Ok(());
    }
    std::fs::copy(from, clone.join(".git/shallow"))
        .map(|_| ())
        .map_err(|e| format!("where the project's history ends could not be copied: {e}"))
}

/// Give the new clone `cloned` the contents of its files in Git LFS that the
/// project at `source` has: in its LFS store, and in the files themselves, so
/// that the agent reads them without `git-lfs`. Returns those that would take
/// more than `may_copy` in all, where the file system can't share them (or
/// `share` is off). The sandbox's own work comes first.
fn give_lfs_contents(
    cloned: &git2::Repository,
    source: &Path,
    share: bool,
    may_copy: u64,
) -> Result<Vec<SkippedLooseItem>, String> {
    let failed = |e: git2::Error| format!("the files in Git LFS could not be read: {e}");
    let source = git2::Repository::open(source).map_err(failed)?;
    let store = Store::of(&source);
    let theirs = source.head().and_then(|h| h.peel_to_tree()).ok();
    let mut index = cloned.index().map_err(failed)?;
    // Only where a `.gitattributes` gives something to Git LFS.
    let mentions = index.iter().any(|e| {
        e.path.ends_with(b".gitattributes")
            && cloned
                .find_blob(e.id)
                .is_ok_and(|b| b.content().windows(10).any(|w| w == b"filter=lfs"))
    });
    if !mentions {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for entry in index.iter() {
        let Some(path) = clone_git::path_of(&entry.path) else {
            continue;
        };
        // A file, not a link, nor a repository.
        let file = matches!(entry.mode, 0o100_644 | 0o100_755);
        if !file
            || entry.file_size as usize >= lfs::POINTER_MAX
            || !clone_git::is_lfs(cloned, &path)
        {
            continue;
        }
        let Ok(blob) = cloned.find_blob(entry.id) else {
            continue;
        };
        let pointer = lfs::Pointer::parse(blob.content()).filter(|p| p.size > 0);
        if let Some(pointer) = pointer.filter(|p| store.has(p)) {
            let own = theirs
                .as_ref()
                .is_none_or(|t| t.get_path(&path).map_or(true, |e| e.id() != entry.id));
            files.push((!own, pointer.size, pointer, path, entry));
        }
    }
    if files.is_empty() {
        return Ok(Vec::new());
    }
    files.sort_by(|a, b| (a.0, a.1, &a.3).cmp(&(b.0, b.1, &b.3)));
    let root = cloned.workdir().ok_or("the clone has no working folder")?;
    let root = nanosb_platform::beneath::Dir::open(root)
        .map_err(|e| format!("the clone could not be opened: {e}"))?;
    let mut left = may_copy;
    let mut skipped = Vec::new();
    for (_, size, pointer, path, entry) in files {
        let from = store.place(&pointer);
        // A name nothing in the clone has: its files are the sandbox's work.
        let tmp = format!(".nanosb-lfs-{}", uuid::Uuid::new_v4().simple());
        // `false`: no space is left for it.
        let mut put = |dir: &nanosb_platform::beneath::Dir| -> std::io::Result<bool> {
            if share && dir.share_in(&from, &tmp)? {
                return Ok(true);
            }
            let Some(rest) = left.checked_sub(size) else {
                return Ok(false);
            };
            left = rest;
            dir.copy_in(&from, &tmp).map(|()| true)
        };
        let mut give = || -> std::io::Result<bool> {
            // By handle: a link in the clone leads nowhere.
            let (dir, name) = root.parent(&path)?;
            let mode = dir.file(name)?.metadata()?.permissions();
            if !put(&dir)? {
                return Ok(false);
            }
            let done = (|| {
                dir.set_permissions(&tmp, mode)?;
                // Older than git's list, or git would look into it.
                let time = std::time::SystemTime::now() - std::time::Duration::from_secs(10);
                dir.set_modified(&tmp, time)?;
                dir.rename(&tmp, name)
            })();
            if done.is_err() {
                let _ = dir.remove(&tmp);
            }
            done?;
            let seen = dir.file(name)?.metadata()?;
            clone_git::add(&mut index, &entry.path, entry.mode, entry.id, Some(&seen))
                .map_err(std::io::Error::other)?;
            // For its `git-lfs`; without space the file itself will do.
            let mut at = root.dir(".git")?.make_dir("lfs")?;
            for part in pointer.folder().iter() {
                at = at.make_dir(part)?;
            }
            if at.kind(&pointer.oid).is_err() && put(&at)? {
                let mut mode = at.file(&tmp)?.metadata()?.permissions();
                #[cfg(unix)]
                std::os::unix::fs::PermissionsExt::set_mode(&mut mode, 0o644);
                #[cfg(not(unix))]
                #[allow(clippy::permissions_set_readonly_false)]
                mode.set_readonly(false);
                let done = at
                    .set_permissions(&tmp, mode)
                    .and_then(|()| at.rename(&tmp, &pointer.oid));
                if done.is_err() {
                    let _ = at.remove(&tmp);
                }
                done?;
            }
            Ok(true)
        };
        match give() {
            Ok(true) => {}
            Ok(false) => skipped.push(SkippedLooseItem {
                path,
                reason: LooseSkipReason::LfsContent,
            }),
            Err(e) => skipped.push(SkippedLooseItem {
                path,
                reason: LooseSkipReason::CopyFailed(e.to_string()),
            }),
        }
    }
    index.write().map_err(failed)?;
    let config = cloned.path().join("config");
    let text = std::fs::read_to_string(&config).unwrap_or_default();
    std::fs::write(&config, format!("{text}\n{}", clone_git::BY_SIZE_AND_TIME))
        .map_err(|e| format!("the clone's settings could not be written: {e}"))?;
    Ok(skipped)
}

/// Snapshot a non-git source directory into a clone directory.
///
/// 1. Creates the clone directory.
/// 2. Copies all files from source into clone (excluding `.git`).
/// 3. Writes `DEFAULT_GITIGNORE` into the clone if the source has no `.gitignore`.
/// 4. `git init` inside the clone.
/// 5. `git add -A && git commit -m "initial snapshot"` with the nanosandbox author.
///
/// The source directory is NEVER modified — no `.git`, no `.gitignore` written.
fn snapshot_source_to_clone(source: &Path, clone: &Path) -> Result<(), String> {
    std::fs::create_dir_all(clone).map_err(|e| {
        let msg = format!("Failed to create clone dir: {}", e);
        warn!(
            "snapshot_source_to_clone: {} (clone={})",
            msg,
            clone.display()
        );
        msg
    })?;

    // Copy all files from source to clone, excluding .git.
    copy_dir_excluding_git(source, clone)?;

    // Write .gitignore into the clone if the source doesn't have one.
    // (We check the source so we don't overwrite a user-provided .gitignore.)
    let source_gitignore = source.join(".gitignore");
    let clone_gitignore = clone.join(".gitignore");
    if !source_gitignore.exists() && !clone_gitignore.exists() {
        std::fs::write(&clone_gitignore, DEFAULT_GITIGNORE).map_err(|e| {
            let msg = format!("Failed to write .gitignore in clone: {}", e);
            warn!(
                "snapshot_source_to_clone: {} (clone={})",
                msg,
                clone.display()
            );
            msg
        })?;
    }

    // git init inside the clone.
    let repo = git2::Repository::init(clone).map_err(|e| {
        let msg = format!("git2 init in clone failed: {}", e);
        warn!(
            "snapshot_source_to_clone: {} (clone={})",
            msg,
            clone.display()
        );
        msg
    })?;

    write_agent_state_excludes(clone);

    // Stage all files (respecting .gitignore).
    let mut index = repo.index().map_err(|e| {
        let msg = format!("git2 index failed: {}", e);
        warn!(
            "snapshot_source_to_clone: {} (clone={})",
            msg,
            clone.display()
        );
        msg
    })?;
    index
        .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
        .map_err(|e| {
            let msg = format!("git2 add_all failed: {}", e);
            warn!(
                "snapshot_source_to_clone: {} (clone={})",
                msg,
                clone.display()
            );
            msg
        })?;
    index.write().map_err(|e| {
        let msg = format!("git2 index write failed: {}", e);
        warn!(
            "snapshot_source_to_clone: {} (clone={})",
            msg,
            clone.display()
        );
        msg
    })?;
    let tree_oid = index.write_tree().map_err(|e| {
        let msg = format!("git2 write_tree failed: {}", e);
        warn!(
            "snapshot_source_to_clone: {} (clone={})",
            msg,
            clone.display()
        );
        msg
    })?;
    let tree = repo.find_tree(tree_oid).map_err(|e| {
        let msg = format!("git2 find_tree failed: {}", e);
        warn!(
            "snapshot_source_to_clone: {} (clone={})",
            msg,
            clone.display()
        );
        msg
    })?;

    // Commit with explicit nanosandbox author.
    let sig = git2::Signature::now("nanosandbox", "nanosb@local").map_err(|e| {
        let msg = format!("git2 signature failed: {}", e);
        warn!(
            "snapshot_source_to_clone: {} (clone={})",
            msg,
            clone.display()
        );
        msg
    })?;
    repo.commit(Some("HEAD"), &sig, &sig, "initial snapshot", &tree, &[])
        .map_err(|e| {
            let msg = format!("git2 commit failed: {}", e);
            warn!(
                "snapshot_source_to_clone: {} (clone={})",
                msg,
                clone.display()
            );
            msg
        })?;

    Ok(())
}

/// Directories to skip when snapshotting a non-git source into a clone.
/// These are well-known build artifact and dependency directories that are
/// large, irrelevant to sandbox execution, and covered by DEFAULT_GITIGNORE.
const SKIP_DIRS: &[&str] = &[
    "node_modules",
    ".npm",
    "__pycache__",
    ".venv",
    "venv",
    "env",
    ".eggs",
    ".tox",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    "target",
    "build",
    ".gradle",
    ".m2",
    "vendor",
    ".bundle",
    ".dart_tool",
    ".pub-cache",
    ".next",
    ".nuxt",
    ".output",
    ".svelte-kit",
    ".astro",
    "dist",
    ".vite",
    ".cache",
    "coverage",
    ".nyc_output",
    ".terraform",
    ".idea",
    ".vscode",
    "Pods",
    "DerivedData",
    "_build",
    "deps",
    "bin",
    "obj",
    "packages",
    "tmp",
    "temp",
    "out",
    "htmlcov",
    ".vs",
];

/// Recursively copy a directory, skipping `.git` and well-known build artifact dirs.
fn copy_dir_excluding_git(src: &Path, dst: &Path) -> Result<(), String> {
    for entry in std::fs::read_dir(src).map_err(|e| {
        let msg = format!("Failed to read source dir: {}", e);
        warn!("copy_dir_excluding_git: {} (src={})", msg, src.display());
        msg
    })? {
        let entry = entry.map_err(|e| {
            let msg = format!("Failed to read dir entry: {}", e);
            warn!("copy_dir_excluding_git: {}", msg);
            msg
        })?;
        let file_type = entry.file_type().map_err(|e| {
            let msg = format!("Failed to get file type: {}", e);
            warn!("copy_dir_excluding_git: {}", msg);
            msg
        })?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();

        // Skip .git entirely.
        if name == ".git" {
            continue;
        }

        // Skip well-known build artifact directories.
        if file_type.is_dir() && SKIP_DIRS.contains(&name_str.as_ref()) {
            continue;
        }

        let src_path = entry.path();
        let dst_path = dst.join(&name);

        if file_type.is_dir() {
            std::fs::create_dir_all(&dst_path).map_err(|e| {
                let msg = format!("Failed to create dir {}: {}", dst_path.display(), e);
                warn!("copy_dir_excluding_git: {}", msg);
                msg
            })?;
            copy_dir_excluding_git(&src_path, &dst_path)?;
        } else {
            std::fs::copy(&src_path, &dst_path).map_err(|e| {
                let msg = format!(
                    "Failed to copy {} -> {}: {}",
                    src_path.display(),
                    dst_path.display(),
                    e
                );
                warn!("copy_dir_excluding_git: {}", msg);
                msg
            })?;
        }
    }
    Ok(())
}

/// Initialise a git repository in a non-git source directory.
///
/// Steps:
/// 1. Write `DEFAULT_GITIGNORE` to the directory if no `.gitignore` exists.
/// 2. `git init`
/// 3. `git add -A`
/// 4. `git commit -m "initial snapshot"` (with explicit author config so the
///    commit succeeds even when no global user.name/user.email is configured)
///
/// After this call, `ProjectMount::detect()` will classify the directory as
/// `ProjectLayout::SingleRepo` and all normal clone/branch/teardown logic applies.
///
/// NOTE: This function is only used in tests. Production NoGit paths use
/// `snapshot_source_to_clone()` instead, which never mutates the source.
#[cfg(test)]
fn git_init_project(path: &Path) -> Result<(), String> {
    // Guard: if the directory is already a valid git repo, nothing to do.
    if path.join(".git").exists() {
        // Verify the repo is usable (has HEAD). If not, clean up stale state.
        if git2::Repository::open(path).is_ok() {
            return Ok(());
        }
        // Stale/corrupt .git — remove lock files and let init recreate it.
        let lock = path.join(".git/config.lock");
        if lock.exists() {
            let _ = std::fs::remove_file(&lock);
        }
        let index_lock = path.join(".git/index.lock");
        if index_lock.exists() {
            let _ = std::fs::remove_file(&index_lock);
        }
    }

    // Write generic .gitignore only when one does not already exist.
    let gitignore_path = path.join(".gitignore");
    if !gitignore_path.exists() {
        std::fs::write(&gitignore_path, DEFAULT_GITIGNORE).map_err(|e| {
            let msg = format!("Failed to write .gitignore: {}", e);
            warn!("git_init_project: {} (path={})", msg, path.display());
            msg
        })?;
    }

    // git2::Repository::init is safe to call on an existing repo (idempotent).
    let repo = git2::Repository::init(path).map_err(|e| {
        let msg = format!("git2 init failed: {}", e);
        warn!("git_init_project: {} (path={})", msg, path.display());
        msg
    })?;

    // Stage all files (respecting .gitignore) — equivalent to `git add -A`.
    let mut index = repo.index().map_err(|e| {
        let msg = format!("git2 index failed: {}", e);
        warn!("git_init_project: {} (path={})", msg, path.display());
        msg
    })?;
    index
        .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
        .map_err(|e| {
            let msg = format!("git2 add_all failed: {}", e);
            warn!("git_init_project: {} (path={})", msg, path.display());
            msg
        })?;
    index.write().map_err(|e| {
        let msg = format!("git2 index write failed: {}", e);
        warn!("git_init_project: {} (path={})", msg, path.display());
        msg
    })?;
    let tree_oid = index.write_tree().map_err(|e| {
        let msg = format!("git2 write_tree failed: {}", e);
        warn!("git_init_project: {} (path={})", msg, path.display());
        msg
    })?;
    let tree = repo.find_tree(tree_oid).map_err(|e| {
        let msg = format!("git2 find_tree failed: {}", e);
        warn!("git_init_project: {} (path={})", msg, path.display());
        msg
    })?;

    // Commit with explicit author — no global git config required.
    let sig = git2::Signature::now("nanosandbox", "nanosb@local").map_err(|e| {
        let msg = format!("git2 signature failed: {}", e);
        warn!("git_init_project: {} (path={})", msg, path.display());
        msg
    })?;
    repo.commit(Some("HEAD"), &sig, &sig, "initial snapshot", &tree, &[])
        .map_err(|e| {
            let msg = format!("git2 commit failed: {}", e);
            warn!("git_init_project: {} (path={})", msg, path.display());
            msg
        })?;

    Ok(())
}

/// The state root: `$NANOSB_HOME` when set and non-empty, else
/// `.nanosandbox` under the user's home (the same rule as
/// `nanosb_host::supervisor::nanosb_home`; see
/// [`nanosb_platform::sys::nanosb_home`]).
fn state_home() -> PathBuf {
    nanosb_platform::sys::nanosb_home()
}

/// `$HOME/.nanosandbox`, where clones, sessions, the projects list and the
/// settings files lived before they followed `NANOSB_HOME` (up to v0.3.0). Windows
/// never had them there, so it is the state root.
#[cfg(unix)]
pub(crate) fn legacy_state_home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string())).join(".nanosandbox")
}

/// See above.
#[cfg(not(unix))]
pub(crate) fn legacy_state_home() -> PathBuf {
    state_home()
}

/// Whether `a` and `b` are the same place, also when it has two paths.
pub fn same_place(a: &Path, b: &Path) -> bool {
    a == b || real_path(a) == real_path(b)
}

/// `path` without the links in it, also when its end is not there (any more).
pub fn real_path(path: &Path) -> PathBuf {
    let mut above = path.ancestors();
    let found = above.find_map(|dir| Some((dir, dir.canonicalize().ok()?)));
    match found {
        Some((dir, real)) => match path.strip_prefix(dir) {
            Ok(rest) if !rest.as_os_str().is_empty() => real.join(rest),
            _ => real,
        },
        None => path.to_path_buf(),
    }
}

/// Whether `path` is `dir` or in it, by whatever links either is written with.
pub fn is_within(path: &Path, dir: &Path) -> bool {
    path.starts_with(dir) || real_path(path).starts_with(real_path(dir))
}

/// `~/.nanosandbox` when `NANOSB_HOME` is another folder. v0.3.0 had clones,
/// sessions and settings there all the same, so they are looked up there. It is
/// only ever read: it is the home of a nanosb without `NANOSB_HOME`, whose
/// sandboxes this one does not see. Nothing in it is written, removed or started
/// from.
pub fn other_home() -> Option<PathBuf> {
    let other = legacy_state_home();
    (!same_place(&state_home(), &other)).then_some(other)
}

/// Why `path` is left alone, and what to do: it is in a project clone of
/// [`other_home`]. `None`: it is not.
pub fn in_other_home(path: &Path) -> Option<String> {
    let clones = other_home()?.join(nanosb_platform::sys::home_dirs::CLONES);
    is_within(path, &clones).then(|| {
        format!(
            "the clone {} belongs to {}, not to this NANOSB_HOME, which only reads it. `{}` saves its work and removes it",
            path.display(),
            clones.parent().unwrap_or(&clones).display(),
            cleanup_command(&path.to_string_lossy())
        )
    })
}

/// The settings file `name` of the state root; where it is not there, the one of
/// [`other_home`], if that has it. Written is always the first.
pub(crate) fn file_to_read(name: &str) -> PathBuf {
    let own = state_home().join(name);
    let other = other_home().map(|home| home.join(name));
    match other.filter(|other| !own.exists() && other.exists()) {
        Some(other) => other,
        None => own,
    }
}

/// Which of the commits `ids` no ref of the user's repository at `path` has: one that
/// only lies there may be deleted by git at any time.
pub fn missing_commits(path: &Path, ids: &[String]) -> Result<Vec<String>, String> {
    let repo = crate::user_repo::UserRepo::of(path, None)?.open()?;
    let said = |e: git2::Error| e.message().to_string();
    // Most are where the save put them.
    let mut tips = std::collections::HashSet::new();
    for r in repo.references().map_err(said)? {
        let commit = r.and_then(|r| r.peel_to_commit());
        tips.extend(commit.ok().map(|c| c.id()));
    }
    let mut missing = Vec::new();
    for text in ids {
        let found = match git2::Oid::from_str(text) {
            Ok(id) => tips.contains(&id) || on_a_ref(&repo, id).map_err(said)?,
            Err(_) => false,
        };
        if !found {
            missing.push(text.clone());
        }
    }
    Ok(missing)
}

/// The ref to show for the commit `id` in the user's repository at `path`: `first` if it
/// has that, else one of nanosandbox's that does, else any. `None`: nobody knows.
pub fn ref_that_holds(path: &Path, first: &str, id: &str) -> Option<String> {
    let repo = crate::user_repo::UserRepo::of(path, None)
        .ok()?
        .open()
        .ok()?;
    let id = git2::Oid::from_str(id).ok()?;
    let has = |r: &git2::Reference<'_>| {
        let tip = r.peel_to_commit().map(|c| c.id());
        tip.is_ok_and(|tip| tip == id || repo.graph_descendant_of(tip, id).unwrap_or(false))
    };
    if repo.find_reference(first).is_ok_and(|r| has(&r)) {
        return Some(first.to_string());
    }
    let named = |glob: &str| {
        let mut all = repo.references_glob(glob).ok()?.flatten();
        let one = all.find(|r| !r.name_bytes().starts_with(b"refs/nanosb-incoming/") && has(r))?;
        Some(String::from_utf8_lossy(one.name_bytes()).into_owned())
    };
    ["refs/nanosb/*", "refs/nanosb-more/*", "refs/*"]
        .into_iter()
        .find_map(named)
}

/// Whether a ref of `repo` has the commit `id` in its history.
fn on_a_ref(repo: &git2::Repository, id: git2::Oid) -> Result<bool, git2::Error> {
    let commit = match repo.find_commit(id) {
        Err(e) if e.code() == git2::ErrorCode::NotFound => return Ok(false),
        commit => commit?,
    };
    let mut walk = repo.revwalk()?;
    walk.push_glob("refs/*")?;
    // What is older is of no interest.
    for parent in commit.parent_ids() {
        walk.hide(parent)?;
    }
    for at in walk {
        if at? == id {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Where every project's clones live: `<state root>/clones` (what
/// `nanosb gc` scans).
pub fn clones_root() -> PathBuf {
    state_home().join(nanosb_platform::sys::home_dirs::CLONES)
}

/// Every directory clones may be under, to know one by its path: [`clones_root`],
/// then `~/.nanosandbox/clones` when `NANOSB_HOME` points elsewhere (clones made
/// before they followed `NANOSB_HOME` stay there). What changes or removes clones
/// takes only the first ([`other_home`]).
pub fn clones_roots() -> Vec<PathBuf> {
    let mut roots = vec![clones_root()];
    let legacy = legacy_state_home().join(nanosb_platform::sys::home_dirs::CLONES);
    if !roots.contains(&legacy) {
        roots.push(legacy);
    }
    roots
}

/// The `<path-hash>` directory name of `source_path`'s clones: a
/// 16-character hex hash of the canonical source path.
fn clones_hash(source_path: &Path) -> String {
    let mut hasher = DefaultHasher::new();
    source_path.to_string_lossy().as_ref().hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Compute the clones directory for a given project source path:
/// `<clones_root>/<path-hash>/` (`$NANOSB_HOME/clones/…`, or
/// `~/.nanosandbox/clones/…` without it). This keeps clones out of the
/// project directory entirely. New clones go here.
pub fn clones_dir(source_path: &Path) -> PathBuf {
    clones_root().join(clones_hash(source_path))
}

/// `source_path`'s clone directories under every [`clones_roots`] entry, to look
/// at. (What may be changed is in [`clones_dir`].)
pub fn clones_dirs(source_path: &Path) -> Vec<PathBuf> {
    let hash = clones_hash(source_path);
    clones_roots().into_iter().map(|r| r.join(&hash)).collect()
}

/// Largest top-level loose file copied into a multi-repo clone base; a
/// larger one is skipped (see [`ProjectMount::skipped_loose`]).
pub const LOOSE_ITEM_MAX_BYTES: u64 = 50 * 1024 * 1024;

/// Most bytes of top-level loose files copied into one multi-repo clone
/// base, all files together (in name order); a file that would pass it is
/// skipped (see [`ProjectMount::skipped_loose`]).
pub const LOOSE_ITEMS_TOTAL_MAX_BYTES: u64 = 200 * 1024 * 1024;

/// Why a multi-repo project's top-level file was not copied into the clone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LooseSkipReason {
    /// The item is a symlink (never followed: it could point outside the project).
    Symlink,
    /// Larger than [`LOOSE_ITEM_MAX_BYTES`].
    TooLarge,
    /// Copying it would pass [`LOOSE_ITEMS_TOTAL_MAX_BYTES`] for all top-level files.
    OverTotal,
    /// Not a regular file (a socket, a FIFO, a device, …).
    NotRegular,
    /// Reading or copying it failed (the OS error).
    CopyFailed(String),
    /// The content of a file in Git LFS, over [`LFS_COPY_MAX`] in all: the
    /// sandbox has its pointer.
    LfsContent,
}

impl std::fmt::Display for LooseSkipReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LooseSkipReason::Symlink => f.write_str("a symlink"),
            LooseSkipReason::TooLarge => {
                write!(f, "over {} MB", LOOSE_ITEM_MAX_BYTES / (1024 * 1024))
            }
            LooseSkipReason::OverTotal => write!(
                f,
                "over the {} MB total for top-level files",
                LOOSE_ITEMS_TOTAL_MAX_BYTES / (1024 * 1024)
            ),
            LooseSkipReason::NotRegular => f.write_str("not a regular file"),
            LooseSkipReason::CopyFailed(e) => write!(f, "copy failed: {e}"),
            LooseSkipReason::LfsContent => write!(
                f,
                "its content in Git LFS, over the {} GB for all of them (where the disk can't share it, each is stored twice); the sandbox has its pointer",
                LFS_COPY_MAX >> 30
            ),
        }
    }
}

/// A file of the project that was left out of the clone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedLooseItem {
    /// Path relative to the project directory.
    pub path: PathBuf,
    pub reason: LooseSkipReason,
}

/// One line naming the skipped top-level files and why each was skipped:
/// "Not copied into the sandbox: link.txt (a symlink), big.bin (over 50 MB)".
pub fn skipped_loose_note(skipped: &[SkippedLooseItem]) -> String {
    let items: Vec<String> = skipped
        .iter()
        .take(5)
        .map(|s| format!("{} ({})", s.path.display(), s.reason))
        .collect();
    let more = match skipped.len() {
        n if n > 5 => format!(" and {} more", n - 5),
        _ => String::new(),
    };
    format!("Not copied into the sandbox: {}{more}", items.join(", "))
}

/// Copy a multi-repo project's top-level loose files into its clone base
/// `base` as real files (a symlink to the absolute host path would be
/// unreadable in the guest). A symlinked item, one that is not a regular
/// file, one over [`LOOSE_ITEM_MAX_BYTES`], one that would pass
/// [`LOOSE_ITEMS_TOTAL_MAX_BYTES`] and one that cannot be copied are
/// skipped with a warning and returned with the reason. Changes to these
/// copies are not carried back.
fn copy_loose_items(
    source: &Path,
    base: &Path,
    items: &[PathBuf],
    sandbox_id: &str,
) -> Vec<SkippedLooseItem> {
    copy_loose_items_capped(
        source,
        base,
        items,
        sandbox_id,
        LOOSE_ITEM_MAX_BYTES,
        LOOSE_ITEMS_TOTAL_MAX_BYTES,
    )
}

/// [`copy_loose_items`] with the per-file and total limits as arguments.
fn copy_loose_items_capped(
    source: &Path,
    base: &Path,
    items: &[PathBuf],
    sandbox_id: &str,
    max_each: u64,
    max_total: u64,
) -> Vec<SkippedLooseItem> {
    let mut skipped = Vec::new();
    let mut copied: u64 = 0;
    for item in items {
        let src = source.join(item);
        let dst = base.join(item);
        let reason = match std::fs::symlink_metadata(&src) {
            Err(e) => Some(LooseSkipReason::CopyFailed(e.to_string())),
            Ok(m) if m.file_type().is_symlink() => Some(LooseSkipReason::Symlink),
            Ok(m) if !m.is_file() => Some(LooseSkipReason::NotRegular),
            Ok(m) if m.len() > max_each => Some(LooseSkipReason::TooLarge),
            Ok(m) if copied.saturating_add(m.len()) > max_total => Some(LooseSkipReason::OverTotal),
            Ok(_) => match std::fs::copy(&src, &dst) {
                Ok(n) => {
                    copied = copied.saturating_add(n);
                    None
                }
                Err(e) => Some(LooseSkipReason::CopyFailed(e.to_string())),
            },
        };
        if let Some(reason) = reason {
            warn!(
                "loose item {} not copied: {} (sandbox_id={})",
                item.display(),
                reason,
                sandbox_id
            );
            skipped.push(SkippedLooseItem {
                path: item.clone(),
                reason,
            });
        }
    }
    skipped
}

/// One clone of a project mount and the branch recorded for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloneTarget {
    /// For the user: the sub-repo's path in a multi-repo project, else the
    /// project folder's name.
    pub label: String,
    /// The source repository.
    pub source: PathBuf,
    /// The clone.
    pub clone: PathBuf,
    /// The clone's branch, fetched to `refs/nanosb/<branch>`.
    pub branch: String,
}

/// The branch checked out in the clone at `clone_path`, if it can be read
/// (a detached or unreadable HEAD is `None`).
pub fn clone_branch(clone_path: &Path) -> Option<String> {
    let git = CloneGit::open(clone_path).ok()?;
    git.branch().map(str::to_string)
}

/// Whether the clone at `clone_path` is on `branch`; if not, why it is not
/// synced.
fn is_on(clone_path: &Path, branch: &str) -> Result<(), String> {
    let git = CloneGit::open(clone_path)?;
    match git.branch() {
        Some(on) if on == branch => Ok(()),
        on => {
            let on = on.unwrap_or("a detached HEAD");
            Err(format!("the clone is on {on} instead of {branch}"))
        }
    }
}

/// The branch a new clone of the repository at `repo_path` gets when
/// `desired` is asked for: `desired`, or `desired-2`, `-3`, … when a local
/// branch of that name exists (the resolver [`ProjectMount::setup`] uses).
pub fn unique_branch_name(repo_path: &Path, desired: &str) -> String {
    resolve_branch_name(repo_path, desired)
}

/// Resolve a unique branch name by appending `-2`, `-3`, etc. if the desired name already exists.
fn resolve_branch_name(repo_path: &Path, desired: &str) -> String {
    let repo = match git2::Repository::open(repo_path) {
        Ok(r) => r,
        Err(_) => return desired.to_string(),
    };
    if repo.find_branch(desired, git2::BranchType::Local).is_ok() {
        for i in 2..100 {
            let candidate = format!("{}-{}", desired, i);
            if repo
                .find_branch(&candidate, git2::BranchType::Local)
                .is_err()
            {
                return candidate;
            }
        }
    }
    desired.to_string()
}

/// Convert a clone branch name to the namespaced ref in the source repo.
///
/// The clone branch `nanosb/abc12345` is fetched to `refs/nanosb/abc12345`
/// in the source, keeping `refs/heads/` untouched.
pub fn branch_to_nanosb_ref(branch_name: &str) -> String {
    // Strip `refs/heads/` prefix if present, then strip `nanosb/` prefix
    // to get the short-id, then place under `refs/nanosb/`.
    let name = branch_name.trim_start_matches("refs/heads/");
    let short_id = name.trim_start_matches("nanosb/");
    format!("refs/nanosb/{}", short_id)
}

/// The commit that saves what the agent had not committed.
const AUTO_SAVE: &str = "nanosb: auto-save on sandbox destroy";

fn auto_save(git: &CloneGit, source: &git2::Repository) -> Result<(), String> {
    let saved = source.references_glob("refs/nanosb/*");
    let saved: Vec<git2::Oid> = saved
        .map(|all| all.flatten().filter_map(|r| r.target()).collect())
        .unwrap_or_default();
    git.commit_all_or(AUTO_SAVE, "nanosandbox", "nanosandbox@localhost", &saved)
        .map(|_| ())
}

/// Auto-commit any changes in a clone, whose sandbox is down, and fetch the
/// branch back to source under a namespaced ref (`refs/nanosb/<short-id>`),
/// keeping the source's `refs/heads/` untouched. The clone stays, and gets the
/// commit too.
fn auto_commit_and_sync(
    source_repo_path: &Path,
    clone_path: &Path,
    branch_name: &str,
    nanosb_ref: &str,
) -> Result<(), String> {
    let job = Job::Suspend {
        source: source_repo_path.to_path_buf(),
        clone: clone_path.to_path_buf(),
        branch: branch_name.to_string(),
        nanosb_ref: nanosb_ref.to_string(),
    };
    job.done().into_result().map(|_| ())
}

/// [`auto_commit_and_sync`], in this process.
pub(crate) fn commit_and_sync(
    source_repo_path: &Path,
    clone_path: &Path,
    branch_name: &str,
    nanosb_ref: &str,
) -> Result<(), String> {
    let run = || {
        let own = UserRepo::of(source_repo_path, Some(clone_path))?;
        let git = CloneGit::open_to_save(clone_path, &own)?;
        let source = own.open()?;
        auto_save(&git, &source)?;
        let repo = git.repo()?;
        let tip = repo
            .refname_to_id(&format!("refs/heads/{branch_name}"))
            .map_err(|_| format!("its clone has no branch {branch_name}"))?;
        save_base(&source, &git, branch_name, tip, nanosb_ref)
            .map_err(|e| format!("git2 fetch from clone failed: {e}"))?;
        // Saved all the same: the clone would commit it again.
        if let Err(e) = git.write_back_with(Vm::of(clone_path), Some(&Store::of(&source))) {
            warn!("auto_commit_and_sync: {}: {e}", clone_path.display());
        }
        Ok(())
    };
    run().inspect_err(|e: &String| {
        warn!(
            "auto_commit_and_sync: {e} (source={}, clone={}, branch={branch_name})",
            source_repo_path.display(),
            clone_path.display(),
        )
    })
}

/// The file beside `clone`, in the host's folder of clones, that says its object
/// files are its own ([`clone_git::own_files`]); it holds what tells the clone
/// from a later one of that name.
fn owned_marker(clone: &Path) -> PathBuf {
    let name = clone.file_name().unwrap_or_default().to_string_lossy();
    clone.with_file_name(format!(".own-{name}"))
}

fn identity(clone: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(clone).ok()?;
    let made = meta.created().or_else(|_| meta.modified()).ok()?;
    let made = made.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(format!("{}\n", made.as_nanos()))
}

/// Whether the object files of `clone` were made its own already.
pub fn is_owned(clone: &Path) -> bool {
    let told = std::fs::read_to_string(owned_marker(clone)).ok();
    told.is_some() && told == identity(clone)
}

/// Say that the object files of `clone` are its own.
pub fn mark_owned(clone: &Path) {
    if let Some(id) = identity(clone) {
        let _ = std::fs::write(owned_marker(clone), id);
    }
}

/// The file beside `clone` that says the user chose to keep it with work in
/// it that could not be saved ([`keep_clone`]).
fn kept_marker(clone: &Path) -> PathBuf {
    let name = clone.file_name().unwrap_or_default().to_string_lossy();
    clone.with_file_name(format!(".kept-{name}"))
}

/// Mark `clone` as one the user chose to keep, though its work could not be
/// saved. From then on nothing removes it (no `nanosb gc`, no desktop launch,
/// no Remove) but `nanosb cleanup`, which saves it first.
pub fn keep_clone(clone: &Path) -> std::io::Result<()> {
    if in_other_home(clone).is_some() {
        // Nothing here removes it.
        return Ok(());
    }
    std::fs::write(kept_marker(clone), b"")
}

/// Whether the user chose to keep `clone` ([`keep_clone`]).
pub fn is_kept_clone(clone: &Path) -> bool {
    kept_marker(clone).exists()
}

/// Held while clones of a project are copied into this home ([`import_clone`]), and
/// until the session that goes on in them is saved: nothing names them before that.
pub(crate) struct Importing {
    /// By the clones folder of a project.
    locks: std::collections::BTreeMap<PathBuf, std::fs::File>,
}

impl Importing {
    /// Begin to copy clones of `project`. Another one who does so is waited for.
    pub(crate) fn of(project: &Path) -> std::io::Result<Self> {
        let mut held = Self {
            locks: Default::default(),
        };
        held.cover(&clones_dir(project))?;
        Ok(held)
    }

    fn cover(&mut self, dir: &Path) -> std::io::Result<()> {
        if !self.locks.contains_key(dir) {
            std::fs::create_dir_all(dir.parent().unwrap_or(dir))?;
            let lock = nanosb_platform::sys::lock_exclusive(&import_lock(dir))?;
            self.locks.insert(dir.to_path_buf(), lock);
        }
        Ok(())
    }
}

/// Beside the clones folder `dir` of a project: locked while [`Importing`] is held.
fn import_lock(dir: &Path) -> PathBuf {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    dir.with_file_name(format!(".import-{name}.lock"))
}

/// Why `clone` stays for now: a session of its project is being copied into this
/// home, and may be about to name it.
pub fn being_imported(clone: &Path) -> Option<String> {
    let lock = import_lock(clone.parent()?);
    nanosb_platform::sys::is_locked(&lock)
        .unwrap_or(true)
        .then(|| "a saved session is being copied into this home now".to_string())
}

/// Prefix of the name that a clone has while it is copied into this home. What a copy
/// that was cut short left is of no use: the original is whole.
const IMPORT_PREFIX: &str = ".importing-";

/// A copy of `clone`, a project clone of [`other_home`], among this home's own.
/// Made whole or not at all; `clone` is only read. The caller knows that no sandbox
/// writes to it, and holds [`Importing`] until something names the copy.
pub(crate) fn import_clone(clone: &Path, held: &mut Importing) -> Result<PathBuf, String> {
    let other = other_home().map(|home| real_path(&home.join("clones")));
    let of_project = other
        .and_then(|other| {
            let clone = real_path(clone);
            Some(clone.strip_prefix(other).ok()?.parent()?.to_path_buf())
        })
        .filter(|dir| dir.components().count() == 1)
        .ok_or_else(|| format!("{} is no project clone", clone.display()))?;
    let failed = |e: std::io::Error| format!("{} can't be copied: {e}", clone.display());
    // By a program of that home.
    if removal_under_way(clone) || reset_under_way(clone) || save_under_way(clone) {
        return Err(format!(
            "{} is just being saved, reset or removed. Try again in a moment",
            clone.display()
        ));
    }
    let dir = clones_root().join(of_project);
    held.cover(&dir).map_err(failed)?;
    std::fs::create_dir_all(&dir).map_err(failed)?;
    let id = clone.file_name().unwrap_or_default().to_string_lossy();
    let part = dir.join(format!("{IMPORT_PREFIX}{id}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&part);
    let copied = tree_of(clone)
        .and_then(|before| {
            copy_whole(clone, &part)?;
            // What is not there was not said: the folder was changed meanwhile, or
            // somebody removed files of the copy.
            if before != tree_of(clone)? {
                return Err(std::io::Error::other("it was changed meanwhile"));
            }
            match tree_of(&part)?.first_difference(&before) {
                Some(path) => Err(std::io::Error::other(format!(
                    "{} is not the same in the copy",
                    path.display()
                ))),
                None => Ok(free_dir(&dir, &id)),
            }
        })
        .and_then(|to| std::fs::rename(&part, &to).map(|()| to));
    copied.map_err(|e| {
        let _ = std::fs::remove_dir_all(&part);
        failed(e)
    })
}

/// What is in a folder: of each path below it the kind, the size of a file (and when
/// it was written) or the target of a link.
#[derive(Debug, PartialEq, Eq)]
struct Tree(std::collections::BTreeMap<PathBuf, (Entry, Option<std::time::SystemTime>)>);

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Dir,
    File(u64),
    Link(PathBuf),
}

impl Tree {
    /// The first path that `other` has in another way, whenever it was written.
    fn first_difference(&self, other: &Tree) -> Option<PathBuf> {
        let what = |tree: &Tree, path: &PathBuf| match tree.0.get(path)? {
            (Entry::Dir, _) => Some("dir".to_string()),
            (Entry::File(size), _) => Some(size.to_string()),
            (Entry::Link(to), _) => Some(format!("-> {}", to.display())),
        };
        let mut paths = self.0.keys().chain(other.0.keys());
        paths.find(|p| what(self, p) != what(other, p)).cloned()
    }
}

/// See [`Tree`]. Sockets and pipes are left out, as [`copy_whole`] does.
fn tree_of(top: &Path) -> std::io::Result<Tree> {
    let mut found = std::collections::BTreeMap::new();
    let mut dirs = vec![PathBuf::new()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(top.join(&dir))? {
            let entry = entry?;
            let (path, meta) = (dir.join(entry.file_name()), entry.metadata()?);
            let kind = meta.file_type();
            let what = if kind.is_dir() {
                dirs.push(path.clone());
                (Entry::Dir, None)
            } else if kind.is_file() {
                (Entry::File(meta.len()), meta.modified().ok())
            } else if kind.is_symlink() {
                (Entry::Link(std::fs::read_link(entry.path())?), None)
            } else {
                continue;
            };
            found.insert(path, what);
        }
    }
    Ok(Tree(found))
}

/// Copy the folder `from` to `to`, which is not there: files, folders and links as
/// links.
fn copy_whole(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir(to)?;
    for entry in std::fs::read_dir(from)? {
        let (entry, kind) = entry.and_then(|e| e.file_type().map(|kind| (e, kind)))?;
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if kind.is_dir() {
            copy_whole(&from, &to)?;
        } else if kind.is_file() {
            std::fs::copy(&from, &to)?;
        } else if kind.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(std::fs::read_link(&from)?, &to)?;
        }
    }
    // Last: a folder may be read-only.
    std::fs::set_permissions(to, std::fs::metadata(from)?.permissions())
}

/// Remove what copies that were cut short left in the clones folder `dir`, unless one
/// is being made now.
fn sweep_imports(dir: &Path) {
    let left = |e: &std::fs::DirEntry| e.file_name().to_string_lossy().starts_with(IMPORT_PREFIX);
    let mut left = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(left)
        .peekable();
    if left.peek().is_none() {
        return;
    }
    if let Ok(Some(_held)) = nanosb_platform::sys::try_lock_exclusive(&import_lock(dir)) {
        for entry in left {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Where the clone for `short_id` goes in `clones`: `<short_id>`, or the
/// first `<short_id>-<n>` when something is there already. That may be the
/// only copy of a sandbox's work, so it is never written over.
fn free_clone_dir(clones: &Path, short_id: &str, source: &Path) -> PathBuf {
    // Best-effort: without it a clone is looked at with the user's global
    // settings only.
    let _ = std::fs::write(
        clones.join(SOURCE_FILE),
        source.to_string_lossy().as_bytes(),
    );
    free_dir(clones, short_id)
}

/// See [`free_clone_dir`].
fn free_dir(clones: &Path, short_id: &str) -> PathBuf {
    let first = clones.join(short_id);
    let taken = |p: &PathBuf| std::fs::symlink_metadata(p).is_ok() || is_kept_clone(p);
    if !taken(&first) {
        return first;
    }
    (2..)
        .map(|n| clones.join(format!("{short_id}-{n}")))
        .find(|p| !taken(p))
        .unwrap_or(first)
}

/// In a project's clones folder: the path of the project. Not in what a
/// sandbox sees, so it is the host's word.
const SOURCE_FILE: &str = ".source";

/// Remove `dir`, a project's clones folder, when no clone is in it any more.
pub fn drop_empty_clones_dir(dir: &Path) {
    drop_old_markers(dir);
    let only = std::fs::read_dir(dir)
        .is_ok_and(|mut all| all.all(|e| e.is_ok_and(|e| e.file_name() == SOURCE_FILE)));
    if only {
        let _ = std::fs::remove_file(dir.join(SOURCE_FILE));
        let _ = std::fs::remove_dir(dir);
    }
}

/// The project `clone` was made of, by its clones folder.
pub fn project_of(clone: &Path) -> Option<PathBuf> {
    // The folder of the project itself, or the one below for a repository of
    // several: a folder of clones is known by its name, and is the host's.
    clone.ancestors().skip(1).take(3).find_map(|dir| {
        if !is_clones_dir(dir) {
            return None;
        }
        let name = dir.file_name()?.to_string_lossy().into_owned();
        let text = nanosb_platform::beneath::Dir::open(dir)
            .and_then(|d| d.read(SOURCE_FILE, 16 << 10))
            .ok()?;
        let source = PathBuf::from(String::from_utf8(text).ok()?);
        (clones_hash(&source) == name).then_some(source)
    })
}

/// The user's repository `clone` was made of.
pub(crate) fn source_of(clone: &Path) -> Option<UserRepo> {
    let source = project_of(clone)?;
    let hash = clones_hash(&source);
    let dir = clone
        .ancestors()
        .skip(1)
        .find(|d| d.file_name().is_some_and(|n| *n == *hash))?;
    // `<id>`, or `<id>/<repository>`.
    let mut below = clone.strip_prefix(dir).ok()?.components();
    below.next();
    UserRepo::of(&source.join(below.as_path()), Some(clone)).ok()
}

/// Prefix of the name a clone gets when it is being deleted: from then on nobody
/// may use it.
const REMOVED_PREFIX: &str = ".removed-";

/// Prefix of the name a clone has while it is asked for the last time whether
/// anybody works in it ([`remove_clone`]). It is not to be deleted: it gets its name
/// back ([`put_back`]).
const ASIDE_PREFIX: &str = ".aside-";

/// Whether `dir` is a clone that was being deleted when that was cut short, or
/// about to be ([`remove_clone`]), or a copy that is not whole yet ([`import_clone`]):
/// what is there of it must never be taken for the clone (it would read as deletions).
pub fn is_removed_clone(dir: &Path) -> bool {
    dir.file_name().is_some_and(|n| {
        let n = n.to_string_lossy();
        [REMOVED_PREFIX, ASIDE_PREFIX, IMPORT_PREFIX]
            .iter()
            .any(|prefix| n.starts_with(prefix))
    })
}

/// The clone that the folder at `aside` is, and since when it has that name.
fn aside_from(aside: &Path) -> Option<(PathBuf, std::time::SystemTime)> {
    let name = aside.file_name()?.to_str()?.strip_prefix(ASIDE_PREFIX)?;
    let (name, stamp) = name.rsplit_once('-')?;
    let since = std::time::Duration::from_nanos(stamp.parse().ok()?);
    Some((
        aside.with_file_name(name),
        std::time::UNIX_EPOCH.checked_add(since)?,
    ))
}

/// Where `clone` was moved to by a removal that is not decided yet, or that could
/// not move it back.
pub fn aside_of(clone: &Path) -> Option<PathBuf> {
    let beside = std::fs::read_dir(clone.parent()?).ok()?;
    let mut beside = beside.flatten().map(|e| e.path());
    beside.find(|aside| aside_from(aside).is_some_and(|(of, _)| of == clone))
}

/// The clone that `path`, which is not there, is or is in, if it is only aside
/// ([`aside_of`]), and where.
pub fn moved_aside(path: &Path) -> Option<(PathBuf, PathBuf)> {
    let mut missing = path.ancestors().take_while(|p| !p.exists());
    missing.find_map(|clone| Some((clone.to_path_buf(), aside_of(clone)?)))
}

/// Give the clone at `aside` its name `clone` again. `Err` says where it is.
fn put_back(aside: &Path, clone: &Path) -> Result<(), String> {
    // An empty folder that somebody made in its place.
    let _ = std::fs::remove_dir(clone);
    let moved = move_dir(aside, clone, &|| None).unwrap_or(Ok(()));
    moved.or_else(|e| match e.kind() {
        // Another program was faster.
        std::io::ErrorKind::NotFound if clone.exists() => Ok(()),
        _ => Err(format!(
            "it was moved aside, and could not be moved back ({e}): it is at {} now, and `nanosb cleanup`, run in the project folder, moves it back",
            aside.display()
        )),
    })
}

/// Give `clone` its name back if a removal that was cut short, or that could not,
/// left it aside.
pub fn restore_clone(clone: &Path) -> Result<(), String> {
    if in_other_home(clone).is_some() {
        return Ok(());
    }
    aside_of(clone).map_or(Ok(()), |aside| put_back(&aside, clone))
}

/// The clone directories in `clones`, one project's clones directory, without
/// what a deletion that was cut short left ([`sweep_removed`]).
pub fn clones_in(clones: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(clones)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && !is_removed_clone(p))
        .collect();
    out.sort();
    Ok(out)
}

/// For how long a clone that is aside is left to the removal that moved it. That one
/// looks at all of the clone once more there, which takes seconds for a large one. If
/// it takes longer than this and the clone gets its name back meanwhile, the removal
/// does not find it any more, and leaves it.
const ASIDE_MAX: std::time::Duration = std::time::Duration::from_secs(120);

/// Finish the deletions in `clones` that were cut short, and give the clones their
/// name back whose removal was cut short before it was decided. What is returned
/// says where those are that can't get it back, or don't yet.
pub fn sweep_removed(clones: &Path) -> Vec<String> {
    sweep_imports(clones);
    drop_old_markers(clones);
    let mut stay = Vec::new();
    for entry in std::fs::read_dir(clones).into_iter().flatten().flatten() {
        let path = entry.path();
        if let Some((clone, since)) = aside_from(&path) {
            // (One that is asked about right now is left to who asks. If the clock
            // was set, that finds it gone and leaves the clone.)
            if since.elapsed().is_ok_and(|age| age < ASIDE_MAX) {
                stay.push(format!(
                    "the clone {}: a removal moved it to {} less than two minutes ago and may still look at it. `{}` moves it back now",
                    clone.display(),
                    path.display(),
                    cleanup_command(&clone.to_string_lossy())
                ));
                continue;
            }
            if let Err(why) = put_back(&path, &clone) {
                stay.push(format!("the clone {}: {why}", clone.display()));
            }
        } else if entry
            .file_name()
            .to_string_lossy()
            .starts_with(REMOVED_PREFIX)
        {
            let _ = std::fs::remove_dir_all(path);
        }
    }
    stay
}

/// When a removal asks whether its clone may go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moment {
    /// Before it touches the clone: a doubt can be waited for.
    Before,
    /// The clone does not have its name any more, so nobody can start in it, and
    /// who did before can be seen. It gets its name back if there is a doubt, at
    /// once: somebody may be waiting for it.
    Moved,
}

/// Whether a clone stays though its work is saved, and why.
type Keep = Box<dyn Fn(Moment) -> Option<String>>;

thread_local! {
    /// What a removal on this thread asks right before a clone goes.
    static KEEP: std::cell::RefCell<Option<Keep>> = const { std::cell::RefCell::new(None) };
}

/// Run `save`, which saves a clone and removes it; it is removed only if `keep`
/// has no reason against it at any [`Moment`], and is kept with that reason
/// otherwise.
pub fn removing_unless<T>(
    keep: impl Fn(Moment) -> Option<String> + 'static,
    save: impl FnOnce() -> T,
) -> T {
    struct Asked;
    impl Drop for Asked {
        fn drop(&mut self) {
            KEEP.set(None);
        }
    }
    KEEP.set(Some(Box::new(keep)));
    let _asked = Asked;
    save()
}

/// How long a clone that is to go waits for a look at it, which has 10 s to read
/// and then runs git; and for another program that has something of it open.
const LOOKED_AT: std::time::Duration = std::time::Duration::from_secs(30);
pub const IN_USE: std::time::Duration = std::time::Duration::from_secs(10);

/// Whether Windows refused to move a folder because something in it is open:
/// access denied, or a sharing violation.
fn in_use(e: &std::io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

/// Why a clone whose work is saved stays, as it could not be moved away.
fn not_moved(e: &std::io::Error, in_use: bool) -> String {
    match in_use {
        true => format!(
            "its work was saved, but another program has a file or folder in it open, so it could not be deleted ({e}): close that program (an editor, a terminal in that folder)"
        ),
        false => format!("its work was saved, but it could not be moved away to delete it: {e}"),
    }
}

/// Move the folder `from` to `to`. On Windows a folder can't be moved while a file
/// or folder in it is open: another program (a virus scanner, the app beside the
/// TUI) is given some time. `keep` is asked before each try; `Err`: its reason.
fn move_dir(
    from: &Path,
    to: &Path,
    keep: &dyn Fn() -> Option<String>,
) -> Result<std::io::Result<()>, String> {
    let until = std::time::Instant::now() + IN_USE;
    loop {
        if let Some(why) = keep() {
            return Err(why);
        }
        match std::fs::rename(from, to) {
            Err(e) if in_use(&e) && std::time::Instant::now() < until => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            moved => return Ok(moved),
        }
    }
}

/// The file beside `clone` that a removal holds locked from before it first asks who
/// works in the clone until that one is gone or stays.
fn removing_marker(clone: &Path) -> PathBuf {
    let name = clone.file_name().unwrap_or_default().to_string_lossy();
    clone.with_file_name(format!("{REMOVING_PREFIX}{name}"))
}

const REMOVING_PREFIX: &str = ".removing-";
const SAVING_PREFIX: &str = ".saving-";
const RESETTING_PREFIX: &str = ".resetting-";

thread_local! {
    /// The clones that this thread saves.
    static ALONE: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Held by whoever saves a clone, until that is over and the clone is removed if it is
/// to go: one at a time, in all programs. One who read a clone while another removed it
/// would save what was left of it as deletions.
struct Alone(PathBuf, #[allow(dead_code)] Option<Removing>);

impl Alone {
    /// `Err`: another one saves it all the time.
    fn with(clone: &Path) -> Result<Self, String> {
        let held = Self::unless(clone, &|| false)?;
        held.ok_or_else(|| "it was given up".to_string())
    }

    /// `Ok(None)`: `stopped` said so before it was held.
    fn unless(clone: &Path, stopped: &dyn Fn() -> bool) -> Result<Option<Self>, String> {
        Self::within(clone, LOOKED_AT, stopped)
    }

    fn within(
        clone: &Path,
        wait: std::time::Duration,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Option<Self>, String> {
        let mut marker = None;
        if !ALONE.with_borrow(|all| all.iter().any(|c| c == clone)) {
            let name = clone.file_name().unwrap_or_default().to_string_lossy();
            let place = clone.with_file_name(format!("{SAVING_PREFIX}{name}"));
            marker = match Removing::within(place, wait, stopped) {
                Ok(Some(held)) => Some(held),
                Ok(None) if stopped() => return Ok(None),
                Ok(None) => {
                    let does = match reset_under_way(clone) {
                        true => "a /discard is resetting",
                        false => "another program is saving",
                    };
                    return Err(format!(
                        "{does} the clone {}. Try again in a moment",
                        clone.display()
                    ));
                }
                // No locks here, or no folder: as it was without them.
                Err(_) => None,
            };
        }
        if stopped() {
            return Ok(None);
        }
        ALONE.with_borrow_mut(|all| all.push(clone.to_path_buf()));
        Ok(Some(Self(clone.to_path_buf(), marker)))
    }
}

impl Drop for Alone {
    fn drop(&mut self) {
        ALONE.with_borrow_mut(|all| {
            if let Some(at) = all.iter().rposition(|c| *c == self.0) {
                all.remove(at);
            }
        });
    }
}

/// Held while the files of a clone are reset: nobody saves it meanwhile, and a start
/// that looks for the clone waits ([`reset_under_way`]). Taken before it is asked who
/// works there: a start that is not seen then looks only later, and finds this.
pub struct Resetting(
    #[allow(dead_code)] Option<Removing>,
    #[allow(dead_code)] Alone,
);

impl Resetting {
    /// `Err`: somebody else saves or resets the clone.
    pub fn of(clone: &Path) -> Result<Self, String> {
        let held = Self::unless(clone, &|| false)?;
        held.ok_or_else(|| "it was given up".to_string())
    }

    /// `Ok(None)`: `stopped` said so before it was held.
    pub fn unless(clone: &Path, stopped: &dyn Fn() -> bool) -> Result<Option<Self>, String> {
        let Some(alone) = Alone::unless(clone, stopped)? else {
            return Ok(None);
        };
        let name = clone.file_name().unwrap_or_default().to_string_lossy();
        let marker = clone.with_file_name(format!("{RESETTING_PREFIX}{name}"));
        // (A start that looks has it for a moment.)
        let moment = std::time::Duration::from_millis(500);
        match Removing::within(marker, moment, &|| false) {
            Ok(None) => Err("the clone is being reset already".to_string()),
            Ok(held) => Ok(Some(Self(held, alone))),
            // No locks here: as it was without them.
            Err(_) => Ok(Some(Self(None, alone))),
        }
    }
}

/// Whether the clone that `path` is, or is in, is being reset ([`Resetting`]).
pub fn reset_under_way(path: &Path) -> bool {
    path.ancestors().take(3).any(|clone| {
        let name = clone.file_name().unwrap_or_default().to_string_lossy();
        let marker = clone.with_file_name(format!("{RESETTING_PREFIX}{name}"));
        nanosb_platform::sys::is_locked(&marker).unwrap_or(false)
    })
}

/// Whether another program saves `clone` now ([`Alone`]).
fn save_under_way(clone: &Path) -> bool {
    let name = clone.file_name().unwrap_or_default().to_string_lossy();
    let marker = clone.with_file_name(format!("{SAVING_PREFIX}{name}"));
    nanosb_platform::sys::is_locked(&marker).unwrap_or(false)
}

/// Remove the [`removing_marker`]s and those of [`Alone`] and [`Resetting`] in `clones` of
/// programs that died.
fn drop_old_markers(clones: &Path) {
    for entry in std::fs::read_dir(clones).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if [REMOVING_PREFIX, SAVING_PREFIX, RESETTING_PREFIX]
            .iter()
            .any(|p| name.starts_with(p))
        {
            // One that is held stays; this one goes as a removal's own does.
            drop(Removing::take(entry.path()));
        }
    }
}

/// Whether a removal of the clone that `path` is, or is in, is under way. It may
/// have asked who works there before a start could be seen, and move the clone
/// aside a while later: a start that waits for its end finds the clone, or finds
/// that it is gone. A removal that comes later sees the start first.
pub fn removal_under_way(path: &Path) -> bool {
    let mut clones = path.ancestors().take(3).map(removing_marker);
    clones.any(|marker| nanosb_platform::sys::is_locked(&marker).unwrap_or(false))
}

/// A held [`removing_marker`].
struct Removing(PathBuf, #[allow(dead_code)] std::fs::File);

impl Removing {
    /// `None`: another removal has it, or files can't be locked here.
    fn of(clone: &Path) -> Option<Self> {
        // A start that looks at it ([`removal_under_way`]) has it for a moment.
        let moment = std::time::Duration::from_millis(500);
        Self::within(removing_marker(clone), moment, &|| false).ok()?
    }

    /// `Ok(None)`: another one has `marker` for longer than `wait`, or until `stopped`.
    fn within(
        marker: PathBuf,
        wait: std::time::Duration,
        stopped: &dyn Fn() -> bool,
    ) -> std::io::Result<Option<Self>> {
        let until = std::time::Instant::now() + wait;
        loop {
            let taken = Self::take(marker.clone());
            // On Windows one that is just being deleted answers "access denied".
            let again = match &taken {
                Ok(held) => held.is_none(),
                Err(e) => cfg!(windows) && e.kind() == std::io::ErrorKind::PermissionDenied,
            };
            if !again || stopped() || std::time::Instant::now() > until {
                return taken;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// `Ok(None)`: another one has it now.
    fn take(marker: PathBuf) -> std::io::Result<Option<Self>> {
        loop {
            let Some(lock) = nanosb_platform::sys::try_lock_exclusive(&marker)? else {
                return Ok(None);
            };
            // Else its holder removed it after it was opened here, and nobody sees
            // this lock.
            if nanosb_platform::fs::is_at(&lock, &marker) {
                return Ok(Some(Self(marker, lock)));
            }
        }
    }
}

impl Drop for Removing {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Delete `clone`, whose work is saved, unless somebody works in it
/// ([`removing_unless`]). `Err`: it stays, and why.
///
/// Who starts a sandbox first makes that visible (its claim, its records) and then
/// looks whether the clone is there. Here it is the other way round: the clone's
/// name is taken away first, and then it is asked who works in it. So whatever
/// happens at the same moment, one of the two sees the other: a start that is not
/// seen here finds no clone and is refused, and one that found it is seen, and
/// the clone gets its name back.
///
/// Only then is it given up, by a second name: whoever is cut short (the app is
/// closed) leaves either a clone that gets its name back, or one that is deleted
/// ([`sweep_removed`]), and never half of it under its own name.
fn remove_clone(clone: &Path) -> Result<(), String> {
    let keep = |at| KEEP.with_borrow(|k| k.as_ref().and_then(|keep| keep(at)));
    // A look of this program is waited for: it holds the clone open. (One that
    // takes longer is told of.)
    let _turn = crate::looks::Turn::to_remove(clone, LOOKED_AT);
    let _removing = Removing::of(clone);
    let name = clone.file_name().unwrap_or_default().to_string_lossy();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let named = |prefix| clone.with_file_name(format!("{prefix}{name}-{stamp}"));
    let (aside, removed) = (named(ASIDE_PREFIX), named(REMOVED_PREFIX));
    // Asked before each try too: the save and the waits here can take minutes, and
    // a clone somebody works in is not to be moved without need.
    match move_dir(clone, &aside, &|| keep(Moment::Before))? {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(not_moved(&e, in_use(&e))),
    }
    let stays = |why: String| match put_back(&aside, clone) {
        Ok(()) => why,
        Err(lost) => format!("{why}; {lost}"),
    };
    if let Some(why) = keep(Moment::Moved) {
        return Err(stays(why));
    }
    if let Err(e) = move_dir(&aside, &removed, &|| None)? {
        return Err(stays(not_moved(&e, in_use(&e))));
    }
    if let Err(e) = std::fs::remove_dir_all(&removed) {
        warn!("could not delete all of {}: {e}", removed.display());
    }
    let _ = std::fs::remove_file(kept_marker(clone));
    let _ = std::fs::remove_file(owned_marker(clone));
    Ok(())
}

/// [`remove_clone`] for a multi-repo base; `Some` when it was kept.
fn remove_base(base: &Path) -> Option<CloneTeardown> {
    let why = remove_clone(base).err()?;
    Some(CloneTeardown {
        notes: vec![format!(
            "the clone was kept at {} because {why}. {}",
            base.display(),
            way_out(false, None, base)
        )],
        kept: true,
    })
}

/// What tearing down one clone did.
#[derive(Debug, Default)]
struct CloneTeardown {
    /// For the user: work saved somewhere other than `refs/nanosb/<base>`,
    /// or why the clone was kept.
    notes: Vec<String>,
    /// The clone directory was kept: something in it could not be saved.
    kept: bool,
}

impl CloneTeardown {
    fn keep(&mut self, label: &str, clone: &Path, why: &str, how: &str) {
        warn!("teardown: clone kept ({}): {why}", clone.display());
        self.kept = true;
        self.notes.push(format!(
            "{label}: the clone was kept at {} because {why}. {how}",
            clone.display()
        ));
    }
}

/// How many of the refs besides the clone's own branch are saved at most, and
/// how many of them in one go: what is saved stays saved when a later group
/// can't be, so trying again gets further.
const OTHERS_MAX: usize = 1000;
const OTHERS_GROUP: usize = 100;

/// Save the clone's commit `head`, which `src` names there (`HEAD`, a ref or
/// an object id), in `source` under `<nanosb_ref>-moved-<n>`, the first `n` with no
/// ref yet: an existing ref is never written. A `-moved-` ref already
/// holding `head` (an earlier teardown that kept the clone) is reused.
/// Returns the ref's name.
fn save_moved_head(
    source: &git2::Repository,
    clone: &CloneGit,
    nanosb_ref: &str,
    head: git2::Oid,
    src: &str,
) -> Result<String, String> {
    let prefix = format!("{nanosb_ref}-moved-");
    let existing = source
        .references_glob(&format!("{prefix}*"))
        .map_err(|e| e.to_string())?;
    for r in existing {
        let r = r.map_err(|e| e.to_string())?;
        if r.target() == Some(head) {
            complete(source, clone, &[head], &[], None)?;
            return r.name().map(str::to_string).map_err(|e| e.to_string());
        }
    }
    let held = bring(source, clone, &[(src.to_string(), head)])?;
    let name = free_moved_ref(source, nanosb_ref)?;
    write_ref(source, &name, head, None)?;
    held.settled(&[Written {
        name: name.clone(),
        id: head,
        was: None,
    }])?;
    Ok(name)
}

/// Make `name` in `source` hold `id`, which it has: a new ref, or in place of
/// `was`, never of anything else.
pub(crate) fn write_ref(
    source: &git2::Repository,
    name: &str,
    id: git2::Oid,
    was: Option<git2::Oid>,
) -> Result<(), String> {
    let log = "nanosb: saved a sandbox's work";
    let written = match was {
        Some(was) => source.reference_matching(name, id, true, was, log),
        None => source.reference(name, id, false, log),
    };
    written
        .map(|_| ())
        .map_err(|e| format!("{name} could not be written: {e}"))
}

/// The first `<nanosb_ref>-moved-<n>` that does not exist.
fn free_moved_ref(source: &git2::Repository, nanosb_ref: &str) -> Result<String, String> {
    (1..100_000)
        .map(|n| format!("{nanosb_ref}-moved-{n}"))
        .find(|name| source.find_reference(name).is_err())
        .ok_or_else(|| format!("no free {nanosb_ref}-moved-<n> ref"))
}

/// Whether a ref of `source` has commit `id` in its history. Anything
/// unreadable counts as no.
fn in_a_ref(source: &git2::Repository, id: git2::Oid) -> bool {
    if source.find_commit(id).is_err() {
        return false;
    }
    let reached = || -> Result<bool, git2::Error> {
        let mut walk = source.revwalk()?;
        walk.push(id)?;
        walk.hide_glob("*")?;
        Ok(walk.next().is_none())
    };
    reached().unwrap_or(false)
}

/// A ref for the object `id`, in the host's git directory `repo`.
fn name_for_fetch(repo: &git2::Repository, id: git2::Oid) -> Result<String, String> {
    let name = format!("refs/heads/nanosb-save-{id}");
    repo.reference(&name, id, true, "saved by nanosb")
        .map(|_| name)
        .map_err(|e| e.to_string())
}

/// A ref or stash of the clone that may need saving.
struct Other {
    /// For the user.
    what: String,
    /// The ref; `None` for an older stash, which none names.
    src: Option<String>,
    target: git2::Oid,
    commit: git2::Oid,
}

/// Save what only the clone's other branches, tags and stashes hold (commits
/// no ref of `source` reaches), each under a new `<nanosb_ref>-moved-<n>`, the
/// newest first; one that another one holds needs none. At most
/// [`OTHERS_MAX`] at once, and as many as there is time for: the rest is a
/// problem, and trying again goes on there. Returns a note per saved one; what failed goes to `problems`.
fn save_other_refs(
    source: &git2::Repository,
    clone_repo: &mut git2::Repository,
    clone: &CloneGit,
    nanosb_ref: &str,
    label: &str,
    problems: &mut Vec<String>,
) -> Vec<String> {
    let mut notes: Vec<String> = Vec::new();
    let mut found: Vec<Other> = Vec::new();
    let mut lost: Vec<String> = clone.odd_refs().to_vec();
    match clone_repo.references() {
        Err(e) => problems.push(format!("its branches could not be read: {e}")),
        Ok(refs) => {
            for r in refs {
                let r = match r {
                    Ok(r) => r,
                    Err(e) => {
                        problems.push(format!("one of its branches could not be read: {e}"));
                        continue;
                    }
                };
                let shown = String::from_utf8_lossy(r.name_bytes()).into_owned();
                if shown.starts_with("refs/remotes/") || shown == "refs/stash" {
                    continue;
                }
                let Some(target) = r.target() else {
                    continue;
                };
                let Ok(commit) = r.peel_to_commit() else {
                    // Not one of the project's own (a tag of a file, say).
                    if source.find_object(target, None).is_err() {
                        lost.push(shown);
                    }
                    continue;
                };
                found.push(Other {
                    what: match shown.strip_prefix("refs/heads/") {
                        Some(branch) => format!("its branch {branch}"),
                        None => format!("its {}", shown.trim_start_matches("refs/")),
                    },
                    src: Some(shown),
                    target,
                    commit: commit.id(),
                });
            }
        }
    }
    if let Err(e) = clone_repo.stash_foreach(|n, _, id| {
        found.push(Other {
            what: format!("its stash {n}"),
            src: None,
            target: *id,
            commit: *id,
        });
        true
    }) {
        problems.push(format!("its stashes could not be read: {e}"));
    }
    if !lost.is_empty() {
        let more = match lost.len() {
            n if n > 5 => format!(" and {} more", n - 5),
            _ => String::new(),
        };
        notes.push(format!(
            "{label}: {}{more} led to no commit git can read, so nothing of it was saved",
            lost[..lost.len().min(5)].join(", ")
        ));
    }
    let all: Vec<git2::Oid> = found.iter().map(|o| o.commit).collect();
    let unsaved = match only_in_clone(source, clone_repo, found) {
        Ok(u) => u,
        Err(e) => {
            problems.push(format!("its other branches could not be compared: {e}"));
            return notes;
        }
    };
    let most = clone_worker::up_to(OTHERS_MAX as u64) as usize;
    let mut saved = 0;
    let mut n = 0;
    for group in unsaved[..unsaved.len().min(most)].chunks(OTHERS_GROUP) {
        // The first one shows how it goes, whatever the time.
        if saved > 0 && clone_worker::in_time().is_err() {
            break;
        }
        match save_all(source, clone_repo, clone, nanosb_ref, group, &mut n) {
            Ok(names) => {
                saved += names.len();
                notes.extend(
                    group.iter().zip(names).map(|(o, saved_as)| {
                        format!("{label}: {} was saved as {saved_as}", o.what)
                    }),
                );
            }
            Err(e) => {
                problems.push(format!("saving its other branches failed: {e}"));
                return notes;
            }
        }
    }
    let left = unsaved.len() - saved;
    // Those that a ref of the project had already, too.
    if left == 0 {
        if let Err(e) = complete(source, clone, &all, &[], None) {
            problems.push(format!(
                "its other branches are not all in the project: {e}"
            ));
        }
    }
    if left > 0 {
        problems.push(clone_worker::over_a_limit(format!(
            "{left} more of its branches, tags or stashes have work of their own, and trying again goes on with them"
        )));
    }
    notes
}

/// Those of `found` with commits that no ref of `source` reaches, newest
/// first, without those another one of them reaches.
fn only_in_clone(
    source: &git2::Repository,
    clone_repo: &git2::Repository,
    found: Vec<Other>,
) -> Result<Vec<Other>, git2::Error> {
    use std::collections::{HashMap, HashSet};
    let mut theirs = HashSet::new();
    for r in source.references()?.flatten() {
        theirs.extend(r.target());
        theirs.extend(r.peel_to_commit().ok().map(|c| c.id()));
    }
    let mut by_commit: HashMap<git2::Oid, Other> = HashMap::new();
    for o in found {
        if !theirs.contains(&o.target) && !theirs.contains(&o.commit) {
            by_commit.entry(o.commit).or_insert(o);
        }
    }
    if by_commit.is_empty() {
        return Ok(Vec::new());
    }
    let mut walk = clone_repo.revwalk()?;
    walk.set_sorting(git2::Sort::TOPOLOGICAL | git2::Sort::TIME)?;
    for id in by_commit.keys() {
        walk.push(*id)?;
    }
    for id in theirs {
        if clone_repo.find_commit(id).is_ok() {
            walk.hide(id)?;
        }
    }
    let mut held: HashSet<git2::Oid> = HashSet::new();
    let mut out = Vec::new();
    for id in walk {
        let id = id?;
        let mut covered = held.remove(&id);
        if let Some(o) = by_commit.remove(&id) {
            if !covered {
                out.push(o);
            }
            covered = true;
        }
        if covered {
            held.extend(clone_repo.find_commit(id)?.parent_ids());
        }
    }
    Ok(out)
}

/// Fetch `unsaved` in one go, each to a `<nanosb_ref>-moved-<n>`, `n` being the
/// last one looked at. Returns the refs, each proven to hold what it should.
fn save_all(
    source: &git2::Repository,
    clone_repo: &git2::Repository,
    clone: &CloneGit,
    nanosb_ref: &str,
    unsaved: &[Other],
    n: &mut u32,
) -> Result<Vec<String>, String> {
    let mut wanted = Vec::new();
    for o in unsaved {
        // A fetch takes only what a ref names.
        let src = match &o.src {
            Some(src) => src.clone(),
            None => name_for_fetch(clone_repo, o.target)?,
        };
        wanted.push((src, o.target));
    }
    let held = bring(source, clone, &wanted)?;
    let mut names = Vec::new();
    let mut written = Vec::new();
    for (_, id) in wanted {
        let name = loop {
            *n += 1;
            let name = format!("{nanosb_ref}-moved-{n}");
            if source.find_reference(&name).is_err() {
                break name;
            }
        };
        write_ref(source, &name, id, None)?;
        written.push(Written {
            name: name.clone(),
            id,
            was: None,
        });
        names.push(name);
    }
    held.settled(&written)?;
    Ok(names)
}

/// Save the agent's extra git worktrees: their uncommitted changes and
/// detached HEADs. (Their branches are among the clone's.)
fn save_worktrees(
    source: &git2::Repository,
    clone: &CloneGit,
    nanosb_ref: &str,
    label: &str,
    problems: &mut Vec<String>,
) -> Vec<String> {
    let mut notes = Vec::new();
    for (name, git) in clone.worktrees() {
        let saved = git.and_then(|git| {
            let Some(git) = git else {
                notes.push(format!(
                    "{label}: the git worktree {name} is not in the clone, so only what was committed in it was saved"
                ));
                return Ok(());
            };
            auto_save(&git, source)?;
            let head = git.repo()?.head().ok().and_then(|h| h.target());
            if let Some(head) = head.filter(|h| in_a_ref(source, *h)) {
                complete(source, &git, &[head], &[], None)?;
            } else if let Some(head) = head {
                let saved_as = save_moved_head(source, &git, nanosb_ref, head, "HEAD")?;
                notes.push(format!(
                    "{label}: its git worktree {name} was saved as {saved_as}"
                ));
            }
            let more = notes_of(&git, nanosb_ref);
            notes.extend(more.iter().map(|n| format!("{label}: {n}")));
            Ok(())
        });
        if let Err(e) = saved {
            problems.push(format!("saving its git worktree {name} failed: {e}"));
        }
    }
    notes
}

fn is_same_dir(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Tear down the clone at `clone` of the repo at `source` (named `label` to
/// the user), set up on branch `base`: auto-commit its changes onto its
/// HEAD, fetch `base` back to `refs/nanosb/<base>`, and, when the agent
/// left HEAD on another branch or detached with commits `base` lacks, save
/// that HEAD under a new `refs/nanosb/<base>-moved-<n>` (with a note). So it
/// is when the agent renamed or deleted `base`: its work is in HEAD then.
/// Other branches and stashes with commits of their own are saved the same
/// way ([`save_other_refs`]). The clone is removed only when everything in it
/// was saved; otherwise it is kept and a note says where and why.
fn teardown_clone(source: &Path, clone: &Path, base: &str, label: &str) -> CloneTeardown {
    teardown_clone_with(source, clone, base, label, BaseMode::Recorded)
}

/// How [`save_in_place`] treats the clone's branch `base`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum BaseMode {
    /// On record (a teardown): `base` is fetched to `refs/nanosb/<base>`.
    Recorded,
    /// A leftover clone's own branch, found in the clone: `refs/nanosb/<base>`
    /// is only created or moved forward (a ref holding other work is never
    /// written: `base` goes to a new `-moved-<n>` ref instead).
    Leftover,
    /// A leftover clone whose own branch is not known: its HEAD is saved
    /// under a new `refs/nanosb/<base>-moved-<n>`.
    LeftoverUnknown,
}

/// The id of `name` in `repo`, if it resolves.
fn ref_id(repo: &git2::Repository, name: &str) -> Option<git2::Oid> {
    repo.refname_to_id(name).ok()
}

/// Fetch the clone's `base` (at `tip`) to `nanosb_ref` only when that is
/// safe for a ref that may not be this sandbox's: it does not exist yet, it
/// is an ancestor of `tip` (moved forward), or it already contains `tip`
/// (nothing to do). Otherwise `base` is saved under a new
/// `<nanosb_ref>-moved-<n>`, whose name is returned (for a note).
fn save_leftover_base(
    source: &git2::Repository,
    clone_repo: &git2::Repository,
    clone: &CloneGit,
    base: &str,
    tip: git2::Oid,
    nanosb_ref: &str,
) -> Result<Option<String>, String> {
    let was = ref_id(source, nanosb_ref);
    let forward = match was {
        None => true,
        Some(old) if old == tip || source.graph_descendant_of(old, tip).unwrap_or(false) => {
            return complete(source, clone, &[tip], &[], None).map(|()| None);
        }
        // `old` is in the clone only if the clone has it in its history, which
        // may be cut short: then its work goes to a ref of its own.
        Some(old) => clone_repo.graph_descendant_of(tip, old).unwrap_or(false),
    };
    let src = format!("refs/heads/{base}");
    if forward {
        let held = bring(source, clone, &[(src, tip)])?;
        write_ref(source, nanosb_ref, tip, was)?;
        held.settled(&[Written {
            name: nanosb_ref.to_string(),
            id: tip,
            was,
        }])?;
        return Ok(None);
    }
    save_moved_head(source, clone, nanosb_ref, tip, &src).map(Some)
}

/// Bring the clone's `base` (at `tip`) to `nanosb_ref`, where a recreate goes
/// on from it. Work that is there and not in `tip` (an earlier sandbox had a
/// branch of that name, or the agent rewrote its own) is kept under a new
/// `<nanosb_ref>-moved-<n>` first, whose name is returned, unless another ref
/// has it.
fn save_base(
    source: &git2::Repository,
    clone: &CloneGit,
    base: &str,
    tip: git2::Oid,
    nanosb_ref: &str,
) -> Result<Option<String>, String> {
    let was = ref_id(source, nanosb_ref);
    if was == Some(tip) {
        return complete(source, clone, &[tip], &[], None).map(|()| None);
    }
    let held = bring(source, clone, &[(format!("refs/heads/{base}"), tip)])?;
    // (In the project: the clone's history may be cut short.)
    let lost = was.filter(|&old| {
        !source.graph_descendant_of(tip, old).unwrap_or(false)
            && !elsewhere(source, old, nanosb_ref)
    });
    let kept = match lost {
        Some(old) => {
            let name = free_moved_ref(source, nanosb_ref)?;
            write_ref(source, &name, old, None)?;
            Some(name)
        }
        None => None,
    };
    write_ref(source, nanosb_ref, tip, was)?;
    held.settled(&[Written {
        name: nanosb_ref.to_string(),
        id: tip,
        was,
    }])?;
    Ok(kept)
}

/// Bring the clone's `branch` to the branch of that name in the user's
/// repository, for a pull request, with everything uncommitted as `commit` (a
/// message, and whose it is) first. Only forward: a branch of the user's with
/// other work, or one that is checked out, stays as it is. Only what was
/// `agreed` to. Returns the commit it is at then.
pub fn publish_branch(
    source: &UserRepo,
    clone: &Path,
    branch: &str,
    commit: Option<(&str, &str, &str)>,
    agreed: Option<&Agreed>,
) -> Result<String, String> {
    publish(source, clone, branch, commit, None, agreed)
}

/// [`publish_branch`] into a repository `to` that the app made for it and that
/// has nothing of the clone's yet: all of the branch's history is brought and
/// checked, but contents in Git LFS only for what is new after the commit
/// `known` (its id), whose files are known elsewhere. `known` must be the commit
/// the sandbox began with as the host recorded it, never one named by the clone:
/// what is before it is taken on trust.
pub fn publish_branch_after(
    to: &UserRepo,
    clone: &Path,
    branch: &str,
    commit: Option<(&str, &str, &str)>,
    known: &str,
    agreed: Option<&Agreed>,
) -> Result<String, String> {
    publish(to, clone, branch, commit, Some(known.to_string()), agreed)
}

fn publish(
    source: &UserRepo,
    clone: &Path,
    branch: &str,
    commit: Option<(&str, &str, &str)>,
    known: Option<String>,
    agreed: Option<&Agreed>,
) -> Result<String, String> {
    let job = Job::Publish {
        known,
        source: source.path().to_path_buf(),
        clone: clone.to_path_buf(),
        branch: branch.to_string(),
        commit: commit.map(|(m, n, e)| (m.to_string(), n.to_string(), e.to_string())),
        agreed: agreed.cloned(),
    };
    let mut said = job.done().into_result()?;
    said.pop().ok_or_else(|| "no answer".to_string())
}

/// Commit `paths` of the clone at `clone` (relative to it, as git names them)
/// as they are in its working tree, onto its branch `branch`, with `commit`'s
/// message, name and e-mail; the clone is told of it. Refused when the clone
/// is not on `branch` or git is in the middle of a merge or the like there.
/// `None`: there was nothing to commit in them.
pub fn commit_files(
    source: &UserRepo,
    clone: &Path,
    branch: &str,
    paths: &[Vec<u8>],
    commit: (&str, &str, &str),
) -> Result<Option<String>, String> {
    let (message, name, email) = commit;
    let job = Job::Commit {
        source: source.path().to_path_buf(),
        clone: clone.to_path_buf(),
        branch: branch.to_string(),
        paths: paths.to_vec(),
        commit: (message.to_string(), name.to_string(), email.to_string()),
    };
    Ok(job.done().into_result()?.pop())
}

/// [`commit_files`], in this process.
pub(crate) fn commit_here(
    source: &UserRepo,
    clone: &Path,
    branch: &str,
    paths: &[Vec<u8>],
    commit: (&str, &str, &str),
) -> Result<Option<String>, String> {
    let (message, name, email) = commit;
    let git = CloneGit::open_to_save(clone, source)?;
    if git.branch() != Some(branch) {
        let on = git.branch().unwrap_or("a detached HEAD");
        return Err(format!("the clone is on {on} instead of {branch}"));
    }
    if let Some(what) = git.in_the_middle_of() {
        return Err(format!(
            "the repository is in the middle of {what}. Finish it first"
        ));
    }
    let Some(id) = git.commit_only(paths, message, name, email)? else {
        return Ok(None);
    };
    let store = Store::of(&source.open()?);
    give_committed_lfs(&git, &store)?;
    git.write_back_with(Vm::Runs, Some(&store))
        .map_err(|e| format!("the clone could not take the commit: {e}"))?;
    Ok(Some(id.to_string()))
}

/// Put the contents in Git LFS that the commit just made in `git` holds new
/// into the project's `store`, as a save does ([`crate::bring::take_lfs`]:
/// its limits, all or none), before the clone is told of the commit: a commit
/// that is not saved at once would else have them only in the working tree,
/// where the agent may change them. One that is gone or changed since it was
/// read is a reason to commit again.
pub(crate) fn give_committed_lfs(git: &CloneGit, store: &Store) -> Result<(), String> {
    let pointers = git.new_lfs();
    if pointers.is_empty() {
        return Ok(());
    }
    let (taken, _) = crate::bring::take_lfs(store, git, &pointers, true)?;
    let (missing, _) = git.lfs_result();
    if let Some(path) = missing.first() {
        taken.iter().for_each(|p| store.drop_again(p));
        return Err(format!(
            "{path} changed while it was committed (Git LFS). Commit it again"
        ));
    }
    Ok(())
}

/// [`publish_branch`], in this process.
pub(crate) fn publish_here(
    source: &UserRepo,
    clone: &Path,
    branch: &str,
    commit: Option<(&str, &str, &str)>,
    known: Option<&str>,
    agreed: Option<&Agreed>,
) -> Result<String, String> {
    let known = known
        .map(git2::Oid::from_str)
        .transpose()
        .map_err(|e| format!("the commit it began with is not known: {e}"))?;
    let git = CloneGit::open_to_save(clone, source)?;
    let before = git.branch_tip(branch);
    let mut committed = false;
    if let Some((message, name, email)) = commit {
        if git.branch() != Some(branch) {
            let on = git.branch().unwrap_or("a detached HEAD");
            return Err(format!("the clone is on {on} instead of {branch}"));
        }
        let paths = git.uncommitted()?;
        if let (Some(agreed), Some(before)) = (agreed, before) {
            agreed.still(&before.to_string(), Some(&git.fingerprint(&paths)?))?;
        }
        committed = git
            .commit_paths(&paths, message, name, email)
            .map_err(|e| format!("the uncommitted changes could not be committed: {e}"))?
            .is_some();
    } else if let (Some(agreed), Some(before)) = (agreed, before) {
        agreed.still(&before.to_string(), None)?;
    }
    let repo = git.repo()?;
    let own = format!("refs/heads/{branch}");
    let tip = ref_id(&repo, &own).ok_or_else(|| format!("its clone has no branch {branch}"))?;
    let source = source.open()?;
    let was = ref_id(&source, &own);
    if was != Some(tip) {
        if is_checked_out(&source, &own) {
            return Err(format!(
                "{branch} is checked out in the project. Switch to another branch there first"
            ));
        }
        let wanted = [(own.clone(), tip)];
        let held = bring_but(&source, &git, &wanted, &|_| false, known)?;
        // In the project: the clone's history may be cut short.
        if was.is_some_and(|old| !source.graph_descendant_of(tip, old).unwrap_or(false)) {
            return Err(format!(
                "the project has a branch {branch} with work this sandbox does not have. Rename or delete it first"
            ));
        }
        write_ref(&source, &own, tip, was)?;
        held.settled(&[Written {
            name: own.clone(),
            id: tip,
            was,
        }])?;
    } else {
        complete(&source, &git, &[tip], &[&own], known)?;
    }
    // The agent goes on from that commit. If it changed the branch meanwhile
    // its own stands: what is pushed is in the project's repository.
    if committed {
        if let Err(e) = git.write_back_with(Vm::Runs, Some(&Store::of(&source))) {
            warn!("the clone was not told of the commit: {e}");
        }
    }
    Ok(tip.to_string())
}

/// Whether the file at `path` holds a pointer of Git LFS instead of its content.
pub fn is_lfs_pointer(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() < lfs::POINTER_MAX as u64)
        && std::fs::read(path).is_ok_and(|b| lfs::Pointer::parse(&b).is_some())
}

/// The paths of the files in Git LFS that the branch `branch` of `repo` has and
/// `base` has not, in any of its commits (both as git names them, full names are
/// safest: `refs/heads/…`). `repo` is the user's or one the app made, never a
/// sandbox's clone. `git push` alone sends their pointers, not their content.
pub fn lfs_files(repo: &UserRepo, branch: &str, base: &str) -> Result<Vec<String>, String> {
    let job = Job::LfsFiles {
        repo: repo.path().to_path_buf(),
        branch: branch.to_string(),
        base: base.to_string(),
    };
    job.done().into_result()
}

/// Whether `source` or a git worktree of it is on the branch `name`.
fn is_checked_out(source: &git2::Repository, name: &str) -> bool {
    let on = |repo: &git2::Repository| {
        let head = repo.find_reference("HEAD").ok();
        head.is_some_and(|h| h.symbolic_target_bytes() == Some(name.as_bytes()))
    };
    let names = source.worktrees().ok();
    let mut others = names.iter().flat_map(|n| n.iter()).filter_map(|n| {
        let tree = source.find_worktree(n.ok()??).ok()?;
        git2::Repository::open_from_worktree(&tree).ok()
    });
    on(source) || others.any(|o| on(&o))
}

/// Whether a ref of `source` other than `but` has commit `id` in its history. One whose
/// name differs from `but` only in letter case is taken for it: on macOS and Windows
/// they are one file, and what `but` is set to next, that one has too.
fn elsewhere(source: &git2::Repository, id: git2::Oid, but: &str) -> bool {
    let reached = || -> Result<bool, git2::Error> {
        let mut walk = source.revwalk()?;
        walk.push(id)?;
        for r in source.references()?.flatten() {
            let name = String::from_utf8_lossy(r.name_bytes()).to_lowercase();
            if name != but.to_lowercase() {
                if let Ok(c) = r.peel_to_commit() {
                    walk.hide(c.id())?;
                }
            }
        }
        Ok(walk.next().is_none())
    };
    reached().unwrap_or(false)
}

/// What the user is told of a save: a mode that could not be read, and contents in
/// Git LFS: `git lfs prune` keeps those of
/// branches and tags only, and one that nobody has can't be saved.
fn notes_of(git: &CloneGit, nanosb_ref: &str) -> Vec<String> {
    let (missing, refs) = git.lfs_result();
    let mut out = Vec::new();
    out.extend(git.unread_mode().map(|file| {
        format!(
            "whether files may be run could not be read ({file}): they were saved as git had them"
        )
    }));
    if let Some(first) = refs.first() {
        let and = match refs.len() {
            1 => String::new(),
            n => format!(" (and {} more refs of this save)", n - 1),
        };
        let how = match nanosb_platform::shell::is_plain(first) {
            true => format!(" (`git branch <name> {first}`{and})"),
            false => and,
        };
        out.push(format!(
            "it has files in Git LFS. Merge this work, or give it a branch{how}, before you run `git lfs prune`, which removes their content otherwise"
        ));
    }
    if !missing.is_empty() {
        let more = match missing.len() {
            n if n > 3 => format!(" and {} more", n - 3),
            _ => String::new(),
        };
        let fetch = match nanosb_platform::shell::is_plain(nanosb_ref) {
            true => format!("git lfs fetch origin {nanosb_ref}"),
            false => "git lfs fetch --all origin".to_string(),
        };
        out.push(format!(
            "{}{more}: only the pointer (Git LFS) was saved, the content is neither in the clone nor in the project. If the project's remote has it, `{fetch}` in the project gets it",
            missing[..missing.len().min(3)].join(", ")
        ));
    }
    out
}

/// What the user is told when [`save_base`] kept earlier work.
fn kept_earlier(nanosb_ref: &str, kept: &str) -> String {
    format!("{nanosb_ref} held other work, which is kept as {kept}")
}

/// Fetch the clone's `branch` to `refs/nanosb/<id>` of the repository at
/// `source` (`/sync`). Only what is committed; nothing is written in the
/// clone, so its sandbox may run. Returns what else to tell the user.
pub fn sync_clone(source: &Path, clone: &Path, branch: &str) -> Result<Vec<String>, String> {
    let job = Job::Sync {
        source: source.to_path_buf(),
        clone: clone.to_path_buf(),
        branch: branch.to_string(),
    };
    job.done().into_result()
}

/// [`sync_clone`], in this process.
pub(crate) fn sync_here(source: &Path, clone: &Path, branch: &str) -> Result<Vec<String>, String> {
    let source = UserRepo::of(source, Some(clone))?;
    let git = CloneGit::open_to_save(clone, &source)?;
    let tip = git
        .branch_tip(branch)
        .ok_or_else(|| format!("its clone has no branch {branch}"))?;
    let nanosb_ref = branch_to_nanosb_ref(branch);
    let source = source.open()?;
    let kept = save_base(&source, &git, branch, tip, &nanosb_ref)?;
    let kept = kept.iter().map(|k| kept_earlier(&nanosb_ref, k));
    Ok(kept.chain(notes_of(&git, &nanosb_ref)).collect())
}

/// [`teardown_clone`] with the [`BaseMode`] for `base`.
fn teardown_clone_with(
    source: &Path,
    clone: &Path,
    base: &str,
    label: &str,
    mode: BaseMode,
) -> CloneTeardown {
    let mut out = save_in_place(source, clone, base, label, mode);
    if !out.kept {
        if let Err(why) = remove_clone(clone) {
            out.keep(label, clone, &why, &way_out(false, None, clone));
        }
    }
    out
}

/// Save the work in `clone` as [`teardown_clone`] does, and leave the clone: one
/// repository of a clone of several, which goes as a whole ([`remove_base`]).
fn save_in_place(
    source: &Path,
    clone: &Path,
    base: &str,
    label: &str,
    mode: BaseMode,
) -> CloneTeardown {
    if !clone.exists() {
        return CloneTeardown::default();
    }
    let job = Job::Save {
        source: source.to_path_buf(),
        clone: clone.to_path_buf(),
        base: base.to_string(),
        label: label.to_string(),
        mode,
    };
    let Answer {
        notes,
        problems,
        over_a_limit,
        kind,
    } = job.done();
    let mut out = CloneTeardown { notes, kept: false };
    if !problems.is_empty() {
        let how = way_out(over_a_limit, kind, clone);
        out.keep(label, clone, &problems.join("; "), &how);
    }
    out
}

/// The command that saves and removes one clone that was kept, to paste into a
/// shell.
pub fn cleanup_command(clone: &str) -> String {
    let theirs = |home: PathBuf| is_within(Path::new(clone), &home.join("clones"));
    let home = match other_home().is_some_and(theirs) {
        true => "env -u NANOSB_HOME ",
        false => "",
    };
    let path = nanosb_platform::shell::word_or(clone, "path");
    format!("{home}nanosb cleanup --clone {path}")
}

/// What to do about `problems`, for which `clone` was kept (`over_a_limit`: one
/// of them is a limit): what helps for the first of them. (No full stop at the end, as in a note.)
fn way_out(over_a_limit: bool, kind: Option<Problem>, clone: &Path) -> String {
    // Of a project of several repositories, the folder of all of them.
    let whole = clone
        .ancestors()
        .find(|c| c.parent().is_some_and(is_clones_dir))
        .unwrap_or(clone);
    let again = cleanup_command(&whole.to_string_lossy());
    if over_a_limit {
        return format!("`{again} --no-limits`, run in the project folder, saves it without limits on size, memory and time");
    }
    let first_do = match kind {
        Some(Problem::Untouchable) => {
            return "Copy what you need from there by hand, then delete that folder".to_string()
        }
        Some(Problem::Lfs) => "Then",
        Some(Problem::OddFile) => "Delete that one, then",
        Some(Problem::Unpushed) => "Push that work from there, or move that folder out of the clone, then",
        Some(Problem::Incomplete) => "If the project's remote has the missing part, `git fetch` in the project gets it (`git fetch --unshallow` if the project itself has only a part). Then",
        Some(Problem::NoSpace) => "Free some disk space, then",
        Some(Problem::NoProject) => {
            return format!(
                "If the project was moved: `nanosb cleanup --project <its folder> {}`",
                again.trim_start_matches("nanosb cleanup ")
            )
        }
        None => "Once that is solved,",
    };
    format!("{first_do} `{again}`, run in the project folder, saves it")
}

/// Whether `dir` is one project's clones folder, by its name.
fn is_clones_dir(dir: &Path) -> bool {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    name.len() == 16 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Save everything the clone holds in `source`, in this process.
pub(crate) fn save_clone(
    source: &Path,
    clone: &Path,
    base: &str,
    label: &str,
    mode: BaseMode,
) -> Answer {
    let mut out = Answer::default();
    let mut problems = Vec::new();
    (|| {
        let own = match UserRepo::of(source, Some(clone)) {
            Ok(own) => own,
            Err(e) => return problems.push(e),
        };
        let git = match CloneGit::open_to_save(clone, &own) {
            Ok(g) => g,
            Err(e) => return problems.push(e),
        };
        let source_repo = match own.open() {
            Ok(r) => r,
            Err(e) => return problems.push(e),
        };
        if let Err(e) = auto_save(&git, &source_repo) {
            problems.push(format!(
                "its uncommitted changes could not be committed: {e}"
            ));
        }
        let mut clone_repo = match git.repo() {
            Ok(r) => r,
            Err(e) => return problems.push(e),
        };
        let nanosb_ref = branch_to_nanosb_ref(base);
        let base_oid = if mode == BaseMode::LeftoverUnknown {
            None
        } else {
            clone_repo
                .find_branch(base, git2::BranchType::Local)
                .ok()
                .and_then(|b| b.get().target())
        };
        match (base_oid, mode) {
            (Some(tip), BaseMode::Recorded) => {
                match save_base(&source_repo, &git, base, tip, &nanosb_ref) {
                    Ok(kept) => out.notes.extend(
                        kept.map(|k| format!("{label}: {}", kept_earlier(&nanosb_ref, &k))),
                    ),
                    Err(e) => problems.push(format!("fetching {base} back failed: {e}")),
                }
            }
            (Some(tip), _) => {
                match save_leftover_base(&source_repo, &clone_repo, &git, base, tip, &nanosb_ref)
                {
                    Ok(None) => {}
                    Ok(Some(saved_as)) => out.notes.push(format!(
                        "{label}: {nanosb_ref} already holds other work, so {base} was saved as {saved_as}"
                    )),
                    Err(e) => problems.push(format!("saving {base} failed: {e}")),
                }
            }
            // Renamed or deleted by the agent: its HEAD is saved below.
            (None, _) => {}
        }
        let on = git.branch().map(str::to_string);
        let on_base = base_oid.is_some() && on.as_deref() == Some(base);
        let head = match clone_repo.head() {
            _ if on_base => None,
            Ok(h) => h.target(),
            // An unborn HEAD has no commit to save.
            Err(e) if e.code() == git2::ErrorCode::UnbornBranch => {
                if base_oid.is_none() && mode != BaseMode::LeftoverUnknown {
                    problems.push(format!(
                        "its branch {base} is gone and it is on a branch without a commit"
                    ));
                }
                None
            }
            Err(e) => {
                problems.push(format!("its HEAD could not be read: {e}"));
                None
            }
        };
        // HEAD already inside `base` (e.g. `git checkout -b x` with no new
        // commit) is saved with it. An unreadable graph counts as not
        // inside: saving it again is the safe side.
        let head = head.filter(|&head| {
            !base_oid.is_some_and(|b| {
                b == head || clone_repo.graph_descendant_of(b, head).unwrap_or(false)
            })
        });
        let now = on.clone().unwrap_or_else(|| "a detached HEAD".to_string());
        let src = on
            .as_deref()
            .map_or_else(|| "HEAD".to_string(), |b| format!("refs/heads/{b}"));
        let saved = head.map(|head| save_moved_head(&source_repo, &git, &nanosb_ref, head, &src));
        match saved {
            None => {}
            Some(Ok(saved_as)) if mode == BaseMode::LeftoverUnknown => out.notes.push(format!(
                "{label}: no record names this clone's branch; its work on {now} was saved as {saved_as}"
            )),
            Some(Ok(saved_as)) if base_oid.is_none() => out.notes.push(format!(
                "{label}: its branch {base} was renamed or deleted in the sandbox; its work, on {now}, was saved as {saved_as}"
            )),
            Some(Ok(saved_as)) => out.notes.push(format!(
                "{label}: the clone was on {now}, not {base}; its work was saved as {saved_as}"
            )),
            Some(Err(e)) => problems.push(format!(
                "the clone is on {now}, not {base}, and saving its work failed: {e}"
            )),
        }
        // Nothing more can be written where that already failed.
        if problems.is_empty() {
            let more = save_worktrees(&source_repo, &git, &nanosb_ref, label, &mut problems);
            out.notes.extend(more);
            let more = save_other_refs(
                &source_repo,
                &mut clone_repo,
                &git,
                &nanosb_ref,
                label,
                &mut problems,
            );
            out.notes.extend(more);
        }
        // A HEAD that is on no branch is not among those.
        if let (true, Some(head)) = (problems.is_empty(), clone_repo.head().ok()) {
            let head: Vec<_> = head.target().into_iter().collect();
            if let Err(e) = complete(&source_repo, &git, &head, &[], None) {
                problems.push(format!("its work is not all in the project: {e}"));
            }
        }
        // The clone stays, and goes on from what was committed here: trying
        // again, and work that is done in it until then, build on it.
        if !problems.is_empty() {
            let store = Store::of(&source_repo);
            if let Err(e) = git.write_back_with(Vm::of(clone), Some(&store)) {
                warn!("{} was not told of the commit: {e}", clone.display());
            }
        }
        let more = notes_of(&git, &nanosb_ref);
        out.notes
            .extend(more.iter().map(|n| format!("{label}: {n}")));
    })();
    out.problems = problems;
    out
}

/// Save and remove `clone_dir`, a leftover clone of the project `project`
/// (as detected, never set up) whose sandbox is gone and whose clone no
/// pane records (`nanosb cleanup`, `nanosb gc`, the desktop's orphan
/// clean-up and remove). The ref written is never taken from the clone's
/// HEAD (the agent controls it, and `refs/nanosb/main` may be another
/// sandbox's). The sandbox's own branch is `branch` (its `nanosb.branch`
/// label, when known) if the clone has it, else the automatic
/// `nanosb/<dir name>` if it has that. That branch goes to
/// `refs/nanosb/<branch>`, where a recreate resumes it, but only when the
/// ref is new or moves forward: a ref holding other work is never written
/// (the branch goes to a new `-moved-<n>` ref, with a note). A HEAD moved
/// off it is saved under a new `refs/nanosb/<branch>-moved-<n>`. A clone
/// with neither has only its HEAD saved, under a new
/// `refs/nanosb/<id>-moved-<n>`. In a multi-repo base directory each sub-clone is
/// saved, and the whole is removed only when every one was.
///
/// `Ok(notes)` when the clone is gone; `Err` (every note, the kept clones'
/// paths and reasons included) when anything was kept.
pub fn save_leftover_clone(
    project: &ProjectMount,
    clone_dir: &Path,
    branch: Option<&str>,
) -> Result<Vec<String>, String> {
    let id = clone_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| format!("{} is not a clone directory", clone_dir.display()))?;
    let _alone = Alone::with(clone_dir)?;
    let auto = format!("nanosb/{id}");
    // The clone's own branch and how to save it.
    let own = |clone: &Path| -> (String, BaseMode) {
        let git = CloneGit::open(clone).ok();
        let has = |name: &str| git.as_ref().is_some_and(|g| g.branch_tip(name).is_some());
        match branch {
            Some(b) if has(b) => (b.to_string(), BaseMode::Leftover),
            _ if has(&auto) => (auto.clone(), BaseMode::Leftover),
            _ => (auto.clone(), BaseMode::LeftoverUnknown),
        }
    };
    let mut results = Vec::new();
    match &project.layout {
        ProjectLayout::SingleRepo { repo_path, .. } => {
            let label = project
                .source_path
                .file_name()
                .map_or_else(|| id.clone(), |n| n.to_string_lossy().into_owned());
            let (base, mode) = own(clone_dir);
            results.push(teardown_clone_with(
                repo_path, clone_dir, &base, &label, mode,
            ));
        }
        ProjectLayout::MultiRepo { repos, .. } => {
            for repo in repos {
                let sub = clone_dir.join(&repo.relative_path);
                let label = repo.relative_path.display().to_string();
                let (base, mode) = own(&sub);
                results.push(save_in_place(
                    &repo.absolute_path,
                    &sub,
                    &base,
                    &label,
                    mode,
                ));
            }
            // A repository in there that the project does not have (any more,
            // or because it is another project's clone) was not saved.
            let mut dirs = vec![clone_dir.to_path_buf()];
            let inside = std::fs::read_dir(clone_dir).into_iter().flatten();
            dirs.extend(inside.flatten().map(|e| e.path()));
            for dir in dirs {
                let known = repos
                    .iter()
                    .any(|r| clone_dir.join(&r.relative_path) == dir);
                if !known && std::fs::symlink_metadata(dir.join(".git")).is_ok() {
                    results.push(CloneTeardown {
                        notes: vec![format!(
                            "the clone was kept at {} because the project has no such repository",
                            dir.display()
                        )],
                        kept: true,
                    });
                }
            }
            if !results.iter().any(|r| r.kept) {
                results.extend(remove_base(clone_dir));
            }
        }
        ProjectLayout::NoGit => {
            return Err(format!(
            "{} was kept: the project is not a git repository, so its work cannot be fetched back",
            clone_dir.display()
        ))
        }
    }
    let kept = results.iter().any(|r| r.kept);
    let notes: Vec<String> = results.into_iter().flat_map(|r| r.notes).collect();
    if kept {
        Err(notes.join("; "))
    } else {
        Ok(notes)
    }
}

/// Whether `project` has the history that `clone` was made from: what the
/// clone's remote had then. For a project of several repositories, of each one
/// that is in the clone.
pub fn shares_history(project: &ProjectMount, clone: &Path) -> bool {
    let shares = |source: &Path, clone: &Path| {
        let source = UserRepo::of(source, Some(clone)).and_then(|s| s.open());
        match (source, CloneGit::open(clone)) {
            (Ok(source), Ok(git)) => git.remote_tips().any(|id| source.find_commit(id).is_ok()),
            _ => false,
        }
    };
    match &project.layout {
        ProjectLayout::SingleRepo { repo_path, .. } => shares(repo_path, clone),
        ProjectLayout::MultiRepo { repos, .. } => {
            let mut there = repos
                .iter()
                .map(|r| (&r.absolute_path, clone.join(&r.relative_path)))
                .filter(|(_, c)| c.exists())
                .peekable();
            there.peek().is_some() && there.all(|(source, c)| shares(source, &c))
        }
        ProjectLayout::NoGit => false,
    }
}

/// The source repository of `clone_dir`, a leftover clone (or multi-repo
/// base) in a project's clones directory (`<clones>/<project hash>/<id>`),
/// for `nanosb gc`, which has no project path: a path the clone's `origin`
/// names (a sub-clone's, or one of its parents, for a multi-repo base) is
/// taken only when its [`clones_dir`] hash is that directory's, so an
/// agent-edited `origin` never picks another repository.
pub fn leftover_clone_project(clone_dir: &Path) -> Option<PathBuf> {
    let hash = clone_dir
        .parent()?
        .file_name()?
        .to_string_lossy()
        .into_owned();
    let matches = |p: &Path| {
        clones_dir(p)
            .file_name()
            .is_some_and(|h| h.to_string_lossy() == hash)
    };
    if let Some(source) = project_of(clone_dir) {
        return Some(source);
    }
    let mut gits = vec![clone_dir.to_path_buf()];
    if let Ok(entries) = std::fs::read_dir(clone_dir) {
        // More than any project has repositories.
        gits.extend(entries.take(1000).flatten().map(|e| e.path()));
    }
    for dir in gits {
        let Some(url) = clone_git::origin_of(&dir.as_path().into()) else {
            continue;
        };
        let url = url.trim_start_matches("file://");
        if let Some(found) = Path::new(url).ancestors().find(|p| matches(p)) {
            return Some(found.to_path_buf());
        }
    }
    None
}

// ── ProjectMount implementation ──────────────────────────────────────

impl ProjectMount {
    /// The host-owned review location for this mount: the source repository plus
    /// the namespaced ref (`refs/nanosb/<id>`) the agent's commits are fetched to.
    /// Diff/status run against this, never inside the agent-writable clone.
    /// `None` for a copied folder, which has no repository but the clone.
    pub fn review_target(&self) -> Option<(UserRepo, String)> {
        let (source, branch) = self.created_branches.first()?;
        let source = UserRepo::of(source, self.worktree_base.as_deref()).ok()?;
        Some((source, branch_to_nanosb_ref(branch)))
    }

    /// Every clone with its recorded branch: the clone of a single repo, or
    /// each sub-clone of a multi-repo project paired with `created_branches`
    /// by position (as the teardown pairs them). Empty before a branch is
    /// recorded (a deferred setup not yet synced).
    pub fn clone_targets(&self) -> Vec<CloneTarget> {
        let Some(base) = &self.worktree_base else {
            return Vec::new();
        };
        match &self.layout {
            ProjectLayout::MultiRepo { repos, .. } => repos
                .iter()
                .zip(&self.created_branches)
                .map(|(repo, (source, branch))| CloneTarget {
                    label: repo.relative_path.display().to_string(),
                    source: source.clone(),
                    clone: base.join(&repo.relative_path),
                    branch: branch.clone(),
                })
                .collect(),
            _ => self
                .created_branches
                .first()
                .map(|(source, branch)| CloneTarget {
                    label: self.source_path.file_name().map_or_else(
                        || self.source_path.display().to_string(),
                        |n| n.to_string_lossy().into_owned(),
                    ),
                    source: source.clone(),
                    clone: base.clone(),
                    branch: branch.clone(),
                })
                .into_iter()
                .collect(),
        }
    }

    /// Detect the git layout of a project directory.
    ///
    /// Returns a `ProjectMount` describing whether the path is a single git repo,
    /// contains multiple git repos, or has no git presence.
    pub fn detect(path: &Path) -> Result<Self, String> {
        let canonical = path.canonicalize().map_err(|e| {
            let msg = format!(
                "Path does not exist or cannot be resolved: {}: {}",
                path.display(),
                e
            );
            warn!("ProjectMount::detect: {}", msg);
            msg
        })?;
        // Reject paths that are the user's home directory — scanning/cloning
        // a home dir is almost never intended.
        if let Some(home) = dirs::home_dir() {
            if let Ok(canon_home) = home.canonicalize() {
                if canonical == canon_home {
                    let msg = format!(
                        "Refusing to use home directory as project path: {}. \
                         Please specify a project subdirectory instead.",
                        canonical.display()
                    );
                    warn!("ProjectMount::detect: {}", msg);
                    return Err(msg);
                }
            }
        }

        if let Some(listed) = crate::gathered::listed(&state_home(), &canonical)? {
            return Self::of_gathered(canonical, listed);
        }

        // Check if the path itself is a git repo
        if canonical.join(".git").exists() {
            if let Some(branch) = git_current_branch(&canonical)? {
                return Ok(ProjectMount {
                    source_path: canonical.clone(),
                    layout: ProjectLayout::SingleRepo {
                        repo_path: canonical,
                        current_branch: branch,
                    },
                    worktree_base: None,
                    created_branches: Vec::new(),
                    deferred_branch: None,
                    skipped_loose: Vec::new(),
                });
            }
            // A repo with no commits yet cannot be cloned, so snapshot the
            // directory (excluding .git) into a fresh clone instead.
            warn!(
                "ProjectMount::detect: {} is a git repo with no commits; using snapshot",
                canonical.display()
            );
            return Ok(ProjectMount {
                source_path: canonical,
                layout: ProjectLayout::NoGit,
                worktree_base: None,
                created_branches: Vec::new(),
                deferred_branch: None,
                skipped_loose: Vec::new(),
            });
        }

        // Scan immediate children for git repos
        let entries = std::fs::read_dir(&canonical).map_err(|e| {
            let msg = format!("Cannot read directory {}: {}", canonical.display(), e);
            warn!("ProjectMount::detect: {}", msg);
            msg
        })?;

        let mut repos = Vec::new();
        let mut loose_items = Vec::new();

        for entry in entries {
            let entry = entry.map_err(|e| {
                let msg = format!("Failed to read directory entry: {}", e);
                warn!(
                    "ProjectMount::detect: {} (path={})",
                    msg,
                    canonical.display()
                );
                msg
            })?;
            let name = entry.file_name();
            let name_str = name.to_string_lossy();

            // Skip hidden directories/files
            if name_str.starts_with('.') {
                continue;
            }

            let child_path = entry.path();

            if child_path.is_dir() && child_path.join(".git").exists() {
                if let Some(branch) = git_current_branch(&child_path)? {
                    repos.push(GitRepo {
                        relative_path: PathBuf::from(&*name_str),
                        absolute_path: child_path,
                        current_branch: branch,
                    });
                }
            } else if child_path.is_file() {
                // Only collect loose *files* (Makefile, docker-compose.yml, etc.)
                // — never loose directories.
                loose_items.push(PathBuf::from(&*name_str));
            }
        }

        // Sort for deterministic ordering
        repos.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        loose_items.sort();

        let layout = if repos.is_empty() {
            ProjectLayout::NoGit
        } else {
            ProjectLayout::MultiRepo { repos, loose_items }
        };

        Ok(ProjectMount {
            source_path: canonical,
            layout,
            worktree_base: None,
            created_branches: Vec::new(),
            deferred_branch: None,
            skipped_loose: Vec::new(),
        })
    }

    /// The project whose repositories are `listed` ([`crate::gathered`]). Each one has
    /// to be there: one that is left out would lose its clone's work.
    fn of_gathered(
        source_path: PathBuf,
        listed: Vec<crate::gathered::Gathered>,
    ) -> Result<Self, String> {
        let repos = listed.into_iter().map(|r| {
            let gone = || format!("There is no Git repository at {}", r.path.display());
            let absolute_path = r.path.canonicalize().map_err(|_| gone())?;
            if !absolute_path.join(".git").exists() {
                return Err(gone());
            }
            let branch = git_current_branch(&absolute_path)?;
            Ok(GitRepo {
                relative_path: r.name.into(),
                current_branch: branch.ok_or_else(|| {
                    format!("The repository at {} has no commits yet", r.path.display())
                })?,
                absolute_path,
            })
        });
        Ok(ProjectMount {
            source_path,
            layout: ProjectLayout::MultiRepo {
                repos: repos.collect::<Result<_, String>>()?,
                loose_items: Vec::new(),
            },
            worktree_base: None,
            created_branches: Vec::new(),
            deferred_branch: None,
            skipped_loose: Vec::new(),
        })
    }

    /// The branches the clones start from, where `strategy` names others than the
    /// checked-out ones.
    fn note_starts(&mut self, strategy: &BranchStrategy) {
        match &mut self.layout {
            ProjectLayout::SingleRepo {
                repo_path,
                current_branch,
            } => *current_branch = strategy.started(repo_path, current_branch),
            ProjectLayout::MultiRepo { repos, .. } => {
                for r in repos {
                    r.current_branch = strategy.started(&r.absolute_path, &r.current_branch);
                }
            }
            ProjectLayout::NoGit => {}
        }
    }

    /// Set up local clones for the project, creating an isolated copy for the sandbox.
    ///
    /// Returns the path to the clone base directory that should be mounted into the VM.
    pub fn setup(
        &mut self,
        sandbox_id: &str,
        strategy: &BranchStrategy,
    ) -> Result<PathBuf, String> {
        let clones = clones_dir(&self.source_path);
        self.setup_in(&clones, sandbox_id, strategy)
    }

    /// [`ProjectMount::setup`] with an explicit per-project clones directory
    /// instead of [`clones_dir`] (`$NANOSB_HOME/clones/<hash>`), so callers
    /// such as tests can keep clones out of the real home.
    pub fn setup_in(
        &mut self,
        clones: &Path,
        sandbox_id: &str,
        strategy: &BranchStrategy,
    ) -> Result<PathBuf, String> {
        let short_id = if sandbox_id.len() > 8 {
            &sandbox_id[..8]
        } else {
            sandbox_id
        };

        strategy.check_layout(&self.layout)?;
        self.note_starts(strategy);
        let (branch_name, resume) = strategy.branch(short_id);

        match &self.layout {
            ProjectLayout::NoGit => {
                // Create the clone directory first, snapshot the source into it,
                // then treat the clone as the SingleRepo for all subsequent operations.
                // The source directory is NEVER modified.
                let clones = clones.to_path_buf();
                std::fs::create_dir_all(&clones).map_err(|e| {
                    let msg = format!("Failed to create clones dir: {}", e);
                    warn!(
                        "ProjectMount::setup: {} (sandbox_id={}, clones={})",
                        msg,
                        sandbox_id,
                        clones.display()
                    );
                    msg
                })?;
                let clone_path = free_clone_dir(&clones, short_id, &self.source_path);
                // Snapshot source into clone (git init + add + commit inside clone).
                snapshot_source_to_clone(&self.source_path, &clone_path)?;
                // The clone is now a valid git repo with an "initial snapshot" commit.
                // Use the clone as the repo_path for SingleRepo.
                let branch_name = resolve_branch_name(&clone_path, &branch_name);
                // Create the nanosb branch in the clone.
                let clone_repo = git2::Repository::open(&clone_path).map_err(|e| {
                    let msg = format!("git2 open clone failed: {}", e);
                    warn!(
                        "ProjectMount::setup: {} (clone={})",
                        msg,
                        clone_path.display()
                    );
                    msg
                })?;
                let head_commit =
                    clone_repo
                        .head()
                        .and_then(|h| h.peel_to_commit())
                        .map_err(|e| {
                            let msg = format!("git2 head commit failed: {}", e);
                            warn!(
                                "ProjectMount::setup: {} (clone={})",
                                msg,
                                clone_path.display()
                            );
                            msg
                        })?;
                clone_repo
                    .branch(&branch_name, &head_commit, false)
                    .map_err(|e| {
                        let msg = format!("git2 branch create failed: {}", e);
                        warn!(
                            "ProjectMount::setup: {} (clone={}, branch={})",
                            msg,
                            clone_path.display(),
                            branch_name
                        );
                        msg
                    })?;
                let branch_ref: git2::Branch<'_> = clone_repo
                    .find_branch(&branch_name, git2::BranchType::Local)
                    .map_err(|e| {
                        let msg = format!("git2 branch ref failed: {}", e);
                        warn!(
                            "ProjectMount::setup: {} (clone={})",
                            msg,
                            clone_path.display()
                        );
                        msg
                    })?;
                let branch_ref = branch_ref.into_reference();
                clone_repo
                    .set_head(branch_ref.name().unwrap_or("refs/heads/main"))
                    .map_err(|e| {
                        let msg = format!("git2 set_head failed: {}", e);
                        warn!(
                            "ProjectMount::setup: {} (clone={})",
                            msg,
                            clone_path.display()
                        );
                        msg
                    })?;
                clone_repo
                    .checkout_head(Some(git2::build::CheckoutBuilder::default().force()))
                    .map_err(|e| {
                        let msg = format!("git2 checkout failed: {}", e);
                        warn!(
                            "ProjectMount::setup: {} (clone={})",
                            msg,
                            clone_path.display()
                        );
                        msg
                    })?;
                // Update layout to SingleRepo pointing at the CLONE, not the source.
                self.layout = ProjectLayout::SingleRepo {
                    repo_path: clone_path.clone(),
                    current_branch: branch_name.clone(),
                };
                self.created_branches
                    .push((clone_path.clone(), branch_name));
                self.worktree_base = Some(clone_path.clone());
                Ok(clone_path)
            }

            ProjectLayout::SingleRepo { repo_path, .. } => {
                let repo_path = repo_path.clone();
                let clones = clones.to_path_buf();
                std::fs::create_dir_all(&clones).map_err(|e| {
                    let msg = format!("Failed to create clones dir: {}", e);
                    warn!(
                        "ProjectMount::setup: {} (sandbox_id={}, clones={})",
                        msg,
                        sandbox_id,
                        clones.display()
                    );
                    msg
                })?;

                let clone_path = free_clone_dir(&clones, short_id, &self.source_path);

                let branch_name = if resume {
                    branch_name
                } else {
                    resolve_branch_name(&repo_path, &branch_name)
                };
                self.skipped_loose = git_clone_local(
                    &repo_path,
                    &clone_path,
                    &branch_name,
                    resume,
                    strategy.start(&repo_path),
                )?;
                mark_owned(&clone_path);

                self.created_branches.push((repo_path.clone(), branch_name));
                self.worktree_base = Some(clone_path.clone());

                Ok(clone_path)
            }

            ProjectLayout::MultiRepo { repos, loose_items } => {
                let repos = repos.clone();
                let loose_items = loose_items.clone();
                // Every sub-repo's branch, before anything is created.
                let names = repos
                    .iter()
                    .map(|r| strategy.repo_branch(r, &branch_name, true))
                    .collect::<Result<Vec<_>, _>>()?;

                let clones = clones.to_path_buf();
                std::fs::create_dir_all(&clones).map_err(|e| {
                    let msg = format!("Failed to create clones dir: {}", e);
                    warn!(
                        "ProjectMount::setup: {} (sandbox_id={}, clones={})",
                        msg,
                        sandbox_id,
                        clones.display()
                    );
                    msg
                })?;

                let base_dir = free_clone_dir(&clones, short_id, &self.source_path);

                std::fs::create_dir_all(&base_dir).map_err(|e| {
                    let msg = format!("Failed to create clone base: {}", e);
                    warn!(
                        "ProjectMount::setup: {} (sandbox_id={}, base={})",
                        msg,
                        sandbox_id,
                        base_dir.display()
                    );
                    msg
                })?;

                // Create local clone for each sub-repo
                let mut skipped = Vec::new();
                for (repo, resolved) in repos.iter().zip(names) {
                    let clone_path = base_dir.join(&repo.relative_path);
                    let left = git_clone_local(
                        &repo.absolute_path,
                        &clone_path,
                        &resolved,
                        resume,
                        strategy.start(&repo.absolute_path),
                    )?;
                    skipped.extend(left.into_iter().map(|mut item| {
                        item.path = repo.relative_path.join(item.path);
                        item
                    }));
                    self.created_branches
                        .push((repo.absolute_path.clone(), resolved));
                }

                // Copy (never link) the top-level loose files into the base:
                // a symlink to an absolute host path is unreadable in the guest.
                skipped.extend(copy_loose_items(
                    &self.source_path,
                    &base_dir,
                    &loose_items,
                    sandbox_id,
                ));
                self.skipped_loose = skipped;

                self.worktree_base = Some(base_dir.clone());

                // Its object files are its own (`own_objects`).
                mark_owned(&base_dir);
                Ok(base_dir)
            }
        }
    }

    /// Set up local clones WITHOUT creating branches in the source repo.
    ///
    /// The clone works in isolation — the source repo is untouched.
    /// Call `create_source_branch_and_fetch()` later to sync.
    pub fn setup_deferred(
        &mut self,
        sandbox_id: &str,
        strategy: &BranchStrategy,
    ) -> Result<PathBuf, String> {
        let short_id = if sandbox_id.len() > 8 {
            &sandbox_id[..8]
        } else {
            sandbox_id
        };

        strategy.check_layout(&self.layout)?;
        self.note_starts(strategy);
        let (branch_name, resume) = strategy.branch(short_id);

        match &self.layout {
            ProjectLayout::NoGit => {
                // Snapshot source into clone, then treat clone as SingleRepo.
                // Source is NEVER modified.
                let clones = clones_dir(&self.source_path);
                std::fs::create_dir_all(&clones).map_err(|e| {
                    let msg = format!("Failed to create clones dir: {}", e);
                    warn!(
                        "ProjectMount::setup_deferred: {} (sandbox_id={}, clones={})",
                        msg,
                        sandbox_id,
                        clones.display()
                    );
                    msg
                })?;
                let clone_path = free_clone_dir(&clones, short_id, &self.source_path);
                snapshot_source_to_clone(&self.source_path, &clone_path)?;
                // The clone is now a valid git repo. Use it as the SingleRepo.
                self.layout = ProjectLayout::SingleRepo {
                    repo_path: clone_path.clone(),
                    current_branch: "main".to_string(),
                };
                // Deferred: no branch created in source (there is no source repo).
                // The clone has its own "main" branch with the initial snapshot.
                // We store deferred info pointing at the clone itself.
                self.deferred_branch = Some((clone_path.clone(), branch_name));
                self.worktree_base = Some(clone_path.clone());
                Ok(clone_path)
            }

            ProjectLayout::SingleRepo { repo_path, .. } => {
                let repo_path = repo_path.clone();
                let clones = clones_dir(&self.source_path);
                std::fs::create_dir_all(&clones).map_err(|e| {
                    let msg = format!("Failed to create clones dir: {}", e);
                    warn!(
                        "ProjectMount::setup_deferred: {} (sandbox_id={}, clones={})",
                        msg,
                        sandbox_id,
                        clones.display()
                    );
                    msg
                })?;

                let clone_path = free_clone_dir(&clones, short_id, &self.source_path);

                self.skipped_loose = git_clone_local_from_head(
                    &repo_path,
                    &clone_path,
                    &branch_name,
                    resume,
                    strategy.start(&repo_path),
                )?;
                mark_owned(&clone_path);

                self.deferred_branch = Some((repo_path, branch_name));
                self.worktree_base = Some(clone_path.clone());
                Ok(clone_path)
            }

            ProjectLayout::MultiRepo { repos, loose_items } => {
                let repos = repos.clone();
                let loose_items = loose_items.clone();
                // Every sub-repo's branch, before anything is created.
                let names = repos
                    .iter()
                    .map(|r| strategy.repo_branch(r, &branch_name, false))
                    .collect::<Result<Vec<_>, _>>()?;
                let clones = clones_dir(&self.source_path);
                std::fs::create_dir_all(&clones).map_err(|e| {
                    let msg = format!("Failed to create clones dir: {}", e);
                    warn!(
                        "ProjectMount::setup_deferred: {} (sandbox_id={}, clones={})",
                        msg,
                        sandbox_id,
                        clones.display()
                    );
                    msg
                })?;

                let base_dir = free_clone_dir(&clones, short_id, &self.source_path);

                std::fs::create_dir_all(&base_dir).map_err(|e| {
                    let msg = format!("Failed to create clone base: {}", e);
                    warn!(
                        "ProjectMount::setup_deferred: {} (sandbox_id={}, base={})",
                        msg,
                        sandbox_id,
                        base_dir.display()
                    );
                    msg
                })?;

                let mut branches = Vec::new();
                let mut skipped = Vec::new();
                for (repo, name) in repos.iter().zip(names) {
                    let clone_path = base_dir.join(&repo.relative_path);
                    let left = git_clone_local_from_head(
                        &repo.absolute_path,
                        &clone_path,
                        &name,
                        resume,
                        strategy.start(&repo.absolute_path),
                    )?;
                    skipped.extend(left.into_iter().map(|mut item| {
                        item.path = repo.relative_path.join(item.path);
                        item
                    }));
                    branches.push((repo.absolute_path.clone(), name));
                }

                skipped.extend(copy_loose_items(
                    &self.source_path,
                    &base_dir,
                    &loose_items,
                    sandbox_id,
                ));
                self.skipped_loose = skipped;

                if branches.iter().all(|(_, b)| *b == branch_name) {
                    // Store deferred info — first repo as representative
                    self.deferred_branch = Some((repos[0].absolute_path.clone(), branch_name));
                } else {
                    // Resumed sub-repos on different names: each is fetched
                    // back to its own ref at teardown, so record them all
                    // (the deferred branch has one name for every repo).
                    self.created_branches = branches;
                }

                self.worktree_base = Some(base_dir.clone());
                // Its object files are its own (`own_objects`).
                mark_owned(&base_dir);
                Ok(base_dir)
            }
        }
    }

    /// Create the branch in the source repo and fetch all clone commits to it.
    ///
    /// Called when user runs `/gitsync now` or `/gitsync on` after a deferred setup.
    pub fn create_source_branch_and_fetch(&mut self) -> Result<(), String> {
        let clone_base = match &self.worktree_base {
            Some(base) => base.clone(),
            None => {
                warn!("ProjectMount::create_source_branch_and_fetch: No clone set up");
                return Err("No clone set up".to_string());
            }
        };

        if !self.created_branches.is_empty() {
            // Already recorded: fetch each clone's branch to its namespaced
            // ref (each sub-clone of a multi-repo project from its own clone).
            let failed: Vec<String> = self
                .clone_targets()
                .iter()
                .filter_map(|t| {
                    sync_clone(&t.source, &t.clone, &t.branch)
                        .err()
                        .map(|e| format!("{}: {}", t.label, e))
                })
                .collect();
            if !failed.is_empty() {
                warn!(
                    "create_source_branch_and_fetch: fetch failed: {}",
                    failed.join("; ")
                );
                return Err(format!("git fetch failed for {}", failed.join("; ")));
            }
            return Ok(());
        }

        match &self.layout {
            ProjectLayout::SingleRepo { repo_path, .. } => {
                let (_, branch_name) = self.deferred_branch.as_ref().ok_or_else(|| {
                    warn!(
                        "ProjectMount::create_source_branch_and_fetch: No deferred branch info (repo={})",
                        repo_path.display()
                    );
                    "No deferred branch info"
                })?;
                // The clone was set up on the deferred name, and that name is
                // what is fetched and recorded (as for a multi-repo project):
                // a `-2` name made unique in the source is not the clone's,
                // so its fetch could only fail. A clone the agent moved off
                // it is not synced (the teardown saves a moved HEAD).
                let branch_name = branch_name.clone();
                if let Err(why) = is_on(&clone_base, &branch_name) {
                    warn!(
                        "create_source_branch_and_fetch: not synced: {why} (repo={})",
                        repo_path.display()
                    );
                    return Err(format!("not synced: {why}"));
                }

                // Never create a branch in the user's source repo (read-only to
                // nanosb). Fetch the clone's commits straight to refs/nanosb/<id>.
                // Fetch from clone to namespaced ref in source
                let nanosb_ref = branch_to_nanosb_ref(&branch_name);
                sync_clone(repo_path, &clone_base, &branch_name).map_err(|e| {
                    let msg = format!("git2 fetch failed: {}", e);
                    warn!(
                        "create_source_branch_and_fetch: {} (repo={}, branch={}, ref={})",
                        msg,
                        repo_path.display(),
                        branch_name,
                        nanosb_ref
                    );
                    msg
                })?;

                self.created_branches.push((repo_path.clone(), branch_name));
                self.deferred_branch = None;
            }

            ProjectLayout::MultiRepo { repos, .. } => {
                let (_, base_branch) = self.deferred_branch.as_ref().ok_or_else(|| {
                    warn!(
                        "ProjectMount::create_source_branch_and_fetch: No deferred branch info (multi-repo)"
                    );
                    "No deferred branch info"
                })?;
                let base_branch = base_branch.clone();

                // Every sub-clone was set up on the deferred name, and that
                // name is what is fetched (never the clone's HEAD: the agent
                // controls it, and `git checkout -b main` would write over
                // `refs/nanosb/main`, possibly another sandbox's). A sub-clone
                // no longer on it is not synced.
                let mut refused = Vec::new();
                let mut failed = Vec::new();
                for repo in repos {
                    let clone_path = clone_base.join(&repo.relative_path);
                    if let Err(why) = is_on(&clone_path, &base_branch) {
                        warn!(
                            "create_source_branch_and_fetch: not synced: {why} (repo={})",
                            repo.absolute_path.display()
                        );
                        refused.push(format!("{} ({why})", repo.relative_path.display()));
                        continue;
                    }
                    let nanosb_ref = branch_to_nanosb_ref(&base_branch);
                    let fetched = sync_clone(&repo.absolute_path, &clone_path, &base_branch);
                    if let Err(e) = fetched {
                        warn!(
                            "create_source_branch_and_fetch: fetch failed: {} (repo={}, branch={}, ref={})",
                            e,
                            repo.absolute_path.display(),
                            base_branch,
                            nanosb_ref
                        );
                        failed.push(format!("{}: {}", repo.relative_path.display(), e));
                    }
                }
                // Recorded only when every sub-clone is on the deferred name
                // (the teardown pairs the record with the sub-repos by
                // position, so it is all or nothing); a failed fetch is
                // retried by the teardown.
                if refused.is_empty() {
                    self.created_branches = repos
                        .iter()
                        .map(|r| (r.absolute_path.clone(), base_branch.clone()))
                        .collect();
                    self.deferred_branch = None;
                }
                let mut problems = Vec::new();
                if !refused.is_empty() {
                    problems.push(format!("not synced: {}", refused.join("; ")));
                }
                if !failed.is_empty() {
                    problems.push(format!("git fetch failed for {}", failed.join("; ")));
                }
                if !problems.is_empty() {
                    return Err(problems.join(". "));
                }
            }

            ProjectLayout::NoGit => {}
        }

        Ok(())
    }

    /// Tear down clones, auto-committing any changes and fetching branches back to source.
    /// The notes of [`Self::teardown_with_notes`] are logged.
    pub fn teardown(&mut self) -> Result<(), String> {
        for note in self.teardown_with_notes()? {
            tracing::info!("teardown: {}", note);
        }
        Ok(())
    }

    /// Tear down clones: each is auto-committed, its branch fetched back to
    /// `refs/nanosb/<branch>` and the clone removed. A clone whose HEAD the
    /// agent moved off its branch (another branch, a detached HEAD) has
    /// that HEAD saved under a new `refs/nanosb/<branch>-moved-<n>`; each
    /// such save is a returned note for the user.
    ///
    /// The copy of a folder that is no git repository is not deleted: a note
    /// says where it is. Call it only once the sandbox has stopped: what its
    /// agent still writes would be lost.
    ///
    /// One clone that cannot be fully saved (its branch deleted, a failed
    /// fetch) never stops the others from being saved: the `Err` lists every
    /// note, the paths and reasons included. The whole clone stays then, with
    /// the mount's state, and a retry saves it again.
    pub fn teardown_with_notes(&mut self) -> Result<Vec<String>, String> {
        let clone_base = match &self.worktree_base {
            Some(base) => base.clone(),
            None => return Ok(Vec::new()),
        };
        let _alone = Alone::with(&clone_base)?;
        let deferred = self.deferred_branch.as_ref().map(|(_, b)| b.clone());
        let mut results = Vec::new();

        match &self.layout {
            // A copied folder that is no git repository: the copy is the only
            // place the work is in. Never deleted here.
            ProjectLayout::SingleRepo { repo_path, .. } if is_same_dir(repo_path, &clone_base) => {
                self.worktree_base = None;
                self.created_branches.clear();
                self.deferred_branch = None;
                return Ok(vec![format!(
                    "{} is not a git repository, so the copy the sandbox worked on was kept at {}",
                    self.source_path.display(),
                    clone_base.display()
                )]);
            }

            ProjectLayout::SingleRepo { repo_path, .. } => {
                let label = self.source_path.file_name().map_or_else(
                    || self.source_path.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                let created = self
                    .created_branches
                    .first()
                    .map(|(_, b)| b.clone())
                    .filter(|b| !b.is_empty());
                if let Some(branch) = created {
                    results.push(teardown_clone(repo_path, &clone_base, &branch, &label));
                } else if let Some((deferred_repo, deferred_branch)) = &self.deferred_branch {
                    // Deferred setup: the fetch creates the ref in the source.
                    results.push(teardown_clone(
                        deferred_repo,
                        &clone_base,
                        deferred_branch,
                        &label,
                    ));
                } else {
                    results.push(CloneTeardown {
                        notes: vec![format!(
                            "{label}: the clone was kept at {} because no branch is on record for it",
                            clone_base.display()
                        )],
                        kept: true,
                    });
                }
            }

            ProjectLayout::MultiRepo { repos, .. } => {
                for (i, repo) in repos.iter().enumerate() {
                    let clone_path = clone_base.join(&repo.relative_path);
                    let label = repo.relative_path.display().to_string();
                    // The record pairs with the sub-repos by position; a
                    // deferred setup has one name for every sub-repo.
                    let branch = if self.created_branches.is_empty() {
                        deferred.clone()
                    } else {
                        self.created_branches.get(i).map(|(_, b)| b.clone())
                    };
                    match branch.filter(|b| !b.is_empty()) {
                        Some(branch) => results.push(save_in_place(
                            &repo.absolute_path,
                            &clone_path,
                            &branch,
                            &label,
                            BaseMode::Recorded,
                        )),
                        None if clone_path.exists() => results.push(CloneTeardown {
                            notes: vec![format!(
                                "{label}: the clone was kept at {} because no branch is on record for it",
                                clone_path.display()
                            )],
                            kept: true,
                        }),
                        None => {}
                    }
                }
                // Remove the base directory (with the copied loose files: changes
                // to files outside the repositories are not carried back), unless
                // a sub-clone in it could not be saved. It goes as a whole: a
                // sandbox that works in it never finds a part of it missing.
                if !results.iter().any(|r| r.kept) {
                    results.extend(remove_base(&clone_base));
                }
            }

            ProjectLayout::NoGit => {
                // After setup() or setup_deferred(), NoGit is replaced with SingleRepo.
                // This arm is only reached if teardown() is called without a prior setup().
            }
        }

        let kept = results.iter().any(|r| r.kept);
        let notes: Vec<String> = results.into_iter().flat_map(|r| r.notes).collect();
        if kept {
            return Err(notes.join("; "));
        }
        self.worktree_base = None;
        self.created_branches.clear();
        self.deferred_branch = None;

        Ok(notes)
    }

    /// Suspend the project mount: auto-commit changes and sync branches to source,
    /// but **keep the clone directory intact** for later resume.
    ///
    /// Unlike `teardown()`, this does not delete the clone or clear internal state.
    /// The ProjectMount can later be used with `mount_config()` or serialized into
    /// a session file for resume.
    pub fn suspend(&mut self) -> Result<(), String> {
        self.suspend_unless(&|| false)
    }

    /// [`ProjectMount::suspend`], unless `stopped` before it begins: it may wait for
    /// another program that saves the clone.
    pub fn suspend_unless(&mut self, stopped: &dyn Fn() -> bool) -> Result<(), String> {
        let clone_base = match &self.worktree_base {
            Some(base) => base.clone(),
            None => return Ok(()),
        };
        let Some(_alone) = Alone::unless(&clone_base, stopped)? else {
            return Ok(());
        };

        match &self.layout {
            ProjectLayout::SingleRepo { repo_path, .. } => {
                let branch = self
                    .created_branches
                    .first()
                    .map(|(_, b)| b.clone())
                    .unwrap_or_default();
                if !branch.is_empty() {
                    let nanosb_ref = branch_to_nanosb_ref(&branch);
                    auto_commit_and_sync(repo_path, &clone_base, &branch, &nanosb_ref)?;
                } else if let Some((deferred_repo, deferred_branch)) = self.deferred_branch.take() {
                    // Deferred setup: auto-commit changes and create branch in source via fetch.
                    // The clone has a local branch; auto_commit_and_sync will commit uncommitted
                    // changes and `git fetch` will create the branch in the source repo.
                    let nanosb_ref = branch_to_nanosb_ref(&deferred_branch);
                    auto_commit_and_sync(
                        &deferred_repo,
                        &clone_base,
                        &deferred_branch,
                        &nanosb_ref,
                    )?;
                    self.created_branches.push((deferred_repo, deferred_branch));
                }
            }

            ProjectLayout::MultiRepo { repos, .. } => {
                if !self.created_branches.is_empty() {
                    for (i, repo) in repos.iter().enumerate() {
                        let clone_path = clone_base.join(&repo.relative_path);
                        if clone_path.exists() {
                            let branch = self
                                .created_branches
                                .get(i)
                                .map(|(_, b)| b.clone())
                                .unwrap_or_default();
                            if !branch.is_empty() {
                                let nanosb_ref = branch_to_nanosb_ref(&branch);
                                auto_commit_and_sync(
                                    &repo.absolute_path,
                                    &clone_path,
                                    &branch,
                                    &nanosb_ref,
                                )?;
                            }
                        }
                    }
                } else if let Some((_, deferred_branch)) = self.deferred_branch.take() {
                    // Deferred setup: auto-commit and create branch for each sub-repo
                    let nanosb_ref = branch_to_nanosb_ref(&deferred_branch);
                    for repo in repos {
                        let clone_path = clone_base.join(&repo.relative_path);
                        if clone_path.exists() {
                            auto_commit_and_sync(
                                &repo.absolute_path,
                                &clone_path,
                                &deferred_branch,
                                &nanosb_ref,
                            )?;
                            self.created_branches
                                .push((repo.absolute_path.clone(), deferred_branch.clone()));
                        }
                    }
                }
            }

            ProjectLayout::NoGit => {
                // Same as teardown() — only reached if suspend() is called without setup().
            }
        }

        // Note: do NOT clear worktree_base or created_branches — they're needed for resume.
        Ok(())
    }

    /// Resume from an existing clone directory (session recovery).
    ///
    /// Reattaches to a clone that was preserved by a previous `suspend()` call.
    /// Validates the clone exists and restores internal state so that `mount_config()`,
    /// `teardown()`, and `suspend()` work correctly.
    pub fn resume(
        &mut self,
        clone_path: &Path,
        branches: Vec<(PathBuf, String)>,
    ) -> Result<(), String> {
        if !clone_path.exists() {
            let msg = format!(
                "Clone directory not found for resume: {}",
                clone_path.display()
            );
            warn!("ProjectMount::resume: {}", msg);
            return Err(msg);
        }

        // Verify it's actually a git repo (or directory with git repos for multi-repo)
        let has_git = clone_path.join(".git").exists()
            || std::fs::read_dir(clone_path)
                .ok()
                .map(|entries| {
                    entries
                        .filter_map(|e| e.ok())
                        .any(|e| e.path().join(".git").exists())
                })
                .unwrap_or(false);

        if !has_git {
            let msg = format!("Clone directory has no git repo: {}", clone_path.display());
            warn!("ProjectMount::resume: {}", msg);
            return Err(msg);
        }

        write_agent_state_excludes(clone_path);

        self.worktree_base = Some(clone_path.to_path_buf());
        self.created_branches = branches;

        Ok(())
    }

    /// A multi-repo project's top-level loose files left out of its clone
    /// base at setup, with the reason (see [`ProjectMount::skipped_loose`]).
    pub fn skipped_loose_items(&self) -> &[SkippedLooseItem] {
        &self.skipped_loose
    }

    /// Get a mount configuration for the clone, if one has been set up.
    ///
    /// Returns a VirtioFs mount pointing the clone to the given container path.
    pub fn mount_config(&self, container_path: &str) -> Option<runtime_config::Mount> {
        self.worktree_base
            .as_ref()
            .map(|base| runtime_config::Mount::virtiofs(base.clone(), container_path))
    }
}

/// Progress callback type (identical to `runtime::ProgressFn`, defined here so
/// the project-mount path stays FFI-free).
pub type ProgressFn = dyn Fn(&str) + Send + Sync;

/// Detect and set up the project mount declared by `config.project`.
///
/// Mutates `config.mounts` to include the virtiofs mount. Returns the
/// `ProjectMount` so the caller can manage its lifecycle (teardown on destroy).
pub fn setup_project_mount(
    config: &mut runtime_config::SandboxConfig,
    on_progress: Option<&ProgressFn>,
) -> crate::error::Result<Option<ProjectMount>> {
    setup_project_mount_with(config, on_progress, false, &|_| {})
}

/// [`setup_project_mount`]; `resume` resumes the named branch from its
/// saved ref ([`BranchStrategy::Resume`]; a project with no branch name
/// is set up as usual).
pub fn setup_project_mount_with(
    config: &mut runtime_config::SandboxConfig,
    on_progress: Option<&ProgressFn>,
    resume: bool,
    on_clone: &dyn Fn(&Path),
) -> crate::error::Result<Option<ProjectMount>> {
    setup_project_mount_from(config, on_progress, resume, &[], on_clone)
}

/// [`setup_project_mount_with`], in which the repositories of `starts` start from
/// another ref than their HEAD ([`BranchStrategy::From`]).
pub fn setup_project_mount_from(
    config: &mut runtime_config::SandboxConfig,
    on_progress: Option<&ProgressFn>,
    resume: bool,
    starts: &[(PathBuf, String)],
    on_clone: &dyn Fn(&Path),
) -> crate::error::Result<Option<ProjectMount>> {
    setup_project_mount_strategy(config, on_progress, on_clone, |branch| {
        let how = match branch {
            Some(name) if resume => BranchStrategy::Resume(name.clone()),
            Some(name) => BranchStrategy::Named(name.clone()),
            None => BranchStrategy::Auto,
        };
        match starts {
            [] => how,
            _ => BranchStrategy::From(Box::new(how), starts.to_vec()),
        }
    })
}

/// [`setup_project_mount`] for a multi-repo project whose sub-repos resume
/// their own recorded branches (`(absolute repo path, branch)`, see
/// [`BranchStrategy::ResumeEach`]); any other layout, or a sub-repo with no
/// recorded branch, is an error. `starts` as in [`setup_project_mount_from`].
pub fn setup_project_mount_resuming_each(
    config: &mut runtime_config::SandboxConfig,
    on_progress: Option<&ProgressFn>,
    repos: &[(PathBuf, String)],
    starts: &[(PathBuf, String)],
    on_clone: &dyn Fn(&Path),
) -> crate::error::Result<Option<ProjectMount>> {
    setup_project_mount_strategy(config, on_progress, on_clone, |_| {
        let how = BranchStrategy::ResumeEach(repos.to_vec());
        BranchStrategy::From(Box::new(how), starts.to_vec())
    })
}

/// The project mount setup, with the branch strategy for the project's
/// configured branch name.
fn setup_project_mount_strategy(
    config: &mut runtime_config::SandboxConfig,
    on_progress: Option<&ProgressFn>,
    on_clone: &dyn Fn(&Path),
    strategy_for: impl FnOnce(Option<&String>) -> BranchStrategy,
) -> crate::error::Result<Option<ProjectMount>> {
    let Some(proj_config) = config.project.clone() else {
        return Ok(None);
    };

    if let Some(cb) = on_progress {
        cb("Setting up project...");
    }

    // Generate a per-mount id independent of the VM's uuid — ProjectMount uses
    // this purely for branch/clone naming and doesn't need to match sandbox.id.
    let id = uuid::Uuid::new_v4().to_string();

    let mut pm = ProjectMount::detect(&proj_config.path).map_err(|e| {
        tracing::error!(mount_id = %id, "Project detection failed: {}", e);
        crate::error::Error::ProjectMount(format!("Project detection failed: {}", e))
    })?;

    let strategy = strategy_for(proj_config.branch.as_ref());
    let clones = clones_dir(&pm.source_path);
    on_clone(&free_clone_dir(&clones, &id[..8], &pm.source_path));

    let wt_path = if proj_config.auto_sync {
        pm.setup(&id, &strategy).map_err(|e| {
            tracing::error!(mount_id = %id, "Project clone setup failed: {}", e);
            crate::error::Error::ProjectMount(format!("Project clone setup failed: {}", e))
        })?
    } else {
        pm.setup_deferred(&id, &strategy).map_err(|e| {
            tracing::error!(mount_id = %id, "Project clone setup (deferred) failed: {}", e);
            crate::error::Error::ProjectMount(format!(
                "Project clone setup (deferred) failed: {}",
                e
            ))
        })?
    };

    tracing::info!(
        "Project mounted: {} -> {}",
        wt_path.display(),
        proj_config.mount_point
    );

    if let Some(mount) = pm.mount_config(&proj_config.mount_point) {
        config.mounts.push(mount);
    }

    Ok(Some(pm))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tempfile::TempDir;

    /// Redirects `HOME`/`NANOSB_HOME` at a temp dir for the whole test (under a
    /// process-wide lock) so `clones_dir` / `setup` / `setup_deferred` never
    /// write into the real `~/.nanosandbox`. Restores both vars on drop.
    pub(crate) struct TestHome {
        _lock: std::sync::MutexGuard<'static, ()>,
        pub(crate) dir: TempDir,
        old_home: Option<std::ffi::OsString>,
        old_nanosb: Option<std::ffi::OsString>,
    }

    static HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    impl TestHome {
        pub(crate) fn new() -> Self {
            let lock = HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let dir = TempDir::new().unwrap();
            let old_home = std::env::var_os("HOME");
            let old_nanosb = std::env::var_os("NANOSB_HOME");
            std::env::set_var("HOME", dir.path());
            std::env::set_var("NANOSB_HOME", dir.path().join(".nanosandbox"));
            TestHome {
                _lock: lock,
                dir,
                old_home,
                old_nanosb,
            }
        }
    }

    impl Drop for TestHome {
        fn drop(&mut self) {
            match &self.old_home {
                Some(v) => std::env::set_var("HOME", v),
                None => std::env::remove_var("HOME"),
            }
            match &self.old_nanosb {
                Some(v) => std::env::set_var("NANOSB_HOME", v),
                None => std::env::remove_var("NANOSB_HOME"),
            }
        }
    }

    /// A directory link: a symlink on Unix; on Windows a junction (the
    /// reparse point a normal user can create without Developer Mode).
    fn link_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            let out = std::process::Command::new("cmd")
                .arg("/c")
                .arg("mklink")
                .arg("/J")
                .arg(link)
                .arg(target)
                .output()
                .unwrap();
            assert!(out.status.success(), "mklink /J failed: {out:?}");
        }
    }

    /// Helper: initialize a git repo in the given directory with an initial commit.
    fn git_init(path: &Path) {
        Command::new("git")
            .args(["init"])
            .current_dir(path)
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@test.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@test.com")
            .output()
            .expect("git init failed");

        // Set default branch to main
        Command::new("git")
            .args(["checkout", "-b", "main"])
            .current_dir(path)
            .output()
            .expect("git checkout -b main failed");

        // Create initial commit so HEAD exists
        std::fs::write(path.join(".gitkeep"), "").expect("write .gitkeep");
        Command::new("git")
            .args(["add", ".gitkeep"])
            .current_dir(path)
            .output()
            .expect("git add failed");

        Command::new("git")
            .args(["commit", "-m", "initial"])
            .current_dir(path)
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@test.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@test.com")
            .output()
            .expect("git commit failed");
    }

    #[test]
    fn test_default_gitignore_covers_node_modules() {
        assert!(DEFAULT_GITIGNORE.contains("node_modules/"));
    }

    #[test]
    fn test_default_gitignore_covers_secrets() {
        assert!(DEFAULT_GITIGNORE.contains(".env\n"));
        assert!(DEFAULT_GITIGNORE.contains("*.pem"));
        assert!(DEFAULT_GITIGNORE.contains("*.key"));
    }

    #[test]
    fn test_default_gitignore_covers_build_artifacts() {
        assert!(DEFAULT_GITIGNORE.contains("target/"));
        assert!(DEFAULT_GITIGNORE.contains("__pycache__/"));
        assert!(DEFAULT_GITIGNORE.contains(".gradle/"));
    }

    #[test]
    fn test_write_agent_state_excludes_is_idempotent() {
        let tmp = TempDir::new().unwrap();
        let clone = tmp.path().join("clone");
        std::fs::create_dir_all(&clone).unwrap();
        let repo = git2::Repository::init(&clone).unwrap();
        drop(repo);

        write_agent_state_excludes(&clone);
        let first = std::fs::read_to_string(clone.join(".git/info/exclude")).unwrap();
        assert!(first.contains(".cursor/"), "must exclude .cursor");
        assert!(
            first.contains(".config/cursor/"),
            "must exclude .config/cursor"
        );
        assert!(first.contains(".nanosandbox/"), "must exclude .nanosandbox");

        write_agent_state_excludes(&clone);
        let second = std::fs::read_to_string(clone.join(".git/info/exclude")).unwrap();
        assert_eq!(first, second, "exclude must not be duplicated");
    }

    /// The empty file a mount needs in the clone never reaches a commit; the
    /// project's own files do.
    #[test]
    fn the_place_of_a_file_mount_is_not_committed() {
        let tmp = TempDir::new().unwrap();
        let clone = tmp.path().join("clones");
        let sub = clone.join("sub");
        for d in [&clone, &sub] {
            drop(git2::Repository::init(d).unwrap());
        }
        std::fs::write(clone.join("own.env"), "mine").unwrap();
        let targets = [
            "/home/developer/app/.env",
            "/home/developer/app/my [x].conf",
            "/home/developer/app/own.env",
            "/home/developer/app/sub/deep/.env",
            "/etc/app.conf",
        ];
        for _ in 0..2 {
            exclude_file_mounts(&clone, "/home/developer/app", &targets);
        }
        std::fs::create_dir_all(sub.join("deep")).unwrap();
        for f in [".env", "my [x].conf", "sub/deep/.env", "other"] {
            std::fs::write(clone.join(f), "").unwrap();
        }
        let new = |dir: &Path| -> Vec<String> {
            let mut o = git2::StatusOptions::new();
            o.include_untracked(true).recurse_untracked_dirs(true);
            let repo = git2::Repository::open(dir).unwrap();
            let found = repo.statuses(Some(&mut o)).unwrap();
            found
                .iter()
                .map(|s| s.path().unwrap().to_string())
                .filter(|p| !p.starts_with("sub/"))
                .collect()
        };
        assert_eq!(new(&clone), ["other", "own.env"]);
        assert!(new(&sub).is_empty(), "{:?}", new(&sub));
        let body = std::fs::read_to_string(clone.join(".git/info/exclude")).unwrap();
        assert_eq!(body.matches("/.env").count(), 1, "{body}");
    }

    // ── Task 1: struct construction tests ────────────────────────────

    #[test]
    fn test_project_layout_single_repo() {
        let layout = ProjectLayout::SingleRepo {
            repo_path: PathBuf::from("/tmp/repo"),
            current_branch: "main".to_string(),
        };
        assert_eq!(
            layout,
            ProjectLayout::SingleRepo {
                repo_path: PathBuf::from("/tmp/repo"),
                current_branch: "main".to_string(),
            }
        );
    }

    #[test]
    fn test_project_layout_multi_repo() {
        let layout = ProjectLayout::MultiRepo {
            repos: vec![GitRepo {
                relative_path: PathBuf::from("frontend"),
                absolute_path: PathBuf::from("/tmp/project/frontend"),
                current_branch: "main".to_string(),
            }],
            loose_items: vec![PathBuf::from("README.md")],
        };
        match &layout {
            ProjectLayout::MultiRepo { repos, loose_items } => {
                assert_eq!(repos.len(), 1);
                assert_eq!(loose_items.len(), 1);
            }
            _ => panic!("Expected MultiRepo"),
        }
    }

    #[test]
    fn test_project_layout_nogit() {
        let layout = ProjectLayout::NoGit;
        assert_eq!(layout, ProjectLayout::NoGit);
    }

    #[test]
    fn test_branch_strategy_auto() {
        let strategy = BranchStrategy::Auto;
        match strategy {
            BranchStrategy::Auto => {}
            _ => panic!("Expected Auto"),
        }
    }

    #[test]
    fn test_branch_strategy_named() {
        let strategy = BranchStrategy::Named("feat/my-feature".to_string());
        match strategy {
            BranchStrategy::Named(name) => assert_eq!(name, "feat/my-feature"),
            _ => panic!("Expected Named"),
        }
    }

    #[test]
    fn test_project_mount_construction() {
        let pm = ProjectMount {
            source_path: PathBuf::from("/tmp/project"),
            layout: ProjectLayout::NoGit,
            worktree_base: None,
            created_branches: Vec::new(),
            deferred_branch: None,
            skipped_loose: Vec::new(),
        };
        assert_eq!(pm.source_path, PathBuf::from("/tmp/project"));
        assert!(pm.worktree_base.is_none());
        assert!(pm.created_branches.is_empty());
    }

    // ── Task 2: detect() tests ───────────────────────────────────────

    #[test]
    fn test_detect_single_repo() {
        let tmp = TempDir::new().unwrap();
        git_init(tmp.path());

        let pm = ProjectMount::detect(tmp.path()).unwrap();
        match &pm.layout {
            ProjectLayout::SingleRepo { current_branch, .. } => {
                assert_eq!(current_branch, "main");
            }
            other => panic!("Expected SingleRepo, got {:?}", other),
        }
    }

    #[test]
    fn test_detect_multi_repo() {
        let tmp = TempDir::new().unwrap();

        // Create two sub-repos
        let repo_a = tmp.path().join("repo-a");
        let repo_b = tmp.path().join("repo-b");
        std::fs::create_dir_all(&repo_a).unwrap();
        std::fs::create_dir_all(&repo_b).unwrap();
        git_init(&repo_a);
        git_init(&repo_b);

        // Create a loose file
        std::fs::write(tmp.path().join("README.md"), "hello").unwrap();

        let pm = ProjectMount::detect(tmp.path()).unwrap();
        match &pm.layout {
            ProjectLayout::MultiRepo { repos, loose_items } => {
                assert_eq!(repos.len(), 2);
                assert_eq!(repos[0].relative_path, PathBuf::from("repo-a"));
                assert_eq!(repos[1].relative_path, PathBuf::from("repo-b"));
                assert_eq!(repos[0].current_branch, "main");
                assert!(loose_items.contains(&PathBuf::from("README.md")));
            }
            other => panic!("Expected MultiRepo, got {:?}", other),
        }
    }

    #[test]
    fn test_detect_no_git() {
        let tmp = TempDir::new().unwrap();
        let pm = ProjectMount::detect(tmp.path()).unwrap();
        assert_eq!(pm.layout, ProjectLayout::NoGit);
    }

    #[test]
    fn test_detect_unborn_repo_falls_back_to_no_git() {
        let tmp = TempDir::new().unwrap();
        Command::new("git")
            .args(["init"])
            .current_dir(tmp.path())
            .output()
            .expect("git init failed");
        let pm = ProjectMount::detect(tmp.path()).unwrap();
        assert_eq!(pm.layout, ProjectLayout::NoGit);
    }

    #[test]
    fn test_detect_nonexistent_path() {
        let result = ProjectMount::detect(Path::new("/nonexistent/path/that/does/not/exist"));
        assert!(result.is_err());
    }

    // ── Task 3: setup() tests ────────────────────────────────────────

    #[test]
    fn test_setup_single_repo_clone() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        git_init(tmp.path());

        // Create a file and commit it
        std::fs::write(tmp.path().join("hello.txt"), "world").unwrap();
        Command::new("git")
            .args(["add", "hello.txt"])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "-m", "add hello"])
            .current_dir(tmp.path())
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@test.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@test.com")
            .output()
            .unwrap();

        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        let clone_dir = pm.setup("abc12345def", &BranchStrategy::Auto).unwrap();

        // Clone should exist and contain hello.txt
        assert!(clone_dir.exists());
        assert!(clone_dir.join("hello.txt").exists());
        assert_eq!(
            std::fs::read_to_string(clone_dir.join("hello.txt")).unwrap(),
            "world"
        );

        // Clone should have a real .git DIRECTORY (not a worktree .git file)
        assert!(clone_dir.join(".git").is_dir());

        // Branch should be created
        assert_eq!(pm.created_branches.len(), 1);
        assert_eq!(pm.created_branches[0].1, "nanosb/abc12345");

        // Source repo must NOT have any refs/heads/nanosb/* branch
        let output = Command::new("git")
            .args(["branch", "--list", "nanosb/*"])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        let branches = String::from_utf8_lossy(&output.stdout);
        assert!(
            !branches.contains("nanosb/"),
            "Source repo must not have nanosb/* branches after setup, got: {}",
            branches
        );

        // Cleanup
        pm.teardown().unwrap();
    }

    #[test]
    fn test_setup_named_branch() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        git_init(tmp.path());

        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        let _worktree = pm
            .setup(
                "test-id",
                &BranchStrategy::Named("feat/my-feature".to_string()),
            )
            .unwrap();

        assert_eq!(pm.created_branches[0].1, "feat/my-feature");

        // The branch exists in the CLONE (not source)
        let output = Command::new("git")
            .args(["branch", "--list", "feat/my-feature"])
            .current_dir(&_worktree)
            .output()
            .unwrap();
        let branch_list = String::from_utf8_lossy(&output.stdout);
        assert!(
            branch_list.contains("feat/my-feature"),
            "Branch feat/my-feature not found in clone: {}",
            branch_list
        );

        // Source must NOT have the branch
        let output = Command::new("git")
            .args(["branch", "--list", "feat/my-feature"])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        let branch_list = String::from_utf8_lossy(&output.stdout);
        assert!(
            !branch_list.contains("feat/my-feature"),
            "Source must not have branch feat/my-feature, got: {}",
            branch_list
        );

        pm.teardown().unwrap();
    }

    #[test]
    fn test_setup_multi_repo_clones() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();

        let repo_a = tmp.path().join("repo-a");
        let repo_b = tmp.path().join("repo-b");
        std::fs::create_dir_all(&repo_a).unwrap();
        std::fs::create_dir_all(&repo_b).unwrap();
        git_init(&repo_a);
        git_init(&repo_b);

        // Create a loose file
        std::fs::write(tmp.path().join("config.toml"), "[project]").unwrap();

        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        let base = pm.setup("multi123", &BranchStrategy::Auto).unwrap();

        // Both clones should exist with real .git directories
        assert!(base.join("repo-a").exists());
        assert!(base.join("repo-b").exists());
        assert!(base.join("repo-a").join(".git").is_dir());
        assert!(base.join("repo-b").join(".git").is_dir());

        // The loose item is a real copy (readable in the guest), not a
        // symlink to the host path.
        let meta = std::fs::symlink_metadata(base.join("config.toml")).unwrap();
        assert!(meta.is_file(), "a regular file, not a symlink");
        assert_eq!(
            std::fs::read_to_string(base.join("config.toml")).unwrap(),
            "[project]"
        );
        assert!(pm.skipped_loose_items().is_empty());

        pm.teardown().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn multi_repo_skips_symlinked_and_oversized_loose_files() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        for r in ["repo-a", "repo-b"] {
            let d = tmp.path().join(r);
            std::fs::create_dir_all(&d).unwrap();
            git_init(&d);
        }
        std::fs::write(tmp.path().join("Makefile"), "all:").unwrap();
        let outside = TempDir::new().unwrap();
        std::fs::write(outside.path().join("secret"), "s").unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret"), tmp.path().join("link.txt"))
            .unwrap();
        let big = std::fs::File::create(tmp.path().join("big.bin")).unwrap();
        big.set_len(LOOSE_ITEM_MAX_BYTES + 1).unwrap();

        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        let base = pm.setup("loose123", &BranchStrategy::Auto).unwrap();
        assert!(std::fs::symlink_metadata(base.join("Makefile"))
            .unwrap()
            .is_file());
        assert!(
            !base.join("link.txt").exists(),
            "a symlinked item is not followed"
        );
        assert!(!base.join("big.bin").exists());
        assert_eq!(
            pm.skipped_loose_items(),
            &[
                SkippedLooseItem {
                    path: PathBuf::from("big.bin"),
                    reason: LooseSkipReason::TooLarge,
                },
                SkippedLooseItem {
                    path: PathBuf::from("link.txt"),
                    reason: LooseSkipReason::Symlink,
                },
            ]
        );
        assert_eq!(
            skipped_loose_note(pm.skipped_loose_items()),
            "Not copied into the sandbox: big.bin (over 50 MB), link.txt (a symlink)"
        );
        pm.teardown().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn loose_items_give_the_reason_for_each_skip() {
        let src = TempDir::new().unwrap();
        let base = TempDir::new().unwrap();
        std::fs::write(src.path().join("a.txt"), "aaaa").unwrap();
        std::fs::write(src.path().join("b.txt"), "bbbb").unwrap();
        std::fs::write(src.path().join("c.txt"), "cc").unwrap();
        std::fs::write(src.path().join("d.txt"), "dddddddddd").unwrap();
        std::os::unix::net::UnixListener::bind(src.path().join("e.sock")).unwrap();
        std::fs::create_dir(base.path().join("f.txt")).unwrap(); // the copy fails
                                                                 // Empty, so it still fits once the total is full and the copy is tried.
        std::fs::write(src.path().join("f.txt"), "").unwrap();
        std::os::unix::fs::symlink(src.path().join("a.txt"), src.path().join("g.txt")).unwrap();
        let items: Vec<PathBuf> = [
            "a.txt", "b.txt", "c.txt", "d.txt", "e.sock", "f.txt", "g.txt", "missing",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();

        // 8 bytes each at most, 8 bytes in all.
        let skipped = copy_loose_items_capped(src.path(), base.path(), &items, "t", 8, 8);
        let reasons: Vec<(String, LooseSkipReason)> = skipped
            .iter()
            .map(|s| (s.path.display().to_string(), s.reason.clone()))
            .collect();
        assert_eq!(reasons[0], ("c.txt".into(), LooseSkipReason::OverTotal));
        assert_eq!(reasons[1], ("d.txt".into(), LooseSkipReason::TooLarge));
        assert_eq!(reasons[2], ("e.sock".into(), LooseSkipReason::NotRegular));
        assert_eq!(reasons[3].0, "f.txt");
        assert!(matches!(reasons[3].1, LooseSkipReason::CopyFailed(_)));
        assert_eq!(reasons[4], ("g.txt".into(), LooseSkipReason::Symlink));
        assert_eq!(reasons[5].0, "missing");
        assert!(matches!(reasons[5].1, LooseSkipReason::CopyFailed(_)));
        assert_eq!(reasons.len(), 6);
        // a and b (4 + 4 bytes) fill the total; nothing after them is copied.
        assert_eq!(std::fs::read(base.path().join("a.txt")).unwrap(), b"aaaa");
        assert_eq!(std::fs::read(base.path().join("b.txt")).unwrap(), b"bbbb");
        assert!(!base.path().join("c.txt").exists());

        let note = skipped_loose_note(&skipped);
        assert!(note.starts_with("Not copied into the sandbox: c.txt (over the 200 MB total for top-level files), d.txt (over 50 MB), e.sock (not a regular file), f.txt (copy failed: "), "{note}");
        assert!(note.contains("g.txt (a symlink)"), "{note}");
    }

    #[test]
    fn test_setup_nogit_initialises_git_and_succeeds() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join("file.txt"), "hello").unwrap();
        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        assert_eq!(pm.layout, ProjectLayout::NoGit);

        // setup() on a NoGit dir should succeed by snapshotting into a clone.
        let result = pm.setup("test-id", &BranchStrategy::Auto);
        assert!(
            result.is_ok(),
            "setup() on NoGit dir should succeed, got: {:?}",
            result
        );

        // Source dir must NOT have .git — we never mutate the source.
        assert!(
            !tmp.path().join(".git").exists(),
            "source must NOT have .git"
        );

        // Clone should have .git
        let clone_path = result.unwrap();
        assert!(clone_path.join(".git").is_dir(), "clone should have .git");

        pm.teardown().unwrap();
    }

    #[test]
    fn test_setup_creates_clones_dir() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        git_init(tmp.path());

        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        let clone_dir = pm.setup("dirtest1", &BranchStrategy::Auto).unwrap();

        // Clone should be in ~/.nanosandbox/clones/, not in the project dir
        assert!(!tmp.path().join(".nanosb").exists());
        // Use the canonical source_path (detect() canonicalizes) to compute the expected dir
        let global_clones = clones_dir(&pm.source_path);
        assert!(global_clones.exists());
        assert!(
            global_clones.starts_with(_home.dir.path().join(".nanosandbox")),
            "default clones dir must resolve under the redirected HOME: {global_clones:?}"
        );
        // Clone should have a real .git directory
        assert!(clone_dir.join(".git").is_dir());

        pm.teardown().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_that_lacks_something_is_not_whole() {
        let tmp = TempDir::new().unwrap();
        let (from, to) = (tmp.path().join("from"), tmp.path().join("to"));
        std::fs::create_dir_all(from.join("src/empty")).unwrap();
        std::fs::write(from.join("src/work"), "work").unwrap();
        std::os::unix::fs::symlink("work", from.join("src/link")).unwrap();
        let whole = tree_of(&from).unwrap();
        let differs = || tree_of(&to).unwrap().first_difference(&whole);
        copy_whole(&from, &to).unwrap();
        assert_eq!(differs(), None);
        std::fs::write(to.join("src/work"), "wor").unwrap();
        assert_eq!(differs(), Some("src/work".into()));
        std::fs::write(to.join("src/work"), "work").unwrap();
        std::fs::remove_dir(to.join("src/empty")).unwrap();
        assert_eq!(differs(), Some("src/empty".into()));
        std::fs::create_dir(to.join("src/empty")).unwrap();
        std::fs::remove_file(to.join("src/link")).unwrap();
        std::fs::write(to.join("src/link"), "work").unwrap();
        assert_eq!(differs(), Some("src/link".into()));
    }

    #[cfg(unix)]
    #[test]
    fn a_path_is_known_through_links_also_when_its_end_is_gone() {
        let tmp = TempDir::new().unwrap();
        let top = tmp.path().canonicalize().unwrap();
        std::fs::create_dir(top.join("a")).unwrap();
        std::os::unix::fs::symlink("a", top.join("b")).unwrap();
        assert_eq!(real_path(&top.join("b/x/y")), top.join("a/x/y"));
        assert_eq!(real_path(&top.join("b")), top.join("a"));
        assert!(is_within(&top.join("b/x"), &top.join("a")));
        assert!(!is_within(&top.join("ab"), &top.join("a")));
        assert!(same_place(&top.join("b/x"), &top.join("a/x")));
    }

    #[test]
    fn clones_follow_nanosb_home_and_the_old_place_is_only_read() {
        let home = TestHome::new();
        let src = home.dir.path().join("proj");
        // NANOSB_HOME is HOME/.nanosandbox here: one place.
        assert_eq!(
            clones_roots(),
            vec![home.dir.path().join(".nanosandbox/clones")]
        );
        let custom = home.dir.path().join("custom-home");
        std::env::set_var("NANOSB_HOME", &custom);
        assert_eq!(clones_root(), custom.join("clones"));
        assert!(clones_dir(&src).starts_with(custom.join("clones")));
        let dirs = clones_dirs(&src);
        assert_eq!(dirs[0], clones_dir(&src));
        #[cfg(unix)]
        {
            assert_eq!(
                clones_roots(),
                vec![
                    custom.join("clones"),
                    home.dir.path().join(".nanosandbox/clones")
                ]
            );
            assert_eq!(dirs[1].file_name(), clones_dir(&src).file_name());
            assert!(dirs[1].starts_with(home.dir.path().join(".nanosandbox/clones")));
            // Nothing is changed there: it is named, with the way to do it there.
            let theirs = dirs[1].join("a1");
            std::fs::create_dir_all(&theirs).unwrap();
            let why = in_other_home(&theirs).unwrap();
            let how = format!(
                "`env -u NANOSB_HOME nanosb cleanup --clone {}`",
                theirs.display()
            );
            assert!(why.contains(&how), "{why}");
            keep_clone(&theirs).unwrap();
            assert!(!is_kept_clone(&theirs));
            assert_eq!(in_other_home(&dirs[0].join("a1")), None);
        }
        // Windows never had clones under the user's home: one place.
        #[cfg(not(unix))]
        {
            assert_eq!(clones_roots(), vec![custom.join("clones")]);
            assert_eq!(dirs.len(), 1);
        }
        // An empty NANOSB_HOME counts as unset.
        std::env::set_var("NANOSB_HOME", "");
        #[cfg(unix)]
        assert_eq!(clones_root(), home.dir.path().join(".nanosandbox/clones"));
        #[cfg(not(unix))]
        assert_eq!(
            clones_root(),
            nanosb_platform::sys::user_home().join(".nanosandbox/clones")
        );
    }

    #[test]
    fn test_setup_in_uses_the_given_clones_dir() {
        let tmp = TempDir::new().unwrap();
        git_init(tmp.path());
        let clones = TempDir::new().unwrap();

        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        let clone_dir = pm
            .setup_in(clones.path(), "setupin1", &BranchStrategy::Auto)
            .unwrap();

        assert!(clone_dir.starts_with(clones.path()), "{clone_dir:?}");
        assert!(clone_dir.join(".git").is_dir());
        pm.teardown().unwrap();
        assert!(!clone_dir.exists());
    }

    // ── Task 4: teardown() tests ─────────────────────────────────────

    #[test]
    fn test_teardown_auto_commits() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        git_init(tmp.path());

        // Commit an initial file
        std::fs::write(tmp.path().join("existing.txt"), "initial").unwrap();
        Command::new("git")
            .args(["add", "existing.txt"])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "-m", "add existing"])
            .current_dir(tmp.path())
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@test.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@test.com")
            .output()
            .unwrap();

        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        let clone_dir = pm.setup("teardown1", &BranchStrategy::Auto).unwrap();

        // Write a new file in the clone
        std::fs::write(clone_dir.join("new-file.txt"), "new content").unwrap();

        pm.teardown().unwrap();

        // Clone directory should be gone
        assert!(!clone_dir.exists());

        // Check the namespaced ref in source has the auto-save commit (fetched back from clone)
        let output = Command::new("git")
            .args(["log", "--oneline", "refs/nanosb/teardown"])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stdout);
        assert!(
            log.contains("auto-save"),
            "Expected auto-save commit in refs/nanosb/teardown, got: {}",
            log
        );
        // Also verify the ref exists
        let output = Command::new("git")
            .args(["show-ref", "refs/nanosb/teardown"])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "refs/nanosb/teardown should exist in source"
        );
    }

    /// `git rev-parse <rev>` in `repo` (None when it does not resolve).
    fn rev(repo: &Path, rev: &str) -> Option<String> {
        let out = Command::new("git")
            .args(["rev-parse", "--verify", "--quiet", rev])
            .current_dir(repo)
            .output()
            .unwrap();
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    /// Whether `ancestor` is an ancestor of (or equal to) `rev` in `repo`.
    fn is_ancestor(repo: &Path, ancestor: &str, rev: &str) -> bool {
        Command::new("git")
            .args(["merge-base", "--is-ancestor", ancestor, rev])
            .current_dir(repo)
            .status()
            .unwrap()
            .success()
    }

    #[test]
    fn resume_starts_the_branch_at_its_saved_ref_and_never_loses_work() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        git_init(tmp.path());
        let clones = TempDir::new().unwrap();

        // First sandbox: work, then teardown fetches it to refs/nanosb/resume01.
        let mut first = ProjectMount::detect(tmp.path()).unwrap();
        let dir = first
            .setup_in(clones.path(), "resume01", &BranchStrategy::Auto)
            .unwrap();
        std::fs::write(dir.join("first.txt"), "first").unwrap();
        first.teardown().unwrap();
        let saved = rev(tmp.path(), "refs/nanosb/resume01").expect("work saved");

        // Recreated: the branch resumes at the saved commit, same name.
        let mut second = ProjectMount::detect(tmp.path()).unwrap();
        let dir = second
            .setup_in(
                clones.path(),
                "resume02",
                &BranchStrategy::Resume("nanosb/resume01".into()),
            )
            .unwrap();
        assert!(
            dir.join("first.txt").exists(),
            "the saved work is in the new clone"
        );
        assert_eq!(rev(&dir, "HEAD").as_deref(), Some(saved.as_str()));
        assert_eq!(
            second.created_branches[0].1, "nanosb/resume01",
            "the branch keeps its name"
        );
        std::fs::write(dir.join("second.txt"), "second").unwrap();
        second.teardown().unwrap();

        // The ref moved forward: the first sandbox's work is still in it.
        let now = rev(tmp.path(), "refs/nanosb/resume01").unwrap();
        assert_ne!(now, saved);
        assert!(is_ancestor(tmp.path(), &saved, &now), "nothing lost");
    }

    #[test]
    fn resume_without_a_saved_ref_starts_at_head_and_named_is_unchanged() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        git_init(tmp.path());
        let clones = TempDir::new().unwrap();
        let head = rev(tmp.path(), "HEAD").unwrap();
        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        let dir = pm
            .setup_in(
                clones.path(),
                "fresh001",
                &BranchStrategy::Resume("feat/none".into()),
            )
            .unwrap();
        assert_eq!(rev(&dir, "HEAD").as_deref(), Some(head.as_str()));
        std::fs::write(dir.join("w.txt"), "w").unwrap();
        pm.teardown().unwrap();

        // Named (the TUI's path) still starts at HEAD, even with a saved ref.
        let mut named = ProjectMount::detect(tmp.path()).unwrap();
        let dir = named
            .setup_in(
                clones.path(),
                "named001",
                &BranchStrategy::Named("feat/none".into()),
            )
            .unwrap();
        assert_eq!(rev(&dir, "HEAD").as_deref(), Some(head.as_str()));
        assert!(!dir.join("w.txt").exists());
        named.teardown().unwrap();
    }

    #[test]
    fn resume_works_for_deferred_and_multi_repo_setups() {
        let _home = TestHome::new();
        // Deferred (auto-sync off): fetched back at teardown, resumed on setup.
        let tmp = TempDir::new().unwrap();
        git_init(tmp.path());
        let mut first = ProjectMount::detect(tmp.path()).unwrap();
        let dir = first
            .setup_deferred("defres01", &BranchStrategy::Named("nanosb/defres01".into()))
            .unwrap();
        std::fs::write(dir.join("d.txt"), "d").unwrap();
        first.teardown().unwrap();
        let saved = rev(tmp.path(), "refs/nanosb/defres01").expect("saved");
        let mut second = ProjectMount::detect(tmp.path()).unwrap();
        let dir = second
            .setup_deferred(
                "defres02",
                &BranchStrategy::Resume("nanosb/defres01".into()),
            )
            .unwrap();
        assert!(dir.join("d.txt").exists());
        assert_eq!(rev(&dir, "HEAD").as_deref(), Some(saved.as_str()));
        second.teardown().unwrap();

        // Multi-repo: each sub-repo resumes its own saved ref.
        let multi = TempDir::new().unwrap();
        let (a, b) = (multi.path().join("repo-a"), multi.path().join("repo-b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        git_init(&a);
        git_init(&b);
        let clones = TempDir::new().unwrap();
        let mut first = ProjectMount::detect(multi.path()).unwrap();
        let base = first
            .setup_in(clones.path(), "multres1", &BranchStrategy::Auto)
            .unwrap();
        std::fs::write(base.join("repo-a/a.txt"), "a").unwrap();
        first.teardown().unwrap();
        let saved_a = rev(&a, "refs/nanosb/multres1").expect("a saved");
        let mut second = ProjectMount::detect(multi.path()).unwrap();
        let base = second
            .setup_in(
                clones.path(),
                "multres2",
                &BranchStrategy::Resume("nanosb/multres1".into()),
            )
            .unwrap();
        assert!(base.join("repo-a/a.txt").exists());
        assert_eq!(
            rev(&base.join("repo-a"), "HEAD").as_deref(),
            Some(saved_a.as_str())
        );
        second.teardown().unwrap();
        assert!(is_ancestor(&a, &saved_a, "refs/nanosb/multres1"));
    }

    /// `git` in `dir` (test commits get a fixed identity).
    fn git_in(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@test.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@test.com")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    /// A project holding `repo-a` and `repo-b`, where repo-b already has a
    /// local `feature/x` (so a sandbox on `feature/x` gets `feature/x-2`
    /// there) and another sandbox's saved work at `refs/nanosb/feature/x`.
    /// Returns the project, its repos and that other sandbox's commit.
    fn suffixed_multi_repo() -> (TempDir, PathBuf, PathBuf, String) {
        let multi = TempDir::new().unwrap();
        let (a, b) = (multi.path().join("repo-a"), multi.path().join("repo-b"));
        for r in [&a, &b] {
            std::fs::create_dir_all(r).unwrap();
            git_init(r);
        }
        git_in(&b, &["branch", "feature/x"]);
        git_in(&b, &["checkout", "-q", "-b", "other"]);
        std::fs::write(b.join("other.txt"), "another sandbox's work").unwrap();
        git_in(&b, &["add", "other.txt"]);
        git_in(&b, &["commit", "-q", "-m", "other"]);
        git_in(&b, &["update-ref", "refs/nanosb/feature/x", "HEAD"]);
        git_in(&b, &["checkout", "-q", "main"]);
        let other = rev(&b, "refs/nanosb/feature/x").unwrap();
        (multi, a, b, other)
    }

    #[test]
    fn resume_each_keeps_every_sub_repo_on_its_own_saved_ref() {
        let _home = TestHome::new();
        let (multi, a, b, other) = suffixed_multi_repo();
        let clones = TempDir::new().unwrap();

        // Created on feature/x: repo-b gets feature/x-2.
        let mut first = ProjectMount::detect(multi.path()).unwrap();
        let base = first
            .setup_in(
                clones.path(),
                "each0001",
                &BranchStrategy::Named("feature/x".into()),
            )
            .unwrap();
        let recorded = first.created_branches.clone();
        assert_eq!(
            recorded.iter().map(|(_, b)| b.as_str()).collect::<Vec<_>>(),
            vec!["feature/x", "feature/x-2"]
        );
        std::fs::write(base.join("repo-a/a.txt"), "a").unwrap();
        std::fs::write(base.join("repo-b/b.txt"), "b").unwrap();
        first.teardown().unwrap();
        let saved_a = rev(&a, "refs/nanosb/feature/x").unwrap();
        let saved_b = rev(&b, "refs/nanosb/feature/x-2").unwrap();
        assert_eq!(
            rev(&b, "refs/nanosb/feature/x").unwrap(),
            other,
            "untouched"
        );

        // Recreated: each sub-repo resumes its own ref, under its own name.
        let mut second = ProjectMount::detect(multi.path()).unwrap();
        let base = second
            .setup_in(
                clones.path(),
                "each0002",
                &BranchStrategy::ResumeEach(recorded.clone()),
            )
            .unwrap();
        assert_eq!(second.created_branches, recorded);
        assert_eq!(rev(&base.join("repo-a"), "HEAD").unwrap(), saved_a);
        assert_eq!(rev(&base.join("repo-b"), "HEAD").unwrap(), saved_b);
        assert!(base.join("repo-b/b.txt").exists());
        assert!(
            !base.join("repo-b/other.txt").exists(),
            "never another sandbox's work"
        );
        std::fs::write(base.join("repo-b/b2.txt"), "more").unwrap();
        second.teardown().unwrap();

        // The other sandbox's ref is kept; this sandbox's moved forward.
        assert_eq!(rev(&b, "refs/nanosb/feature/x").unwrap(), other);
        let now_b = rev(&b, "refs/nanosb/feature/x-2").unwrap();
        assert_ne!(now_b, saved_b);
        assert!(is_ancestor(&b, &saved_b, &now_b), "nothing lost");
        assert_eq!(rev(&a, "refs/nanosb/feature/x").unwrap(), saved_a);
    }

    #[test]
    fn resume_each_deferred_records_each_name_for_teardown() {
        let _home = TestHome::new();
        let (multi, a, b, other) = suffixed_multi_repo();
        let a_canon = a.canonicalize().unwrap();
        let b_canon = b.canonicalize().unwrap();
        let recorded = vec![
            (a_canon.clone(), "feature/x".to_string()),
            (b_canon.clone(), "feature/x-2".to_string()),
        ];
        // Auto-sync off: one deferred name can't hold two; both are recorded.
        let mut pm = ProjectMount::detect(multi.path()).unwrap();
        let base = pm
            .setup_deferred("each0003", &BranchStrategy::ResumeEach(recorded.clone()))
            .unwrap();
        assert_eq!(pm.created_branches, recorded);
        assert!(pm.deferred_branch.is_none());
        std::fs::write(base.join("repo-b/b.txt"), "b").unwrap();
        pm.teardown().unwrap();
        assert!(rev(&b, "refs/nanosb/feature/x-2").is_some());
        assert_eq!(
            rev(&b, "refs/nanosb/feature/x").unwrap(),
            other,
            "untouched"
        );

        // The same name everywhere stays a plain deferred setup.
        let same = vec![
            (a_canon, "nanosb/same0001".to_string()),
            (b_canon, "nanosb/same0001".to_string()),
        ];
        let mut pm = ProjectMount::detect(multi.path()).unwrap();
        pm.setup_deferred("each0004", &BranchStrategy::ResumeEach(same))
            .unwrap();
        assert!(pm.created_branches.is_empty());
        assert_eq!(
            pm.deferred_branch.as_ref().map(|(_, b)| b.as_str()),
            Some("nanosb/same0001")
        );
        pm.teardown().unwrap();
    }

    /// A deferred `/sync` fetches and records the deferred name in every
    /// sub-repo: where the source has a local `feature/y`, it used to record
    /// `feature/y-2` (a name the clone never had), and a recreate would then
    /// resume from that other name's ref. No other sandbox's ref is touched.
    #[test]
    fn deferred_sync_records_the_deferred_name_in_every_sub_repo() {
        let _home = TestHome::new();
        let (multi, a, b, other) = suffixed_multi_repo();
        git_in(&b, &["branch", "feature/y"]);
        git_in(&b, &["update-ref", "refs/nanosb/feature/y-2", "main"]);
        let kept = rev(&b, "refs/nanosb/feature/y-2").unwrap();
        let mut pm = ProjectMount::detect(multi.path()).unwrap();
        let base = pm
            .setup_deferred("sync0001", &BranchStrategy::Named("feature/y".into()))
            .unwrap();
        std::fs::write(base.join("repo-a/a.txt"), "a").unwrap();
        git_in(&base.join("repo-a"), &["add", "a.txt"]);
        git_in(&base.join("repo-a"), &["commit", "-q", "-m", "a"]);
        pm.create_source_branch_and_fetch().unwrap();
        let canon = |p: &Path| p.canonicalize().unwrap();
        assert_eq!(
            pm.created_branches,
            vec![
                (canon(&a), "feature/y".to_string()),
                (canon(&b), "feature/y".to_string()),
            ]
        );
        assert!(pm.deferred_branch.is_none());
        assert_eq!(
            rev(&a, "refs/nanosb/feature/y"),
            rev(&base.join("repo-a"), "HEAD"),
            "the sync really fetched"
        );
        assert_eq!(rev(&b, "refs/nanosb/feature/y-2").unwrap(), kept);
        assert_eq!(rev(&b, "refs/nanosb/feature/x").unwrap(), other);
        pm.teardown().unwrap();
        assert_eq!(rev(&b, "refs/nanosb/feature/y-2").unwrap(), kept);
        assert_eq!(rev(&b, "refs/nanosb/feature/x").unwrap(), other);
    }

    /// A sub-clone the agent moved off the deferred name (another branch, or
    /// a detached HEAD) is not synced and nothing is recorded, so its HEAD
    /// name never picks the source ref that is written; the other
    /// sub-repos still sync.
    #[test]
    fn deferred_sync_skips_a_sub_clone_moved_off_its_branch() {
        let _home = TestHome::new();
        for detach in [false, true] {
            let (multi, a, b, _other) = suffixed_multi_repo();
            // Another sandbox's saved work under `main`.
            git_in(&b, &["update-ref", "refs/nanosb/main", "refs/heads/other"]);
            let theirs = rev(&b, "refs/nanosb/main").unwrap();
            let mut pm = ProjectMount::detect(multi.path()).unwrap();
            let base = pm
                .setup_deferred("move0001", &BranchStrategy::Named("nanosb/move0001".into()))
                .unwrap();
            let web = base.join("repo-b");
            if detach {
                git_in(&web, &["checkout", "-q", "--detach"]);
            } else {
                // The agent switches the sub-clone to `main`.
                git_in(&web, &["checkout", "-q", "main"]);
            }
            let err = pm.create_source_branch_and_fetch().unwrap_err();
            let now = if detach { "a detached HEAD" } else { "main" };
            assert!(
                err.contains(&format!(
                    "repo-b (the clone is on {now} instead of nanosb/move0001)"
                )),
                "{err}"
            );
            assert_eq!(rev(&b, "refs/nanosb/main").unwrap(), theirs, "untouched");
            assert!(rev(&b, "refs/nanosb/move0001").is_none());
            // repo-a still synced; nothing recorded, still deferred.
            assert!(rev(&a, "refs/nanosb/move0001").is_some());
            assert!(pm.created_branches.is_empty());
            assert!(pm.deferred_branch.is_some());
        }
    }

    /// At teardown, a sub-clone the agent moved off the deferred name
    /// (another branch, a detached HEAD) has its HEAD, uncommitted work
    /// included, saved under a new `refs/nanosb/<base>-moved-<n>`, never an
    /// existing one, and a note says so. Everything else is as before.
    #[test]
    fn deferred_teardown_saves_a_moved_sub_clone_under_a_new_ref() {
        let _home = TestHome::new();
        for detach in [false, true] {
            let (multi, a, b, _other) = suffixed_multi_repo();
            // Another sandbox's ref already holds the first `-moved-` name.
            git_in(
                &b,
                &[
                    "update-ref",
                    "refs/nanosb/move0002-moved-1",
                    "refs/heads/other",
                ],
            );
            let theirs = rev(&b, "refs/nanosb/move0002-moved-1").unwrap();
            let main_before = rev(&b, "refs/heads/main").unwrap();
            let mut pm = ProjectMount::detect(multi.path()).unwrap();
            let base = pm
                .setup_deferred("move0002", &BranchStrategy::Named("nanosb/move0002".into()))
                .unwrap();
            let web = base.join("repo-b");
            if detach {
                git_in(&web, &["checkout", "-q", "--detach"]);
            } else {
                git_in(&web, &["checkout", "-q", "-b", "feature"]);
            }
            std::fs::write(web.join("work.txt"), "committed").unwrap();
            git_in(&web, &["add", "work.txt"]);
            git_in(&web, &["commit", "-q", "-m", "work"]);
            std::fs::write(web.join("dirty.txt"), "uncommitted").unwrap();
            std::fs::write(base.join("repo-a/a.txt"), "a").unwrap();

            let notes = pm.teardown_with_notes().unwrap();

            let now = if detach { "a detached HEAD" } else { "feature" };
            assert_eq!(
                notes,
                vec![format!(
                    "repo-b: the clone was on {now}, not nanosb/move0002; its work was saved as refs/nanosb/move0002-moved-2"
                )]
            );
            assert_eq!(rev(&b, "refs/nanosb/move0002-moved-1").unwrap(), theirs);
            for file in ["work.txt", "dirty.txt"] {
                assert!(
                    rev(&b, &format!("refs/nanosb/move0002-moved-2:{file}")).is_some(),
                    "{file} saved"
                );
            }
            // The base itself is still fetched, the user's branches untouched.
            assert!(rev(&b, "refs/nanosb/move0002").is_some());
            assert_eq!(rev(&b, "refs/heads/main").unwrap(), main_before);
            assert!(rev(&a, "refs/nanosb/move0002:a.txt").is_some());
            assert!(
                !base.exists(),
                "everything was saved, so the clones are gone"
            );
            assert!(pm.worktree_base.is_none());
        }
    }

    /// A HEAD moved to a new branch with no commit of its own is already
    /// inside the fetched branch: nothing more is saved and nothing said.
    #[test]
    fn a_moved_head_with_no_new_commit_needs_no_extra_ref() {
        let _home = TestHome::new();
        let (multi, _a, b, _other) = suffixed_multi_repo();
        let mut pm = ProjectMount::detect(multi.path()).unwrap();
        let base = pm
            .setup_deferred("move0003", &BranchStrategy::Named("nanosb/move0003".into()))
            .unwrap();
        git_in(&base.join("repo-b"), &["checkout", "-q", "-b", "feature"]);
        assert!(pm.teardown_with_notes().unwrap().is_empty());
        assert!(rev(&b, "refs/nanosb/move0003-moved-1").is_none());
        assert!(!base.exists());
    }

    /// A clone in a project `app` of the test home, on branch
    /// `nanosb/<id>`, with one commit of the agent's.
    fn worked_clone(id: &str) -> (TempDir, PathBuf, ProjectMount, PathBuf) {
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("app");
        std::fs::create_dir(&repo).unwrap();
        git_init(&repo);
        let mut pm = ProjectMount::detect(&repo).unwrap();
        let clone = pm.setup(id, &BranchStrategy::Auto).unwrap();
        commit_in(&clone, "work.txt");
        (tmp, repo, pm, clone)
    }

    fn commit_in(dir: &Path, file: &str) {
        std::fs::write(dir.join(file), file).unwrap();
        git_in(dir, &["add", file]);
        git_in(dir, &["commit", "-q", "-m", file]);
    }

    /// Whether a ref of `repo` has the commit `id`.
    fn held(repo: &Path, id: &str) -> bool {
        let repo = git2::Repository::open(repo).unwrap();
        on_a_ref(&repo, git2::Oid::from_str(id).unwrap()).unwrap()
    }

    /// Branches whose names differ only in letter case, as a guest on Linux can make
    /// them: each keeps its commit, also where the project's disk takes the two names
    /// for one (macOS, Windows).
    #[test]
    fn branches_that_differ_in_case_are_all_saved() {
        let _home = TestHome::new();
        let (_tmp, repo, mut pm, clone) = worked_clone("case0001");
        let mut made = Vec::new();
        for (branch, file) in [("Fix", "upper"), ("fix", "lower")] {
            git_in(&clone, &["checkout", "-q", "-b", branch, "nanosb/case0001"]);
            commit_in(&clone, file);
            made.push(rev(&clone, "HEAD").unwrap());
            // Both can be there on such a disk too.
            git_in(&clone, &["pack-refs", "--all"]);
        }
        git_in(&clone, &["checkout", "-q", "nanosb/case0001"]);
        pm.teardown_with_notes().unwrap();
        assert!(!clone.exists());
        for id in &made {
            assert!(held(&repo, id), "{id} is on no ref");
        }
    }

    /// Two sandboxes, one on `Fix` and one on `fix`: the save of the second leaves the
    /// first one's work on a ref.
    #[test]
    fn a_save_never_takes_a_ref_that_differs_in_case() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("app");
        std::fs::create_dir(&repo).unwrap();
        git_init(&repo);
        let mut made = Vec::new();
        for (id, branch) in [("case0002", "nanosb/Fix"), ("case0003", "nanosb/fix")] {
            let mut pm = ProjectMount::detect(&repo).unwrap();
            let named = BranchStrategy::Named(branch.into());
            let clone = pm.setup(id, &named).unwrap();
            commit_in(&clone, id);
            made.push(rev(&clone, "HEAD").unwrap());
            pm.teardown_with_notes().unwrap();
        }
        for id in &made {
            assert!(held(&repo, id), "{id} is on no ref");
        }
    }

    /// The agent renamed its branch, deleted it and went on elsewhere, or
    /// deleted it on a detached HEAD: its HEAD is saved in the project and
    /// the clone goes. The note names the ref and the agent's branch.
    #[test]
    fn a_renamed_or_deleted_branch_is_saved_by_its_head() {
        let _home = TestHome::new();
        let cases: [(&str, &[&[&str]], &str); 3] = [
            ("gone0001", &[&["branch", "-m", "feature/x"]], "feature/x"),
            (
                "gone0002",
                &[
                    &["checkout", "-q", "-b", "elsewhere"],
                    &["branch", "-D", "nanosb/gone0002"],
                ],
                "elsewhere",
            ),
            (
                "gone0003",
                &[
                    &["checkout", "-q", "--detach"],
                    &["branch", "-D", "nanosb/gone0003"],
                ],
                "a detached HEAD",
            ),
        ];
        for (id, commands, now) in cases {
            let (_tmp, repo, mut pm, clone) = worked_clone(id);
            commands.iter().for_each(|c| git_in(&clone, c));
            std::fs::write(clone.join("late.txt"), "not committed").unwrap();

            let notes = pm.teardown_with_notes().unwrap();

            let saved = format!("refs/nanosb/{id}-moved-1");
            assert_eq!(
                notes,
                [format!("app: its branch nanosb/{id} was renamed or deleted in the sandbox; its work, on {now}, was saved as {saved}")]
            );
            assert!(rev(&repo, &format!("{saved}:work.txt")).is_some());
            assert!(rev(&repo, &format!("{saved}:late.txt")).is_some());
            assert!(!clone.exists());
        }
    }

    /// Branches beside the sandbox's own, and stashes, are saved too when
    /// they have commits the project lacks; the others need no ref.
    #[test]
    fn other_branches_and_stashes_are_saved() {
        let _home = TestHome::new();
        let (_tmp, repo, mut pm, clone) = worked_clone("more0001");
        git_in(&clone, &["branch", "same"]);
        git_in(&clone, &["checkout", "-q", "-b", "idea/a"]);
        commit_in(&clone, "a.txt");
        git_in(&clone, &["checkout", "-q", "-b", "idea/b", "same"]);
        commit_in(&clone, "b.txt");
        git_in(&clone, &["checkout", "-q", "nanosb/more0001"]);
        for text in ["one", "two"] {
            std::fs::write(clone.join("work.txt"), text).unwrap();
            git_in(&clone, &["stash", "-q"]);
        }

        let notes = pm.teardown_with_notes().unwrap();

        let shown = |r: &str| {
            let out = Command::new("git")
                .args(["show", r])
                .current_dir(&repo)
                .output();
            String::from_utf8(out.unwrap().stdout).unwrap()
        };
        assert_eq!(notes.len(), 4, "{notes:?}");
        for (what, file, text) in [
            ("its branch idea/a", "a.txt", "a.txt"),
            ("its branch idea/b", "b.txt", "b.txt"),
            ("its stash 0", "work.txt", "two"),
            ("its stash 1", "work.txt", "one"),
        ] {
            let start = format!("app: {what} was saved as ");
            let saved = notes.iter().find_map(|n| n.strip_prefix(&start)).unwrap();
            assert!(saved.starts_with("refs/nanosb/more0001-moved-"));
            assert_eq!(shown(&format!("{saved}:{file}")), text);
        }
        assert!(rev(&repo, "refs/nanosb/more0001:work.txt").is_some());
        assert!(!clone.exists());
    }

    /// The ref an earlier sandbox saved its work to is not lost when its
    /// branch name is used again, nor when the agent rewrites its own branch
    /// or goes back; the ref itself is always what the last one had.
    #[test]
    fn earlier_saved_work_is_never_written_over() {
        let _home = TestHome::new();
        let (_tmp, repo, mut pm, clone) = worked_clone("again001");
        pm.teardown().unwrap();
        assert!(!clone.exists());
        let theirs = rev(&repo, "refs/nanosb/again001").unwrap();

        let mut pm = ProjectMount::detect(&repo).unwrap();
        let clone = pm.setup("again001", &BranchStrategy::Auto).unwrap();
        let start = rev(&clone, "HEAD").unwrap();
        commit_in(&clone, "second.txt");
        pm.create_source_branch_and_fetch().unwrap();
        assert_eq!(rev(&repo, "refs/nanosb/again001-moved-1").unwrap(), theirs);
        assert!(rev(&repo, "refs/nanosb/again001:second.txt").is_some());
        // Moved forward: nothing to keep.
        let second = rev(&clone, "HEAD").unwrap();
        commit_in(&clone, "third.txt");
        pm.create_source_branch_and_fetch().unwrap();
        assert!(rev(&repo, "refs/nanosb/again001-moved-2").is_none());
        // Rewritten, then thrown away.
        let third = rev(&clone, "HEAD").unwrap();
        git_in(&clone, &["reset", "-q", "--hard", &second]);
        commit_in(&clone, "other.txt");
        let other = rev(&clone, "HEAD").unwrap();
        pm.create_source_branch_and_fetch().unwrap();
        assert_eq!(rev(&repo, "refs/nanosb/again001-moved-2").unwrap(), third);
        git_in(&clone, &["reset", "-q", "--hard", &start]);
        let notes = pm.teardown_with_notes().unwrap();
        assert_eq!(rev(&repo, "refs/nanosb/again001-moved-3").unwrap(), other);
        assert_eq!(rev(&repo, "refs/nanosb/again001").unwrap(), start);
        assert_eq!(
            notes[0],
            "app: refs/nanosb/again001 held other work, which is kept as refs/nanosb/again001-moved-3"
        );
    }

    /// The agent's tags do not become the user's: what only they hold is
    /// saved under `refs/nanosb/`.
    #[test]
    fn tags_stay_out_of_the_projects_own() {
        let _home = TestHome::new();
        let (_tmp, repo, mut pm, clone) = worked_clone("tags0001");
        git_in(&clone, &["tag", "on-branch"]);
        git_in(&clone, &["checkout", "-q", "--detach"]);
        commit_in(&clone, "tagged.txt");
        git_in(&clone, &["tag", "-a", "-m", "m", "own"]);
        git_in(&clone, &["checkout", "-q", "nanosb/tags0001"]);
        std::fs::write(clone.join(".git/refs/heads/broken"), "not an id\n").unwrap();
        pm.create_source_branch_and_fetch().unwrap();
        let notes = pm.teardown_with_notes().unwrap();
        assert_eq!(
            notes,
            [
                "app: refs/heads/broken led to no commit git can read, so nothing of it was saved",
                "app: its tags/own was saved as refs/nanosb/tags0001-moved-1",
            ]
        );
        assert!(rev(&repo, "refs/nanosb/tags0001-moved-1:tagged.txt").is_some());
        let out = Command::new("git").arg("tag").current_dir(&repo).output();
        assert!(out.unwrap().stdout.is_empty());
    }

    /// More branches than are saved at once: the clone stays, and each time
    /// it is tried again the next ones are saved.
    #[test]
    fn many_branches_are_saved_in_turns() {
        let _home = TestHome::new();
        let (_tmp, repo, mut pm, clone) = worked_clone("many0001");
        add_commits(&clone, "refs/heads/b", OTHERS_MAX + 50);
        let err = pm.teardown_with_notes().unwrap_err();
        assert!(err.contains("50 more of its branches"), "{err}");
        assert!(clone.exists());
        pm.teardown_with_notes().unwrap();
        assert!(!clone.exists());
        let out = Command::new("git")
            .args(["for-each-ref", "refs/nanosb/many0001-moved-*"])
            .current_dir(&repo)
            .output();
        let refs = String::from_utf8(out.unwrap().stdout).unwrap();
        assert_eq!(refs.lines().count(), OTHERS_MAX + 50);
    }

    /// Groups that were saved stay saved when a later one can't be, and trying
    /// again goes on after them.
    #[test]
    fn a_group_of_branches_that_fails_does_not_undo_the_others() {
        let _home = TestHome::new();
        let (_tmp, repo, mut pm, clone) = worked_clone("group001");
        add_commits(&clone, "refs/heads/b", OTHERS_GROUP * 2 + 10);
        // Of the oldest one, which comes last: a file is missing.
        let object = |of: &str| {
            let id = rev(&clone, of).unwrap();
            clone.join(".git/objects").join(&id[..2]).join(&id[2..])
        };
        unpack(&clone);
        let file = object("refs/heads/b0:f0");
        let aside = clone.with_file_name("aside");
        std::fs::rename(&file, &aside).unwrap();
        let err = pm.teardown_with_notes().unwrap_err();
        assert!(err.contains("saving its other branches failed"), "{err}");
        let saved = || {
            let out = Command::new("git")
                .args(["for-each-ref", "refs/nanosb/group001-moved-*"])
                .current_dir(&repo)
                .output();
            let refs = String::from_utf8(out.unwrap().stdout).unwrap();
            refs.lines().count()
        };
        assert_eq!(saved(), OTHERS_GROUP * 2);
        std::fs::rename(&aside, &file).unwrap();
        pm.teardown_with_notes().unwrap();
        assert_eq!(saved(), OTHERS_GROUP * 2 + 10);
    }

    /// Have every object of `repo` in a file of its own.
    fn unpack(repo: &Path) {
        let packs = repo.join(".git/objects/pack");
        let aside = repo.with_file_name("packs");
        std::fs::rename(&packs, &aside).unwrap();
        std::fs::create_dir(&packs).unwrap();
        for e in std::fs::read_dir(aside).unwrap().flatten() {
            if e.path().extension().is_some_and(|x| x == "pack") {
                let ok = Command::new("git")
                    .args(["unpack-objects", "-q"])
                    .current_dir(repo)
                    .stdin(std::fs::File::open(e.path()).unwrap())
                    .status();
                assert!(ok.unwrap().success());
            }
        }
    }

    /// Where contents in Git LFS have to be copied there is a limit, and the
    /// sandbox's own work goes first.
    #[test]
    fn contents_that_take_too_much_space_stay_pointers() {
        use crate::lfs::Pointer;
        let _home = TestHome::new();
        let (_tmp, repo, _pm, clone) = worked_clone("space001");
        let store = Store::of(&git2::Repository::open(&repo).unwrap());
        let file = |name: &str, content: &str| {
            let p = Pointer::of(&mut content.as_bytes(), &mut std::io::sink()).unwrap();
            let at = store.place(&p);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, content).unwrap();
            std::fs::write(clone.join(name), p.text()).unwrap();
        };
        std::fs::write(clone.join(".gitattributes"), "*.bin filter=lfs -text\n").unwrap();
        file("small.bin", "123");
        file("large.bin", &"x".repeat(100));
        git_in(&clone, &["add", "-A"]);
        git_in(&clone, &["commit", "-qm", "lfs"]);
        git_in(&clone, &["checkout", "-q", "-f", "HEAD"]);
        let give = |share: bool, most: u64| {
            let cloned = git2::Repository::open(&clone).unwrap();
            let skipped = give_lfs_contents(&cloned, &repo, share, most).unwrap();
            let names: Vec<_> = skipped.iter().map(|s| s.path.clone()).collect();
            (names, skipped)
        };
        // Both places of the small one, and not even one of the large one's.
        let (names, skipped) = give(false, 50);
        assert_eq!(names, [PathBuf::from("large.bin")]);
        assert_eq!(std::fs::read(clone.join("small.bin")).unwrap(), b"123");
        let own = Store::of(&git2::Repository::open(&clone).unwrap());
        let small = Pointer::of(&mut &b"123"[..], &mut std::io::sink()).unwrap();
        assert!(own.has_good(&small), "for the sandbox's git-lfs");
        assert!(std::fs::read_to_string(clone.join("large.bin"))
            .unwrap()
            .starts_with("version"));
        let note = skipped_loose_note(&skipped);
        assert!(
            note.contains("large.bin (its content in Git LFS, over the 2 GB"),
            "{note}"
        );
        let (names, _) = give(false, 150);
        assert!(names.is_empty());
        assert_eq!(std::fs::read(clone.join("large.bin")).unwrap().len(), 100);
    }

    /// A file anywhere in a clone that is another name of one of the project's
    /// gets a content of its own.
    #[cfg(unix)]
    #[test]
    fn a_linked_file_anywhere_gets_its_own() {
        let _home = TestHome::new();
        let (_tmp, repo, _pm, clone) = worked_clone("linked01");
        let theirs = repo.join("theirs.txt");
        std::fs::write(&theirs, "the user's").unwrap();
        std::fs::hard_link(&theirs, clone.join("work-link")).unwrap();
        std::fs::create_dir(clone.join("deep")).unwrap();
        std::fs::hard_link(&theirs, clone.join("deep/again")).unwrap();
        let n = crate::clone_git::own_files(&clone, &|_| {}).unwrap();
        assert_eq!(n, 2);
        std::fs::write(clone.join("deep/again"), "the agent's").unwrap();
        assert_ne!(std::fs::read_to_string(&theirs).unwrap(), "the agent's");
    }

    /// A new clone is known to have files of its own, so no boot looks again;
    /// another one in its place is not.
    #[test]
    fn a_clone_with_files_of_its_own_is_not_looked_at_again() {
        let _home = TestHome::new();
        let (_tmp, _repo, mut pm, clone) = worked_clone("owned001");
        assert!(is_owned(&clone));
        pm.teardown_with_notes().unwrap();
        assert!(!is_owned(&clone) && !owned_marker(&clone).exists());
        std::fs::create_dir_all(&clone).unwrap();
        std::fs::write(owned_marker(&clone), "1\n").unwrap();
        assert!(!is_owned(&clone));
    }

    /// Each reason to keep a clone comes with what helps against it.
    #[test]
    fn a_kept_clone_comes_with_the_way_out() {
        use crate::clone_worker::Problem as K;
        let clone = Path::new("/h/clones/0123456789abcdef/one/api");
        let again = "`nanosb cleanup --clone /h/clones/0123456789abcdef/one";
        for (over, kind, says, runs) in [
            (true, None, "without limits", true),
            (true, Some(K::Lfs), "--no-limits", true),
            (false, Some(K::Untouchable), "by hand", false),
            (false, Some(K::Unpushed), "Push that work", true),
            (
                false,
                Some(K::Incomplete),
                "`git fetch` in the project",
                true,
            ),
            (false, Some(K::OddFile), "Delete that one", true),
            (false, Some(K::NoSpace), "Free some disk space", true),
            (false, None, "Once that is solved", true),
        ] {
            let way = way_out(over, kind, clone);
            assert!(way.contains(says), "{way}");
            assert_eq!(way.contains(again), runs, "{way}");
        }
        let moved = way_out(false, Some(K::NoProject), clone);
        assert!(
            moved.contains("--project <its folder> --clone /h/"),
            "{moved}"
        );
    }

    /// `n` refs `<prefix><i>` in `repo`, each with a commit of its own.
    fn add_commits(repo: &Path, prefix: &str, n: usize) {
        use std::io::Write;
        let mut git = Command::new("git")
            .args(["fast-import", "--quiet", "--force"])
            .current_dir(repo)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut to = std::io::BufWriter::new(git.stdin.take().unwrap());
        for i in 0..n {
            let text = format!("own {i}");
            write!(
                to,
                "commit {prefix}{i}\ncommitter t <t@t> {} +0000\ndata 1\nx\nfrom refs/heads/main^0\nM 100644 inline f{i}\ndata {}\n{text}\n",
                1_700_000_000 + i,
                text.len()
            )
            .unwrap();
        }
        drop(to);
        assert!(git.wait().unwrap().success());
    }

    /// The agent's extra git worktrees: what is not committed in them is saved
    /// too, wherever in the clone they are, and is not taken for files of the
    /// branch.
    #[test]
    fn extra_worktrees_are_saved() {
        let _home = TestHome::new();
        let (_tmp, repo, mut pm, clone) = worked_clone("wtre0001");
        std::fs::write(clone.join(".gitignore"), "/hidden/\n").unwrap();
        for dir in ["seen/a", "hidden/b"] {
            git_in(&clone, &["worktree", "add", "-q", "--detach", dir]);
            std::fs::write(clone.join(dir).join("late.txt"), dir).unwrap();
        }
        git_in(&clone, &["worktree", "add", "-q", "-b", "clean", "seen/c"]);
        // As the guest writes them: by its own paths.
        for (name, dir) in [("a", "seen/a"), ("b", "hidden/b"), ("c", "seen/c")] {
            let guest = "/home/developer/app";
            let to = format!("{guest}/{dir}/.git\n");
            std::fs::write(clone.join(".git/worktrees").join(name).join("gitdir"), to).unwrap();
            let back = format!("gitdir: {guest}/.git/worktrees/{name}\n");
            std::fs::write(clone.join(dir).join(".git"), back).unwrap();
        }
        // One on the sandbox's own disk.
        let far = clone.join(".git/worktrees/far");
        std::fs::create_dir(&far).unwrap();
        std::fs::write(far.join("gitdir"), "/tmp/far/.git\n").unwrap();

        let notes = pm.teardown_with_notes().unwrap();

        assert_eq!(notes.len(), 3, "{notes:?}");
        for (n, dir) in [(1, "seen/a"), (2, "hidden/b")] {
            let saved = format!("refs/nanosb/wtre0001-moved-{n}");
            let note = format!("app: its git worktree {dir} was saved as {saved}");
            assert!(notes.contains(&note), "{note}: {notes:?}");
            assert!(rev(&repo, &format!("{saved}:late.txt")).is_some());
        }
        assert!(notes
            .iter()
            .any(|n| n.contains("worktree far is not in the clone")));
        assert!(rev(&repo, "refs/nanosb/wtre0001:.gitignore").is_some());
        assert!(rev(&repo, "refs/nanosb/wtre0001:seen").is_none());
        assert!(!clone.exists());
    }

    /// The project was moved away: nothing can be saved, so the clone stays
    /// and the message says where; back in its place, it is saved.
    #[test]
    fn a_clone_of_a_moved_project_is_kept() {
        let _home = TestHome::new();
        let (tmp, repo, mut pm, clone) = worked_clone("away0001");
        let away = tmp.path().join("elsewhere");
        std::fs::rename(&repo, &away).unwrap();

        let err = pm.teardown_with_notes().unwrap_err();

        assert!(err.contains("the project repo cannot be opened"), "{err}");
        assert!(err.contains(&clone.display().to_string()), "{err}");
        assert!(clone.join("work.txt").exists() && pm.worktree_base.is_some());
        // `nanosb cleanup --clone`, in the project's new place.
        let project = ProjectMount::detect(&away).unwrap();
        save_leftover_clone(&project, &clone, None).unwrap();
        assert!(rev(&away, "refs/nanosb/away0001:work.txt").is_some());
        assert!(!clone.exists());
    }

    /// A disk without room: the clone stays, and it is saved once there is.
    #[test]
    #[ignore = "mounts a small disk image (macOS, hdiutil)"]
    #[cfg(target_os = "macos")]
    fn a_clone_is_kept_when_the_disk_is_full() {
        struct Disk(PathBuf);
        impl Drop for Disk {
            fn drop(&mut self) {
                let mut detach = Command::new("hdiutil");
                let _ = detach
                    .args(["detach", "-force", "-quiet"])
                    .arg(&self.0)
                    .status();
            }
        }
        let tmp = TempDir::new().unwrap();
        let (image, mount) = (tmp.path().join("small.dmg"), tmp.path().join("disk"));
        let hdiutil = |args: &[&std::ffi::OsStr]| {
            assert!(Command::new("hdiutil")
                .args(args)
                .status()
                .unwrap()
                .success());
        };
        let o = std::ffi::OsStr::new;
        hdiutil(&[
            o("create"),
            o("-quiet"),
            o("-size"),
            o("12m"),
            o("-fs"),
            o("HFS+"),
            image.as_os_str(),
        ]);
        hdiutil(&[
            o("attach"),
            o("-quiet"),
            o("-nobrowse"),
            o("-mountpoint"),
            mount.as_os_str(),
            image.as_os_str(),
        ]);
        let disk = Disk(mount);
        let repo = disk.0.join("app");
        std::fs::create_dir(&repo).unwrap();
        git_init(&repo);
        let mut pm = ProjectMount::detect(&repo).unwrap();
        // The clone is on another disk: only the project's is full.
        let clone = pm
            .setup_in(
                &tmp.path().join("clones"),
                "full0001",
                &BranchStrategy::Auto,
            )
            .unwrap();
        // Random: it can't be packed into nothing.
        let mut noise = vec![0u8; 2 << 20];
        std::io::Read::read_exact(
            &mut std::fs::File::open("/dev/urandom").unwrap(),
            &mut noise,
        )
        .unwrap();
        std::fs::write(clone.join("big"), &noise).unwrap();
        let filler = disk.0.join("filler");
        let mut f = std::fs::File::create(&filler).unwrap();
        let mut size = 1 << 20;
        while size > 0 {
            if std::io::Write::write_all(&mut f, &vec![1u8; size]).is_err() {
                size /= 2;
            }
        }
        drop(f);

        let err = pm.teardown_with_notes().unwrap_err();

        assert!(err.contains(&clone.display().to_string()), "{err}");
        assert!(clone.join("big").exists());
        std::fs::remove_file(&filler).unwrap();
        pm.teardown_with_notes().unwrap();
        assert!(rev(&repo, "refs/nanosb/full0001:big").is_some() && !clone.exists());
    }

    /// Whether the clone may go is asked right before it goes: a fork of its sandbox
    /// that was started while a look, or on Windows another program, was waited for
    /// keeps it.
    #[test]
    fn a_reason_to_keep_a_clone_that_comes_while_it_waits_counts() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;
        let _home = TestHome::new();
        let forked = std::sync::Arc::new(AtomicBool::new(false));
        type Holds = fn(&Path) -> Box<dyn Send>;
        let mut held: Vec<(&str, Holds)> =
            vec![("fork0001", |clone| Box::new(CloneGit::look(clone).unwrap()))];
        if cfg!(windows) {
            held.push(("fork0002", |clone| {
                Box::new(nanosb_platform::beneath::Dir::open(&clone.join(".git")).unwrap())
            }));
        }
        for (id, hold) in held {
            forked.store(false, Ordering::SeqCst);
            let (_tmp, _repo, mut pm, clone) = worked_clone(id);
            let holds = hold(&clone);
            let ends = std::thread::spawn({
                let forked = forked.clone();
                move || {
                    // (Its save is done by then.)
                    std::thread::sleep(Duration::from_millis(3000));
                    forked.store(true, Ordering::SeqCst);
                    drop(holds);
                }
            });
            let asked = forked.clone();
            let keep = move |_| asked.load(Ordering::SeqCst).then(|| "a fork".into());
            let end = removing_unless(keep, || pm.teardown_with_notes());
            ends.join().unwrap();
            assert!(clone.exists(), "{id}: {end:?}");
            assert!(end.unwrap_err().contains("a fork"));
        }
    }

    /// A look at the clone (the list of changed files, the poll for commits) holds
    /// its folders open, and on Windows a folder that is open can't be moved: the
    /// clone goes once the look is over. So with a folder another program holds.
    #[test]
    fn a_saved_clone_goes_once_the_look_at_it_is_over() {
        let _home = TestHome::new();
        let (_tmp, _repo, mut pm, clone) = worked_clone("look0001");
        let look = CloneGit::look(&clone).unwrap();
        let ends = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            drop(look);
            std::time::Instant::now()
        });
        pm.teardown_with_notes().unwrap();
        let gone = std::time::Instant::now();
        assert!(ends.join().unwrap() <= gone, "deleted under a look");
        assert!(!clone.exists());

        let (_tmp, _repo, mut pm, clone) = worked_clone("look0002");
        let held = nanosb_platform::beneath::Dir::open(&clone.join(".git")).unwrap();
        let ends = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            drop(held);
        });
        pm.teardown_with_notes().unwrap();
        ends.join().unwrap();
        assert!(!clone.exists());
    }

    /// The clone's object files are its own: writing to one does not reach the
    /// project's repository. So are those the project keeps elsewhere.
    #[cfg(unix)]
    #[test]
    fn a_clones_objects_are_its_own() {
        use std::os::unix::fs::MetadataExt;
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        let first = tmp.path().join("first");
        std::fs::create_dir(&first).unwrap();
        git_init(&first);
        git_in(&first, &["gc", "-q"]);
        let from = first.display().to_string();
        git_in(tmp.path(), &["clone", "-q", "--shared", &from, "app"]);
        let repo = tmp.path().join("app");
        commit_in(&repo, "more");
        for (deferred, id) in [(false, "ownobj01"), (true, "ownobj02")] {
            let mut pm = ProjectMount::detect(&repo).unwrap();
            let clone = match deferred {
                true => pm.setup_deferred(id, &BranchStrategy::Auto).unwrap(),
                false => pm.setup(id, &BranchStrategy::Auto).unwrap(),
            };
            let mut files = 0;
            for dir in std::fs::read_dir(clone.join(".git/objects")).unwrap() {
                for f in std::fs::read_dir(dir.unwrap().path()).unwrap() {
                    let f = f.unwrap();
                    files += 1;
                    assert_eq!(f.metadata().unwrap().nlink(), 1, "{:?}", f.path());
                }
            }
            assert!(files >= 4, "{files}");
            assert!(!clone.join(".git/objects/info/alternates").exists());
            git_in(&clone, &["fsck", "--strict"]);
            std::fs::write(clone.join("w"), "w").unwrap();
            pm.teardown().unwrap();
            assert!(rev(&repo, &format!("refs/nanosb/{id}:w")).is_some());
        }
    }

    /// A clone from before it had files of its own gets them, at any moment
    /// whole, and the project's repository keeps its own. The user's settings
    /// for line ends count where a clone is only looked at, too.
    #[cfg(unix)]
    #[test]
    fn an_older_clone_gets_files_of_its_own() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let _home = TestHome::new();
        let (multi, a, _b, _other) = suffixed_multi_repo();
        git_in(&a, &["config", "core.autocrlf", "true"]);
        let mut pm = ProjectMount::detect(multi.path()).unwrap();
        let base = pm.setup("older001", &BranchStrategy::Auto).unwrap();
        let ids = |dir: &Path| {
            let mut out = Vec::new();
            for two in std::fs::read_dir(dir.join(".git/objects")).unwrap() {
                for f in std::fs::read_dir(two.unwrap().path()).unwrap() {
                    out.push(f.unwrap().path());
                }
            }
            out
        };
        let mut linked = 0;
        for mine in ids(&base.join("repo-a")) {
            let theirs = a.join(mine.strip_prefix(base.join("repo-a")).unwrap());
            if theirs.exists() {
                std::fs::remove_file(&mine).unwrap();
                std::fs::hard_link(&theirs, &mine).unwrap();
                linked += 1;
            }
        }
        assert!(linked > 0);
        // A link is passed over, whatever it leads to.
        let odd = base.join("repo-a/.git/objects/zz");
        std::os::unix::fs::symlink(&a, &odd).unwrap();
        let calls = std::cell::Cell::new(0);
        let done = |_| calls.set(calls.get() + 1);
        assert_eq!(crate::clone_git::own_files(&base, &done).unwrap(), linked);
        assert_eq!(crate::clone_git::own_files(&base, &|_| {}).unwrap(), 0);
        std::fs::remove_file(&odd).unwrap();
        for f in ids(&base.join("repo-a")) {
            let m = f.metadata().unwrap();
            assert_eq!((m.nlink(), m.permissions().mode() & 0o777), (1, 0o444));
        }
        git_in(&base.join("repo-a"), &["fsck", "--strict"]);
        git_in(&a, &["fsck", "--strict"]);
        for (repo, crlf) in [("repo-a", "input"), ("repo-b", "false")] {
            assert_eq!(project_of(&base.join(repo)).unwrap(), pm.source_path);
            let git = CloneGit::open(&base.join(repo)).unwrap();
            let config = std::fs::read_to_string(git.git_dir().join("config")).unwrap();
            assert!(config.contains(&format!("autocrlf = {crlf}")), "{config}");
        }
        pm.teardown().unwrap();
        let dir = clones_dir(&pm.source_path);
        drop_empty_clones_dir(&dir);
        assert!(!dir.exists());
    }

    /// The marker of a removal that died is no reason to keep a folder; the one of a
    /// removal that is under way stays.
    #[test]
    fn a_marker_of_a_dead_removal_goes() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("abcd");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join(SOURCE_FILE), "/p").unwrap();
        let (dead, clone) = (dir.join(".removing-dead"), dir.join("lives"));
        std::fs::write(&dead, "").unwrap();
        let lives = Removing::of(&clone).unwrap();
        drop_empty_clones_dir(&dir);
        assert!(!dead.exists() && removal_under_way(&clone));

        std::fs::write(&dead, "").unwrap();
        assert!(sweep_removed(&dir).is_empty() && !dead.exists());
        assert!(removal_under_way(&clone));

        drop(lives);
        std::fs::write(&dead, "").unwrap();
        drop_empty_clones_dir(&dir);
        assert!(!dir.exists());
    }

    #[test]
    fn a_clone_that_a_program_holds_open_is_said_to_be() {
        let e = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let (open, other) = (not_moved(&e, true), not_moved(&e, false));
        assert!(open.contains("close that program") && open.contains(&e.to_string()));
        assert!(!other.contains("program") && other.contains(&e.to_string()));
    }

    /// What is read of a clone that is moved away or deleted meanwhile is not committed
    /// as deletions.
    #[test]
    fn a_clone_that_goes_while_it_is_read_is_not_committed() {
        let _home = TestHome::new();
        let (_tmp, src, mut pm, clone) = worked_clone("goes0001");
        std::fs::write(clone.join("more.txt"), "m").unwrap();
        let own = UserRepo::of(&src, Some(&clone)).unwrap();
        let git = CloneGit::open_to_save(&clone, &own).unwrap();
        let away = clone.with_file_name(".aside-goes0001-1");
        let moved = std::fs::rename(&clone, &away);
        if cfg!(windows) {
            // It can't go there while it is read: the move is refused, and the save whole.
            assert!(moved.is_err_and(|e| in_use(&e)));
            auto_save(&git, &own.open().unwrap()).unwrap();
            // A removal says what is in its way, and leaves the clone.
            let why = pm.teardown_with_notes().unwrap_err();
            assert!(
                why.contains("another program has a file or folder in it open"),
                "{why}"
            );
            assert!(clone.join("work.txt").exists() && clone.join("more.txt").exists());
            drop(git);
            pm.suspend().unwrap();
            for file in ["work.txt", "more.txt"] {
                assert!(rev(&src, &format!("refs/nanosb/goes0001:{file}")).is_some());
            }
            pm.teardown_with_notes().unwrap();
            assert!(!clone.exists());
            return;
        }
        moved.unwrap();
        for part in [false, true] {
            if part {
                std::fs::create_dir(&clone).unwrap();
                std::fs::write(clone.join("more.txt"), "m").unwrap();
            }
            let saved = auto_save(&git, &own.open().unwrap());
            assert!(saved.is_err(), "{part}: {saved:?}");
        }
        std::fs::remove_dir_all(&clone).unwrap();
        std::fs::rename(&away, &clone).unwrap();
        pm.suspend().unwrap();
        for file in ["work.txt", "more.txt"] {
            assert!(rev(&src, &format!("refs/nanosb/goes0001:{file}")).is_some());
        }
    }

    /// Who can't save the clone, as it is held too long, is told by what.
    #[test]
    fn who_holds_a_clone_is_said() {
        let tmp = tempfile::tempdir().unwrap();
        let clone = tmp.path().join("c1");
        std::fs::create_dir(&clone).unwrap();
        let asks = || {
            let ask = || Alone::within(&clone, std::time::Duration::ZERO, &|| false).err();
            std::thread::scope(|s| s.spawn(ask).join().unwrap()).unwrap()
        };
        let held = Alone::with(&clone).unwrap();
        assert!(
            asks().starts_with("another program is saving"),
            "{}",
            asks()
        );
        drop(held);
        let held = Resetting::of(&clone).unwrap();
        assert!(asks().starts_with("a /discard is resetting"), "{}", asks());
        drop(held);
    }

    /// A clone is saved by one at a time, also in another program; whoever saves it may
    /// remove it too.
    #[test]
    fn a_clone_is_saved_by_one_at_a_time() {
        let _home = TestHome::new();
        let (_tmp, src, mut pm, clone) = worked_clone("alone001");
        let held = Alone::with(&clone).unwrap();
        let within = Alone::with(&clone).unwrap();
        drop(within);
        // One that is stopped waits no longer, and saves nothing.
        let (mut stopped, asked) = (pm.clone(), std::sync::atomic::AtomicBool::new(false));
        std::thread::scope(|s| {
            let asked = &asked;
            let is = move || asked.load(std::sync::atomic::Ordering::SeqCst);
            let save = s.spawn(move || stopped.suspend_unless(&is));
            std::thread::sleep(std::time::Duration::from_millis(100));
            assert!(!save.is_finished());
            asked.store(true, std::sync::atomic::Ordering::SeqCst);
            save.join().unwrap().unwrap();
        });
        assert!(rev(&src, "refs/nanosb/alone001").is_none());

        let ended = std::sync::atomic::AtomicBool::new(false);
        let mut other = pm.clone();
        std::thread::scope(|s| {
            let save = s.spawn(|| {
                let saved = other.suspend();
                assert!(ended.load(std::sync::atomic::Ordering::SeqCst));
                saved
            });
            std::thread::sleep(std::time::Duration::from_millis(200));
            assert!(rev(&src, "refs/nanosb/alone001").is_none());
            ended.store(true, std::sync::atomic::Ordering::SeqCst);
            drop(held);
            save.join().unwrap().unwrap();
        });
        assert!(rev(&src, "refs/nanosb/alone001:work.txt").is_some());
        pm.teardown_with_notes().unwrap();
        assert!(!clone.exists());
        let beside = std::fs::read_dir(clone.parent().unwrap()).unwrap();
        let left = beside.flatten().map(|e| e.file_name());
        let left: Vec<_> = left.filter(|n| *n != *SOURCE_FILE).collect();
        assert!(left.is_empty(), "{left:?}");
    }

    /// Whoever waited for a marker that its holder removed takes the one that is there:
    /// a removal that has it is always seen.
    #[test]
    fn a_removal_that_is_under_way_is_always_seen() {
        let tmp = TempDir::new().unwrap();
        let clone = tmp.path().join("c1");
        let taken = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    for _ in 0..300 {
                        let Ok(Some(held)) = Removing::take(removing_marker(&clone)) else {
                            continue;
                        };
                        assert!(removal_under_way(&clone));
                        taken.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        drop(held);
                    }
                });
            }
        });
        assert!(taken.into_inner() > 0);
    }

    /// What is in the clones folder already may be the only copy of
    /// someone's work: a new clone takes another name. The mark that the
    /// user kept a clone goes with the clone.
    #[test]
    fn a_kept_clone_is_never_written_over() {
        let _home = TestHome::new();
        let (_tmp, repo, mut pm, clone) = worked_clone("same0001");
        keep_clone(&clone).unwrap();
        assert!(is_kept_clone(&clone));
        assert_eq!(
            clones_in(clone.parent().unwrap()).unwrap(),
            std::slice::from_ref(&clone)
        );

        let mut other = ProjectMount::detect(&repo).unwrap();
        let second = other.setup("same0001", &BranchStrategy::Auto).unwrap();

        assert_ne!(second, clone);
        assert!(clone.join("work.txt").exists() && !is_kept_clone(&second));
        pm.teardown_with_notes().unwrap();
        assert!(!clone.exists() && !is_kept_clone(&clone) && second.exists());
    }

    /// A clone of a repository the project does not have is not its to save.
    #[test]
    fn a_clone_with_unknown_repositories_is_kept() {
        let _home = TestHome::new();
        let (_tmp, _repo, _pm, clone) = worked_clone("othr0001");
        let (multi, _a, _b, _other) = suffixed_multi_repo();
        let project = ProjectMount::detect(multi.path()).unwrap();
        let err = save_leftover_clone(&project, &clone, None).unwrap_err();
        assert!(err.contains("has no such repository"), "{err}");
        assert!(clone.join("work.txt").exists());
    }

    /// In a multi-repo project one sub-clone that can't be saved keeps the
    /// clone, whole, as its sandbox may go on in it; the others are saved all the
    /// same.
    #[test]
    fn teardown_keeps_a_sub_clone_it_cannot_save_and_goes_on() {
        let _home = TestHome::new();
        let (multi, a, b, _other) = suffixed_multi_repo();
        let mut pm = ProjectMount::detect(multi.path()).unwrap();
        let base = pm
            .setup_deferred("del00001", &BranchStrategy::Named("nanosb/del00001".into()))
            .unwrap();
        let api = base.join("repo-a");
        std::fs::write(api.join("a.txt"), "a").unwrap();
        std::fs::write(base.join("repo-b/b.txt"), "b").unwrap();
        let away = a.with_file_name("away");
        std::fs::rename(&a, &away).unwrap();

        let err = pm.teardown_with_notes().unwrap_err();

        let kept = format!("repo-a: the clone was kept at {} because", api.display());
        assert!(err.contains(&kept), "{err}");
        assert!(rev(&b, "refs/nanosb/del00001:b.txt").is_some());
        assert!(base.join("repo-b/b.txt").exists());
        assert!(api.join("a.txt").exists());
        assert!(pm.worktree_base.is_some(), "the mount keeps its state");

        std::fs::rename(&away, &a).unwrap();
        pm.teardown_with_notes().unwrap();
        assert!(rev(&a, "refs/nanosb/del00001:a.txt").is_some() && !base.exists());
    }

    /// A single-repo deferred `/sync` fetches and records the clone's own
    /// name even when the source has a local branch of that name (it used
    /// to pick `feature/x-2`, a name the clone lacks, and fail). Another
    /// sandbox's `-2` ref is untouched.
    #[test]
    fn single_repo_deferred_sync_records_the_clones_own_name() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path();
        git_init(repo);
        git_in(repo, &["branch", "feature/x"]);
        git_in(repo, &["update-ref", "refs/nanosb/feature/x-2", "main"]);
        let theirs = rev(repo, "refs/nanosb/feature/x-2").unwrap();
        let user_branch = rev(repo, "refs/heads/feature/x").unwrap();
        let mut pm = ProjectMount::detect(repo).unwrap();
        let clone = pm
            .setup_deferred("clash001", &BranchStrategy::Named("feature/x".into()))
            .unwrap();
        std::fs::write(clone.join("work.txt"), "work").unwrap();
        git_in(&clone, &["add", "work.txt"]);
        git_in(&clone, &["commit", "-q", "-m", "work"]);

        pm.create_source_branch_and_fetch().unwrap();

        assert_eq!(
            pm.created_branches,
            vec![(repo.canonicalize().unwrap(), "feature/x".to_string())]
        );
        assert!(pm.deferred_branch.is_none());
        assert_eq!(rev(repo, "refs/nanosb/feature/x"), rev(&clone, "HEAD"));
        assert_eq!(rev(repo, "refs/nanosb/feature/x-2").unwrap(), theirs);
        assert_eq!(rev(repo, "refs/heads/feature/x").unwrap(), user_branch);
        pm.teardown().unwrap();
        assert_eq!(rev(repo, "refs/nanosb/feature/x-2").unwrap(), theirs);
    }

    /// A single-repo clone moved off its deferred name is not synced (as
    /// for a multi-repo project); the teardown then saves its HEAD under a
    /// `-moved-` ref, never over another sandbox's `refs/nanosb/main`.
    #[test]
    fn single_repo_deferred_sync_refuses_a_moved_clone_and_teardown_saves_it() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path();
        git_init(repo);
        git_in(repo, &["update-ref", "refs/nanosb/main", "main"]);
        let theirs = rev(repo, "refs/nanosb/main").unwrap();
        let main_before = rev(repo, "refs/heads/main").unwrap();
        let mut pm = ProjectMount::detect(repo).unwrap();
        let clone = pm
            .setup_deferred("move0004", &BranchStrategy::Auto)
            .unwrap();
        git_in(&clone, &["checkout", "-q", "main"]);
        std::fs::write(clone.join("work.txt"), "work").unwrap();
        git_in(&clone, &["add", "work.txt"]);
        git_in(&clone, &["commit", "-q", "-m", "work"]);

        let err = pm.create_source_branch_and_fetch().unwrap_err();
        assert_eq!(
            err,
            "not synced: the clone is on main instead of nanosb/move0004"
        );
        assert!(pm.created_branches.is_empty());
        assert!(pm.deferred_branch.is_some());
        assert!(rev(repo, "refs/nanosb/move0004").is_none());

        let label = repo.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(
            pm.teardown_with_notes().unwrap(),
            vec![format!(
                "{label}: the clone was on main, not nanosb/move0004; its work was saved as refs/nanosb/move0004-moved-1"
            )]
        );
        assert!(rev(repo, "refs/nanosb/move0004-moved-1:work.txt").is_some());
        assert_eq!(rev(repo, "refs/nanosb/main").unwrap(), theirs);
        assert_eq!(rev(repo, "refs/heads/main").unwrap(), main_before);
        assert!(!clone.exists());
    }

    /// With branches recorded, a sync fetches each sub-clone (paired by
    /// position) to its own repo's ref; it used to fetch from the base
    /// directory, which is no repository, and drop the error.
    #[test]
    fn a_recorded_multi_repo_sync_fetches_each_sub_clone_and_reports_failures() {
        let _home = TestHome::new();
        let (multi, a, b, _other) = suffixed_multi_repo();
        let clones = TempDir::new().unwrap();
        let mut pm = ProjectMount::detect(multi.path()).unwrap();
        let base = pm
            .setup_in(clones.path(), "recsync1", &BranchStrategy::Auto)
            .unwrap();
        let targets = pm.clone_targets();
        assert_eq!(
            targets
                .iter()
                .map(|t| (t.label.as_str(), t.clone.clone(), t.branch.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("repo-a", base.join("repo-a"), "nanosb/recsync1"),
                ("repo-b", base.join("repo-b"), "nanosb/recsync1"),
            ]
        );
        for r in ["repo-a", "repo-b"] {
            std::fs::write(base.join(r).join("w.txt"), r).unwrap();
            git_in(&base.join(r), &["add", "w.txt"]);
            git_in(&base.join(r), &["commit", "-q", "-m", "w"]);
        }
        pm.create_source_branch_and_fetch().unwrap();
        assert_eq!(
            rev(&a, "refs/nanosb/recsync1"),
            rev(&base.join("repo-a"), "HEAD")
        );
        assert_eq!(
            rev(&b, "refs/nanosb/recsync1"),
            rev(&base.join("repo-b"), "HEAD")
        );
        git_in(&base.join("repo-b"), &["checkout", "-q", "--detach"]);
        git_in(&base.join("repo-b"), &["branch", "-D", "nanosb/recsync1"]);
        let err = pm.create_source_branch_and_fetch().unwrap_err();
        assert_eq!(
            err,
            "git fetch failed for repo-b: its clone has no branch nanosb/recsync1"
        );
        assert!(pm.clone_targets().len() == 2);
        // Leave the kept clone to the temp dir.
        let _ = pm.teardown();
    }

    /// Two repositories from different folders, listed for the sandbox `box`.
    fn gathered_pair(home: &TestHome) -> (TempDir, PathBuf, PathBuf, PathBuf) {
        let away = TempDir::new().unwrap();
        let (web, api) = (away.path().join("a/web"), away.path().join("b/api"));
        let list = [("web", &web), ("api", &api)].map(|(name, path)| {
            std::fs::create_dir_all(path).unwrap();
            git_init(path);
            crate::gathered::Gathered {
                name: name.into(),
                path: path.clone(),
            }
        });
        let state = home.dir.path().join(".nanosandbox");
        let folder = crate::gathered::gather(&state, "box", &list).unwrap();
        (away, web, api, folder)
    }

    /// Each repository's work goes back to that repository, and a clone is never
    /// dropped because its repository is out of reach.
    #[test]
    fn gathered_repositories_keep_their_own_work() {
        let home = TestHome::new();
        let (_away, web, api, folder) = gathered_pair(&home);
        let clones = TempDir::new().unwrap();
        let mut first = ProjectMount::detect(&folder).unwrap();
        let base = first
            .setup_in(clones.path(), "gath0001", &BranchStrategy::Auto)
            .unwrap();
        let recorded = first.created_branches.clone();
        std::fs::write(base.join("web/w.txt"), "w").unwrap();
        std::fs::write(base.join("api/a.txt"), "a").unwrap();
        assert!(!base.join("repositories.json").exists());
        first.teardown().unwrap();
        for (repo, file) in [(&web, "w.txt"), (&api, "a.txt")] {
            let saved = format!("refs/nanosb/gath0001:{file}");
            git_in(repo, &["cat-file", "-e", &saved]);
        }

        // Recreated from the same list, each goes on from its own work.
        let mut second = ProjectMount::detect(&folder).unwrap();
        let base = second
            .setup_in(
                clones.path(),
                "gath0002",
                &BranchStrategy::ResumeEach(recorded),
            )
            .unwrap();
        assert!(base.join("web/w.txt").exists() && base.join("api/a.txt").exists());
        std::fs::write(base.join("api/more.txt"), "m").unwrap();

        // One that is gone is an error, not a project with fewer.
        let elsewhere = api.with_file_name("moved");
        std::fs::rename(&api, &elsewhere).unwrap();
        let err = ProjectMount::detect(&folder).unwrap_err();
        assert!(err.contains("There is no Git repository at"), "{err}");
        let _ = second.teardown();
        assert!(
            base.join("api/more.txt").exists(),
            "the work is still there"
        );
        std::fs::rename(&elsewhere, &api).unwrap();
    }

    #[test]
    fn a_clone_starts_from_the_branch_that_was_chosen() {
        let home = TestHome::new();
        let (_away, web, api, folder) = gathered_pair(&home);
        git_in(&api, &["checkout", "-q", "-b", "next"]);
        std::fs::write(api.join("next.txt"), "n").unwrap();
        git_in(&api, &["add", "next.txt"]);
        git_in(&api, &["commit", "-q", "-m", "next"]);
        git_in(&api, &["checkout", "-q", "main"]);
        // The app's own copies have the branches of the server only.
        git_in(&api, &["update-ref", "refs/remotes/origin/v/2", "next"]);
        let api = api.canonicalize().unwrap();
        let from = |how, start: &str| {
            BranchStrategy::From(Box::new(how), vec![(api.clone(), start.to_string())])
        };
        let clones = TempDir::new().unwrap();
        for (id, start, name) in [
            ("start001", "refs/heads/next", "next"),
            ("start002", "refs/remotes/origin/v/2", "v/2"),
        ] {
            let mut pm = ProjectMount::detect(&folder).unwrap();
            let base = pm
                .setup_in(clones.path(), id, &from(BranchStrategy::Auto, start))
                .unwrap();
            assert!(base.join("api/next.txt").exists());
            assert_eq!(rev(&base.join("api"), "refs/nanosb-start"), None);
            assert_eq!(rev(&base.join("web"), "HEAD"), rev(&web, "main"));
            let ProjectLayout::MultiRepo { repos, .. } = &pm.layout else {
                panic!("several");
            };
            let on: Vec<_> = repos.iter().map(|r| r.current_branch.as_str()).collect();
            assert_eq!(on, ["main", name]);
            std::fs::write(base.join("api/work.txt"), id).unwrap();
            let recorded = pm.created_branches.clone();
            pm.teardown().unwrap();

            // Work that is there goes before the branch it was started from.
            let mut again = ProjectMount::detect(&folder).unwrap();
            let how = BranchStrategy::ResumeEach(recorded);
            let base = again
                .setup_in(clones.path(), &format!("{id}b"), &from(how, start))
                .unwrap();
            assert!(base.join("api/work.txt").exists());
            again.teardown().unwrap();
        }

        let mut pm = ProjectMount::detect(&folder).unwrap();
        let gone = from(BranchStrategy::Auto, "refs/remotes/origin/v/3");
        let err = pm.setup_in(clones.path(), "start003", &gone).unwrap_err();
        assert!(err.contains("has no branch v/3"), "{err}");

        // One repository alone.
        let mut one = ProjectMount::detect(&api).unwrap();
        let how = from(BranchStrategy::Auto, "refs/heads/next");
        let clone = one.setup_in(clones.path(), "start004", &how).unwrap();
        assert!(clone.join("next.txt").exists());
        one.teardown().unwrap();
    }

    /// `nanosb cleanup` of a leftover clone whose agent moved HEAD to
    /// `main`: the sandbox's own `refs/nanosb/<id>` is fetched and HEAD is
    /// saved as `<id>-moved-1`; another sandbox's `refs/nanosb/main` is
    /// never written (it used to be force-fetched from the HEAD's name).
    #[test]
    fn a_leftover_clone_is_saved_under_its_own_refs_never_its_heads_name() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("app");
        std::fs::create_dir(&repo).unwrap();
        git_init(&repo);
        git_in(&repo, &["update-ref", "refs/nanosb/main", "main"]);
        let theirs = rev(&repo, "refs/nanosb/main").unwrap();
        let clones = TempDir::new().unwrap();
        let mut pm = ProjectMount::detect(&repo).unwrap();
        let clone = pm
            .setup_in(clones.path(), "lft00001", &BranchStrategy::Auto)
            .unwrap();
        std::fs::write(clone.join("own.txt"), "own").unwrap();
        git_in(&clone, &["add", "own.txt"]);
        git_in(&clone, &["commit", "-q", "-m", "own"]);
        git_in(&clone, &["checkout", "-q", "main"]);
        std::fs::write(clone.join("moved.txt"), "moved").unwrap();

        let layout = ProjectMount::detect(&repo).unwrap();
        let notes = save_leftover_clone(&layout, &clone, None).unwrap();

        assert_eq!(
            notes,
            vec!["app: the clone was on main, not nanosb/lft00001; its work was saved as refs/nanosb/lft00001-moved-1".to_string()]
        );
        assert!(rev(&repo, "refs/nanosb/lft00001:own.txt").is_some());
        assert!(rev(&repo, "refs/nanosb/lft00001-moved-1:moved.txt").is_some());
        assert_eq!(rev(&repo, "refs/nanosb/main").unwrap(), theirs);
        assert!(!clone.exists());
    }

    /// A leftover clone on a branch named by hand, with no `nanosb.branch`
    /// label to name it: its own branch is not known, so only HEAD is saved, under a new `refs/nanosb/<id>-moved-1`,
    /// never over the shared `refs/nanosb/feature/x`.
    #[test]
    fn a_leftover_clone_on_a_named_branch_saves_head_under_a_new_ref() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("app");
        std::fs::create_dir(&repo).unwrap();
        git_init(&repo);
        git_in(&repo, &["update-ref", "refs/nanosb/feature/x", "main"]);
        let theirs = rev(&repo, "refs/nanosb/feature/x").unwrap();
        let clones = TempDir::new().unwrap();
        let mut pm = ProjectMount::detect(&repo).unwrap();
        let clone = pm
            .setup_in(
                clones.path(),
                "lft00002",
                &BranchStrategy::Named("feature/x".into()),
            )
            .unwrap();
        std::fs::write(clone.join("w.txt"), "w").unwrap();

        let layout = ProjectMount::detect(&repo).unwrap();
        let notes = save_leftover_clone(&layout, &clone, None).unwrap();

        assert_eq!(
            notes,
            vec!["app: no record names this clone's branch; its work on feature/x was saved as refs/nanosb/lft00002-moved-1".to_string()]
        );
        assert!(rev(&repo, "refs/nanosb/lft00002-moved-1:w.txt").is_some());
        assert_eq!(rev(&repo, "refs/nanosb/feature/x").unwrap(), theirs);
        assert!(!clone.exists());
    }

    /// A leftover clone whose sandbox's `nanosb.branch` label names its
    /// hand-named branch: the work goes to `refs/nanosb/<branch>`, where a
    /// recreate (`BranchStrategy::Resume`) starts from it. A ref that is new
    /// or an ancestor moves forward; one holding other work (diverged) is
    /// never written: the branch goes to a new `-moved-1` ref, with a note.
    #[test]
    fn a_labelled_leftover_is_saved_where_resume_reads_it_never_over_other_work() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("app");
        std::fs::create_dir(&repo).unwrap();
        git_init(&repo);
        // Another sandbox's diverged work under `refs/nanosb/feature/z`.
        git_in(&repo, &["checkout", "-q", "-b", "other"]);
        std::fs::write(repo.join("theirs.txt"), "theirs").unwrap();
        git_in(&repo, &["add", "theirs.txt"]);
        git_in(&repo, &["commit", "-q", "-m", "theirs"]);
        git_in(&repo, &["update-ref", "refs/nanosb/feature/z", "HEAD"]);
        git_in(&repo, &["checkout", "-q", "main"]);
        let theirs = rev(&repo, "refs/nanosb/feature/z").unwrap();
        // An older save of this branch: an ancestor, moved forward.
        git_in(&repo, &["update-ref", "refs/nanosb/feature/w", "main"]);
        let clones = TempDir::new().unwrap();
        let layout = ProjectMount::detect(&repo).unwrap();

        for (id, branch) in [
            ("lft00004", "feature/y"),
            ("lft00005", "feature/w"),
            ("lft00006", "feature/z"),
        ] {
            let mut pm = ProjectMount::detect(&repo).unwrap();
            let clone = pm
                .setup_in(clones.path(), id, &BranchStrategy::Named(branch.into()))
                .unwrap();
            std::fs::write(clone.join("w.txt"), id).unwrap();
            let notes = save_leftover_clone(&layout, &clone, Some(branch)).unwrap();
            assert!(!clone.exists());
            let nanosb_ref = format!("refs/nanosb/{branch}");
            if branch == "feature/z" {
                assert_eq!(
                    notes,
                    vec![format!("app: {nanosb_ref} already holds other work, so {branch} was saved as {nanosb_ref}-moved-1")]
                );
                assert_eq!(rev(&repo, &nanosb_ref).unwrap(), theirs);
                assert!(rev(&repo, &format!("{nanosb_ref}-moved-1:w.txt")).is_some());
                continue;
            }
            assert!(notes.is_empty(), "{notes:?}");
            assert!(rev(&repo, &format!("{nanosb_ref}:w.txt")).is_some());
            // A recreate resumes the branch from that saved work.
            let mut again = ProjectMount::detect(&repo).unwrap();
            let resumed = again
                .setup_in(clones.path(), id, &BranchStrategy::Resume(branch.into()))
                .unwrap();
            assert_eq!(std::fs::read_to_string(resumed.join("w.txt")).unwrap(), id);
            again.teardown().unwrap();
        }
    }

    /// A multi-repo leftover base dir: each sub-clone is saved on its own; while
    /// one cannot be saved the base dir is kept whole.
    #[test]
    fn a_leftover_multi_repo_clone_keeps_the_base_while_a_sub_clone_is_unsaved() {
        let _home = TestHome::new();
        let (multi, a, _b, _other) = suffixed_multi_repo();
        let clones = TempDir::new().unwrap();
        let mut pm = ProjectMount::detect(multi.path()).unwrap();
        let base = pm
            .setup_in(clones.path(), "lft00003", &BranchStrategy::Auto)
            .unwrap();
        std::fs::write(base.join("repo-a/a.txt"), "a").unwrap();
        // repo-b's clone: `.git` redirected by a link (a symlink; on Windows
        // a junction), so git is never run on it.
        let web = base.join("repo-b");
        let elsewhere = TempDir::new().unwrap();
        std::fs::rename(web.join(".git"), elsewhere.path().join("git")).unwrap();
        link_dir(&elsewhere.path().join("git"), &web.join(".git"));

        let layout = ProjectMount::detect(multi.path()).unwrap();
        let err = save_leftover_clone(&layout, &base, None).unwrap_err();

        assert_eq!(
            err,
            format!(
                "repo-b: the clone was kept at {} because .git is not a real directory, so git was not run on it. Copy what you need from there by hand, then delete that folder",
                web.display()
            )
        );
        assert!(rev(&a, "refs/nanosb/lft00003:a.txt").is_some());
        assert!(base.join("repo-a/a.txt").exists() && web.exists());
        // Trying again saves nothing twice.
        assert_eq!(save_leftover_clone(&layout, &base, None).unwrap_err(), err);
        assert!(rev(&a, "refs/nanosb/lft00003-moved-1").is_none());

        // A project that is not a git repository: kept, nothing run.
        let plain = TempDir::new().unwrap();
        let left = plain.path().join("x");
        std::fs::create_dir(&left).unwrap();
        let layout = ProjectMount::detect(plain.path()).unwrap();
        assert!(save_leftover_clone(&layout, &left, None).is_err());
        assert!(left.exists());
    }

    #[test]
    fn resume_each_refuses_an_unrecorded_sub_repo_or_another_layout() {
        let _home = TestHome::new();
        let (multi, a, _b, _other) = suffixed_multi_repo();
        let clones = TempDir::new().unwrap();
        let only_a = vec![(a.canonicalize().unwrap(), "feature/x".to_string())];
        let mut pm = ProjectMount::detect(multi.path()).unwrap();
        let err = pm
            .setup_in(
                clones.path(),
                "each0005",
                &BranchStrategy::ResumeEach(only_a.clone()),
            )
            .unwrap_err();
        assert!(
            err.contains("no recorded branch for the repository repo-b"),
            "{err}"
        );
        assert!(
            !clones.path().join("each0005").exists(),
            "refused before anything is created"
        );

        let single = TempDir::new().unwrap();
        git_init(single.path());
        let mut pm = ProjectMount::detect(single.path()).unwrap();
        let err = pm
            .setup_in(
                clones.path(),
                "each0006",
                &BranchStrategy::ResumeEach(only_a),
            )
            .unwrap_err();
        assert!(err.contains("several repositories"), "{err}");
    }

    /// The copy of a plain folder is the only place its work is in: a
    /// teardown leaves it and says where.
    #[test]
    fn teardown_keeps_the_copy_of_a_folder_without_git() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("notes");
        std::fs::create_dir(&src).unwrap();
        std::fs::write(src.join("a.txt"), "a").unwrap();
        let mut pm = ProjectMount::detect(&src).unwrap();
        let clone = pm
            .setup_in(
                &tmp.path().join("clones"),
                "plain001",
                &BranchStrategy::Auto,
            )
            .unwrap();
        std::fs::write(clone.join("work.txt"), "w").unwrap();
        let notes = pm.teardown_with_notes().unwrap();
        assert!(notes[0].contains(&clone.display().to_string()), "{notes:?}");
        assert!(clone.join("work.txt").exists() && pm.worktree_base.is_none());
    }

    /// What a deletion that was cut short left is no clone: it is deleted,
    /// never saved as one (its missing files would be committed as deletions).
    #[test]
    fn a_half_deleted_clone_is_never_listed() {
        let tmp = TempDir::new().unwrap();
        let clones = tmp.path().join("clones");
        for d in ["abc", ".removed-old-1"] {
            std::fs::create_dir_all(clones.join(d).join(".git")).unwrap();
        }
        assert_eq!(clones_in(&clones).unwrap(), [clones.join("abc")]);
        assert!(
            clones.join(".removed-old-1").exists(),
            "listing deletes nothing"
        );
        assert!(sweep_removed(&clones).is_empty());
        assert!(!clones.join(".removed-old-1").exists());
        remove_clone(&clones.join("abc")).unwrap();
        assert_eq!(std::fs::read_dir(&clones).unwrap().count(), 0);
    }

    /// Somebody who starts in a clone at the very moment it is moved away has it
    /// back; if it can't be moved back it is not deleted, the reason says where it
    /// is, and it gets its name back as soon as that can be.
    #[test]
    fn a_clone_somebody_started_in_gets_its_name_back() {
        let _home = TestHome::new();
        let (_tmp, _repo, mut pm, clone) = worked_clone("aside001");
        let clones = clone.parent().unwrap().to_path_buf();
        let there = clone.clone();
        let keep = move |at| {
            assert_eq!(there.exists(), at == Moment::Before);
            // Who starts in it meanwhile can see that.
            assert!(removal_under_way(&there) && removal_under_way(&there.join("a/b")));
            (at == Moment::Moved).then(|| "a fork".into())
        };
        let why = removing_unless(keep, || pm.teardown_with_notes()).unwrap_err();
        assert!(why.contains("because a fork"), "{why}");
        assert!(!removal_under_way(&clone));
        assert!(clone.join("work.txt").exists() && pm.worktree_base.is_some());
        assert_eq!(moved_aside(&clone), None);

        // Something is in its place, as when on Windows a file in it is open.
        let there = clone.clone();
        let keep = move |at| {
            (at == Moment::Moved).then(|| {
                std::fs::create_dir(&there).unwrap();
                std::fs::write(there.join("x"), "").unwrap();
                "a fork".into()
            })
        };
        let why = removing_unless(keep, || pm.teardown_with_notes()).unwrap_err();
        std::fs::remove_dir_all(&clone).unwrap();
        let (of, aside) = moved_aside(&clone.join("sub")).unwrap();
        assert_eq!(of, clone);
        assert!(why.contains(&aside.display().to_string()), "{why}");
        // It may still be asked about: left alone, and never deleted or listed.
        let stay = sweep_removed(&clones);
        assert!(
            stay.len() == 1 && stay[0].contains("nanosb cleanup --clone"),
            "{stay:?}"
        );
        assert!(aside.join("work.txt").exists());
        assert!(clones_in(&clones).unwrap().is_empty());
        let old = clones.join(".aside-aside001-1");
        std::fs::rename(&aside, &old).unwrap();
        std::fs::create_dir(&clone).unwrap();
        std::fs::write(clone.join("x"), "").unwrap();
        let stay = sweep_removed(&clones);
        assert!(stay.len() == 1 && stay[0].contains(&old.display().to_string()));
        assert!(old.join("work.txt").exists());
        std::fs::remove_dir_all(&clone).unwrap();
        assert!(sweep_removed(&clones).is_empty());
        assert!(clone.join("work.txt").exists() && !old.exists());

        pm.teardown_with_notes().unwrap();
        assert!(!clone.exists() && moved_aside(&clone).is_none());
    }

    /// A clone that can't be renamed is not deleted in place: it stays whole,
    /// its work is saved, and the reason names it.
    #[cfg(unix)]
    #[test]
    fn a_clone_that_cannot_be_renamed_stays_whole() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir(&src).unwrap();
        git_init(&src);
        let clones = tmp.path().join("clones");
        let mut pm = ProjectMount::detect(&src).unwrap();
        let clone = pm
            .setup_in(&clones, "stays001", &BranchStrategy::Auto)
            .unwrap();
        std::fs::write(clone.join("work.txt"), "w").unwrap();
        let mode = |m| std::fs::set_permissions(&clones, PermissionsExt::from_mode(m)).unwrap();
        mode(0o500);
        let why = pm.teardown_with_notes().unwrap_err();
        assert!(
            why.contains(&clone.display().to_string()) && why.contains("was saved"),
            "{why}"
        );
        assert!(clone.join("work.txt").exists() && clone.join(".git/HEAD").exists());
        assert!(rev(&src, "refs/nanosb/stays001:work.txt").is_some());
        mode(0o700);
        assert!(pm.teardown_with_notes().is_ok() && !clone.exists());
    }

    #[test]
    fn test_teardown_no_changes_no_commit() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        git_init(tmp.path());

        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        let clone_dir = pm.setup("nochange1", &BranchStrategy::Auto).unwrap();

        // Don't make any changes
        pm.teardown().unwrap();

        assert!(!clone_dir.exists());

        // Check the namespaced ref does NOT have an auto-save commit
        let output = Command::new("git")
            .args(["log", "--oneline", "refs/nanosb/nochange"])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stdout);
        assert!(
            !log.contains("auto-save"),
            "Should not have auto-save commit, got: {}",
            log
        );
    }

    #[test]
    fn test_teardown_multi_repo() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();

        let repo_a = tmp.path().join("repo-a");
        let repo_b = tmp.path().join("repo-b");
        std::fs::create_dir_all(&repo_a).unwrap();
        std::fs::create_dir_all(&repo_b).unwrap();
        git_init(&repo_a);
        git_init(&repo_b);

        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        let base = pm.setup("multitr1", &BranchStrategy::Auto).unwrap();

        // Write changes in both clones
        std::fs::write(base.join("repo-a").join("change-a.txt"), "aaa").unwrap();
        std::fs::write(base.join("repo-b").join("change-b.txt"), "bbb").unwrap();

        pm.teardown().unwrap();

        // Base directory should be gone
        assert!(!base.exists());

        // Both source repos should have auto-save commits (fetched to namespaced refs)
        for repo in &[&repo_a, &repo_b] {
            let output = Command::new("git")
                .args(["log", "--oneline", "refs/nanosb/multitr1"])
                .current_dir(repo)
                .output()
                .unwrap();
            let log = String::from_utf8_lossy(&output.stdout);
            assert!(
                log.contains("auto-save"),
                "Expected auto-save in {}, got: {}",
                repo.display(),
                log
            );
        }
    }

    // ── Task 5: mount_config() tests ─────────────────────────────────

    #[test]
    fn test_mount_config_returns_virtiofs_mount() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        git_init(tmp.path());

        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        let clone_dir = pm.setup("mountcf1", &BranchStrategy::Auto).unwrap();

        let mount = pm.mount_config("/workspace");
        assert!(mount.is_some());

        let mount = mount.unwrap();
        assert_eq!(mount.container_path, "/workspace");
        assert!(!mount.readonly);
        assert_eq!(mount.mount_type, runtime_config::MountType::VirtioFs);
        assert!(mount.host_path.exists());
        // Clone should have a proper .git directory
        assert!(clone_dir.join(".git").is_dir());

        pm.teardown().unwrap();
    }

    #[test]
    fn test_mount_config_none_before_setup() {
        let tmp = TempDir::new().unwrap();
        git_init(tmp.path());

        let pm = ProjectMount::detect(tmp.path()).unwrap();
        assert!(pm.mount_config("/workspace").is_none());
    }

    // ── Task 4 (deferred): setup_deferred / create_source_branch_and_fetch tests ──

    #[test]
    fn test_setup_deferred_branch_no_source_branch() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        git_init(tmp.path());

        std::fs::write(tmp.path().join("hello.txt"), "world").unwrap();
        Command::new("git")
            .args(["add", "hello.txt"])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "-m", "add hello"])
            .current_dir(tmp.path())
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@test.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@test.com")
            .output()
            .unwrap();

        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        let clone_dir = pm
            .setup_deferred("abc12345def", &BranchStrategy::Auto)
            .unwrap();

        // Clone should exist with hello.txt
        assert!(clone_dir.exists());
        assert!(clone_dir.join("hello.txt").exists());
        assert!(clone_dir.join(".git").is_dir());

        // No branch should exist in source repo (created_branches should be empty)
        assert!(pm.created_branches.is_empty());

        // Branch should NOT exist in source
        let output = Command::new("git")
            .args(["branch", "--list", "nanosb/abc12345"])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        let branches = String::from_utf8_lossy(&output.stdout);
        assert!(!branches.contains("nanosb/abc12345"));

        // Clean up clone manually since teardown won't fetch (no created_branches)
        let _ = std::fs::remove_dir_all(&clone_dir);
    }

    #[test]
    fn test_create_source_branch_and_fetch() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        git_init(tmp.path());

        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        let clone_dir = pm
            .setup_deferred("synctest1", &BranchStrategy::Auto)
            .unwrap();

        // Write a file in the clone and commit it
        std::fs::write(clone_dir.join("agent-work.txt"), "hello from agent").unwrap();
        Command::new("git")
            .args(["add", "agent-work.txt"])
            .current_dir(&clone_dir)
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "-m", "agent commit"])
            .current_dir(&clone_dir)
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@test.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@test.com")
            .output()
            .unwrap();

        // Now create the branch and fetch
        pm.create_source_branch_and_fetch().unwrap();

        // Branch should now exist in source (created at HEAD)
        assert!(!pm.created_branches.is_empty());
        // The clone content is fetched to the namespaced ref
        let short_id = pm.created_branches[0]
            .1
            .trim_start_matches("refs/heads/")
            .trim_start_matches("nanosb/");
        let nanosb_ref = format!("refs/nanosb/{}", short_id);
        let output = Command::new("git")
            .args(["log", "--oneline", &nanosb_ref])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stdout);
        assert!(
            log.contains("agent commit"),
            "Expected 'agent commit' in refs/nanosb/synctest1, got: {}",
            log
        );

        pm.teardown().unwrap();
    }

    // ── Deferred branch: suspend() and teardown() commit uncommitted files ──

    #[test]
    fn test_suspend_deferred_commits_uncommitted_files() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        git_init(tmp.path());

        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        let clone_dir = pm
            .setup_deferred("suspdef1", &BranchStrategy::Auto)
            .unwrap();

        // Write an uncommitted file in the clone (simulates agent work)
        std::fs::write(clone_dir.join("agent-work.txt"), "hello from agent").unwrap();

        // created_branches should be empty (deferred)
        assert!(pm.created_branches.is_empty());
        assert!(pm.deferred_branch.is_some());

        // Suspend should auto-commit and create the branch in source
        pm.suspend().unwrap();

        // Clone should still exist (suspend preserves it)
        assert!(clone_dir.exists());

        // created_branches should now be populated
        assert_eq!(pm.created_branches.len(), 1);
        assert!(pm.created_branches[0].1.contains("nanosb/suspdef1"));

        // deferred_branch should be consumed
        assert!(pm.deferred_branch.is_none());

        // Namespaced ref should exist in source with the auto-committed file
        let short_id = pm.created_branches[0]
            .1
            .trim_start_matches("refs/heads/")
            .trim_start_matches("nanosb/");
        let nanosb_ref = format!("refs/nanosb/{}", short_id);
        let output = Command::new("git")
            .args(["log", "--oneline", &nanosb_ref])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stdout);
        assert!(
            log.contains("auto-save"),
            "Expected auto-save commit in source at {}, got: {}",
            nanosb_ref,
            log
        );

        // Cleanup
        let _ = std::fs::remove_dir_all(&clone_dir);
    }

    #[test]
    fn test_teardown_deferred_commits_uncommitted_files() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        git_init(tmp.path());

        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        let clone_dir = pm
            .setup_deferred("teardef1", &BranchStrategy::Auto)
            .unwrap();

        // Write an uncommitted file in the clone
        std::fs::write(clone_dir.join("new-feature.txt"), "feature code").unwrap();

        // created_branches should be empty (deferred)
        assert!(pm.created_branches.is_empty());

        // Teardown should auto-commit, create branch in source, and remove clone
        pm.teardown().unwrap();

        // Clone should be gone
        assert!(!clone_dir.exists());

        // Namespaced ref should exist in source with the auto-committed file
        let output = Command::new("git")
            .args(["log", "--oneline", "refs/nanosb/teardef1"])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stdout);
        assert!(
            log.contains("auto-save"),
            "Expected auto-save commit in source at refs/nanosb/teardef1, got: {}",
            log
        );
    }

    #[test]
    fn test_suspend_then_resume_preserves_uncommitted() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        git_init(tmp.path());

        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        let clone_dir = pm
            .setup_deferred("susres01", &BranchStrategy::Auto)
            .unwrap();

        // Write uncommitted work
        std::fs::write(clone_dir.join("wip.txt"), "work in progress").unwrap();

        // Suspend commits and syncs
        pm.suspend().unwrap();
        let branches = pm.created_branches.clone();

        // Simulate resume: create a new ProjectMount and resume
        let mut pm2 = ProjectMount::detect(tmp.path()).unwrap();
        pm2.resume(&clone_dir, branches).unwrap();

        // The file should still be in the clone (suspend preserved it)
        assert!(clone_dir.join("wip.txt").exists());
        assert_eq!(
            std::fs::read_to_string(clone_dir.join("wip.txt")).unwrap(),
            "work in progress"
        );

        // Clean up
        pm2.teardown().unwrap();
    }

    // ── Task 2: git_init_project tests ───────────────────────────────

    #[test]
    fn test_git_init_project_creates_git_dir() {
        let tmp = TempDir::new().unwrap();
        // Write a file so there's something to commit
        std::fs::write(tmp.path().join("hello.txt"), "hello").unwrap();

        git_init_project(tmp.path()).unwrap();

        assert!(tmp.path().join(".git").is_dir(), ".git should be created");
    }

    #[test]
    fn test_git_init_project_creates_initial_commit() {
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join("hello.txt"), "hello").unwrap();

        git_init_project(tmp.path()).unwrap();

        let output = Command::new("git")
            .args(["log", "--oneline"])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stdout);
        assert!(
            log.contains("initial snapshot"),
            "expected 'initial snapshot' commit, got: {}",
            log
        );
    }

    #[test]
    fn test_git_init_project_writes_gitignore_when_absent() {
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join("hello.txt"), "hello").unwrap();

        git_init_project(tmp.path()).unwrap();

        let gitignore = tmp.path().join(".gitignore");
        assert!(gitignore.exists(), ".gitignore should be written");
        let content = std::fs::read_to_string(&gitignore).unwrap();
        assert!(content.contains("node_modules/"));
    }

    #[test]
    fn test_git_init_project_does_not_overwrite_existing_gitignore() {
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join(".gitignore"), "my_custom_rule/\n").unwrap();
        std::fs::write(tmp.path().join("hello.txt"), "hello").unwrap();

        git_init_project(tmp.path()).unwrap();

        let content = std::fs::read_to_string(tmp.path().join(".gitignore")).unwrap();
        assert_eq!(
            content, "my_custom_rule/\n",
            "existing .gitignore must not be overwritten"
        );
        assert!(!content.contains("node_modules/"));
    }

    #[test]
    fn test_git_init_project_gitignored_files_not_committed() {
        let tmp = TempDir::new().unwrap();
        // Create node_modules dir — should be excluded by DEFAULT_GITIGNORE
        std::fs::create_dir(tmp.path().join("node_modules")).unwrap();
        std::fs::write(tmp.path().join("node_modules").join("pkg.js"), "module").unwrap();
        std::fs::write(tmp.path().join("index.js"), "console.log('hi')").unwrap();

        git_init_project(tmp.path()).unwrap();

        // Check that node_modules is not tracked
        let output = Command::new("git")
            .args(["ls-files", "node_modules"])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        let tracked = String::from_utf8_lossy(&output.stdout);
        assert!(
            tracked.trim().is_empty(),
            "node_modules should not be tracked"
        );
    }

    #[test]
    fn test_git_init_project_all_ignored_files_succeeds() {
        let tmp = TempDir::new().unwrap();
        // Only create files that will be ignored by DEFAULT_GITIGNORE
        std::fs::create_dir(tmp.path().join("node_modules")).unwrap();
        std::fs::write(tmp.path().join("node_modules").join("pkg.js"), "x").unwrap();

        // Should succeed even though nothing is staged
        git_init_project(tmp.path()).unwrap();
        assert!(tmp.path().join(".git").is_dir());
    }

    #[test]
    fn test_git_init_project_idempotent() {
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join("hello.txt"), "hello").unwrap();

        git_init_project(tmp.path()).unwrap();
        // Second call should succeed without error
        git_init_project(tmp.path()).unwrap();
    }

    #[test]
    fn test_setup_no_git_project_initialises_source_repo() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        // Plain directory, no git
        std::fs::write(tmp.path().join("main.py"), "print('hello')").unwrap();

        // detect() should see NoGit initially
        let detected = ProjectMount::detect(tmp.path()).unwrap();
        assert_eq!(detected.layout, ProjectLayout::NoGit);

        // setup() should succeed and return a clone path
        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        let clone_path = pm.setup("nogit001", &BranchStrategy::Auto).unwrap();

        // Source dir must NOT have .git — we never mutate the source.
        assert!(
            !tmp.path().join(".git").exists(),
            "source must NOT have .git"
        );

        // Clone exists and has .git
        assert!(clone_path.exists());
        assert!(clone_path.join(".git").is_dir());

        // main.py is in the clone
        assert!(clone_path.join("main.py").exists());

        // Branch nanosb/nogit001 exists in the CLONE (not source)
        let output = Command::new("git")
            .args(["branch", "--list", "nanosb/nogit001"])
            .current_dir(&clone_path)
            .output()
            .unwrap();
        let branches = String::from_utf8_lossy(&output.stdout);
        assert!(
            branches.contains("nanosb/nogit001"),
            "expected branch in clone, got: {}",
            branches
        );

        pm.teardown().unwrap();
        assert!(
            clone_path.exists(),
            "the only copy with the sandbox's work stays"
        );
    }

    #[test]
    fn test_setup_no_git_project_ignores_node_modules() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        std::fs::create_dir(tmp.path().join("node_modules")).unwrap();
        std::fs::write(tmp.path().join("node_modules").join("pkg.js"), "x").unwrap();
        std::fs::write(tmp.path().join("index.js"), "hello").unwrap();

        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        let clone_path = pm.setup("npmtest1", &BranchStrategy::Auto).unwrap();

        // node_modules should not be in clone (not tracked by git)
        assert!(
            !clone_path.join("node_modules").exists(),
            "node_modules must not be cloned"
        );
        assert!(clone_path.join("index.js").exists());

        // Source must NOT have .git
        assert!(
            !tmp.path().join(".git").exists(),
            "source must NOT have .git"
        );

        pm.teardown().unwrap();
    }

    #[test]
    fn test_setup_nogit_does_not_mutate_source() {
        let _home = TestHome::new();
        // Verify that a non-git source directory is NEVER modified by setup().
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join("hello.txt"), "world").unwrap();

        // Record source contents before setup.
        let before: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.file_name()))
            .collect();

        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        let clone_path = pm.setup("nosrc01", &BranchStrategy::Auto).unwrap();

        // Source must NOT have .git or .gitignore.
        assert!(
            !tmp.path().join(".git").exists(),
            "source must NOT have .git"
        );
        assert!(
            !tmp.path().join(".gitignore").exists(),
            "source must NOT have .gitignore"
        );

        // Source contents must be unchanged.
        let after: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.file_name()))
            .collect();
        assert_eq!(before, after, "source directory contents must not change");

        // Clone must have .git and the file.
        assert!(clone_path.join(".git").is_dir(), "clone must have .git");
        assert!(
            clone_path.join("hello.txt").exists(),
            "clone must have the file"
        );

        // Clone must have a valid commit.
        let output = Command::new("git")
            .args(["log", "--oneline"])
            .current_dir(&clone_path)
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stdout);
        assert!(
            log.contains("initial snapshot"),
            "clone must have initial snapshot commit"
        );

        pm.teardown().unwrap();
    }

    #[test]
    fn test_setup_deferred_no_git_project() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join("app.rs"), "fn main() {}").unwrap();

        // detect() sees NoGit
        let detected = ProjectMount::detect(tmp.path()).unwrap();
        assert_eq!(detected.layout, ProjectLayout::NoGit);

        let mut pm = ProjectMount::detect(tmp.path()).unwrap();
        let clone_path = pm
            .setup_deferred("defr0001", &BranchStrategy::Auto)
            .unwrap();

        // Source must NOT have .git — we never mutate the source.
        assert!(
            !tmp.path().join(".git").exists(),
            "source must NOT have .git"
        );

        // Clone exists and has .git
        assert!(clone_path.exists());
        assert!(clone_path.join(".git").is_dir());
        assert!(clone_path.join("app.rs").exists());

        // No branch in source (there is no source repo)
        // The clone has its own "main" branch with the initial snapshot.

        // Cleanup
        let _ = std::fs::remove_dir_all(&clone_path);
    }
}
