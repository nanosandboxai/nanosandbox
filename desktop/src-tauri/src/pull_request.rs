//! Create PR for the branch of a pane's repository, and Push without one.
//!
//! [`info`] fills the dialog: a title and description from the branch's
//! commits, the project repo's branches to merge into, the `origin` remote,
//! and whether `gh` (the GitHub CLI) is there and signed in. [`create`]
//! then:
//!
//! 1. commits the clone's uncommitted files when asked (the title as the
//!    message, the project repo's `user.name` / `user.email`; hooks and
//!    signing off, as every command on the clone);
//! 2. moves the branch into the project repo, forward only
//!    ([`sandbox::project::publish_branch`]);
//!    Then the contents of its files in Git LFS go to the remote's server
//!    (`git lfs push`);
//! 3. pushes it to `origin` from the project repo with the user's own git
//!    (their credentials; never a prompt: `GIT_TERMINAL_PROMPT=0`);
//! 4. runs `gh pr create --base --head --title --body [--draft]` in the
//!    project repo; without `gh` (or not signed in) it answers the remote's
//!    compare page instead, which the caller opens in the browser.
//!
//! For a folder the sandbox works in directly ([`crate::folder_git`]) the commit
//! of step 1 is made in the folder too, step 2 takes the branch to a repository
//! of the app's own, and 3 and 4 go from there to the `origin` that was noted
//! before the sandbox started. On the default branch the pushed one gets a name
//! of its own, which must be new.
//!
//! Errors carry git's or gh's own words.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

use std::time::Duration;

use nanosb_host::gitcmd::{as_the_user, is_branch_name, At, UserRepo};
use nanosb_platform::limited::{self, Limits};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::error::{ApiError, ApiErrorCode};
use crate::folder_first::{self, Doubt, DoubtKind};
use crate::pushed::Pushed;
use crate::repos::{BranchTarget, Of};
use crate::review::{self, agreed, Review};

/// What the Create PR dialog shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PrInfo {
    pub branch: String,
    /// The branch it started from (the first of `bases`).
    pub base_name: String,
    /// The project repo's branches a pull request can go to (not the sandboxes').
    pub bases: Vec<String>,
    /// The `origin` remote as shown (`github.com/owner/repo`), if any.
    pub remote: Option<String>,
    /// `gh` is installed and signed in: Create PR opens the pull request;
    /// else the button pushes and opens the remote's compare page.
    pub gh: bool,
    /// The GitHub account `gh` opens the pull request as, when it says.
    pub gh_account: Option<String>,
    pub title: String,
    pub body: String,
    /// What the push would hold.
    pub review: Review,
    /// Files with uncommitted changes.
    pub uncommitted: u32,
    /// Whether the dialog starts with *Commit … first* ticked: not in a folder,
    /// where they may be the user's own.
    pub commit_first: bool,
    /// Whose name that commit has: `Name <email>`.
    pub commit_as: String,
    /// Why a pull request can't be made (no `origin`, not on GitHub).
    pub problem: Option<String>,
    /// The dialog asks for a branch name: `branch` is the default one, in a
    /// folder the sandbox works in directly.
    pub on_default: bool,
    /// The name it was pushed under before.
    pub new_branch: Option<String>,
    /// Where the contents of files in Git LFS go, when that is not the remote's own
    /// server.
    pub lfs_server: Option<String>,
    /// What the user has to say yes to, each with a tick; comes back in the
    /// request.
    pub confirm: Vec<Doubt>,
    /// The branch changes `.lfsconfig`, which can name a server for files in Git
    /// LFS: they go to the one from before the sandbox all the same.
    pub lfsconfig: bool,
    /// The folder's `origin` is this one now. The pull request goes to `remote`,
    /// which it was when the sandbox was created.
    pub other_remote: Option<String>,
}

