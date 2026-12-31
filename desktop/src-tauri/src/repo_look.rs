//! Whether this computer can work with a Git repository, before a sandbox starts with
//! it: asked of its server first without any sign-in, then with the user's own
//! ([`UserGit`]). Nothing is copied.

use std::ffi::OsStr;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use nanosb_host::gitcmd::UserRepo;
use nanosb_platform::limited::Done;
use serde::Serialize;
use ts_rs::TS;

use crate::error::ApiError;
use crate::git_project::{host_of, stopped, why, UserGit};
use crate::pull_request::Tools;

/// What the person can do about a repository that can't be read.
const NO_ACCESS: &str =
    "Not found or no access. Check the address, and that git clone works in a terminal.";

/// Who can read a repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum RepositoryAccess {
    /// Anyone.
    Public,
    /// The user, with the Git sign-in of this computer.
    Private,
    /// It isn't there, or the user can't read it.
    None,
}

/// What is known of a repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct RepositoryLook {
    /// `None` when its server gave no answer that tells, and for one that is only on this computer.
    pub access: Option<RepositoryAccess>,
    /// The branches a sandbox can start from.
    pub branches: Vec<String>,
    /// The one it starts from when none is picked.
    pub base: Option<String>,
    /// Why no sandbox can start with it.
    pub problem: Option<String>,
}

impl RepositoryLook {
    fn no(access: Option<RepositoryAccess>, problem: impl Into<String>) -> Self {
        Self {
            access,
            branches: Vec::new(),
            base: None,
            problem: Some(problem.into()),
        }
    }

    /// `heads` is what [`heads`] read of it.
    fn yes(access: Option<RepositoryAccess>, (branches, base): Heads) -> Self {
        let problem = branches.is_empty().then(|| NO_COMMITS.to_string());
        Self {
            access,
            branches,
            base,
            problem,
        }
    }
}

const NO_COMMITS: &str = "The repository has no commits yet.";

/// Its branches, and the one that a clone starts on.
type Heads = (Vec<String>, Option<String>);

/// Look at the repository at `address`. `home` is a folder in no repository.
pub fn look(home: &Path, address: &str, tools: &Tools) -> Result<RepositoryLook, ApiError> {
    use crate::validation::{field_error, git_address};
    let address = address.trim();
    field_error("Address", git_address(address))?;
    std::fs::create_dir_all(home)
        .map_err(|e| ApiError::internal(format!("{}: {e}", home.display())))?;
    Ok(look_with(
        home,
        address,
        open_address(address).as_deref(),
        tools,
        ["https", "https:ssh"],
    ))
}

/// The branches of the repository in `folder` on this computer.
pub fn look_here(folder: &Path) -> RepositoryLook {
    let repo = match UserRepo::of(folder, None).and_then(|r| r.open()) {
        Ok(repo) => repo,
        Err(e) => return RepositoryLook::no(None, format!("It can't be read: {e}")),
    };
    let mut branches = Vec::new();
    for branch in repo.references_glob("refs/heads/*").into_iter().flatten() {
        let name = branch.ok().and_then(|b| Some(b.name().ok()?.to_string()));
        branches.extend(name.and_then(|n| Some(n.strip_prefix("refs/heads/")?.to_string())));
    }
    branches.sort();
    let base = crate::commands::project::current_branch_of_project(folder);
    let base = base.filter(|b| branches.contains(b));
    RepositoryLook::yes(None, (branches, base))
}

/// `open` is where anyone would read it, `protocols` what git may use without and with
/// the user's sign-in.
fn look_with(
    home: &Path,
    address: &str,
    open: Option<&str>,
    tools: &Tools,
    protocols: [&str; 2],
) -> RepositoryLook {
    let stranger = UserGit::new(tools, protocols[0]).soon().anonymous();
    let user = UserGit::new(tools, protocols[1]).soon();
    // One address that anyone can read needs no second question.
    if open == Some(address) {
        if let Ok(found) = ask(&stranger, home, address) {
            return RepositoryLook::yes(Some(RepositoryAccess::Public), found);
        }
    }
    let found = match ask(&user, home, address) {
        Ok(found) => found,
        Err(No::Silent(text)) => return RepositoryLook::no(None, text),
        Err(No::Refused) => return RepositoryLook::no(Some(RepositoryAccess::None), NO_ACCESS),
    };
    let public = open
        .filter(|o| *o != address)
        .is_some_and(|o| ask(&stranger, home, o).is_ok());
    let access = if public {
        RepositoryAccess::Public
    } else {
        RepositoryAccess::Private
    };
    RepositoryLook::yes(Some(access), found)
}

/// Why there are no branches to show.
enum No {
    /// The server says no.
    Refused,
    /// It says nothing that tells (the text is for people).
    Silent(String),
}

fn ask(git: &UserGit<'_>, home: &Path, address: &str) -> Result<Heads, No> {
    let args = [
        "ls-remote",
        "--symref",
        "--",
        address,
        "HEAD",
        "refs/heads/*",
    ]
    .map(OsStr::new);
    let done = git
        .run(home, &args, None, &AtomicBool::new(false), |_| {})
        .map_err(|e| No::Silent(format!("{}.", stopped(address, &e))))?;
    if done.status.success() {
        return Ok(heads(&done));
    }
    let text = why(address, &String::from_utf8_lossy(&done.stderr));
    // Those two sentences are for what the address or the sign-in can change.
    let host = host_of(address);
    let refused = ["wants a sign-in", "has no repository"];
    Err(
        match refused
            .iter()
            .any(|r| text.starts_with(&format!("{host} {r}")))
        {
            true => No::Refused,
            false => No::Silent(format!("{text}.")),
        },
    )
}

/// What `git ls-remote --symref` printed: `ref: refs/heads/main<tab>HEAD`, then a line
/// for each one with its commit.
fn heads(done: &Done) -> Heads {
    let text = String::from_utf8_lossy(&done.stdout);
    let mut branches = Vec::new();
    let mut base = None;
    for (left, name) in text.lines().filter_map(|l| l.split_once('\t')) {
        if name == "HEAD" {
            let of = left.strip_prefix("ref: refs/heads/");
            base = of.map(str::to_string).or(base);
        } else if let Some(branch) = name.strip_prefix("refs/heads/") {
            branches.push(branch.to_string());
        }
    }
    let base = base.filter(|b| branches.contains(b));
    (branches, base)
}

/// Where anyone would read the repository at `address`: over https without a name. `None`
/// for a server that is only known by an ssh name or port.
fn open_address(address: &str) -> Option<String> {
    let (host, path) = match address.split_once("://") {
        Some(("https", rest)) => {
            let (at, path) = rest.split_once('/')?;
            let host = at.rsplit('@').next()?;
            return Some(format!("https://{host}/{path}"));
        }
        Some((_, rest)) => rest.split_once('/')?,
        None => address.split_once(':')?,
    };
    let host = host.rsplit('@').next()?;
    let known = host.contains('.') && !host.contains(':');
    known.then(|| format!("https://{host}/{}", path.trim_start_matches('/')))
}

#[cfg(test)]
#[path = "repo_look_tests.rs"]
mod tests;
