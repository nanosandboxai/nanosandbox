//! Saving a sandbox's clone, in a process of its own with limits on time and
//! memory ([`nanosb_platform::limited`]). A save that hits one failed like any
//! other: the clone is kept, with the reason.
//!
//! **A program that links this crate has to call [`run_if_asked`] first in its
//! `main`**: it is started again for each save, and that call does the work
//! then. Without it saves run in the program itself, without limits, and a
//! warning says so.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use nanosb_platform::beneath::{Dir, Kind};
use nanosb_platform::limited::{self, Limits, Stopped};
use serde::{Deserialize, Serialize};

use crate::project::{self, BaseMode};
use crate::user_repo::UserRepo;

/// The argument that makes one of our programs a worker.
const ASKED: &str = "internal-clone-worker";

/// The program to start; none until [`run_if_asked`] said that it is one.
static PROGRAM: OnceLock<PathBuf> = OnceLock::new();

/// Memory a worker may have. Files are read piece by piece; what counts is
/// git's index and the objects it compares.
const MEMORY: u64 = 4 << 30;

const LIMITS: Limits = Limits {
    time: Duration::from_secs(15 * 60),
    idle: Duration::from_secs(20),
    memory: MEMORY,
    output: 16 << 20,
    cut_output: false,
};

/// How long a worker waits when nothing in the clone explains why: its disk may
/// be a slow one.
const SLOW: Duration = Duration::from_secs(3 * 60);

/// A worker stops by itself so long before it would be stopped, and can say
/// what it saved.
const BEFORE: Duration = Duration::from_secs(60);

/// Whether the user lifted the limits ([`lift_limits`]).
static LIFTED: AtomicBool = AtomicBool::new(false);

/// When a worker is to end.
static UNTIL: OnceLock<Instant> = OnceLock::new();

/// Save without limits on size, memory and time from here on: the user asked
/// for it (`nanosb cleanup --clone <path> --no-limits`). It is still done in a
/// process of its own, and all checks stay.
pub fn lift_limits() {
    LIFTED.store(true, Ordering::Relaxed);
}

/// `most`, unless the limits are lifted.
pub(crate) fn up_to(most: u64) -> u64 {
    match LIFTED.load(Ordering::Relaxed) {
        true => u64::MAX / 2,
        false => most,
    }
}

/// `Err` once a worker has to come to its end.
pub(crate) fn in_time() -> Result<(), String> {
    match UNTIL.get() {
        Some(t) if Instant::now() >= *t => Err(over_a_limit("saving it took too long")),
        _ => Ok(()),
    }
}

/// `what` as a problem that [`lift_limits`] solves: the [`Answer`] of the job
/// that met it says so.
pub(crate) fn over_a_limit(what: impl std::fmt::Display) -> String {
    OVER.set(true);
    format!("{what} (over a limit)")
}

thread_local! {
    /// The job on this thread met a limit ([`Answer::over_a_limit`]).
    static OVER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// What kind of problem the job on this thread met first ([`Answer::kind`]).
    static KIND: std::cell::Cell<Option<Problem>> = const { std::cell::Cell::new(None) };
}

/// Whether work on this thread met a limit since the last call.
pub fn met_a_limit() -> bool {
    OVER.replace(false)
}

/// What kind of problem kept a clone: what helps against it is chosen by it,
/// never by the wording, which may hold the sandbox's file names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Problem {
    /// Its `.git`, or a repository in it, is not what git makes: no git runs.
    Untouchable,
    /// A content in Git LFS.
    Lfs,
    /// A pipe or a device where git reads a file.
    OddFile,
    /// A repository inside it with work of its own.
    Unpushed,
    /// Its history, or the project's, is not complete.
    Incomplete,
    /// A disk is full.
    NoSpace,
    /// The project can't be opened (moved, or gone).
    NoProject,
}

/// `what`, a problem of the kind `kind`: the first of a job says what helps.
pub(crate) fn problem(kind: Problem, what: impl std::fmt::Display) -> String {
    if KIND.get().is_none() {
        KIND.set(Some(kind));
    }
    what.to_string()
}