/// The dialog's answers.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PrRequest {
    pub title: String,
    pub body: String,
    pub base: String,
    pub draft: bool,
    /// Commit the uncommitted files first.
    pub commit_first: bool,
    /// The branch the dialog showed ([`PrInfo::branch`]): another one is not
    /// pushed in its place.
    pub branch: String,
    /// The commit it showed ([`Review::head`]), and the list of uncommitted files
    /// ([`Review::uncommitted_state`]): nothing else is pushed or committed.
    pub head: String,
    pub uncommitted_state: String,
    /// The name of the pushed branch, asked for on the default one.
    pub new_branch: Option<String>,
    /// What of [`PrInfo::confirm`] was ticked.
    pub confirmed: Vec<Doubt>,
}

/// What [`create`] did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PrResult {
    /// The pull request, or the compare page to open.
    pub url: String,
    /// `true`: `gh` opened the pull request; `false`: the branch was pushed
    /// and `url` is the compare page.
    pub created: bool,
}

const LFSCONFIG: &str = ".lfsconfig";
const NO_LFS: &str = "This branch has files in Git LFS. Install git-lfs, then try again: without it their content would be missing on GitHub.";
const NO_ORIGIN: &str = "The project's repo has no origin remote to push to. Add one with `git remote add origin <url>`.";
const NOT_GITHUB: &str = "The project's origin remote is not on GitHub: the branch can be pushed, but a pull request has to be opened there.";

/// Why nothing can be pushed with a remote at `address`.
pub fn push_problem(address: Option<&str>) -> Option<String> {
    address.is_none().then(|| NO_ORIGIN.to_string())
}

/// Why no pull request can be made with a remote at `address`.
pub fn problem(address: Option<&str>) -> Option<String> {
    match address.map(github_slug) {
        None => Some(NO_ORIGIN.to_string()),
        Some(None) => Some(NOT_GITHUB.to_string()),
        Some(Some(_)) => None,
    }
}

/// The address of the project repo's `origin`.
pub fn origin(source: &UserRepo) -> Option<String> {
    hgit(source, &["remote", "get-url", "origin"])
}

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

fn run(mut cmd: Command, what: &str) -> Result<String, ApiError> {
    let out = cmd
        .output()
        .map_err(|e| ApiError::internal(format!("{what}: {e}")))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        let err = err.trim();
        Err(conflict(if err.is_empty() {
            format!("{what} failed")
        } else {
            format!("{what} failed: {err}")
        }))
    }
}

fn hgit(repo: &UserRepo, args: &[&str]) -> Option<String> {
    let out = At::Own(repo).git().args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// `(owner, repo)` of a GitHub remote URL (https, `git@github.com:` or ssh).
pub fn github_slug(url: &str) -> Option<(String, String)> {
    let url = url.trim();
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("http://github.com/"))
        .or_else(|| url.strip_prefix("git@github.com:"))
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))?;
    let rest = rest.trim_end_matches('/').trim_end_matches(".git");
    let (owner, repo) = rest.split_once('/')?;
    let ok = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    (ok(owner) && ok(repo) && !repo.contains('/')).then(|| (owner.to_string(), repo.to_string()))
}

/// The programs that do the work besides git, where they are there.
#[derive(Debug, Clone, Default)]
pub struct Tools {
    pub gh: Option<PathBuf>,
    pub lfs: Option<PathBuf>,
    /// The `PATH` for git, with the folder of `lfs` in it: a project's hooks look
    /// for `git-lfs` there. `None`: the app's.
    pub path: Option<OsString>,
}

impl Tools {
    pub fn find() -> Self {
        Self::among(std::env::var_os("PATH"), &usual_folders())
    }

    fn among(path: Option<OsString>, more: &[PathBuf]) -> Self {
        let lfs = find("git-lfs", path.as_deref(), more);
        let mut dirs: Vec<PathBuf> = path
            .as_ref()
            .map(|p| std::env::split_paths(p).collect())
            .unwrap_or_default();
        let new = lfs.as_deref().and_then(Path::parent);
        let new = new.filter(|d| !dirs.iter().any(|i| i == d));
        let longer = new.map(Path::to_path_buf).and_then(|d| {
            dirs.push(d);
            std::env::join_paths(dirs).ok()
        });
        Self {
            gh: find("gh", path.as_deref(), more),
            lfs,
            path: longer.or(path),
        }
    }

