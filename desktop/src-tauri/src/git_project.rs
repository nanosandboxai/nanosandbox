//! A project made from a Git address: the app's own copy of the repository, in
//! `$NANOSB_HOME/projects/<name>`. From there it is a project like any other:
//! each sandbox works in a clone of it, and Create PR pushes from it.
//!
//! The user's own git copies and updates it, with their SSH keys and saved
//! sign-ins, and never asks for anything ([`UserGit`]). The copy is never a
//! sandbox's workspace itself ([`COPY_ONLY_CLONED`]): an agent that could write
//! its `.git` could have the user's git run programs.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use nanosb_host::gitcmd::{as_the_user_in, UserRepo};
use nanosb_platform::limited::{self, Done, Limits, Stopped};
use serde::Serialize;
use ts_rs::TS;

use crate::commands::projects_cmd::{ago, now_ms};
use crate::error::{ApiError, ApiErrorCode};
use crate::pull_request::{without_secrets, Tools};

/// Why a sandbox can't work in the app's copy itself.
pub const COPY_ONLY_CLONED: &str =
    "This project is the app's copy of a Git repository — choose Git repo";

/// Where the copies are.
pub fn projects_root(home: &Path) -> PathBuf {
    home.join("projects")
}

/// Whether `path` is one of the app's copies.
pub fn is_copy(home: &Path, path: &Path) -> bool {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let root = real(&projects_root(home));
    let path = real(path);
    path != root && path.starts_with(&root)
}

/// How far a copy is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct CopyProgress {
    /// What it does now, for people.
    pub step: String,
    /// Of this step; `None` while git gives none.
    pub percent: Option<u32>,
}

/// What git's progress line says.
fn progress(line: &str) -> Option<CopyProgress> {
    let line = line.trim();
    let (what, rest) = line
        .strip_prefix("remote:")
        .map_or(line, str::trim)
        .split_once(':')?;
    let step = match what {
        "Enumerating objects" | "Counting objects" | "Compressing objects" => {
            "Waiting for the server"
        }
        "Receiving objects" => "Copying the repository",
        "Resolving deltas" => "Unpacking",
        "Updating files" | "Filtering content" => "Writing the files",
        _ => return None,
    };
    let percent = rest
        .split_once('%')
        .and_then(|(n, _)| n.trim().parse().ok());
    Some(CopyProgress {
        step: step.into(),
        percent,
    })
}

/// A copy that was made and is a project now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct CopiedProject {
    pub path: String,
    /// The repository has submodules, which are not in the copy.
    pub submodules: bool,
}

/// The user's own git, which never asks for anything.
struct UserGit<'a> {
    tools: &'a Tools,
    /// The kinds of address it may use, as `GIT_ALLOW_PROTOCOL` has them.
    protocols: &'a str,
}

impl UserGit<'_> {
    fn command(&self, dir: &Path) -> Command {
        let mut cmd = as_the_user_in("git", dir);
        if let Some(path) = &self.tools.path {
            cmd.env("PATH", path);
        }
        cmd.env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", self.protocols)
            // Its messages are read here.
            .env("LC_ALL", "C")
            .env("LANGUAGE", "C")
            // No program of the copy's own runs.
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
            ]);
        cmd
    }

    /// The SSH program with "never ask" added, for a git that starts one.
    fn quiet_ssh(&self, dir: &Path) -> Option<String> {
        let set = std::env::var("GIT_SSH_COMMAND").ok().or_else(|| {
            let out = self
                .command(dir)
                .args(["config", "--get", "core.sshCommand"])
                .output()
                .ok()?;
            let text = String::from_utf8(out.stdout).ok()?;
            (out.status.success() && !text.trim().is_empty()).then(|| text.trim().to_string())
        });
        if set.is_none() && std::env::var_os("GIT_SSH").is_some() {
            return None;
        }
        let ssh = set.unwrap_or_else(|| "ssh".into());
        // (Another program, such as plink, has other options.)
        let program = ssh.split_whitespace().next()?.trim_matches(['"', '\'']);
        let name = Path::new(program).file_stem().and_then(OsStr::to_str)?;
        (name == "ssh").then(|| format!("{ssh} -o BatchMode=yes"))
    }

    fn run(
        &self,
        dir: &Path,
        args: &[&OsStr],
        scratch: Option<&Path>,
        stop: &AtomicBool,
        mut told: impl FnMut(CopyProgress) + Send + 'static,
    ) -> Result<Done, Stopped> {
        let mut cmd = self.command(dir);
        if let Some(ssh) = self.quiet_ssh(dir) {
            cmd.env("GIT_SSH_COMMAND", ssh);
        }
        cmd.args(args);
        let limits = Limits {
            time: Duration::from_secs(2 * 60 * 60),
            // (A server can take its time before it sends anything.)
            idle: Duration::from_secs(120),
            memory: 4 << 30,
            output: 1 << 20,
            cut_output: false,
        };
        let mut line = Vec::new();
        let mut last = None;
        limited::run_told(cmd, limits, scratch, stop, move |bytes| {
            for b in bytes {
                match b {
                    b'\r' | b'\n' => {
                        let now = progress(&String::from_utf8_lossy(&line));
                        line.clear();
                        if now.is_some() && now != last {
                            last.clone_from(&now);
                            now.into_iter().for_each(&mut told);
                        }
                    }
                    _ if line.len() < 4096 => line.push(*b),
                    _ => {}
                }
            }
        })
    }
}