/// `why`, which `e` caused: a full disk is told by its kind.
pub(crate) fn io_problem(e: &std::io::Error, why: String) -> String {
    match e.kind() {
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => {
            problem(Problem::NoSpace, why)
        }
        _ => why,
    }
}

/// What a worker is asked.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Job {
    /// Save everything the clone holds.
    Save {
        source: PathBuf,
        clone: PathBuf,
        base: String,
        label: String,
        mode: BaseMode,
    },
    /// Save it while the clone lives on, its sandbox stopped.
    Suspend {
        source: PathBuf,
        clone: PathBuf,
        branch: String,
        nanosb_ref: String,
    },
    /// Save what is committed.
    Sync {
        source: PathBuf,
        clone: PathBuf,
        branch: String,
    },
    /// Bring the branch to the user's own of that name.
    Publish {
        source: PathBuf,
        clone: PathBuf,
        branch: String,
        /// Message, name and e-mail of a commit of what is not committed.
        commit: Option<(String, String, String)>,
        agreed: Option<crate::folder_repo::Agreed>,
        /// See [`project::publish_branch_after`].
        known: Option<String>,
    },
    /// See [`project::commit_files`].
    Commit {
        source: PathBuf,
        clone: PathBuf,
        branch: String,
        paths: Vec<Vec<u8>>,
        /// Message, name and e-mail.
        commit: (String, String, String),
    },
    /// See [`project::lfs_files`].
    LfsFiles {
        repo: PathBuf,
        branch: String,
        base: String,
    },
    /// Note what a folder of the user's is before a sandbox has it.
    Start { folder: PathBuf, tree: PathBuf },
    /// Take what a folder of the user's is on to a repository of the app's.
    Take(crate::folder_repo::Take),
}

/// What it answers.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Answer {
    pub notes: Vec<String>,
    /// Why not everything was saved.
    pub problems: Vec<String>,
    /// A limit was in the way: [`lift_limits`] gets further.
    #[serde(default)]
    pub over_a_limit: bool,
    /// The kind of the first problem, where it is known.
    #[serde(default)]
    pub kind: Option<Problem>,
}

impl From<Result<Vec<String>, String>> for Answer {
    fn from(r: Result<Vec<String>, String>) -> Self {
        match r {
            Ok(notes) => Self {
                notes,
                ..Self::default()
            },
            Err(e) => Self {
                problems: vec![e],
                ..Self::default()
            },
        }
    }
}

impl Answer {
    pub fn into_result(self) -> Result<Vec<String>, String> {
        if self.problems.is_empty() {
            Ok(self.notes)
        } else {
            Err(self.problems.join("; "))
        }
    }
}

/// A [`Job`] as it is sent.
#[derive(Debug, Serialize, Deserialize)]
struct Request {
    lifted: bool,
    job: Job,
}

/// What a request begins with, whatever follows: only a program that asks and
/// answers in the same way does it. The file of a running program may have been
/// replaced by an update.
#[derive(Debug, Serialize, Deserialize)]
struct Versioned<T> {
    version: String,
    #[serde(flatten)]
    rest: T,
}

const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "/1");

impl Job {
    fn clone_dir(&self) -> &Path {
        match self {
            Job::Save { clone, .. }
            | Job::Suspend { clone, .. }
            | Job::Sync { clone, .. }
            | Job::Publish { clone, .. }
            | Job::Commit { clone, .. } => clone,
            Job::LfsFiles { repo, .. } => repo,
            Job::Start { tree, .. } => tree,
            Job::Take(take) => &take.place.tree,
        }
    }

    fn do_it(self) -> Answer {
        OVER.set(false);
        KIND.set(None);
        let mut answer = self.do_it_here();
        answer.over_a_limit |= OVER.get();
        answer.kind = answer.kind.or(KIND.get());
        answer
    }

