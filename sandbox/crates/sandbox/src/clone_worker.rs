//! Work on what a sandbox wrote in its clone, in a process of its own.
//!
//! A clone can hold what no git makes: a pipe where a file should be, a file
//! of terabytes with nothing in it, objects that grow a thousandfold when they
//! are read, packs that change while they are read. Any of those would hang or
//! end the program that opens them. So the program starts itself again for
//! each save ([`run_if_asked`]), with limits on time and memory
//! ([`nanosb_platform::limited`]), and a save that hits one failed like any
//! other: the clone is kept, with the reason.
//!
//! A program that links this crate and does not call [`run_if_asked`] first
//! thing in its `main` (an embedder, a unit test) does the work itself, without
//! the limits: there is no program to start.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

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
}

impl From<Result<Vec<String>, String>> for Answer {
    fn from(r: Result<Vec<String>, String>) -> Self {
        match r {
            Ok(notes) => Self {
                notes,
                problems: Vec::new(),
            },
            Err(e) => Self {
                notes: Vec::new(),
                problems: vec![e],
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

impl Job {
    fn do_it(self) -> Answer {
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
            Job::Publish {
                source,
                clone,
                branch,
                commit,
                agreed,
            } => UserRepo::of(&source, Some(&clone))
                .and_then(|source| {
                    let commit = commit
                        .as_ref()
                        .map(|(m, n, e)| (m.as_str(), n.as_str(), e.as_str()));
                    project::publish_here(&source, &clone, &branch, commit, agreed.as_ref())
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
                let time = match self {
                    // Somebody waits for a sandbox to start.
                    Job::Start { .. } => Duration::from_secs(60),
                    _ => LIMITS.time,
                };
                self.sent_to(program, Limits { time, ..LIMITS })
            }
            None => self.do_it(),
        }
    }

    fn sent_to(&self, program: &std::path::Path, limits: Limits) -> Answer {
        let failed = |why: String| Answer {
            notes: Vec::new(),
            problems: vec![why],
        };
        let input = match serde_json::to_vec(self) {
            Ok(i) => i,
            Err(e) => return failed(format!("asking for its work to be saved: {e}")),
        };
        // Its copies go here, so that none stays when it is stopped.
        let place = match tempfile::Builder::new().prefix("nanosb-work-").tempdir() {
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
        match limited::run(cmd, input, limits) {
            Ok(done) => serde_json::from_slice(&done.stdout).unwrap_or_else(|_| {
                let said = String::from_utf8_lossy(&done.stderr);
                failed(format!(
                    "its work could not be read: {}",
                    said.lines().last().unwrap_or("no answer")
                ))
            }),
            Err(why) => failed(match why {
                Stopped::Idle => format!(
                    "its work could not be read: {why} (something in the clone, such as a pipe, is not what git expects)"
                ),
                _ => format!("its work could not be read: {why}"),
            }),
        }
    }
}

/// Call this first in `main`. In a process started as a worker it does the
/// work and does not return. In any other it makes this program the one that is
/// started as a worker.
pub fn run_if_asked() {
    if std::env::args_os().nth(1).is_some_and(|a| a == ASKED) {
        let mut input = Vec::new();
        let job = std::io::Read::read_to_end(&mut std::io::stdin(), &mut input)
            .map_err(|e| e.to_string())
            .and_then(|_| serde_json::from_slice::<Job>(&input).map_err(|e| e.to_string()));
        match job {
            Ok(job) => {
                let answer = serde_json::to_vec(&job.do_it()).unwrap_or_default();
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
