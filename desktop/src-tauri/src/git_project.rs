//! The app's own copy of a repository that is used by its Git address, in
//! `$NANOSB_HOME/projects/<name>`, one for each address: each sandbox works in a clone
//! of it, its work comes back to it, and Create PR pushes from it. (Earlier versions
//! could have several beside each other, in `<name>/<repository>`.)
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

/// The copies of the project at `dir`, each with its folder in it.
fn copies_in(dir: &Path) -> Vec<(String, PathBuf)> {
    if dir.join(".git").exists() {
        return vec![(String::new(), dir.to_path_buf())];
    }
    let list = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let mut all: Vec<_> = list
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .filter(|(name, path)| !name.starts_with('.') && path.join(".git").exists())
        .collect();
    all.sort();
    all
}

/// Every copy the app has, with the address it came from.
pub fn copies(home: &Path) -> Vec<(String, PathBuf)> {
    let list = std::fs::read_dir(projects_root(home));
    let dirs = list.into_iter().flatten().flatten().map(|e| e.path());
    let whole = dirs.filter(|d| {
        // (A draft is no copy yet.)
        d.file_name()
            .is_some_and(|n| !n.to_string_lossy().starts_with('.'))
    });
    let mut all: Vec<_> = whole
        .flat_map(|d| copies_in(&d))
        .filter_map(|(_, copy)| Some((address_of(&copy)?, copy)))
        .collect();
    all.sort_by(|a, b| a.1.cmp(&b.1));
    all
}

/// The one of `copies` that came from `address`.
pub fn among<'a>(copies: &'a [(String, PathBuf)], address: &str) -> Option<&'a Path> {
    let one = copies.iter().find(|(from, _)| same(from, address));
    one.map(|(_, copy)| copy.as_path())
}

/// The addresses of the copies at `dir`; none for a folder of the person's own.
pub fn addresses(home: &Path, dir: &Path) -> Vec<String> {
    if !is_copy(home, dir) {
        return Vec::new();
    }
    let all = copies_in(dir).into_iter();
    all.filter_map(|(_, copy)| address_of(&copy)).collect()
}

/// Held while the copies on disk change: two at once would find each other's locks.
fn alone() -> std::sync::MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(|p| p.into_inner())
}

/// A copy that was made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct CopiedProject {
    pub path: String,
    /// The repository has submodules, which are not in the copy.
    pub submodules: bool,
}

/// The user's own git, which never asks for anything.
pub(crate) struct UserGit<'a> {
    tools: &'a Tools,
    /// The kinds of address it may use, as `GIT_ALLOW_PROTOCOL` has them.
    protocols: &'a str,
    /// How long it waits for a server that says nothing.
    idle: Duration,
    /// Without the user's settings and sign-ins: as anyone else would ask.
    stranger: bool,
}

impl<'a> UserGit<'a> {
    pub(crate) fn new(tools: &'a Tools, protocols: &'a str) -> Self {
        // (A server can take its time before it sends anything.)
        let idle = Duration::from_secs(120);
        Self {
            tools,
            protocols,
            idle,
            stranger: false,
        }
    }

    /// For a question that someone waits for.
    pub(crate) fn soon(self) -> Self {
        let idle = Duration::from_secs(20);
        Self { idle, ..self }
    }

    /// Without the user's settings and sign-ins.
    pub(crate) fn anonymous(self) -> Self {
        Self {
            stranger: true,
            ..self
        }
    }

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
        if self.stranger {
            // (`.netrc` is looked for in the home folder.)
            cmd.env("HOME", dir)
                .env("GIT_CONFIG_GLOBAL", null_file())
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env_remove("GIT_CONFIG_COUNT")
                .env_remove("GIT_CONFIG_PARAMETERS")
                .env_remove("GIT_ASKPASS")
                .env_remove("SSH_ASKPASS")
                .args(["-c", "credential.helper="]);
        }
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

