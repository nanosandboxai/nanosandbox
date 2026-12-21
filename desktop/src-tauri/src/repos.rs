//! What a sandbox's agent changed, one group for each Git repository.
//!
//! [`groups`] finds a pane's repositories: the one of its project, or each in a
//! project folder with several, whose other top-level files are a group of
//! their own ([`OTHER_FILES`]). A group is named by its path in the project, `""`
//! for a project that is one repository. [`changes`] reads them all: one that
//! can't be read says why, and hides no other.

use std::path::{Path, PathBuf};

use nanosb_host::gitcmd::{Place, UserRepo};
use sandbox::ProjectLayout;
use serde::Serialize;
use ts_rs::TS;

use crate::branch_changes::{self as bc, BranchSummary};
use crate::commands::workspace::{ChangedFile, FileDiff, PaneProject, Workspace};
use crate::error::{ApiError, ApiErrorCode};
use crate::folder_changes as fc;
use crate::pull_request as pr;
use crate::pushed::OpenPr;

/// The group of the files beside the repositories (no repository's folder has
/// this name: one that starts with a dot is not looked at).
pub const OTHER_FILES: &str = ".";

/// What a group of changed files is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum RepoKind {
    Repository,
    /// Files with no branch: no pull request, compared with the start.
    Files,
}

/// A group of the panel's Changed files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct RepoChanges {
    pub kind: RepoKind,
    /// The key the other commands take: its path in the project, `""` when the
    /// project is one repository, `"."` for the files beside several.
    pub repo: String,
    /// The folder's name.
    pub name: String,
    /// `""` for files with no branch.
    pub branch: String,
    /// What it is compared with, as shown.
    pub base_name: String,
    pub commits: u32,
    pub uncommitted: u32,
    #[ts(type = "number")]
    pub added: u64,
    #[ts(type = "number")]
    pub removed: u64,
    pub large: bool,
    /// The first [`bc::MAX_LIST`].
    pub files: Vec<ChangedFile>,
    pub truncated: bool,
    /// Why it could not be read; the numbers and files say nothing then.
    pub error: Option<String>,
    /// The open pull request of a branch this app pushed, once known.
    pub pr: Option<OpenPr>,
    /// Why a pull request can't be made, whatever the changes are.
    pub pr_off: Option<String>,
}

/// A repository of a pane, and what the branch work needs of it.
#[derive(Debug, Clone)]
pub struct BranchTarget {
    pub sandbox: String,
    /// See [`RepoChanges::repo`].
    pub repo: String,
    pub name: String,
    /// Where the agent works.
    pub place: Place,
    /// The commit it started from.
    pub base: String,
    /// The user's repository.
    pub source: UserRepo,
    /// The clone's branch.
    pub branch: String,
    /// The user's repository's ref the clone's work is fetched to.
    pub review_ref: Option<String>,
}

/// Files with no repository.
#[derive(Debug, Clone)]
pub struct FilesTarget {
    pub repo: String,
    pub name: String,
    pub folder: PathBuf,
    /// Top-level folders that are not part of it.
    pub skip: Vec<String>,
    base: fc::Baseline,
}

#[derive(Debug, Clone)]
pub enum Group {
    Repo(Box<BranchTarget>),
    Files(FilesTarget),
}