/// Why git could not reach or read `address`, for people.
fn why(address: &str, stderr: &str) -> String {
    let said = |what: &[&str]| what.iter().any(|w| stderr.contains(w));
    let host = host_of(address);
    if said(&["Remote branch"]) && said(&["not found"]) {
        return "The repository has no such branch".into();
    }
    if said(&["Host key verification failed"]) {
        return format!("This computer doesn't know {host} yet. Connect to it once in a terminal (ssh -T git@{host}) and check its key");
    }
    if said(&[
        "could not read Username",
        "could not read Password",
        "Authentication failed",
        "Permission denied",
        "The requested URL returned error: 401",
        "The requested URL returned error: 403",
        "Access denied",
    ]) {
        return format!("{host} wants a sign-in, or doesn't let you read this repository. The app uses the Git sign-in of this computer: check that git clone works in a terminal");
    }
    if said(&[
        "Could not resolve host",
        "Couldn't connect",
        "Failed to connect",
        "Connection refused",
        "Connection timed out",
        "Operation timed out",
        "Network is unreachable",
        "No route to host",
    ]) {
        return format!("{host} can't be reached");
    }
    if said(&[
        "not found",
        "does not exist",
        "does not appear to be a git repository",
        "could not be found",
    ]) {
        return format!(
            "{host} has no repository at this address, or your Git sign-in can't see it"
        );
    }
    let last = stderr
        .split(['\r', '\n'])
        .map(str::trim)
        .rfind(|l| l.starts_with("fatal:") || l.starts_with("error:"));
    let last = last.unwrap_or("git gave no reason");
    last.replace(address, &without_secrets(address))
}

/// The server's name in an address that passed [`crate::validation::git_address`].
fn host_of(address: &str) -> &str {
    let rest = address.split_once("://").map_or(address, |(_, r)| r);
    let rest = rest.split('/').next().unwrap_or(rest);
    let rest = rest.rsplit('@').next().unwrap_or(rest);
    rest.split(':').next().unwrap_or(rest)
}

fn stopped(address: &str, why: &Stopped) -> String {
    match why {
        Stopped::Failed(e) if e.kind() == std::io::ErrorKind::NotFound => {
            "Git isn't installed on this computer".into()
        }
        Stopped::Idle | Stopped::Time => format!("{} doesn't answer", host_of(address)),
        other => format!("git: {other}"),
    }
}

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

/// The same repository, as far as the addresses say.
fn same(a: &str, b: &str) -> bool {
    let bare = |s: &str| {
        let s = s.trim().trim_end_matches('/');
        s.strip_suffix(".git").unwrap_or(s).to_string()
    };
    bare(a) == bare(b)
}

/// The address the copy at `dir` came from.
pub fn address_of(dir: &Path) -> Option<String> {
    let repo = UserRepo::of(dir, None).ok()?.open().ok()?;
    let origin = repo.find_remote("origin").ok()?;
    origin.url().ok().map(str::to_string)
}

/// What to copy.
#[derive(Debug, Clone)]
pub struct Wanted {
    pub address: String,
    pub name: String,
    /// `None`: the server's default one.
    pub branch: Option<String>,
}

/// Copy the repository to `$NANOSB_HOME/projects/<name>`; `None` when `stop`
/// was set. A copy of the same repository that is there already is used again.
pub fn copy(
    home: &Path,
    wanted: &Wanted,
    tools: &Tools,
    stop: &AtomicBool,
    told: impl FnMut(CopyProgress) + Send + 'static,
) -> Result<Option<PathBuf>, ApiError> {
    use crate::validation::{self as v, field_error};
    field_error("Address", v::git_address(&wanted.address))?;
    field_error("Name", v::name(&wanted.name))?;
    if let Some(b) = &wanted.branch {
        field_error("Branch", v::branch(b))?;
    }
    copy_with(home, wanted, tools, "https:ssh", stop, told)
}

