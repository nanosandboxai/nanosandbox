//! What a sandbox's agent changed, one group for each Git repository.
//!
//! [`groups`] finds a pane's repositories: the one of its project, or each in a
//! project folder with several, whose other top-level files are a group of
//! their own ([`OTHER_FILES`]). A group is named by its path in the project, `""`
//! for a project that is one repository. [`changes`] reads them all: one that
//! can't be read says why, and hides no other. A folder the sandbox works in
//! directly has the repositories that were noted before it started
//! ([`folder_git`]).

use std::path::{Path, PathBuf};

use nanosb_host::gitcmd::{At, Place, UserRepo};
use sandbox::folder_repo::{OfClone, Take};
use sandbox::ProjectLayout;
use serde::Serialize;
use ts_rs::TS;

use crate::branch_changes::{self as bc, BranchSummary};
use crate::commands::workspace::{ChangedFile, PaneProject, Workspace};
use crate::error::{ApiError, ApiErrorCode};
use crate::file_view::{self, FileContent, FileView};
use crate::folder_changes as fc;
use crate::folder_git::{self, FolderRepo};
use crate::pull_request as pr;
use crate::pushed::OpenPr;
use crate::review::{self, Review};

/// The group of the files beside the repositories (no repository's folder has
/// this name: one that starts with a dot is not looked at).
pub const OTHER_FILES: &str = ".";
pub const OTHER_NAME: &str = "Other files";

/// What a group of changed files is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum RepoKind {
    Repository,
    /// An extra git worktree the sandbox works in directly.
    Worktree,
    /// Files with no branch: no pull request, compared with the start.
    Files,
    /// A top folder of a sandbox with no project: files only in the sandbox.
    Guest,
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
    /// It is the default branch of a folder the sandbox works in directly (or
    /// no branch at all): what is pushed gets a name of its own.
    pub on_default: bool,
    /// The commit it is at; Push takes it back.
    pub head: String,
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
    /// `owner/repo` on GitHub, where it is pushed to.
    pub github: Option<String>,
    /// Why the branch can't be pushed at all (no `origin`).
    pub push_off: Option<String>,
    /// A pull request is open and the branch has commits it doesn't have yet.
    pub unpushed: bool,
    /// A sandbox's files: where they were saved last.
    pub saved_to: Option<String>,
    /// A sandbox's files: some were never saved or changed since.
    pub unsaved: bool,
    /// The editor's commit bar: only for a repository the app cloned.
    pub commit: Option<crate::commit::CommitBar>,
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
    pub of: Of,
}

/// Whose repository it is.
#[derive(Debug, Clone)]
pub enum Of {
    /// The sandbox's clone.
    Clone {
        /// The commit it started from; empty when that was not kept.
        base: String,
        /// The branch that commit is of, as the clone was made; empty when unknown.
        started: String,
        /// The user's repository.
        source: UserRepo,
        /// The clone's branch.
        branch: String,
        /// The user's repository's ref the clone's work is fetched to.
        review_ref: Option<String>,
        /// Where the app looks at what would be pushed.
        copy: PathBuf,
        /// The app's data folder.
        desktop: PathBuf,
    },
    /// The user's own, which the sandbox works in directly.
    Folder(Box<FolderRepo>),
}

/// Files with no repository.
#[derive(Debug, Clone)]
pub struct FilesTarget {
    pub repo: String,
    pub name: String,
    pub folder: PathBuf,
    /// Top-level folders that are not part of it.
    pub skip: Vec<String>,
    /// Why there is no Create PR, where one could be expected.
    pub off: Option<String>,
    sandbox: String,
    /// What its baseline is kept as.
    record: String,
    desktop: PathBuf,
    /// The baseline is of the whole folder, `skip` too: the panel has that one.
    whole: bool,
}

#[derive(Debug, Clone)]
pub enum Group {
    Repo(Box<BranchTarget>),
    Files(Box<FilesTarget>),
}

/// A pane's work, as [`Workspace::work_of`] knows it.
pub struct PaneWork {
    pub sandbox: String,
    /// The user's folder it works in.
    pub folder: Option<PathBuf>,
    /// The ones beside it ([`crate::sources`]).
    pub folders: Vec<PathBuf>,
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
    Ok(match (&work.folder, &work.project) {
        (Some(folder), _) => {
            let mut all = of_folder(&work.sandbox, &work.sandbox, folder, desktop);
            if !work.folders.is_empty() {
                of_several(&mut all, &work, desktop);
            }
            all
        }
        (None, Some(project)) => of_clones(&work.sandbox, project, desktop),
        (None, None) => Vec::new(),
    })
}