/// A pane's work, as [`Workspace::work_of`] knows it.
pub struct PaneWork {
    pub sandbox: String,
    /// The user's folder it works in.
    pub folder: Option<PathBuf>,
    pub project: Option<PaneProject>,
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// A repository's path in the project as its key.
pub fn key_of(rel: &Path) -> String {
    rel.iter()
        .map(|p| p.to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// The groups of a pane's changes; none for one with no project, or whose
/// clone's start is not known yet. `desktop`: the app's data folder.
pub fn groups(ws: &Workspace, desktop: &Path, id: u32) -> Result<Vec<Group>, ApiError> {
    let work = ws.work_of(id)?;
    let Some(project) = &work.project else {
        return Ok(Vec::new());
    };
    Ok(of_clones(&work.sandbox, project, desktop))
}

fn of_clones(sandbox: &str, project: &PaneProject, desktop: &Path) -> Vec<Group> {
    let mount = &project.mount;
    let several = match &mount.layout {
        ProjectLayout::MultiRepo { repos, .. } => Some(repos),
        _ => None,
    };
    let targets = mount.clone_targets();
    let mut out = Vec::new();
    let mut keys = Vec::new();
    for (n, t) in targets.into_iter().enumerate() {
        // A copied folder has no repository but the clone.
        let Ok(source) = UserRepo::of(&t.source, Some(&t.clone)) else {
            continue;
        };
        let (repo, base) = match several.and_then(|r| r.get(n)) {
            Some(r) => {
                let key = key_of(&r.relative_path);
                // One from before its start was kept: where the project was.
                let base = project.bases.get(&key).cloned();
                let base =
                    base.unwrap_or_else(|| format!("refs/remotes/origin/{}", r.current_branch));
                (key, base)
            }
            None => match &project.base {
                Some(base) => (String::new(), base.clone()),
                None => continue,
            },
        };
        keys.push(repo.clone());
        out.push(Group::Repo(Box::new(BranchTarget {
            sandbox: sandbox.to_string(),
            repo,
            name: name_of(source.path()),
            place: t.clone.as_path().into(),
            base,
            source,
            review_ref: Some(sandbox::project::branch_to_nanosb_ref(&t.branch)),
            branch: t.branch,
        })));
    }
    if let (Some(_), Some(folder), false) = (several, &mount.worktree_base, out.is_empty()) {
        out.push(Group::Files(other_files(sandbox, folder, keys, desktop)));
    }
    out
}

/// The files beside the repositories `skip` of a clone.
fn other_files(sandbox: &str, folder: &Path, skip: Vec<String>, desktop: &Path) -> FilesTarget {
    FilesTarget {
        repo: OTHER_FILES.to_string(),
        name: "Other files".to_string(),
        base: fc::baseline(desktop, sandbox, folder, &run_of(sandbox), &skip),
        folder: folder.to_path_buf(),
        skip,
    }
}

/// Note what is beside the repositories of a new clone, before its agent
/// changes it.
pub fn note_other_files(project: &sandbox::ProjectMount, sandbox: &str, desktop: &Path) {
    if let (ProjectLayout::MultiRepo { repos, .. }, Some(folder)) =
        (&project.layout, &project.worktree_base)
    {
        let skip = repos.iter().map(|r| key_of(&r.relative_path)).collect();
        other_files(sandbox, folder, skip, desktop);
    }
}

/// The run `sandbox` is in, for the record.
pub fn run_of(sandbox: &str) -> String {
    nanosb_host::supervisor::client::SupervisorClient::new(sandbox)
        .read_state()
        .map(|s| s.started_at)
        .unwrap_or_default()
}

/// The group `repo` of a pane.
pub fn group(ws: &Workspace, desktop: &Path, id: u32, repo: &str) -> Result<Group, ApiError> {
    let its = |g: &Group| match g {
        Group::Repo(t) => t.repo == repo,
        Group::Files(f) => f.repo == repo,
    };
    groups(ws, desktop, id)?
        .into_iter()
        .find(its)
        .ok_or_else(|| {
            ApiError::new(
                ApiErrorCode::NotFound,
                match repo {
                    "" => "this pane has no branch: it is not a Git repo sandbox".to_string(),
                    _ => format!("the project has no repository {repo}"),
                },
            )
        })
}

/// [`group`], which must be a repository.
pub fn target(
    ws: &Workspace,
    desktop: &Path,
    id: u32,
    repo: &str,
) -> Result<BranchTarget, ApiError> {
    match group(ws, desktop, id, repo)? {
        Group::Repo(t) => Ok(*t),
        Group::Files(f) => Err(ApiError::new(
            ApiErrorCode::NotFound,
            format!("{} has no branch: it is not a Git repository", f.name),
        )),
    }
}

impl BranchTarget {
    /// The branch it is on, as shown, and what that is compared with.
    pub fn read(&self) -> Result<(BranchSummary, Vec<ChangedFile>), ApiError> {
        let files = bc::branch_files(&self.place, &self.base)?;
        let summary = bc::summary(
            &self.place,
            &self.name,
            &self.base_name(),
            &self.base,
            &self.branch,
            &files,
        )?;
        Ok((summary, files))
    }

    /// The branch it started from, as shown.
    pub fn base_name(&self) -> String {
        bc::base_name(&self.source, &self.base)
    }

    /// The address its branch is pushed to.
    pub fn address(&self) -> Option<String> {
        pr::origin(&self.source)
    }

    pub fn file_diff(&self, path: &str) -> Result<FileDiff, ApiError> {
        let files = bc::branch_files(&self.place, &self.base)?;
        bc::file_diff(bc::DiffOf::Clone(&self.place), &self.base, &files, path)
    }

    fn changes(&self, open_pr: &OpenPrOf<'_>) -> RepoChanges {
        let mut out = RepoChanges::empty(RepoKind::Repository, &self.repo, &self.name);
        out.pr_off = pr::problem(self.address().as_deref());
        match self.read() {
            Ok((s, files)) => {
                out.pr = open_pr(self, &s.branch);
                out.branch = s.branch;
                out.base_name = s.base_name;
                (out.commits, out.uncommitted) = (s.commits, s.uncommitted);
                out.list(files);
            }
            Err(e) => out.error = Some(e.message),
        }
        out
    }
}

impl FilesTarget {
    pub fn file_diff(&self, path: &str) -> Result<FileDiff, ApiError> {
        fc::file_diff(&self.base, path, &self.skip)
    }

    fn changes(&self) -> RepoChanges {
        let mut out = RepoChanges::empty(RepoKind::Files, &self.repo, &self.name);
        out.list(fc::changed_files(&self.base, &self.skip));
        out
    }
}

impl RepoChanges {
    fn empty(kind: RepoKind, repo: &str, name: &str) -> Self {
        Self {
            kind,
            repo: repo.to_string(),
            name: name.to_string(),
            branch: String::new(),
            base_name: String::new(),
            commits: 0,
            uncommitted: 0,
            added: 0,
            removed: 0,
            large: false,
            files: Vec::new(),
            truncated: false,
            error: None,
            pr: None,
            pr_off: None,
        }
    }

    fn list(&mut self, files: Vec<ChangedFile>) {
        (self.added, self.removed) = bc::totals(&files);
        self.large = bc::is_large(files.len(), self.added, self.removed);
        (self.files, self.truncated) = bc::capped(files);
    }

    fn says_something(&self) -> bool {
        self.commits > 0 || !self.files.is_empty() || self.error.is_some() || self.pr.is_some()
    }
}

/// The open pull request of a target's branch, if it is known.
pub type OpenPrOf<'a> = dyn Fn(&BranchTarget, &str) -> Option<OpenPr> + 'a;

/// All of `groups`; of several, those with something to show.
pub fn changes(groups: &[Group], open_pr: &OpenPrOf<'_>) -> Vec<RepoChanges> {
    let all = groups.iter().map(|g| match g {
        Group::Repo(t) => t.changes(open_pr),
        Group::Files(f) => f.changes(),
    });
    match groups.len() {
        1 => all.collect(),
        _ => all.filter(RepoChanges::says_something).collect(),
    }
}

#[cfg(all(test, unix))]
#[path = "repos_tests.rs"]
pub(crate) mod tests;
