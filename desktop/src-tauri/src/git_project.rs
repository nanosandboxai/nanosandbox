//! A project made from a Git address: the app's own copy of the repository, in
//! `$NANOSB_HOME/projects/<name>`. From there it is a project like any other:
//! each sandbox works in a clone of it, and Create PR pushes from it.
//!
//! A project can have several: `<name>` is then a folder with a copy in each
//! `<name>/<repository>`, and a sandbox gets a clone of every one, as for any folder
//! with several repositories. A sandbox keeps the ones that it started with.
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

/// Most repositories of one project.
pub const MAX_REPOSITORIES: usize = 10;

/// A repository the app copied for a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ProjectSource {
    /// Its folder in the project; `""` when the project is this one repository.
    pub folder: String,
    pub address: String,
    pub branch: Option<String>,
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

/// The repositories of the project at `dir`; none for a folder of the person's own.
pub fn sources(home: &Path, dir: &Path) -> Vec<ProjectSource> {
    if !is_copy(home, dir) {
        return Vec::new();
    }
    let source = |(folder, copy): (String, PathBuf)| ProjectSource {
        folder,
        address: address_of(&copy).unwrap_or_default(),
        branch: crate::commands::project::current_branch_of_project(&copy),
    };
    copies_in(dir).into_iter().map(source).collect()
}

/// Held while the copies on disk change: two at once would find each other's locks.
fn alone() -> std::sync::MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(|p| p.into_inner())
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
    /// The project that gets it, where `name` is its folder. `None`: a project of
    /// its own, called `name`.
    pub project: Option<PathBuf>,
}

/// Copy the repository to `$NANOSB_HOME/projects/<name>`, or into
/// [`Wanted::project`]; the project, or `None` when `stop` was set. A copy of the
/// same repository that is there already is used again.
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
    let git = UserGit { tools, protocols };
    let (address, name) = (wanted.address.trim(), wanted.name.trim());
    if name.is_empty() {
        return Err(conflict("Name: Enter a name"));
    }
    let root = projects_root(home);
    let failed = |e: std::io::Error| ApiError::internal(format!("{}: {e}", root.display()));
    std::fs::create_dir_all(&root).map_err(failed)?;
    if let Some(project) = &wanted.project {
        let wanted = Wanted {
            address: address.into(),
            name: name.into(),
            ..wanted.clone()
        };
        can_get(home, project, &wanted)?;
        let Some(draft) = draft_of(&git, &root, address, &wanted.branch, stop, told)? else {
            return Ok(None);
        };
        let placed = put_into(home, project, &wanted, &draft);
        if placed.is_err() {
            let _ = std::fs::remove_dir_all(&draft);
        }
        return placed.map(|()| Some(project.clone()));
    }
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
    let Some(draft) = draft_of(&git, &root, address, &wanted.branch, stop, told)? else {
        return Ok(None);
    };
    let placed = match dir.exists() {
        true => Err(there()),
        false => std::fs::rename(&draft, &dir).map_err(failed),
    };
    if placed.is_err() {
        let _ = std::fs::remove_dir_all(&draft);
    }
    placed.map(|()| Some(dir))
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
    branch: &Option<String>,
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
    if let Some(branch) = branch {
        args.extend([OsStr::new("--branch"), OsStr::new(branch.as_str())]);
    }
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

/// The clones of the project at `dir` that sandboxes have.
fn clones_of(dir: &Path) -> Vec<PathBuf> {
    let real = sandbox::project::real_path(dir);
    let all = sandbox::project::clones_dirs(&real).into_iter();
    all.flat_map(|d| sandbox::project::clones_in(&d).unwrap_or_default())
        .collect()
}

/// The folder a project's only repository gets when another one joins it.
fn own_folder(dir: &Path) -> String {
    let address = address_of(dir).unwrap_or_default();
    let last = address.trim_end_matches('/').rsplit(['/', ':']).next();
    let last = last.map(|l| l.strip_suffix(".git").unwrap_or(l));
    let fits = |l: &&str| !l.is_empty() && crate::validation::name(l).is_ok();
    last.filter(fits).map_or_else(
        || crate::commands::project::project_name(&dir.to_string_lossy()),
        str::to_string,
    )
}