    fn do_it_here(self) -> Answer {
        match self {
            Job::Save {
                source,
                clone,
                base,
                label,
                mode,
            } => project::save_clone(&source, &clone, &base, &label, mode),
            Job::Suspend {
                source,
                clone,
                branch,
                nanosb_ref,
            } => project::commit_and_sync(&source, &clone, &branch, &nanosb_ref)
                .map(|()| Vec::new())
                .into(),
            Job::Sync {
                source,
                clone,
                branch,
            } => project::sync_here(&source, &clone, &branch).into(),
            Job::Commit {
                source,
                clone,
                branch,
                paths,
                commit: (message, name, email),
            } => UserRepo::of(&source, Some(&clone))
                .and_then(|source| {
                    project::commit_here(
                        &source,
                        &clone,
                        &branch,
                        &paths,
                        (&message, &name, &email),
                    )
                })
                .map(|id| id.into_iter().collect())
                .into(),
            Job::LfsFiles { repo, branch, base } => UserRepo::of(&repo, None)
                .and_then(|repo| crate::bring::lfs_files(&repo.open()?, &branch, &base))
                .into(),
            Job::Publish {
                source,
                clone,
                branch,
                commit,
                agreed,
                known,
            } => UserRepo::of(&source, Some(&clone))
                .and_then(|source| {
                    let commit = commit
                        .as_ref()
                        .map(|(m, n, e)| (m.as_str(), n.as_str(), e.as_str()));
                    project::publish_here(
                        &source,
                        &clone,
                        &branch,
                        commit,
                        known.as_deref(),
                        agreed.as_ref(),
                    )
                })
                .map(|tip| vec![tip])
                .into(),
            Job::Start { folder, tree } => crate::folder_repo::Start::here(&folder, &tree)
                .and_then(|s| serde_json::to_string(&s).map_err(|e| e.to_string()))
                .map(|s| vec![s])
                .into(),
            Job::Take(take) => take
                .here()
                .and_then(|t| serde_json::to_string(&t).map_err(|e| e.to_string()))
                .map(|t| vec![t])
                .into(),
        }
    }

    /// Have it done, in a worker where there is one.
    pub fn done(self) -> Answer {
        match PROGRAM.get() {
            Some(program) => {
                let lifted = LIFTED.load(Ordering::Relaxed);
                let limits = match lifted {
                    true => Limits {
                        time: Duration::from_secs(7 * 24 * 3600),
                        idle: SLOW,
                        memory: u64::MAX,
                        ..LIMITS
                    },
                    // Somebody waits for a sandbox to start.
                    // (No second, slower try either.)
                    false if matches!(self, Job::Start { .. }) => Limits {
                        time: Duration::from_secs(60),
                        idle: SLOW,
                        ..LIMITS
                    },
                    false => LIMITS,
                };
                let request = Versioned {
                    version: VERSION.to_string(),
                    rest: Request { lifted, job: self },
                };
                request.sent_to(program, limits)
            }
            None => {
                without_limits();
                self.do_it()
            }
        }
    }
}

/// Say once that saves have no limits here.
fn without_limits() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let what = "a sandbox's work is saved without limits on time and memory: call sandbox::clone_worker::run_if_asked() first in main()";
        tracing::warn!("{what}");
        if !cfg!(test) {
            eprintln!("warning: {what}");
        }
    });
}