    /// `program` as the user in `repo`, never asking for anything.
    fn run_in(&self, program: impl AsRef<OsStr>, repo: &UserRepo) -> Command {
        let mut cmd = as_the_user(program, repo);
        cmd.env("GIT_TERMINAL_PROMPT", "0");
        if let Some(path) = &self.path {
            cmd.env("PATH", path);
        }
        cmd
    }
}

/// `gh`, see [`find`].
pub fn find_gh() -> Option<PathBuf> {
    find("gh", std::env::var_os("PATH").as_deref(), &usual_folders())
}

/// Where Homebrew and others put programs: an app started from the Dock has a
/// short `PATH`. (Windows: installers add theirs to it.)
fn usual_folders() -> Vec<PathBuf> {
    match cfg!(unix) {
        true => ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"]
            .map(PathBuf::from)
            .to_vec(),
        false => Vec::new(),
    }
}

/// Where `program` is: on `path`, else in one of the folders `more`.
fn find(program: &str, path: Option<&OsStr>, more: &[PathBuf]) -> Option<PathBuf> {
    let name = format!("{program}{}", std::env::consts::EXE_SUFFIX);
    let dirs = path.map(|p| std::env::split_paths(p).collect::<Vec<_>>());
    dirs.unwrap_or_default()
        .iter()
        .chain(more)
        .map(|d| d.join(&name))
        .find(|p| p.is_file())
}

/// `gh` is signed in to github.com.
/// The GitHub account `gh` is signed in with, from `gh auth status`
/// ("… account <name> …" or, in older versions, "… as <name> …").
pub fn gh_account_in(status: &str) -> Option<String> {
    status.lines().find_map(|l| {
        let l = l.trim();
        let rest = l
            .split_once("github.com account ")
            .or_else(|| l.split_once("github.com as "))?
            .1;
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        (!name.is_empty()).then_some(name)
    })
}

fn gh_account(gh: &Path) -> Option<String> {
    let out = crate::tools::command(gh)
        .args(["auth", "status", "--hostname", "github.com"])
        .env("GH_PROMPT_DISABLED", "1")
        .output()
        .ok()?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out.status.success().then(|| gh_account_in(&text)).flatten()
}