/// Whether the project at `dir` can get the repository `wanted`.
fn can_get(home: &Path, dir: &Path, wanted: &Wanted) -> Result<(), ApiError> {
    let root = sandbox::project::real_path(&projects_root(home));
    if sandbox::project::real_path(dir).parent() != Some(&root) {
        return Err(conflict(
            "Only a project made from a Git repository can get another one",
        ));
    }
    let now = sources(home, dir);
    if now.is_empty() {
        return Err(conflict("The project's folder is gone"));
    }
    if now.len() >= MAX_REPOSITORIES {
        let most = format!("A project has at most {MAX_REPOSITORIES} repositories");
        return Err(conflict(most));
    }
    let has = |s: &ProjectSource| {
        same(&s.address, &wanted.address) && (wanted.branch.is_none() || wanted.branch == s.branch)
    };
    if now.iter().any(has) {
        return Err(conflict("Address: The project has this repository already"));
    }
    let single = now[0].folder.is_empty();
    let taken = match single {
        true => own_folder(dir).eq_ignore_ascii_case(&wanted.name),
        false => dir.join(&wanted.name).exists(),
    };
    if taken {
        let other = format!(
            "Name: The project has a repository in {} already",
            wanted.name
        );
        return Err(conflict(other));
    }
    // Its sandboxes save their work to a repository right in the project's folder.
    if single && !clones_of(dir).is_empty() {
        return Err(conflict("Sandboxes still work in this project's one repository, which has to move into a folder of its own. Remove them first, or add the repositories as a new project"));
    }
    Ok(())
}

/// Make the whole copy `draft` one of the project's at `dir`.
fn put_into(home: &Path, dir: &Path, wanted: &Wanted, draft: &Path) -> Result<(), ApiError> {
    let _alone = alone();
    // (It may have changed during the copy.)
    can_get(home, dir, wanted)?;
    let failed = |e: std::io::Error| ApiError::internal(format!("{}: {e}", dir.display()));
    if !dir.join(".git").exists() {
        return std::fs::rename(draft, dir.join(&wanted.name)).map_err(failed);
    }
    let both = draft_in(&projects_root(home));
    let own = both.join(own_folder(dir));
    let new = both.join(&wanted.name);
    std::fs::create_dir(&both).map_err(failed)?;
    let moved = std::fs::rename(draft, &new)
        .and_then(|()| std::fs::rename(dir, &own))
        .and_then(|()| {
            std::fs::rename(&both, dir).inspect_err(|_| {
                let _ = std::fs::rename(&own, dir);
            })
        });
    if moved.is_err() {
        // Only what was copied now, and never the project's own.
        let _ = std::fs::remove_dir_all(&new);
        let _ = std::fs::remove_dir(&both);
    }
    moved.map_err(failed)
}

/// Whether the copy at `dir` has work that its server doesn't: changed files, or
/// commits of a branch, a stash or a sandbox (not of a tag alone).
fn has_own_work(dir: &Path, tools: &Tools) -> Result<bool, String> {
    let git = UserGit {
        tools,
        protocols: "",
    };
    let says = |args: &[&str]| {
        let out = git.command(dir).args(args).output();
        let out = out.map_err(|e| e.to_string())?;
        match out.status.success() {
            true => Ok(!out.stdout.is_empty()),
            false => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
        }
    };
    let commits = [
        "rev-list",
        "-n1",
        "--exclude=refs/tags/*",
        "--all",
        "--not",
        "--remotes",
    ];
    Ok(says(&["status", "--porcelain"])? || says(&commits)?)
}

/// Take the repository in `folder` out of the project at `dir`, and delete its copy.
pub fn remove(home: &Path, dir: &Path, folder: &str, tools: &Tools) -> Result<(), ApiError> {
    let _alone = alone();
    let now = sources(home, dir);
    if folder.is_empty() || !now.iter().any(|s| s.folder == folder) {
        return Err(conflict("The project has no such repository"));
    }
    if now.len() == 1 {
        return Err(conflict(
            "It is the project's only repository. Remove the project from the list instead",
        ));
    }
    if clones_of(dir).iter().any(|c| c.join(folder).exists()) {
        return Err(conflict(format!(
            "A sandbox still works in {folder}. Remove that sandbox first"
        )));
    }
    let copy = dir.join(folder);
    let own = has_own_work(&copy, tools)
        .map_err(|e| conflict(format!("{folder} was kept, because it can't be read: {e}")))?;
    if own {
        return Err(conflict(format!(
            "{folder} has work that is only on this computer. Push it first, for example with Create PR"
        )));
    }
    let failed = |e: std::io::Error| ApiError::internal(format!("{}: {e}", copy.display()));
    let old = draft_in(&projects_root(home));
    std::fs::rename(&copy, &old).map_err(failed)?;
    std::fs::remove_dir_all(&old).map_err(failed)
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