impl Versioned<Request> {
    fn sent_to(&self, program: &Path, limits: Limits) -> Answer {
        let failed = |why: String| Answer {
            over_a_limit: OVER.get(),
            kind: KIND.get(),
            problems: vec![why],
            ..Answer::default()
        };
        OVER.set(false);
        KIND.set(None);
        let input = match serde_json::to_vec(self) {
            Ok(i) => i,
            Err(e) => return failed(format!("asking for its work to be saved: {e}")),
        };
        // Its copies go here, so that none stays when it is stopped.
        sweep(&std::env::temp_dir());
        let name = format!("{PLACE}{}-", std::process::id());
        let place = match tempfile::Builder::new().prefix(&name).tempdir() {
            Ok(p) => p,
            Err(e) => return failed(format!("a folder to work in: {e}")),
        };
        let mut cmd = std::process::Command::new(program);
        cmd.arg(ASKED);
        for name in ["TMPDIR", "TMP", "TEMP"] {
            cmd.env(name, place.path());
        }
        nanosb_platform::process::command_no_window(&mut cmd);
        nanosb_platform::process::no_inherited_fds(&mut cmd);
        let saving = Saving::of(self.rest.job.clone_dir());
        let start = std::time::SystemTime::now();
        match limited::run_in(cmd, input, limits, Some(place.path()), &saving.1) {
            Ok(done) => serde_json::from_slice(&done.stdout).unwrap_or_else(|_| {
                let said = String::from_utf8_lossy(&done.stderr);
                failed(format!(
                    "its work could not be read: {}",
                    said.lines().last().unwrap_or("no answer")
                ))
            }),
            Err(why) => {
                // A worker that was stopped may have been writing a ref.
                let locks = match why {
                    Stopped::Failed(_) => Vec::new(),
                    _ => free_locks(&self.rest.job, start),
                };
                let locks = match locks.is_empty() {
                    true => String::new(),
                    false => format!(
                        ". Git refuses those refs while these locks are there; delete them if no git of yours runs: {}",
                        locks.iter().map(|l| l.display().to_string()).collect::<Vec<_>>().join(", ")
                    ),
                };
                let mut answer = failed(match why {
                    // By what is there, not by the time alone.
                    Stopped::Idle => match odd_file(self.rest.job.clone_dir()) {
                        Some(file) => problem(
                            Problem::OddFile,
                            format!(
                                "{} in it is a pipe or a device, where git reads a file: it waited for something that never came",
                                file.display()
                            ),
                        ),
                        None if limits.idle < SLOW => {
                            let idle = SLOW;
                            return self.sent_to(program, Limits { idle, ..limits });
                        }
                        None => format!(
                            "its disk, or the project's, did not answer for {} s",
                            limits.idle.as_secs()
                        ),
                    },
                    Stopped::Asked => "saving it was stopped on request".to_string(),
                    Stopped::Time | Stopped::Memory | Stopped::Output => {
                        over_a_limit(format!("saving it was stopped: {why}"))
                    }
                    _ => format!("its work could not be read: {why}"),
                });
                if let Some(first) = answer.problems.first_mut() {
                    first.push_str(&locks);
                }
                answer
            }
        }
    }
}

/// What the folder of a worker is called, before the process id of its caller.
const PLACE: &str = "nanosb-work-";