fn gh_ready(gh: &Path) -> bool {
    crate::tools::command(gh)
        .args(["auth", "status", "--hostname", "github.com"])
        .env("GH_PROMPT_DISABLED", "1")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// The project repo's branches but the sandboxes' own (`nanosb/*`), with
/// `first` first.
pub fn bases(source: &UserRepo, first: &str) -> Vec<String> {
    let mut list: Vec<String> = hgit(
        source,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads/"],
    )
    .unwrap_or_default()
    .lines()
    .map(str::to_string)
    .filter(|b| !b.starts_with("nanosb/") && b != first)
    .collect();
    list.sort();
    list.insert(0, first.to_string());
    list
}

/// A title and description from the commits of the branch: the first subject,
/// then each as a list item; else the branch.
fn title_and_body(review: &Review, branch: &str) -> (String, String) {
    let subjects: Vec<&str> = review
        .commits
        .iter()
        .map(|c| c.subject.trim())
        .filter(|s| !s.is_empty())
        .collect();
    let title = subjects
        .first()
        .map_or_else(|| branch.to_string(), |s| s.to_string());
    let body = subjects
        .iter()
        .map(|s| format!("- {s}"))
        .collect::<Vec<_>>()
        .join("\n");
    (title, body)
}

/// `address` to show: without the name and password one may have in it.
fn shown(address: &str) -> String {
    match github_slug(address) {
        Some((owner, repo)) => format!("github.com/{owner}/{repo}"),
        None => without_secrets(address),
    }
}

/// `address` without the name and password one may have in it.
pub(crate) fn without_secrets(address: &str) -> String {
    match address.split_once("://") {
        Some((scheme, rest)) => {
            let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            let host = host.rsplit('@').next().unwrap_or(host);
            format!("{scheme}://{host}{path}")
        }
        None => address.to_string(),
    }
}

/// The dialog's contents for the branch of `t`; `known`: what was pushed from it.
pub fn info(
    t: &BranchTarget,
    tools: &Tools,
    known: impl FnOnce(&str) -> Option<Pushed>,
) -> Result<PrInfo, ApiError> {
    let url = t.address();
    let github = url.as_deref().and_then(github_slug).is_some();
    let mut out = PrInfo {
        branch: String::new(),
        bases: Vec::new(),
        base_name: t.base_name(),
        remote: url.as_deref().map(shown),
        gh: github && tools.gh.as_deref().is_some_and(gh_ready),
        gh_account: None,
        title: String::new(),
        body: String::new(),
        review: Review::default(),
        uncommitted: 0,
        commit_first: matches!(t.of, Of::Clone { .. }),
        commit_as: String::new(),
        problem: problem(url.as_deref()),
        on_default: false,
        new_branch: None,
        lfs_server: lfs_server(t).as_deref().map(shown),
        confirm: Vec::new(),
        lfsconfig: false,
        other_remote: None,
    };
    let at = match &t.of {
        Of::Clone { source, branch, .. } => {
            out.branch = branch.clone();
            out.bases = bases(source, &out.base_name);
            None
        }
        Of::Folder(f) => {
            let at = f.checked_out()?;
            out.bases = f.bases();
            out.other_remote = f.other_origin().as_deref().map(shown);
            out.branch = at.shown.clone();
            Some((f, at))
        }
    };
    let known = known(&out.branch).map(|p| p.branch);
    let mut remote = Remote::default();
    // Any remote takes a push: what it would hold is read for every one.
    let pushable = push_problem(url.as_deref()).is_none();
    if pushable {
        let name = known.as_ref().unwrap_or(&out.branch);
        let asked = t
            .pushing()
            .map_err(conflict)
            .and_then(|repo| ask_remote(t, &repo, name, tools));
        match asked {
            Ok(r) => remote = r,
            Err(e) => {
                out.problem.get_or_insert(e.message);
            }
        }
    }
    if let Some(name) = &remote.default_branch {
        out.bases.retain(|b| b != name);
        // Work that was started from another branch of the server goes back to that one.
        let first = usize::from(t.starts_from_another());
        out.bases.insert(first.min(out.bases.len()), name.clone());
        if first == 0 {
            out.base_name = name.clone();
        }
    }
    if let Some((f, at)) = &at {
        out.on_default = f.needs_a_name(at, remote.default_branch.as_deref());
        if out.on_default {
            out.new_branch = known.clone();
        }
    }
    let there = remote.has && !out.on_default && known.as_deref() != Some(&*out.branch);
    out.confirm = doubts(t, there.then_some(&*out.branch));
    // Without a place to push to nothing has to be taken over.
    if pushable {
        match t.review() {
            Ok(review) => out.review = review,
            Err(e) => {
                out.problem.get_or_insert(e.message);
            }
        }
        let (name, email) = who(t)?;
        out.commit_as = format!("{name} <{email}>");
    }
    out.uncommitted = out.review.uncommitted_count;
    if out.gh {
        out.gh_account = tools.gh.as_deref().and_then(gh_account);
    }
    let touched = |p: &str| p == LFSCONFIG;
    out.lfsconfig = out.review.files.iter().any(|f| touched(&f.path))
        || out.review.only_in_history.iter().any(|p| touched(p))
        || out.review.uncommitted.iter().any(|p| touched(p));
    (out.title, out.body) = title_and_body(&out.review, &out.branch);
    Ok(out)
}

fn lfs_server(t: &BranchTarget) -> Option<String> {
    match &t.of {
        Of::Clone { source, .. } => {
            folder_first::lfs_server(&sandbox::folder_repo::lfs_servers_of(source))
        }
        Of::Folder(f) => folder_first::lfs_server(&f.start.lfs),
    }
}

/// What the user has to say yes to before a push, addresses as they are shown.
/// `there`: the branch, when GitHub has it and this app did not push it.
fn doubts(t: &BranchTarget, there: Option<&str>) -> Vec<Doubt> {
    let mut all = match &t.of {
        Of::Clone {
            source, desktop, ..
        } => folder_first::clone_doubts(desktop, source.path()),
        Of::Folder(f) => f.doubts(),
    };
    for d in &mut all {
        if matches!(
            d.kind,
            DoubtKind::DefaultBranch | DoubtKind::LfsServer | DoubtKind::FolderHadSandbox
        ) {
            continue;
        }
        // The same repository by another way is written out.
        let same = d.before.as_deref().map(shown) == d.now.as_deref().map(shown);
        let how = if same { without_secrets } else { shown };
        for side in [&mut d.before, &mut d.now] {
            *side = side.as_deref().map(how);
        }
    }
    all.extend(there.map(|name| Doubt {
        kind: DoubtKind::BranchExists,
        before: None,
        now: Some(name.to_string()),
    }));
    all.sort();
    all
}

/// Whose name a commit made for the branch of `t` gets, and the e-mail.
fn who(t: &BranchTarget) -> Result<(String, String), ApiError> {
    Ok(match &t.of {
        Of::Clone { source, .. } => identity(source),
        Of::Folder(f) => match (&f.start.name, &f.start.email) {
            (Some(name), Some(email)) => (name.clone(), email.clone()),
            (name, email) => {
                let (n, e) = identity(&f.own().map_err(conflict)?);
                (name.clone().unwrap_or(n), email.clone().unwrap_or(e))
            }
        },
    })
}

/// The project repo's `user.name` / `user.email` (the user's own git
/// config), with a stand-in when unset.
fn identity(source: &UserRepo) -> (String, String) {
    identity_or(source, ("Nanosandbox", "nanosandbox@localhost"), None)
}

/// [`identity`], with `stand_in` for what is unset. `global`: the global
/// git config file to read instead of the user's, and no system one, no
/// `-c` settings handed down and a home of its folder (tests: nothing of the
/// machine's has a say).
pub(crate) fn identity_or(
    source: &UserRepo,
    stand_in: (&str, &str),
    global: Option<&Path>,
) -> (String, String) {
    let get = |key: &str| {
        let mut git = as_the_user("git", source);
        if let Some(global) = global {
            let home = global.parent().unwrap_or(global);
            git.env("GIT_CONFIG_GLOBAL", global)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("HOME", home)
                .env("XDG_CONFIG_HOME", home)
                .env_remove("GIT_CONFIG_PARAMETERS")
                .env_remove("GIT_CONFIG_COUNT");
        }
        git.args(["config", "--get", key])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
    };
    (
        get("user.name").unwrap_or_else(|| stand_in.0.to_string()),
        get("user.email").unwrap_or_else(|| stand_in.1.to_string()),
    )
}

/// What is to be pushed.
#[derive(Debug, Clone, Copy)]
pub struct Push<'a> {
    /// The branch the user was shown.
    pub shown: &'a str,
    /// The commit it was at.
    pub head: &'a str,
    /// See [`PrRequest::new_branch`].
    pub new_branch: Option<&'a str>,
    /// Commit what is not committed first, with this message, if that is still
    /// what the second names ([`Review::uncommitted_state`]).
    pub commit: Option<(&'a str, &'a str)>,
    /// See [`PrRequest::confirmed`].
    pub confirmed: &'a [Doubt],
}