/// Add the groups of the folders mounted in the sandbox's own one, whose files are the
/// other ones then. Each is called by its folder's name in the sandbox.
fn of_several(all: &mut Vec<Group>, work: &PaneWork, desktop: &Path) {
    let names = crate::sources::names(&work.folders);
    for g in all.iter_mut() {
        if let Group::Files(f) = g {
            (f.repo, f.name) = (OTHER_FILES.into(), OTHER_NAME.into());
            // What it has at those names is only where they are mounted.
            f.skip.extend(names.iter().cloned());
        }
    }
    let mut out = Vec::new();
    for (n, (folder, name)) in work.folders.iter().zip(&names).enumerate() {
        let record = crate::sources::record_name(&work.sandbox, n);
        for mut g in of_folder(&work.sandbox, &record, folder, desktop) {
            let (repo, shown) = match &mut g {
                Group::Repo(t) => (&mut t.repo, &mut t.name),
                Group::Files(f) => (&mut f.repo, &mut f.name),
            };
            *shown = match repo.as_str() {
                "" => name.clone(),
                OTHER_FILES => format!("{name}, other files"),
                repo => format!("{name}/{repo}"),
            };
            *repo = match repo.as_str() {
                "" => name.clone(),
                repo => format!("{name}/{repo}"),
            };
            out.push(g);
        }
    }
    out.append(all);
    *all = out;
}

/// The repositories noted in a folder the sandbox works in, and the files that
/// are in none. `record`: what it was noted as.
fn of_folder(sandbox: &str, record: &str, folder: &Path, desktop: &Path) -> Vec<Group> {
    let noted = folder_git::noted(desktop, record, folder);
    let mut out = Vec::new();
    let mut skip = Vec::new();
    let mut off = None;
    match noted {
        None => {}
        Some(noted) => {
            for (n, r) in noted.repos.into_iter().enumerate() {
                let Some(start) = r.start else {
                    // Its files are among the others.
                    let at = match r.repo.as_str() {
                        "" => "here".to_string(),
                        repo => format!("in {repo}"),
                    };
                    off = r.problem.map(|why| format!("Git is not used {at}: {why}"));
                    continue;
                };
                let name = match r.repo.as_str() {
                    "" => name_of(folder),
                    repo => repo.to_string(),
                };
                skip.push(r.repo.clone());
                out.push(Group::Repo(Box::new(BranchTarget {
                    sandbox: sandbox.to_string(),
                    repo: r.repo,
                    name,
                    place: start.place.clone(),
                    of: Of::Folder(Box::new(FolderRepo::new(desktop, record, n, start))),
                })));
            }
        }
    }
    let one = skip.iter().any(String::is_empty);
    if !one {
        let alone = out.is_empty();
        out.push(Group::Files(Box::new(FilesTarget {
            repo: if alone { "" } else { OTHER_FILES }.to_string(),
            name: match alone {
                true => name_of(folder),
                false => OTHER_NAME.to_string(),
            },
            folder: folder.to_path_buf(),
            skip,
            off,
            sandbox: sandbox.to_string(),
            record: record.to_string(),
            desktop: desktop.to_path_buf(),
            whole: true,
        })));
    }
    out
}

/// The clones of `mount` with their branch. Until its first sync a mount
/// keeps the branch as deferred, not created: each clone is on that name.
pub(crate) fn clone_targets(mount: &sandbox::ProjectMount) -> Vec<sandbox::project::CloneTarget> {
    let made = mount.clone_targets();
    let (Some(base), Some((source, branch)), true) = (
        &mount.worktree_base,
        &mount.deferred_branch,
        made.is_empty(),
    ) else {
        return made;
    };
    let target = |label: String, source: &Path, clone: PathBuf| sandbox::project::CloneTarget {
        label,
        source: source.to_path_buf(),
        clone,
        branch: branch.clone(),
    };
    match &mount.layout {
        ProjectLayout::MultiRepo { repos, .. } => repos
            .iter()
            .map(|r| {
                let label = r.relative_path.display().to_string();
                target(label, &r.absolute_path, base.join(&r.relative_path))
            })
            .collect(),
        // A copied folder: the clone is its own source, with no repository.
        _ if source == base => Vec::new(),
        _ => vec![target(name_of(source), source, base.clone())],
    }
}