fn copy_with(
    home: &Path,
    wanted: &Wanted,
    tools: &Tools,
    protocols: &str,
    stop: &AtomicBool,
    told: impl FnMut(CopyProgress) + Send + 'static,
) -> Result<Option<PathBuf>, ApiError> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let git = UserGit { tools, protocols };
    let (address, name) = (wanted.address.trim(), wanted.name.trim());
    if name.is_empty() {
        return Err(conflict("Name: Enter a name"));
    }
    let root = projects_root(home);
    let failed = |e: std::io::Error| ApiError::internal(format!("{}: {e}", root.display()));
    std::fs::create_dir_all(&root).map_err(failed)?;
    let dir = root.join(name);
    let there = || conflict(format!("Name: A project named {name} exists already"));
    if dir.exists() {
        let known = address_of(&dir).is_some_and(|a| same(&a, address));
        let on = crate::commands::project::current_branch_of_project(&dir);
        if known
            && wanted
                .branch
                .as_deref()
                .is_none_or(|b| on.as_deref() == Some(b))
        {
            return Ok(Some(dir));
        }
        return Err(there());
    }
    // Made beside it and moved there whole: what is stopped halfway is no project.
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let draft = root.join(format!(".new-{}-{number}", std::process::id()));
    let mut args: Vec<&OsStr> = [
        "clone",
        "--progress",
        "--origin=origin",
        "--no-recurse-submodules",
    ]
    .map(OsStr::new)
    .to_vec();
    if let Some(branch) = &wanted.branch {
        args.extend([OsStr::new("--branch"), OsStr::new(branch.as_str())]);
    }
    args.extend([OsStr::new("--"), OsStr::new(address), draft.as_os_str()]);
    let done = git.run(&root, &args, Some(&draft), stop, told);
    let result = match done {
        Err(Stopped::Asked) => Ok(None),
        Err(e) => Err(conflict(stopped(address, &e))),
        Ok(done) if !done.status.success() => {
            let stderr = String::from_utf8_lossy(&done.stderr);
            Err(conflict(why(address, &stderr)))
        }
        Ok(_) => match UserRepo::of(&draft, None).and_then(|r| r.open()) {
            Ok(repo) if repo.head().is_ok_and(|h| h.is_branch()) => match dir.exists() {
                true => Err(there()),
                false => std::fs::rename(&draft, &dir)
                    .map(|()| Some(dir))
                    .map_err(failed),
            },
            Ok(repo) if repo.head().is_ok() => Err(conflict("Branch: That is a tag, not a branch")),
            Ok(_) => Err(conflict("The repository has no commits yet")),
            Err(e) => Err(ApiError::internal(format!("the copy can't be read: {e}"))),
        },
    };
    if !matches!(result, Ok(Some(_))) {
        let _ = std::fs::remove_dir_all(&draft);
    }
    result
}

/// Bring the copy at `dir` to the newest state of the branch it is on. `Err`
/// says why it stays as it is.
pub fn update(dir: &Path, tools: &Tools) -> Result<(), String> {
    update_with(dir, tools, "https:ssh")
}

fn update_with(dir: &Path, tools: &Tools, protocols: &str) -> Result<(), String> {
    /// Two at once would find each other's locks.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|p| p.into_inner());
    let git = UserGit { tools, protocols };
    let address = address_of(dir).ok_or("it has no address any more")?;
    let run = |args: &[&str]| {
        let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        let done = git
            .run(dir, &args, None, &AtomicBool::new(false), |_| {})
            .map_err(|e| stopped(&address, &e))?;
        let stderr = String::from_utf8_lossy(&done.stderr).into_owned();
        Ok::<_, String>((done.status.success(), stderr))
    };
    let (fetched, stderr) = run(&["fetch", "--prune", "--no-recurse-submodules", "origin"])?;
    if !fetched {
        return Err(why(&address, &stderr));
    }
    let (moved, stderr) = run(&["merge", "--ff-only", "--quiet", "@{upstream}"])?;
    match moved {
        true => Ok(()),
        false if stderr.contains("upstream") || stderr.contains("not something we can merge") => {
            Err("its branch isn't on the server any more".into())
        }
        false => Err("its copy on this computer has changes of its own".into()),
    }
}

/// What the person is told when [`update`] did not work.
pub fn not_updated(dir: &Path, why: &str) -> String {
    let name = crate::commands::project::project_name(&dir.to_string_lossy());
    let last = UserRepo::of(dir, None)
        .and_then(|r| r.open())
        .ok()
        .and_then(|repo| {
            let at = repo.head().ok()?.peel_to_commit().ok()?.time().seconds();
            u64::try_from(at).ok()
        });
    let age = last.map_or(String::new(), |at| {
        format!(" (last commit {})", ago(now_ms(), at * 1000))
    });
    format!("{name} could not be updated: {why}. The sandbox starts from the copy on this computer{age}.")
}

#[cfg(test)]
#[path = "git_project_tests.rs"]
mod tests;