/// What the remote says of its branches.
#[derive(Debug, Default)]
struct Remote {
    default_branch: Option<String>,
    /// Whether it has the branch that was asked for.
    has: bool,
}

/// Ask the remote `origin` of `repo`, where `t` is pushed to, for its default
/// branch and for `name`. Not when that is no place to push to.
fn ask_remote(
    t: &BranchTarget,
    repo: &UserRepo,
    name: &str,
    tools: &Tools,
) -> Result<Remote, ApiError> {
    let url = push_address(t, repo, tools)?;
    let branch = format!("refs/heads/{name}");
    let mut cmd = tools.run_in("git", repo);
    cmd.args(["ls-remote", "--symref", "--", &url, "HEAD", &branch]);
    // (It mostly waits for the network.)
    let time = Duration::from_secs(45);
    let limits = Limits {
        time,
        idle: time,
        memory: 1 << 30,
        output: 1 << 20,
        cut_output: false,
    };
    let failed = |why: &str| conflict(format!("origin can't be asked for its branches: {why}"));
    let done = limited::run(cmd, Vec::new(), limits).map_err(|e| failed(&e.to_string()))?;
    if !done.status.success() {
        return Err(failed(String::from_utf8_lossy(&done.stderr).trim()));
    }
    let mut out = Remote::default();
    for line in String::from_utf8_lossy(&done.stdout).lines() {
        match line.split_once('\t') {
            Some((to, "HEAD")) => {
                if let Some(name) = to.strip_prefix("ref: refs/heads/") {
                    out.default_branch = Some(name.to_string());
                }
            }
            Some((_, name)) if name == branch => out.has = true,
            _ => {}
        }
    }
    Ok(out)
}