fn of_clones(sandbox: &str, project: &PaneProject, desktop: &Path) -> Vec<Group> {
    let mount = &project.mount;
    let several = match &mount.layout {
        ProjectLayout::MultiRepo { repos, .. } => Some(repos),
        _ => None,
    };
    let targets = clone_targets(mount);
    let mut out = Vec::new();
    let mut keys = Vec::new();
    for (n, t) in targets.into_iter().enumerate() {
        // A copied folder has no repository but the clone.
        let Ok(source) = UserRepo::of(&t.source, Some(&t.clone)) else {
            continue;
        };
        let started = match &mount.layout {
            ProjectLayout::MultiRepo { repos, .. } => repos.get(n).map(|r| &r.current_branch),
            ProjectLayout::SingleRepo { current_branch, .. } => Some(current_branch),
            ProjectLayout::NoGit => None,
        };
        let started = started.filter(|b| *b != "HEAD").cloned();
        let (repo, base) = match several.and_then(|r| r.get(n)) {
            Some(r) => {
                let key = key_of(&r.relative_path);
                // None of one from before that was kept: reading it says so.
                let base = project.bases.get(&key).cloned().unwrap_or_default();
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
            of: Of::Clone {
                base,
                started: started.unwrap_or_default(),
                source,
                review_ref: Some(sandbox::project::branch_to_nanosb_ref(&t.branch)),
                branch: t.branch,
                copy: folder_git::own_repository(desktop, sandbox, &format!("clone-{n}")),
                desktop: desktop.to_path_buf(),
            },
        })));
    }
    if let (Some(_), Some(folder), false) = (several, &mount.worktree_base, out.is_empty()) {
        out.push(Group::Files(Box::new(other_files(
            sandbox, folder, keys, desktop,
        ))));
    }
    out
}

/// The files beside the repositories `skip` of a clone.
fn other_files(sandbox: &str, folder: &Path, skip: Vec<String>, desktop: &Path) -> FilesTarget {
    FilesTarget {
        repo: OTHER_FILES.to_string(),
        name: OTHER_NAME.to_string(),
        folder: folder.to_path_buf(),
        skip,
        off: None,
        sandbox: sandbox.to_string(),
        record: sandbox.to_string(),
        desktop: desktop.to_path_buf(),
        whole: false,
    }
}

