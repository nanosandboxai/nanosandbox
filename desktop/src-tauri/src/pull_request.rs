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
//! 3. pushes it to `origin` from the project repo with the user's own git
//!    (their credentials; never a prompt: `GIT_TERMINAL_PROMPT=0`);
//! 4. runs `gh pr create --base --head --title --body [--draft]` in the
//!    project repo; without `gh` (or not signed in) it answers the remote's
//!    compare page instead, which the caller opens in the browser.
//!
//! Errors carry git's or gh's own words.

use std::path::{Path, PathBuf};
use std::process::Command;

use nanosb_host::gitcmd::{as_the_user, is_branch_name, At, CloneGit, UserRepo};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::error::{ApiError, ApiErrorCode};
use crate::pushed::Pushed;
use crate::repos::BranchTarget;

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
    pub title: String,
    pub body: String,
    /// Files with uncommitted changes in the clone.
    pub uncommitted: u32,
    /// Why a pull request can't be made (no `origin`, not on GitHub).
    pub problem: Option<String>,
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

const NO_ORIGIN: &str = "The project's repo has no origin remote to push to.";
const NOT_GITHUB: &str = "The project's origin remote is not on GitHub.";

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

/// Where `gh` is: on `PATH`, else where Homebrew puts it (an app started
/// from the Dock has a short `PATH`). Windows: `gh.exe` on `PATH` (the
/// installer adds it there).
pub fn find_gh() -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if cfg!(unix) {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from));
    }
    let name = format!("gh{}", std::env::consts::EXE_SUFFIX);
    dirs.into_iter()
        .map(|d| d.join(&name))
        .find(|p| p.is_file())
}

/// `gh` is signed in to github.com.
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

/// A title and description from the branch's commit subjects (oldest
/// first): the first subject, then each as a list item; else the branch.
///
/// The title may become the message of a commit the clone gets, so the
/// commits are read from what is taken over from the clone, not in it: nothing
/// the agent swaps meanwhile comes back to it.
pub fn title_and_body(
    clone: &Path,
    source: &UserRepo,
    base: &str,
    branch: &str,
) -> (String, String) {
    let log = |git: CloneGit| {
        let range = format!("{base}..HEAD");
        At::Clone(&git)
            .git()
            .args(["log", "--reverse", "--format=%s", &range])
            .output()
            .ok()
    };
    let subjects: Vec<String> = CloneGit::open_to_save(clone, source)
        .ok()
        .and_then(log)
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default()
        .lines()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .collect();
    let title = subjects
        .first()
        .cloned()
        .unwrap_or_else(|| branch.to_string());
    let body = subjects
        .iter()
        .map(|s| format!("- {s}"))
        .collect::<Vec<_>>()
        .join("\n");
    (title, body)
}

/// The dialog's contents for the branch of `t`.
pub fn info(t: &BranchTarget, uncommitted: u32, gh: Option<&Path>) -> PrInfo {
    let base_name = t.base_name();
    let url = t.address();
    let slug = url.as_deref().and_then(github_slug);
    let problem = problem(url.as_deref());
    let (title, body) = title_and_body(&t.place.tree, &t.source, &t.base, &t.branch);
    PrInfo {
        branch: t.branch.clone(),
        bases: bases(&t.source, &base_name),
        base_name,
        remote: slug
            .as_ref()
            .map(|(o, r)| format!("github.com/{o}/{r}"))
            .or(url),
        gh: slug.is_some() && gh.is_some_and(gh_ready),
        title,
        body,
        uncommitted,
        problem,
    }
}

/// The project repo's `user.name` / `user.email` (the user's own git
/// config), with a stand-in when unset.
fn identity(source: &UserRepo) -> (String, String) {
    let get = |key: &str| {
        as_the_user("git", source)
            .args(["config", "--get", key])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
    };
    (
        get("user.name").unwrap_or_else(|| "Nanosandbox".to_string()),
        get("user.email").unwrap_or_else(|| "nanosandbox@localhost".to_string()),
    )
}

/// Steps 1–3 of the module doc for the branch `shown`: `title`, when what is
/// not committed is to be, is that commit's message.
pub fn push(t: &BranchTarget, shown: &str, title: Option<&str>) -> Result<Pushed, ApiError> {
    if shown != t.branch {
        return Err(conflict(format!(
            "The sandbox's branch is {} now",
            t.branch
        )));
    }
    if !is_branch_name(shown) {
        return Err(conflict("Not a valid branch name"));
    }
    let url = t.address().ok_or_else(|| conflict(NO_ORIGIN))?;
    let (owner, repo) = github_slug(&url).ok_or_else(|| conflict(NOT_GITHUB))?;
    let (name, email) = identity(&t.source);
    let commit = title.map(|title| (title, &*name, &*email));
    sandbox::project::publish_branch(&t.source, &t.place.tree, shown, commit)
        .map_err(|e| conflict(format!("Not pushed: {e}.")))?;
    let mut push = as_the_user("git", &t.source);
    push.args([
        "push",
        "-q",
        "--set-upstream",
        "origin",
        &format!("refs/heads/{shown}:refs/heads/{shown}"),
    ])
    .env("GIT_TERMINAL_PROMPT", "0");
    run(push, "git push")?;
    Ok(Pushed {
        repo: t.repo.clone(),
        on: shown.to_string(),
        branch: shown.to_string(),
        slug: format!("{owner}/{repo}"),
    })
}

/// [`push`], then step 4 of the module doc; `gh` when it is there and signed in.
/// `pushed` is told what was pushed, also when no pull request follows.
pub fn create(
    t: &BranchTarget,
    uncommitted: u32,
    req: &PrRequest,
    gh: Option<&Path>,
    pushed: &dyn Fn(&Pushed),
) -> Result<PrResult, ApiError> {
    let title = req.title.trim();
    if title.is_empty() {
        return Err(conflict("Title: Enter a title"));
    }
    if !is_branch_name(&req.base) {
        return Err(conflict("Not a valid branch name"));
    }
    let commit = (req.commit_first && uncommitted > 0).then_some(title);
    let done = push(t, &req.branch, commit)?;
    pushed(&done);
    if let Some(gh) = gh.filter(|g| gh_ready(g)) {
        let mut cmd = as_the_user(gh, &t.source);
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
mod tests;