/// The address a push of `t` from `repo` goes to. `Err` when it, or where the
/// contents of files in Git LFS go, is a repository that a sandbox can change
/// ([`crate::local_origin`]). Asked anew before each thing that goes there.
fn push_address(t: &BranchTarget, repo: &UserRepo, tools: &Tools) -> Result<String, ApiError> {
    let mut cmd = tools.run_in("git", repo);
    cmd.args(["remote", "get-url", "--push", "--all", "origin"]);
    let urls = run(cmd, "git remote")?;
    let mut all: Vec<String> = urls.lines().map(str::to_string).collect();
    let url = all.first().cloned().unwrap_or_default();
    let (desktop, base, lfs) = match &t.of {
        Of::Clone {
            source, desktop, ..
        } => {
            let lfs = sandbox::folder_repo::lfs_servers_of(source);
            (desktop.as_path(), repo.path(), lfs)
        }
        Of::Folder(f) => (f.desktop(), &*f.start.place.tree, f.start.lfs.clone()),
    };
    if !lfs.is_empty() {
        let mut cmd = tools.run_in("git", repo);
        cmd.args(["config", "--list", "-z"]);
        let set = run(cmd, "git config")?;
        for (_, address) in lfs {
            all.extend(instead_of(&set, &address));
            all.push(address);
        }
    }
    let git = |at: &Path, args: &[&OsStr]| {
        let origin = UserRepo::of(at, None)?;
        let out = tools.run_in("git", &origin).args(args).output();
        let out = out.map_err(|e| e.to_string())?;
        match out.status.success() {
            true => Ok(out.stdout),
            false => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
        }
    };
    crate::local_origin::refuse(&all, base, desktop, &git).map_err(conflict)?;
    Ok(url)
}

/// What the settings `set` (`git config --list -z`) have stand for `address`, for a
/// push and else: git-lfs does as git here.
fn instead_of(set: &str, address: &str) -> Vec<String> {
    let of = |kind: &str| {
        let rules = set.split('\0').filter_map(|s| {
            let (name, short) = s.split_once('\n')?;
            let base = name.strip_prefix("url.")?.strip_suffix(kind)?;
            Some((base, address.strip_prefix(short)?))
        });
        // The longest one counts: what is left of the address is the shortest.
        let best = rules.min_by_key(|(_, rest)| rest.len());
        best.map(|(base, rest)| format!("{base}{rest}"))
    };
    [of(".insteadof"), of(".pushinsteadof")]
        .into_iter()
        .flatten()
        .collect()
}

/// Why a push from the app's repository may lack settings the user's git has.
const BY_FOLDER: &str = "Your git settings choose some settings by the folder a repository is in (includeIf \"gitdir:\"), and this push goes from the app's own copy of the folder's commits, where those don't apply. Push from the folder yourself, or choose them by the remote's address instead (includeIf \"hasconfig:remote.*.url:…\").";

/// Whether the user's own settings choose some by the folder of a repository.
fn by_folder(repo: &UserRepo, tools: &Tools) -> bool {
    let mut cmd = tools.run_in("git", repo);
    cmd.args([
        "config",
        "--global",
        "--name-only",
        "--get-regexp",
        "^includeif\\.gitdir",
    ]);
    cmd.output()
        .is_ok_and(|o| o.status.success() && !o.stdout.is_empty())
}

