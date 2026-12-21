//! Create PR for a Git repo pane's branch.
//!
//! [`info`] fills the dialog: a title and description from the branch's
//! commits, the project repo's branches to merge into, the `origin` remote,
//! and whether `gh` (the GitHub CLI) is there and signed in. [`create`]
//! then:
//!
//! 1. commits the clone's uncommitted files when asked (the title as the
//!    message, the project repo's `user.name` / `user.email`; hooks and
//!    signing off, as every command on the clone);
//! 2. moves the branch into the project repo (`git fetch <clone>
//!    +refs/heads/<branch>:refs/heads/<branch>`, the hardened `host_git`,
//!    as Sync does);
//! 3. pushes it to `origin` from the project repo with the user's own git
//!    (their credentials; never a prompt: `GIT_TERMINAL_PROMPT=0`);
//! 4. runs `gh pr create --base --head --title --body [--draft]` in the
//!    project repo; without `gh` (or not signed in) it answers the remote's
//!    compare page instead, which the caller opens in the browser.
//!
//! Errors carry git's or gh's own words.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::tools::git as host_git;
use nanosb_host::gitcmd::{At, CloneGit};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::error::{ApiError, ApiErrorCode};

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

fn hgit(dir: &Path, args: &[&str]) -> Option<String> {
    let out = host_git().args(args).current_dir(dir).output().ok()?;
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
pub fn bases(source: &Path, first: &str) -> Vec<String> {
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
pub fn title_and_body(clone: &Path, base: &str, branch: &str) -> (String, String) {
    let log = |git: CloneGit| {
        let range = format!("{base}..HEAD");
        At::Clone(&git)
            .git()
            .args(["log", "--reverse", "--format=%s", &range])
            .output()
            .ok()
    };
    let subjects: Vec<String> = CloneGit::open(clone)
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

/// The dialog's contents for `branch` of `clone` (from `base`, in `source`).
pub fn info(
    clone: &Path,
    source: &Path,
    base: &str,
    branch: &str,
    uncommitted: u32,
    gh: Option<&Path>,
) -> PrInfo {
    let base_name = crate::branch_changes::base_name(source, base);
    let url = hgit(source, &["remote", "get-url", "origin"]);
    let slug = url.as_deref().and_then(github_slug);
    let problem = match (&url, &slug) {
        (None, _) => Some("The project's repo has no origin remote to push to.".to_string()),
        (Some(_), None) => Some("The project's origin remote is not on GitHub.".to_string()),
        _ => None,
    };
    let (title, body) = title_and_body(clone, base, branch);
    PrInfo {
        branch: branch.to_string(),
        bases: bases(source, &base_name),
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
fn identity(source: &Path) -> (String, String) {
    let get = |key: &str| {
        crate::tools::command("git")
            .args(["config", "--get", key])
            .current_dir(source)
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

fn valid_branch(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && crate::tools::command("git")
            .args(["check-ref-format", "--branch", name])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
}

/// Commit everything uncommitted in the clone as `message`, by the user.
fn commit_all(git: &CloneGit, source: &Path, message: &str) -> Result<(), ApiError> {
    let (name, email) = identity(source);
    git.commit_all(message, &name, &email)
        .map(|_| ())
        .map_err(|e| {
            conflict(format!(
                "The uncommitted changes could not be committed: {e}"
            ))
        })
}

/// Steps 2–4 of the module doc; `gh` when it is there and signed in.
pub fn create(
    clone: &Path,
    source: &Path,
    branch: &str,
    uncommitted: u32,
    req: &PrRequest,
    gh: Option<&Path>,
) -> Result<PrResult, ApiError> {
    let title = req.title.trim();
    if title.is_empty() {
        return Err(conflict("Title: Enter a title"));
    }
    if !valid_branch(branch) || !valid_branch(&req.base) {
        return Err(conflict("Not a valid branch name"));
    }
    let url = hgit(source, &["remote", "get-url", "origin"])
        .ok_or_else(|| conflict("The project's repo has no origin remote to push to."))?;
    let (owner, repo) = github_slug(&url)
        .ok_or_else(|| conflict("The project's origin remote is not on GitHub."))?;
    let git =
        CloneGit::open_to_save(clone, source).map_err(|e| conflict(format!("Refused: {e}.")))?;
    let committed = req.commit_first && uncommitted > 0;
    if committed {
        commit_all(&git, source, title)?;
    }
    let refspec = format!("+refs/heads/{branch}:refs/heads/{branch}");
    let mut fetch = host_git();
    fetch
        .args(["fetch", "--no-tags", "-q"])
        .arg(git.git_dir())
        .arg(&refspec)
        .current_dir(source);
    run(fetch, "Moving the branch into the project's repo")?;
    // The agent goes on from that commit. If it changed the branch meanwhile
    // its own stands: what is pushed is in the project's repository.
    if committed {
        if let Err(e) = git.write_back(false) {
            eprintln!("nanosb-desktop: the clone was not told of the commit: {e}");
        }
    }
    let mut push = crate::tools::command("git");
    push.args([
        "push",
        "-q",
        "--set-upstream",
        "origin",
        &format!("refs/heads/{branch}:refs/heads/{branch}"),
    ])
    .env("GIT_TERMINAL_PROMPT", "0")
    .current_dir(source);
    run(push, "git push")?;
    if let Some(gh) = gh.filter(|g| gh_ready(g)) {
        let mut cmd = crate::tools::command(gh);
        cmd.args([
            "pr", "create", "--base", &req.base, "--head", branch, "--title", title, "--body",
            &req.body,
        ])
        .env("GH_PROMPT_DISABLED", "1")
        .current_dir(source);
        if req.draft {
            cmd.arg("--draft");
        }
        let out = run(cmd, "gh pr create")?;
        let url = out
            .lines()
            .rev()
            .find(|l| l.trim_start().starts_with("https://"))
            .map(|l| l.trim().to_string())
            .unwrap_or_else(|| format!("https://github.com/{owner}/{repo}/pulls"));
        return Ok(PrResult { url, created: true });
    }
    Ok(PrResult {
        url: compare_url(&owner, &repo, &req.base, branch),
        created: false,
    })
}

/// The GitHub page that opens a pull request from `branch` into `base`.
pub fn compare_url(owner: &str, repo: &str, base: &str, branch: &str) -> String {
    format!("https://github.com/{owner}/{repo}/compare/{base}...{branch}?expand=1")
}

#[cfg(test)]
#[path = "pull_request_tests.rs"]
mod tests;