/// Remove the folders in `temp` of callers that are gone (Windows, or a computer
/// that was switched off).
fn sweep(temp: &Path) {
    for entry in std::fs::read_dir(temp).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let pid = name
            .strip_prefix(PLACE)
            .and_then(|p| p.split('-').next()?.parse::<i32>().ok());
        if pid.is_some_and(|pid| !nanosb_platform::process::is_alive(pid)) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Remove the locks a worker that was stopped may have left in the user's
/// repository: git refuses a ref, or all of them, while one is there. Only one
/// that came during the save and holds what libgit2 writes there (an id),
/// under `refs/nanosb*`. Such a lock elsewhere (a branch the save wrote, or
/// `packed-refs.lock`, which a git of the user's may hold) is returned, to be
/// named.
///
/// Known limit: a `git update-ref` of the user's that writes an id into a lock
/// under `refs/nanosb*` while the save is stopped is taken for the worker's;
/// git then says that the ref changed meanwhile.
fn free_locks(job: &Job, since: std::time::SystemTime) -> Vec<PathBuf> {
    let source = match job {
        Job::Save { source, .. }
        | Job::Suspend { source, .. }
        | Job::Sync { source, .. }
        | Job::Publish { source, .. }
        | Job::Commit { source, .. } => source,
        Job::LfsFiles { .. } => return Vec::new(),
        // A folder a sandbox works in: its locks are left as they are.
        Job::Start { .. } | Job::Take(_) => return Vec::new(),
    };
    // The user's own repository: never a folder a sandbox works in.
    let Ok(repo) = crate::user_repo::UserRepo::of(source, None).and_then(|r| r.open()) else {
        return Vec::new();
    };
    let common = repo.commondir().to_path_buf();
    let ours = |path: &Path| {
        let meta = std::fs::symlink_metadata(path);
        let new = meta.is_ok_and(|m| m.is_file() && m.modified().is_ok_and(|t| t >= since));
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let id = |l: &str| l.len() >= 40 && l[..40].bytes().all(|b| b.is_ascii_hexdigit());
        new && !text.is_empty()
            && text
                .lines()
                .all(|l| l.starts_with('#') || l.starts_with('^') || id(l))
    };
    let mut todo = vec![common.join("refs")];
    let mut locks = vec![common.join("packed-refs.lock")];
    while let Some(dir) = todo.pop() {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = e.path();
            match e.file_type() {
                Ok(t) if t.is_dir() => todo.push(path),
                _ if path.extension().is_some_and(|x| x == "lock") => locks.push(path),
                _ => {}
            }
        }
    }
    let refs = common.join("refs");
    let mine = |p: &Path| {
        p.strip_prefix(&refs).is_ok_and(|r| {
            r.components()
                .next()
                .is_some_and(|c| c.as_os_str().to_string_lossy().starts_with("nanosb"))
        })
    };
    let mut left = Vec::new();
    for lock in locks.into_iter().filter(|l| ours(l)) {
        if mine(&lock) {
            let _ = std::fs::remove_file(lock);
        } else {
            left.push(lock);
        }
    }
    left
}

/// The clones whose workers run now, each with the flag that stops it.
static SAVING: Mutex<Vec<(PathBuf, Arc<AtomicBool>)>> = Mutex::new(Vec::new());

struct Saving(PathBuf, Arc<AtomicBool>);

impl Saving {
    fn all() -> std::sync::MutexGuard<'static, Vec<(PathBuf, Arc<AtomicBool>)>> {
        SAVING.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn of(clone: &Path) -> Self {
        let it = Self(clone.to_path_buf(), Arc::default());
        Self::all().push((it.0.clone(), it.1.clone()));
        it
    }
}

impl Drop for Saving {
    fn drop(&mut self) {
        Self::all().retain(|(_, flag)| !Arc::ptr_eq(flag, &self.1));
    }
}