/// Note what is beside the repositories of a new clone, before its agent
/// changes it.
pub fn note_other_files(project: &sandbox::ProjectMount, sandbox: &str, desktop: &Path) {
    if let (ProjectLayout::MultiRepo { repos, .. }, Some(folder)) =
        (&project.layout, &project.worktree_base)
    {
        let skip = repos.iter().map(|r| key_of(&r.relative_path)).collect();
        other_files(sandbox, folder, skip, desktop).baseline();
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
    /// The changes, and whether what is pushed needs a name of its own.
    pub fn read(&self) -> Result<(BranchSummary, Vec<ChangedFile>, bool), ApiError> {
        let (branch, base, needs_a_name) = match &self.of {
            Of::Clone { branch, base, .. } => (branch.clone(), base.clone(), false),
            Of::Folder(f) => {
                let at = f.checked_out()?;
                let needs_a_name = f.needs_a_name(&at, None);
                (at.shown, at.base, needs_a_name)
            }
        };
        if base.is_empty() {
            return Err(ApiError::new(ApiErrorCode::Conflict, folder_git::NOT_NOTED));
        }
        let files = bc::branch_files(&self.place, &base)?;
        let base_name = self.base_name();
        let summary = bc::summary(&self.place, &self.name, &base_name, &base, &branch, &files)?;
        Ok((summary, files, needs_a_name))
    }

    /// The branch it started from, as shown.
    pub fn base_name(&self) -> String {
        match &self.of {
            Of::Clone { started, .. } if !started.is_empty() => started.clone(),
            Of::Clone { source, base, .. } => bc::base_name(source, base),
            Of::Folder(f) => f.start.default_branch.clone(),
        }
    }

    /// Whether it was started from a branch of the server that is not the one the
    /// project's repository has checked out.
    pub fn starts_from_another(&self) -> bool {
        let Of::Clone {
            started,
            source,
            base,
            ..
        } = &self.of
        else {
            return false;
        };
        let theirs = format!("refs/remotes/origin/{started}");
        let known = || {
            let mut git = nanosb_host::gitcmd::At::Own(source).git();
            let there = git.args(["rev-parse", "--verify", "-q", &theirs]).output();
            there.is_ok_and(|o| o.status.success())
        };
        !started.is_empty() && *started != bc::base_name(source, base) && known()
    }

    /// The address its branch is pushed to.
    pub fn address(&self) -> Option<String> {
        match &self.of {
            Of::Clone { source, .. } => pr::origin(source),
            Of::Folder(f) => f.start.origin.clone(),
        }
    }

    /// The project's repository, with the earlier work in it: none for a folder.
    pub fn source(&self) -> Result<&UserRepo, ApiError> {
        match &self.of {
            Of::Clone { source, .. } => Ok(source),
            Of::Folder(_) => Err(ApiError::new(
                ApiErrorCode::NotFound,
                "a folder has no earlier work",
            )),
        }
    }

    /// The repository the app pushes from, made if it is not there.
    pub fn pushing(&self) -> Result<UserRepo, String> {
        match &self.of {
            Of::Clone { source, .. } => Ok(source.clone()),
            Of::Folder(f) => f.own(),
        }
    }

    /// That repository, if it is there.
    pub fn pushes_from(&self) -> Option<UserRepo> {
        match &self.of {
            Of::Clone { source, .. } => Some(source.clone()),
            Of::Folder(f) => f.made(),
        }
    }

    /// Take what a push would hold to a repository of the app's, only to look
    /// at it, and read it there.
    pub fn review(&self) -> Result<Review, ApiError> {
        let failed = |e: String| {
            let why = format!("Its commits can't be pushed: {}.", e.trim_end_matches('.'));
            ApiError::new(ApiErrorCode::Conflict, why)
        };
        match &self.of {
            Of::Clone {
                base,
                source,
                branch,
                copy,
                ..
            } => {
                if base.is_empty() {
                    return Err(ApiError::new(ApiErrorCode::Conflict, folder_git::NOT_NOTED));
                }
                let own = folder_git::make_own(copy, "", &[], Some(source)).map_err(failed)?;
                let taken = Take {
                    place: self.place.clone(),
                    clone: Some(OfClone {
                        source: source.path().to_path_buf(),
                        branch: branch.clone(),
                    }),
                    base: base.clone(),
                    into: own.path().to_path_buf(),
                    name: folder_git::SEEN.to_string(),
                    on: None,
                    commit: None,
                    agreed: None,
                };
                let taken = taken.done().map_err(failed)?;
                Review::of(&own, taken, base, None)
            }
            Of::Folder(f) => {
                let at = f.checked_out()?;
                let seen = folder_git::SEEN.to_string();
                let (own, taken) = f.take(&at, seen, None, None).map_err(failed)?;
                let base = review::base_in(&own, &taken.head)?;
                Review::of(&own, taken, &base, Some(&f.start.head))
            }
        }
    }

    /// `path` of the list as the file view shows it.
    pub fn file_view(&self, path: &str, whole: bool) -> Result<FileView, ApiError> {
        let base = match &self.of {
            Of::Clone { base, .. } => base.clone(),
            Of::Folder(f) => f.checked_out()?.base,
        };
        let files = bc::branch_files(&self.place, &base)?;
        let file = file_view::listed(&files, path)?;
        let git = crate::commands::workspace::open_clone(&self.place)?;
        let tracked = bc::git_out(
            At::Clone(&git),
            &["ls-files", "--error-unmatch", "--", path],
        );
        let read = || file_view::read_file(&self.place.tree, path, file_view::MAX_READ);
        let content = match tracked {
            None => {
                let (size, bytes) = read()?;
                file_view::bytes_as('+', size, bytes)
            }
            Some(_) => match file_view::git_diff(At::Clone(&git), &base, path, whole)? {
                // A picture, as it is now.
                FileContent::Binary { .. } if file.status != "D" => {
                    let (size, bytes) = read()?;
                    match bytes {
                        Some(b) => file_view::not_text(&b, Some(size)),
                        None => file_view::bytes_as('+', size, None),
                    }
                }
                other => other,
            },
        };
        Ok(FileView::of(file, content))
    }

    /// The commit a push would take.
    pub fn head(&self) -> Result<String, ApiError> {
        let git = crate::commands::workspace::open_clone(&self.place)?;
        let id = match &self.of {
            Of::Clone { branch, .. } => git.branch_tip(branch),
            Of::Folder(_) => git.head_id(),
        };
        Ok(id.map(|id| id.to_string()).unwrap_or_default())
    }

    fn changes(&self, open_pr: &OpenPrOf<'_>) -> RepoChanges {
        let kind = match &self.of {
            Of::Folder(f) if f.start.worktree => RepoKind::Worktree,
            _ => RepoKind::Repository,
        };
        let mut out = RepoChanges::empty(kind, &self.repo, &self.name);
        let address = self.address();
        out.pr_off = pr::problem(address.as_deref());
        out.push_off = pr::push_problem(address.as_deref());
        out.github = address
            .as_deref()
            .and_then(pr::github_slug)
            .map(|(owner, repo)| format!("{owner}/{repo}"));
        // (The commit first: of one made meanwhile the files are shown, and Push
        // asks to look again.)
        match self.head().and_then(|head| Ok((head, self.read()?))) {
            Ok((head, (s, files, on_default))) => {
                out.head = head;
                out.on_default = on_default;
                out.pr = open_pr(self, &s.branch);
                out.branch = s.branch;
                out.base_name = s.base_name;
                (out.commits, out.uncommitted) = (s.commits, s.uncommitted);
                out.commit = crate::commit::bar_of(self, s.uncommitted_paths);
                out.list(files);
            }
            Err(e) => out.error = Some(e.message),
        }
        out
    }
}

impl FilesTarget {
    fn baseline(&self) -> fc::Baseline {
        let skip = if self.whole { &[] } else { &self.skip[..] };
        let run = run_of(&self.sandbox);
        fc::baseline(&self.desktop, &self.record, &self.folder, &run, skip)
    }

    /// The copy of `path` kept when the sandbox started, if one was.
    pub fn earlier_copy(&self, path: &str) -> Option<String> {
        fc::earlier(&self.baseline(), path)
    }

    /// `path` of the list as the file view shows it.
    pub fn file_view(&self, path: &str, whole: bool) -> Result<FileView, ApiError> {
        fc::file_view(&self.baseline(), path, &self.skip, whole)
    }

    fn changes(&self) -> RepoChanges {
        let mut out = RepoChanges::empty(RepoKind::Files, &self.repo, &self.name);
        out.pr_off = self.off.clone();
        out.list(fc::changed_files(&self.baseline(), &self.skip));
        out
    }
}

impl RepoChanges {
    pub(crate) fn empty(kind: RepoKind, repo: &str, name: &str) -> Self {
        Self {
            kind,
            repo: repo.to_string(),
            name: name.to_string(),
            branch: String::new(),
            head: String::new(),
            on_default: false,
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
            github: None,
            push_off: None,
            unpushed: false,
            saved_to: None,
            unsaved: false,
            commit: None,
        }
    }

    pub(crate) fn list(&mut self, files: Vec<ChangedFile>) {
        (self.added, self.removed) = bc::totals(&files);
        self.large = bc::is_large(files.len(), self.added, self.removed);
        // Outputs: the newest are the ones kept.
        (self.files, self.truncated) = match self.kind {
            RepoKind::Files | RepoKind::Guest => bc::capped_newest(files),
            _ => bc::capped(files),
        };
    }

    fn says_something(&self) -> bool {
        self.commits > 0 || !self.files.is_empty() || self.error.is_some() || self.pr.is_some()
    }
}

/// The open pull request of a target's branch, if it is known.
pub type OpenPrOf<'a> = dyn Fn(&BranchTarget, &str) -> Option<OpenPr> + 'a;

/// All of `groups`: every repository, also one with nothing changed (the panel has
/// its Changes section for a sandbox with one), and of several groups the other
/// files only with something to show.
pub fn changes(groups: &[Group], open_pr: &OpenPrOf<'_>) -> Vec<RepoChanges> {
    let all = groups.iter().map(|g| match g {
        Group::Repo(t) => t.changes(open_pr),
        Group::Files(f) => f.changes(),
    });
    match groups.len() {
        1 => all.collect(),
        _ => all
            .filter(|g| g.kind != RepoKind::Files || g.says_something())
            .collect(),
    }
}

#[cfg(test)]
#[path = "repos_tests.rs"]
pub(crate) mod tests;