    pub(crate) fn run(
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
            idle: self.idle,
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

/// The file that is always empty.
fn null_file() -> &'static str {
    if cfg!(windows) {
        "NUL"
    } else {
        "/dev/null"
    }
}

/// Why git could not reach or read `address`, for people.
pub(crate) fn why(address: &str, stderr: &str) -> String {
    let said = |what: &[&str]| what.iter().any(|w| stderr.contains(w));
    let host = host_of(address);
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
pub(crate) fn host_of(address: &str) -> &str {
    let rest = address.split_once("://").map_or(address, |(_, r)| r);
    let rest = rest.split('/').next().unwrap_or(rest);
    let rest = rest.rsplit('@').next().unwrap_or(rest);
    rest.split(':').next().unwrap_or(rest)
}

pub(crate) fn stopped(address: &str, why: &Stopped) -> String {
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
pub fn same(a: &str, b: &str) -> bool {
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

/// Copy the repository at `address` to `$NANOSB_HOME/projects/<its name>`; `None` when
/// `stop` was set. The copy of it that is there already is used again.
pub fn copy(
    home: &Path,
    address: &str,
    tools: &Tools,
    stop: &AtomicBool,
    told: impl FnMut(CopyProgress) + Send + 'static,
) -> Result<Option<CopiedProject>, ApiError> {
    use crate::validation::{self as v, field_error};
    let address = address.trim();
    field_error("Address", v::git_address(address))?;
    let dir = copy_with(home, address, tools, "https:ssh", stop, told)?;
    Ok(dir.map(|dir| CopiedProject {
        submodules: dir.join(".gitmodules").is_file(),
        path: dir.to_string_lossy().into_owned(),
    }))
}

fn copy_with(
    home: &Path,
    address: &str,
    tools: &Tools,
    protocols: &str,
    stop: &AtomicBool,
    told: impl FnMut(CopyProgress) + Send + 'static,
) -> Result<Option<PathBuf>, ApiError> {
    let git = UserGit::new(tools, protocols);
    let there = || among(&copies(home), address).map(Path::to_path_buf);
    if let Some(dir) = there() {
        return Ok(Some(dir));
    }
    let root = projects_root(home);
    let failed = |e: std::io::Error| ApiError::internal(format!("{}: {e}", root.display()));
    std::fs::create_dir_all(&root).map_err(failed)?;
    let Some(draft) = draft_of(&git, &root, address, stop, told)? else {
        return Ok(None);
    };
    let _alone = alone();
    // (Another launch may have made it meanwhile.)
    if let Some(dir) = there() {
        let _ = std::fs::remove_dir_all(&draft);
        return Ok(Some(dir));
    }
    let dir = free_folder(&root, address);
    let placed = std::fs::rename(&draft, &dir).map_err(failed);
    if placed.is_err() {
        let _ = std::fs::remove_dir_all(&draft);
    }
    placed.map(|()| Some(dir))
}

/// A folder in `root` for the repository at `address`, called like it, with a number
/// when another one has that name.
fn free_folder(root: &Path, address: &str) -> PathBuf {
    let last = address.trim_end_matches('/').rsplit(['/', ':']).next();
    let last = last.map(|l| l.strip_suffix(".git").unwrap_or(l));
    let fits = |l: &&str| !l.is_empty() && crate::validation::name(l).is_ok();
    let name = last.filter(fits).unwrap_or("repository");
    let more = (2..).map(|n| root.join(format!("{name}-{n}")));
    let mut all = std::iter::once(root.join(name)).chain(more);
    all.find(|d| d.symlink_metadata().is_err())
        .unwrap_or_else(|| root.join(name))
}

/// A name in `root` for what isn't whole yet: no project, whenever it is cut short.
fn draft_in(root: &Path) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    root.join(format!(".new-{}-{number}", std::process::id()))
}

/// A whole copy under a draft name in `root`; `None` when `stop` was set.
fn draft_of(
    git: &UserGit<'_>,
    root: &Path,
    address: &str,
    stop: &AtomicBool,
    told: impl FnMut(CopyProgress) + Send + 'static,
) -> Result<Option<PathBuf>, ApiError> {
    let draft = draft_in(root);
    let mut args: Vec<&OsStr> = [
        "clone",
        "--progress",
        "--origin=origin",
        "--no-recurse-submodules",
    ]
    .map(OsStr::new)
    .to_vec();
    args.extend([OsStr::new("--"), OsStr::new(address), draft.as_os_str()]);
    let result = match git.run(root, &args, Some(&draft), stop, told) {
        Err(Stopped::Asked) => Ok(None),
        Err(e) => Err(conflict(stopped(address, &e))),
        Ok(done) if !done.status.success() => {
            let stderr = String::from_utf8_lossy(&done.stderr);
            Err(conflict(why(address, &stderr)))
        }
        Ok(_) => match UserRepo::of(&draft, None).and_then(|r| r.open()) {
            Ok(repo) if repo.head().is_ok_and(|h| h.is_branch()) => Ok(Some(draft.clone())),
            Ok(_) => Err(conflict("The repository has no commits yet")),
            Err(e) => Err(ApiError::internal(format!("the copy can't be read: {e}"))),
        },
    };
    if !matches!(result, Ok(Some(_))) {
        let _ = std::fs::remove_dir_all(&draft);
    }
    result
}

/// Bring every copy of the project at `dir` to the newest state of its branch.
/// What the person is told of those that stay as they are.
pub fn update(dir: &Path, tools: &Tools) -> Vec<String> {
    let copies = copies_in(dir).into_iter();
    copies
        .filter_map(|(_, copy)| {
            let why = update_with(&copy, tools, "https:ssh").err()?;
            Some(not_updated(&copy, &why))
        })
        .collect()
}

fn update_with(dir: &Path, tools: &Tools, protocols: &str) -> Result<(), String> {
    let _alone = alone();
    let git = UserGit::new(tools, protocols);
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
fn not_updated(dir: &Path, why: &str) -> String {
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