/// Stop saving `clone`, or a repository in it, and wait until that ended: the
/// user chose to keep the clone as it is, or quits. What was saved stays saved;
/// the clone is complete. `false`: nothing was being saved.
pub fn stop_saving(clone: &Path) -> bool {
    let running = || {
        let all = Saving::all();
        let its = all.iter().filter(|(c, _)| c.starts_with(clone));
        its.map(|(_, flag)| flag.clone()).collect::<Vec<_>>()
    };
    let found = running();
    if found.is_empty() {
        return false;
    }
    // Until it has ended: a stop asked for ends a worker at once, and nothing
    // else may save that clone meanwhile. (A worker that a busy disk holds up
    // in the kernel is given some minutes.)
    let until = Instant::now() + Duration::from_secs(5 * 60);
    loop {
        // The next repository of several may have begun meanwhile.
        let now = running();
        if now.is_empty() || Instant::now() > until {
            return true;
        }
        now.iter()
            .for_each(|flag| flag.store(true, Ordering::SeqCst));
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A file that git opens by its name, wherever it is in the clone at `clone`,
/// and that is no file: whoever opens a pipe waits for ever.
fn odd_file(clone: &Path) -> Option<PathBuf> {
    let until = Instant::now() + Duration::from_secs(10);
    let root = Dir::open(clone).ok()?;
    let mut todo = vec![PathBuf::new()];
    while let Some(at) = todo.pop() {
        if Instant::now() > until {
            return None;
        }
        let Ok(dir) = root.walk(&at) else { continue };
        for name in dir.names_up_to(1_000_000).unwrap_or_default() {
            match dir.kind(&name) {
                Ok(Kind::Dir) if at.as_os_str().is_empty() && name == ".git" => {}
                Ok(Kind::Dir) => todo.push(at.join(name)),
                Ok(Kind::Other) if name == ".gitignore" || name == ".gitattributes" => {
                    return Some(at.join(name));
                }
                _ => {}
            }
        }
    }
    None
}

/// The answer to `input`, in the worker.
fn answer(input: &[u8]) -> Result<Answer, String> {
    #[derive(Deserialize)]
    struct Anything {}
    let asked: Versioned<Anything> = serde_json::from_slice(input).map_err(|e| e.to_string())?;
    if asked.version != VERSION {
        let mut out = Answer::default();
        out.problems.push(format!(
            "the program that saves it was replaced by another version while this one ran ({} and {VERSION}): restart it, then try again",
            asked.version
        ));
        return Ok(out);
    }
    let asked: Versioned<Request> = serde_json::from_slice(input).map_err(|e| e.to_string())?;
    match asked.rest.lifted {
        true => lift_limits(),
        false => {
            let _ = UNTIL.set(Instant::now() + (LIMITS.time - BEFORE));
        }
    }
    Ok(asked.rest.job.do_it())
}

/// Call this first in `main`. In a process started as a worker it does the
/// work and does not return. In any other it makes this program the one that is
/// started as a worker.
pub fn run_if_asked() {
    if std::env::args_os().nth(1).is_some_and(|a| a == ASKED) {
        let mut input = Vec::new();
        let done = std::io::Read::read_to_end(&mut std::io::stdin(), &mut input)
            .map_err(|e| e.to_string())
            .and_then(|_| answer(&input));
        match done {
            Ok(done) => {
                let answer = serde_json::to_vec(&done).unwrap_or_default();
                let written = std::io::Write::write_all(&mut std::io::stdout(), &answer);
                std::process::exit(i32::from(written.is_err()));
            }
            Err(e) => {
                eprintln!("{ASKED}: {e}");
                std::process::exit(2);
            }
        }
    }
    if let Ok(program) = std::env::current_exe() {
        use_program(program);
    }
}

/// Start `program`, which calls [`run_if_asked`], as the worker.
pub fn use_program(program: PathBuf) {
    let _ = PROGRAM.set(program);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A lock that a stopped worker left goes; one of the user's stays.
    #[test]
    fn locks_a_stopped_save_left_go() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(tmp.path()).unwrap();
        let git = repo.path().to_path_buf();
        let before = std::time::SystemTime::now() - Duration::from_secs(5);
        let id = format!("{}\n", "1".repeat(40));
        std::fs::create_dir_all(git.join("refs/nanosb")).unwrap();
        let ours = git.join("refs/nanosb/x.lock");
        let packed = git.join("packed-refs.lock");
        let users = git.join("refs/heads/main.lock");
        std::fs::write(&ours, &id).unwrap();
        std::fs::write(&packed, format!("# pack-refs\n{id}")).unwrap();
        std::fs::write(&users, "something else").unwrap();
        let old = git.join("refs/nanosb/old.lock");
        std::fs::write(&old, &id).unwrap();
        let file = std::fs::File::options().write(true).open(&old).unwrap();
        file.set_modified(before - Duration::from_secs(60)).unwrap();
        let job = Job::Sync {
            source: tmp.path().to_path_buf(),
            clone: tmp.path().join("clone"),
            branch: "b".into(),
        };
        // One on a branch of the user's that looks the worker's: named.
        let branch = git.join("refs/heads/feature.lock");
        std::fs::write(&branch, &id).unwrap();
        let named = free_locks(&job, before);
        assert_eq!(named.len(), 2, "{named:?}");
        assert!(named.contains(&branch) && named.contains(&packed));
        assert!(!ours.exists());
        assert!(users.exists() && old.exists() && branch.exists() && packed.exists());
    }
}
