//! The branches this app pushed, and their open pull requests.
//!
//! What was pushed is kept in `$NANOSB_HOME/desktop/pushed/<sandbox>.json` until
//! the sandbox is removed. Whether a pull request is open is asked from `gh`, for
//! those branches only, at most once a minute for each and only while somebody
//! looks ([`open_pr`]): it answers what is known and never waits.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use nanosb_host::gitcmd::{as_the_user, UserRepo};
use nanosb_platform::limited::{self, Limits};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The folder under the app's data folder.
const DIR: &str = "pushed";
const EVERY: Duration = Duration::from_secs(60);

/// An open pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct OpenPr {
    #[ts(type = "number")]
    pub number: u64,
    pub url: String,
}

impl OpenPr {
    /// By its page's address.
    pub fn at(url: &str) -> Option<Self> {
        let (_, number) = url.trim_end_matches('/').rsplit_once("/pull/")?;
        Some(Self {
            number: number.parse().ok()?,
            url: url.to_string(),
        })
    }
}

/// A branch that was pushed.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Pushed {
    /// The repository's key in the project.
    pub repo: String,
    /// The branch it was pushed from.
    pub on: String,
    /// Its name on GitHub.
    pub branch: String,
    /// `owner/repo` there; empty for a remote that is not on GitHub.
    pub slug: String,
    /// The commit that was pushed (empty in a record from before it was kept).
    #[serde(default)]
    pub tip: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    version: u32,
    pushed: Vec<Pushed>,
}

fn path(desktop: &Path, sandbox: &str) -> PathBuf {
    nanosb_protocol::dir_of(&desktop.join(DIR), &format!("{sandbox}.json"))
}

fn load(desktop: &Path, sandbox: &str) -> File {
    let file = path(desktop, sandbox);
    crate::persist::refuse_linked_desktop(&file)
        .and_then(|()| std::fs::read(&file))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// What was pushed from the branch `on` of `repo`.
pub fn from(desktop: &Path, sandbox: &str, repo: &str, on: &str) -> Option<Pushed> {
    let mut all = load(desktop, sandbox).pushed.into_iter();
    all.find(|p| p.repo == repo && p.on == on)
}

/// Keep that `what` was pushed; `pr`: its pull request, which was just opened.
pub fn note(desktop: &Path, sandbox: &str, what: &Pushed, pr: Option<OpenPr>) {
    static WRITING: Mutex<()> = Mutex::new(());
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let mut file = load(desktop, sandbox);
    file.version = 1;
    file.pushed
        .retain(|p| (&p.repo, &p.on) != (&what.repo, &what.on));
    file.pushed.push(what.clone());
    let written = serde_json::to_vec(&file)
        .map_err(std::io::Error::other)
        .and_then(|b| crate::sandbox_skills::write_atomic_mode(&path(desktop, sandbox), &b, 0o600));
    if let Err(e) = written {
        eprintln!("nanosb-desktop: what {sandbox} pushed was not saved: {e}");
    }
    let mut known = known();
    let state = known.entry(what.clone()).or_default();
    if pr.is_some() {
        state.pr = pr;
        state.asked = Some(Instant::now());
    } else {
        state.asked = None;
    }
}

/// The sandbox is gone.
pub fn forget(desktop: &Path, sandbox: &str) {
    let file = path(desktop, sandbox);
    if crate::persist::refuse_linked_desktop(&file).is_ok() {
        let _ = std::fs::remove_file(file);
    }
}

#[derive(Debug, Default)]
struct Known {
    pr: Option<OpenPr>,
    asked: Option<Instant>,
    asking: bool,
}

/// (By what was pushed: a branch of a repository on GitHub has one answer.)
fn known() -> std::sync::MutexGuard<'static, HashMap<Pushed, Known>> {
    static ALL: LazyLock<Mutex<HashMap<Pushed, Known>>> = LazyLock::new(Default::default);
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}

/// The open pull request of `what`, as far as it is known. Asks `gh` in the
/// background when that is over a minute ago, and calls `changed` when the
/// answer is another one.
pub fn open_pr(
    what: &Pushed,
    at: &UserRepo,
    gh: Option<PathBuf>,
    changed: impl FnOnce() + Send + 'static,
) -> Option<OpenPr> {
    let gh = gh.filter(|_| !what.slug.is_empty())?;
    let mut all = known();
    let state = all.entry(what.clone()).or_default();
    let old = state.asked.is_none_or(|t| t.elapsed() >= EVERY);
    if old && !state.asking {
        state.asking = true;
        state.asked = Some(Instant::now());
        let (what, at) = (what.clone(), at.clone());
        let started = std::thread::Builder::new()
            .name("open-pr".into())
            .spawn(move || {
                let answer = ask(&gh, &at, &what);
                let mut all = known();
                let state = all.entry(what).or_default();
                state.asking = false;
                // No answer (offline, say) changes nothing.
                let Some(answer) = answer else { return };
                let new = state.pr != answer;
                state.pr = answer;
                drop(all);
                if new {
                    changed();
                }
            });
        if started.is_err() {
            state.asking = false;
        }
    }
    state.pr.clone()
}

/// `None`: `gh` did not say.
fn ask(gh: &Path, at: &UserRepo, what: &Pushed) -> Option<Option<OpenPr>> {
    let mut cmd = as_the_user(gh, at);
    cmd.args(["pr", "list", "--repo", &what.slug, "--head", &what.branch])
        .args(["--state", "open", "--limit", "1", "--json", "number,url"])
        .env("GH_PROMPT_DISABLED", "1");
    let limits = Limits {
        time: Duration::from_secs(30),
        idle: Duration::from_secs(20),
        memory: 1 << 30,
        output: 1 << 20,
        cut_output: false,
    };
    let done = limited::run(cmd, Vec::new(), limits).ok()?;
    if !done.status.success() {
        return None;
    }
    let mut list: Vec<OpenPr> = serde_json::from_slice(&done.stdout).ok()?;
    list.retain(|p| p.url.starts_with("https://github.com/"));
    Some(list.pop())
}

#[cfg(all(test, unix))]
#[path = "pushed_tests.rs"]
mod tests;