/// The contents of the files in Git LFS that `branch` has and `base` has not, to
/// where the repository's own `origin` keeps them. Before the branch: git-lfs
/// sends none for commits that are there. The settings it obeys are the user's:
/// those of the files `repo` is on, never of `branch`.
fn push_lfs(repo: &UserRepo, branch: &str, base: &str, tools: &Tools) -> Result<(), ApiError> {
    if sandbox::project::lfs_files(repo, branch, base)
        .map_err(conflict)?
        .is_empty()
    {
        return Ok(());
    }
    let lfs = tools.lfs.as_ref().ok_or_else(|| conflict(NO_LFS))?;
    let mut cmd = tools.run_in(lfs, repo);
    cmd.args(["push", "origin", branch]);
    run(cmd, "git lfs push").map(drop)
}

/// Steps 1–3 of the module doc. `known`: what was pushed from that branch before.
pub fn push(
    t: &BranchTarget,
    what: Push<'_>,
    tools: &Tools,
    known: Option<&Pushed>,
) -> Result<(Pushed, UserRepo), ApiError> {
    let moved = |now: &str| conflict(format!("The sandbox's branch is {now} now"));
    let url = t.address().ok_or_else(|| conflict(NO_ORIGIN))?;
    // Any remote takes a push; only a pull request needs GitHub.
    let slug = github_slug(&url).map(|(owner, repo)| format!("{owner}/{repo}"));
    let failed = |e: String| conflict(format!("Not pushed: {}.", e.trim_end_matches('.')));
    let known = known.map(|p| &*p.branch);
    let from = t.pushing().map_err(failed)?;
    // The branch, or in a folder that is on the default one a name for it.
    let (name, at, remote) = match &t.of {
        Of::Clone { branch, .. } => {
            if what.shown != branch {
                return Err(moved(branch));
            }
            if !is_branch_name(branch) {
                return Err(conflict("Not a valid branch name"));
            }
            let remote = ask_remote(t, &from, branch, tools)?;
            if remote.default_branch.as_ref() == Some(branch) {
                return Err(conflict(format!(
                    "Not pushed: {branch} is the default branch on origin."
                )));
            }
            (branch.clone(), None, remote)
        }
        Of::Folder(f) => {
            let at = f.checked_out()?;
            if what.shown != at.shown {
                return Err(moved(&at.shown));
            }
            // (Which name is asked for depends on the default branch.)
            let asked = ask_remote(t, &from, "HEAD", tools)?;
            let remotes = asked.default_branch.as_deref();
            let name = f.name_for(&at, what.new_branch, known, remotes)?;
            let remote = ask_remote(t, &from, &name, tools)?;
            if remote.has && f.needs_a_name(&at, remotes) && known != Some(&*name) {
                return Err(conflict(format!(
                    "{name} is on origin already. Choose another branch name"
                )));
            }
            (name, Some((f, at)), remote)
        }
    };
    let there = remote.has && known != Some(&*name);
    let mut confirmed = what.confirmed.to_vec();
    confirmed.sort();
    if doubts(t, there.then_some(&*name)) != confirmed {
        return Err(conflict(
            "Where this goes has to be confirmed first. Look at Create PR again.",
        ));
    }
    // It appears where nothing was, or not at all.
    let lease = (!remote.has).then(|| format!("--force-with-lease=refs/heads/{name}:"));
    let agreed = agreed(what.head, what.commit.map_or("", |c| c.1));
    let commit = match what.commit {
        Some((title, _)) => {
            let (name, email) = who(t)?;
            Some((title.to_string(), name, email))
        }
        None => None,
    };
    let mut options = vec!["push", "-q"];
    let (base, tip) = match (&t.of, &at) {
        (Of::Clone { source, base, .. }, _) => {
            let commit = commit.as_ref().map(|(m, n, e)| (&**m, &**n, &**e));
            let tree = &t.place.tree;
            let tip = sandbox::project::publish_branch(source, tree, &name, commit, Some(&agreed))
                .map_err(failed)?;
            options.extend(["--set-upstream", "--recurse-submodules=no"]);
            (base.clone(), tip)
        }
        (_, Some((f, at))) => {
            let to = format!("refs/heads/{name}");
            let (own, taken) = f.take(at, to, commit, Some(agreed)).map_err(failed)?;
            options.extend(["--no-follow-tags", "--recurse-submodules=no"]);
            (review::base_in(&own, &taken.head)?, taken.head)
        }
        (Of::Folder(_), None) => return Err(ApiError::internal("no folder")),
    };
    push_address(t, &from, tools)?;
    push_lfs(&from, &format!("refs/heads/{name}"), &base, tools)?;
    // Nobody but the user writes there; if they did, it is not what was shown.
    let to = format!("refs/heads/{name}");
    if hgit(&from, &["rev-parse", &to]).as_deref() != Some(&*tip) {
        return Err(failed(sandbox::folder_repo::NEW_COMMITS.to_string()));
    }
    // What was before may have taken long.
    push_address(t, &from, tools)?;
    let spec = format!("{to}:{to}");
    let mut cmd = tools.run_in("git", &from);
    cmd.args(options).args(&lease).args(["origin", &spec]);
    run(cmd, "git push").map_err(|e| {
        match lease.is_some() && e.message.contains("stale info") {
            true => conflict(format!(
                "{name} is on origin already. Choose another branch name"
            )),
            false if matches!(t.of, Of::Folder(_)) && by_folder(&from, tools) => {
                conflict(format!("{} {BY_FOLDER}", e.message))
            }
            false => e,
        }
    })?;
    if let (Of::Folder(f), false) = (&t.of, what.confirmed.is_empty()) {
        f.accept();
    }
    let pushed = Pushed {
        repo: t.repo.clone(),
        on: what.shown.to_string(),
        branch: name,
        slug: slug.unwrap_or_default(),
        tip: tip.clone(),
    };
    Ok((pushed, from))
}

/// [`push`], then step 4 of the module doc, when `gh` is there and signed in.
/// `pushed` is told what was pushed, also when no pull request follows.
pub fn create(
    t: &BranchTarget,
    req: &PrRequest,
    tools: &Tools,
    known: Option<&Pushed>,
    pushed: &dyn Fn(&Pushed),
) -> Result<PrResult, ApiError> {
    let title = req.title.trim();
    if title.is_empty() {
        return Err(conflict("Title: Enter a title"));
    }
    if !is_branch_name(&req.base) {
        return Err(conflict("Not a valid branch name"));
    }
    if let Some(why) = problem(t.address().as_deref()) {
        return Err(conflict(why));
    }
    let commit = req.commit_first.then_some((title, &*req.uncommitted_state));
    let what = Push {
        shown: &req.branch,
        head: &req.head,
        new_branch: req.new_branch.as_deref(),
        commit,
        confirmed: &req.confirmed,
    };
    let (done, from) = push(t, what, tools, known)?;
    pushed(&done);
    if let Some(gh) = tools.gh.as_deref().filter(|g| gh_ready(g)) {
        let mut cmd = as_the_user(gh, &from);
        cmd.args(["pr", "create", "--base", &req.base])
            .args([
                "--head",
                &done.branch,
                "--title",
                title,
                "--body",
                &req.body,
            ])
            .env("GH_PROMPT_DISABLED", "1");
        // The app's own repository says nothing of where its commits belong.
        if matches!(t.of, Of::Folder(_)) {
            cmd.args(["--repo", &done.slug]);
        }
        if req.draft {
            cmd.arg("--draft");
        }
        let out = run(cmd, "gh pr create")?;
        let url = out
            .lines()
            .rev()
            .find(|l| l.trim_start().starts_with("https://"))
            .map(|l| l.trim().to_string())
            .unwrap_or_else(|| format!("https://github.com/{}/pulls", done.slug));
        return Ok(PrResult { url, created: true });
    }
    Ok(PrResult {
        url: compare_url(&done.slug, &req.base, &done.branch),
        created: false,
    })
}

/// The GitHub page that opens a pull request from `branch` into `base`.
pub fn compare_url(slug: &str, base: &str, branch: &str) -> String {
    format!("https://github.com/{slug}/compare/{base}...{branch}?expand=1")
}

#[cfg(test)]
#[path = "pull_request_tests.rs"]
pub(crate) mod tests;

// Unix only: the git-lfs and hook stand-ins they run are shell scripts
// with an executable bit; the push code is the same on Windows.
#[cfg(all(test, unix))]
#[path = "push_lfs_tests.rs"]
mod lfs_tests;
