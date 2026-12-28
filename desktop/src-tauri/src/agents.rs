//! Agent lifecycle on the desktop side: `/kill` = protocol `kill`, then the
//! TUI's project teardown (auto-commit the clone, fetch it back to the source
//! repo's `refs/nanosb/<id>`, remove the clone).

use std::path::PathBuf;
use std::time::Duration;

use nanosb_client::SandboxClient;
use nanosb_host::agent::CloneEnd;
use sandbox::ProjectMount;
use serde::Serialize;
use ts_rs::TS;

use crate::error::{ApiError, ApiErrorCode};

/// Stops a sandbox (a seam so the kill path is testable without a helper).
pub trait SandboxKiller {
    fn kill(&self, sandbox: &str) -> Result<(), ApiError>;
    /// Wait up to `within` until nothing of `sandbox` runs any more; `false`
    /// when it still does. A kill returns as soon as it is taken, while the
    /// guest goes on writing to its clone.
    fn wait_down(&self, sandbox: &str, within: Duration) -> bool;
    /// The folder of `sandbox`, whose records say whether all of its work is
    /// in the project.
    fn sandbox_dir(&self, sandbox: &str) -> PathBuf {
        nanosb_host::supervisor::sandbox_dir(sandbox)
    }
}

/// How long a save waits for its sandbox to stop after a kill: 30 s, or a
/// kill's longest time and a margin where that is longer (Windows saves the
/// workspace first: 30 s, the flush and the VM's end).
pub const DOWN_WAIT: Duration = Duration::from_secs(
    if nanosb_protocol::exec_v2::kill_budget_secs(cfg!(windows)) + 5 > 30 {
        nanosb_protocol::exec_v2::kill_budget_secs(cfg!(windows)) + 5
    } else {
        30
    },
);

/// Protocol `kill` through the runtime helper. A sandbox whose own control
/// socket refuses the kill is stopped by force
/// ([`crate::force_stop::after_refused`]); [`ProtocolKiller::forced`] then
/// says so.
pub struct ProtocolKiller {
    helper_socket: PathBuf,
    forced: std::sync::atomic::AtomicBool,
}

impl ProtocolKiller {
    pub fn new(helper_socket: PathBuf) -> Self {
        Self {
            helper_socket,
            forced: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Whether a kill had to stop a sandbox that did not answer by force.
    pub fn forced(&self) -> bool {
        self.forced.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl SandboxKiller for ProtocolKiller {
    fn kill(&self, sandbox: &str) -> Result<(), ApiError> {
        let client = SandboxClient::connect(&self.helper_socket)?;
        let refused = match client.sandbox(sandbox.to_string()).kill() {
            Ok(()) => return Ok(()),
            Err(e) => e,
        };
        if crate::force_stop::after_refused(sandbox, refused)? == crate::force_stop::Forced::Stopped
        {
            self.forced.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(())
    }

    fn wait_down(&self, sandbox: &str, within: Duration) -> bool {
        nanosb_host::supervisor::client::SupervisorClient::new(sandbox).wait_down(within)
    }
}

/// What happened to the pane's project clone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum Teardown {
    /// Auto-committed, fetched back to the source repo, clone removed.
    /// `notes` name work saved elsewhere (a clone the agent moved off its
    /// branch has its HEAD saved under `refs/nanosb/<branch>-moved-<n>`).
    Done { clone: String, notes: Vec<String> },
    /// The project is a plain folder: the copy the sandbox worked on is the
    /// only one with its work, so it stays at `clone`.
    Kept { clone: String },
    /// The pane has no known clone (e.g. attached to an existing sandbox).
    NoClone,
    /// The sandbox `with`, a fork, works in the clone too, or may: it stays, and
    /// the end of the last one saves its work. `why`: all of that, for the user.
    Shared {
        clone: String,
        with: String,
        why: String,
    },
    /// Not saved: the user chose to keep the clone, at `clone`; `cleanup` saves
    /// and removes it.
    Left { clone: String, cleanup: String },
    /// Teardown failed; the clone is left in place.
    Failed { error: String },
}

/// What a clone the user chose to keep needs, for a message.
pub fn left_clone(clone: &str) -> String {
    format!(
        "Its work was not saved to the project: it is only in the clone at {clone}. {}; nothing else does.",
        nanosb_host::clone_ops::how_to_save(clone)
    )
}

impl Teardown {
    /// The user-facing result line for killing `sandbox`.
    pub fn message(&self, sandbox: &str) -> String {
        match self {
            Teardown::Done { clone, notes } => {
                let mut msg = format!(
                    "Killed '{sandbox}'. Work was committed and fetched back to the project; clone {clone} removed."
                );
                for note in notes {
                    msg.push_str(&format!(" {note}."));
                }
                msg
            }
            Teardown::Kept { clone } => format!(
                "Killed '{sandbox}'. The project is not a git repository, so the copy the sandbox worked on was kept at {clone}."
            ),
            Teardown::Left { clone, .. } => format!("Killed '{sandbox}'. {}", left_clone(clone)),
            Teardown::Shared { why, .. } => format!("Killed '{sandbox}'. {why}"),
            Teardown::NoClone => format!(
                "Killed '{sandbox}'. This pane has no project clone on record, so teardown was skipped (`nanosb cleanup` reclaims leftover clones)."
            ),
            Teardown::Failed { error } => format!(
                "Killed '{sandbox}', but the project teardown failed: {error}. The clone was left in place."
            ),
        }
    }
}

/// Kill `sandbox`, wait until it is down, then tear down its project clone (if
/// any). While anything of it still runs the clone is not touched: what its
/// agent writes meanwhile would be lost. Nor while its records say that work is
/// on its own disk alone ([`Teardown::Failed`] says why). A sandbox that
/// is already gone (`NotFound`) still gets its clone torn down; any other
/// kill failure returns the error and leaves the clone alone, because the
/// supervisor may still be using it.
pub fn kill_and_teardown(
    killer: &dyn SandboxKiller,
    sandbox: &str,
    project: Option<&mut ProjectMount>,
) -> Result<Teardown, ApiError> {
    kill_and_teardown_claimed(killer, sandbox, None, project)
}

/// [`kill_and_teardown`] by one who may hold the sandbox's start.
pub fn kill_and_teardown_claimed(
    killer: &dyn SandboxKiller,
    sandbox: &str,
    claim: Option<&nanosb_host::starting::StartClaim>,
    project: Option<&mut ProjectMount>,
) -> Result<Teardown, ApiError> {
    match killer.kill(sandbox) {
        Ok(()) => {}
        Err(e) if e.code == ApiErrorCode::NotFound => {}
        Err(e) => return Err(e),
    }
    let Some(pm) = project else {
        return Ok(Teardown::NoClone);
    };
    let clone = pm.worktree_base.clone();
    if let Some(clone) = &clone {
        if !killer.wait_down(sandbox, DOWN_WAIT) {
            return Err(ApiError::new(
                ApiErrorCode::Conflict,
                format!(
                    "{sandbox} is still stopping, so its project work was not saved yet. Its pane and its clone ({}) were kept. Try again in a moment.",
                    clone.display()
                ),
            ));
        }
    }
    let saved = nanosb_host::agent::save_and_remove_clone(&killer.sandbox_dir(sandbox), claim, pm);
    let saved = match saved {
        Ok(CloneEnd::Shared(shared)) => {
            let clone = clone.unwrap_or_default();
            return Ok(Teardown::Shared {
                why: format!("{}.", shared.message(&clone)),
                clone: clone.display().to_string(),
                with: shared.with.sandbox,
            });
        }
        Ok(CloneEnd::Saved(notes)) => Ok(notes),
        Err(why) => Err(why),
    };
    Ok(match (saved, clone) {
        (Ok(_), Some(clone)) if clone.exists() => Teardown::Kept {
            clone: clone.display().to_string(),
        },
        (Ok(notes), Some(clone)) => {
            for note in &notes {
                eprintln!("nanosb-desktop: teardown of '{sandbox}': {note}");
            }
            Teardown::Done {
                clone: clone.display().to_string(),
                notes,
            }
        }
        (Ok(_), None) => Teardown::NoClone,
        (Err(error), _) => Teardown::Failed { error },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::Path;
    use std::process::Command;

    /// Records kills instead of talking to a helper.
    struct FakeKiller {
        killed: RefCell<Vec<String>>,
        result: fn() -> Result<(), ApiError>,
        down: fn() -> bool,
    }

    impl FakeKiller {
        fn ok() -> Self {
            Self {
                killed: RefCell::new(Vec::new()),
                result: || Ok(()),
                down: || true,
            }
        }
    }

    impl SandboxKiller for FakeKiller {
        fn kill(&self, sandbox: &str) -> Result<(), ApiError> {
            self.killed.borrow_mut().push(sandbox.to_string());
            (self.result)()
        }
        fn wait_down(&self, _: &str, _: Duration) -> bool {
            (self.down)()
        }
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// A source repo in `<tmp>/src` with a clone under `<tmp>/clones` — never
    /// in the real `~/.nanosandbox/clones`.
    fn repo_with_clone(id: &str) -> (Source, sandbox::ProjectMount, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir(&src).unwrap();
        git(&src, &["init", "-q", "-b", "main"]);
        std::fs::write(src.join("README"), "hi").unwrap();
        git(&src, &["add", "README"]);
        git(&src, &["commit", "-q", "-m", "init"]);
        let mut pm = sandbox::ProjectMount::detect(&src).unwrap();
        let clone = pm
            .setup_in(
                &tmp.path().join("clones"),
                id,
                &sandbox::BranchStrategy::Auto,
            )
            .unwrap();
        (Source { _tmp: tmp, src }, pm, clone)
    }

    /// Keeps the temp dir alive; `path()` is the source repo.
    struct Source {
        _tmp: tempfile::TempDir,
        src: std::path::PathBuf,
    }

    impl Source {
        fn path(&self) -> &Path {
            &self.src
        }
    }

    #[test]
    fn kill_tears_down_dirty_clone() {
        let (src, mut pm, clone) = repo_with_clone("a3f9c1d2");
        std::fs::write(clone.join("agent-work.txt"), "done").unwrap();
        let killer = FakeKiller::ok();

        let outcome = kill_and_teardown(&killer, "nanosb-claude-a3f9", Some(&mut pm)).unwrap();

        assert_eq!(
            *killer.killed.borrow(),
            vec!["nanosb-claude-a3f9".to_string()]
        );
        assert_eq!(
            outcome,
            Teardown::Done {
                clone: clone.display().to_string(),
                notes: Vec::new(),
            }
        );
        assert!(!clone.exists(), "clone removed");
        // The agent's work is auto-committed and fetched back to the source
        // repo under the pane's branch (`nanosb/a3f9c1d2` → refs/nanosb/a3f9c1d2).
        let files = git(
            src.path(),
            &["show", "--name-only", "--format=%s", "refs/nanosb/a3f9c1d2"],
        );
        assert!(files.contains("agent-work.txt"), "{files}");
        assert!(files.contains("auto-save"), "{files}");
    }

    #[test]
    fn kill_without_a_known_clone_skips_teardown() {
        let killer = FakeKiller::ok();
        let outcome = kill_and_teardown(&killer, "sb", None).unwrap();
        assert_eq!(outcome, Teardown::NoClone);
        assert!(outcome.message("sb").contains("no project clone"));
    }

    #[test]
    fn a_sandbox_that_is_already_gone_still_tears_down() {
        let (_src, mut pm, clone) = repo_with_clone("gone0001");
        let killer = FakeKiller {
            killed: RefCell::new(Vec::new()),
            result: || Err(ApiError::new(ApiErrorCode::NotFound, "no sandbox")),
            down: || true,
        };
        let outcome = kill_and_teardown(&killer, "sb", Some(&mut pm)).unwrap();
        assert!(matches!(outcome, Teardown::Done { .. }));
        assert!(!clone.exists());
    }

    /// A clone the agent moved off its branch: the kill saves its HEAD
    /// under a `-moved-` ref and the message says where.
    #[test]
    fn kill_says_where_a_moved_clone_was_saved() {
        let (src, mut pm, clone) = repo_with_clone("moved001");
        git(&clone, &["checkout", "-q", "-b", "feature"]);
        std::fs::write(clone.join("work.txt"), "w").unwrap();
        let outcome = kill_and_teardown(&FakeKiller::ok(), "sb", Some(&mut pm)).unwrap();
        let note = "src: the clone was on feature, not nanosb/moved001; its work was saved as refs/nanosb/moved001-moved-1";
        assert_eq!(
            outcome,
            Teardown::Done {
                clone: clone.display().to_string(),
                notes: vec![note.to_string()],
            }
        );
        assert!(outcome.message("sb").ends_with(&format!(" {note}.")));
        git(
            src.path(),
            &["cat-file", "-e", "refs/nanosb/moved001-moved-1:work.txt"],
        );
        assert!(!clone.exists());
    }

    /// The agent goes on writing until its VM is gone: the clone is saved
    /// after that, never before; not at all while it still runs.
    #[test]
    fn the_clone_is_saved_only_once_the_sandbox_is_down() {
        struct Writing(std::path::PathBuf);
        impl SandboxKiller for Writing {
            fn kill(&self, _: &str) -> Result<(), ApiError> {
                Ok(())
            }
            fn wait_down(&self, _: &str, _: Duration) -> bool {
                std::fs::write(self.0.join("last.txt"), "last").unwrap();
                git(&self.0, &["add", "last.txt"]);
                git(&self.0, &["commit", "-q", "-m", "last"]);
                // Killed in the middle of the next git command.
                std::fs::write(self.0.join(".git/index.lock"), "").unwrap();
                std::fs::write(self.0.join("unsaved.txt"), "u").unwrap();
                true
            }
        }
        let (src, mut pm, clone) = repo_with_clone("last0001");
        let out = kill_and_teardown(&Writing(clone.clone()), "sb", Some(&mut pm)).unwrap();
        assert!(matches!(out, Teardown::Done { .. }), "{out:?}");
        for file in ["last.txt", "unsaved.txt"] {
            let at = format!("refs/nanosb/last0001:{file}");
            git(src.path(), &["cat-file", "-e", &at]);
        }

        let (_src, mut pm, clone) = repo_with_clone("runs0001");
        let killer = FakeKiller {
            down: || false,
            ..FakeKiller::ok()
        };
        let err = kill_and_teardown(&killer, "sb", Some(&mut pm)).unwrap_err();
        assert!(err.message.contains("still stopping"), "{}", err.message);
        assert!(clone.exists() && pm.worktree_base.is_some());
    }

    /// Work that is on the sandbox's own disk alone (Windows): the kill does not
    /// say that it was saved, and the clone stays, until the record says that
    /// all of it came.
    #[test]
    fn a_kill_checks_that_the_work_was_saved_before_it_says_so() {
        struct At(std::path::PathBuf);
        impl SandboxKiller for At {
            fn kill(&self, _: &str) -> Result<(), ApiError> {
                Ok(())
            }
            fn wait_down(&self, _: &str, _: Duration) -> bool {
                true
            }
            fn sandbox_dir(&self, sandbox: &str) -> std::path::PathBuf {
                self.0.join(sandbox)
            }
        }
        let (src, mut pm, clone) = repo_with_clone("disk0001");
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("sb");
        std::fs::create_dir(&dir).unwrap();
        // A sandbox that ran: on Windows a save counts for the run it was of.
        for (file, text) in [
            (
                "config.json",
                serde_json::json!({
                    "project": { "path": src.path(), "mount_point": "/home/developer" }
                }),
            ),
            (
                "deploy.json",
                serde_json::json!({ "extra_mounts_json": "[]" }),
            ),
            (
                "state.json",
                serde_json::json!({
                    "sandbox_name": "sb", "state": "stopped", "pid": null, "exit_code": 0,
                    "started_at": "t1", "config_hash": "h", "exec_ready": true,
                }),
            ),
        ] {
            std::fs::write(dir.join(file), text.to_string()).unwrap();
        }
        let record = |work| nanosb_host::deploy::record_work(&dir, "t1", work).unwrap();
        let killer = At(root.path().to_path_buf());

        record(Err(("no progress for 20 s".into(), false)));
        let out = kill_and_teardown(&killer, "sb", Some(&mut pm)).unwrap();
        let said = out.message("sb");
        assert!(matches!(out, Teardown::Failed { .. }), "{out:?}");
        assert!(
            said.contains("no progress for 20 s") && !said.contains("fetched back"),
            "{said}"
        );
        assert!(clone.exists() && pm.worktree_base.is_some());

        // The pane says what helps, which another Kill does not.
        let ws = crate::commands::workspace::Workspace::default();
        let pane = crate::store::NewPane {
            sandbox: "sb".into(),
            ..Default::default()
        };
        let id = ws.add(pane, Some(pm.clone()));
        let e = ws.kill_pane(id, &killer).unwrap_err();
        assert_eq!(e.code, ApiErrorCode::SaveFailed);
        assert!(
            e.message.contains("Start it, then stop it") && !e.message.contains("to try once more"),
            "{}",
            e.message
        );

        // (On Windows a save counts only while a ref of the project has its commit.)
        let saved = git(src.path(), &["rev-parse", "HEAD"]).trim().to_string();
        record(Ok((saved, "refs/nanosb/disk0002".into())));
        // A fork works in the clone: it stays, and the message says why.
        let fork = root.path().join("sb-fork");
        std::fs::create_dir(&fork).unwrap();
        let config = serde_json::json!({ "mounts": [{ "host_path": clone }] });
        std::fs::write(fork.join("config.json"), config.to_string()).unwrap();
        let out = kill_and_teardown(&killer, "sb", Some(&mut pm)).unwrap();
        assert!(
            matches!(&out, Teardown::Shared { with, .. } if with == "sb-fork"),
            "{out:?}"
        );
        assert!(
            out.message("sb").contains("'sb-fork' works in it too"),
            "{out:?}"
        );
        assert!(clone.exists(), "{out:?}");
        std::fs::remove_dir_all(&fork).unwrap();
        let out = kill_and_teardown(&killer, "sb", Some(&mut pm)).unwrap();
        assert!(matches!(out, Teardown::Done { .. }), "{out:?}");
        assert!(!clone.exists(), "{out:?}");
    }

    #[test]
    fn a_failed_kill_keeps_the_clone() {
        let (_src, mut pm, clone) = repo_with_clone("keep0001");
        let killer = FakeKiller {
            killed: RefCell::new(Vec::new()),
            result: || Err(ApiError::runtime_unavailable("helper down")),
            down: || true,
        };
        let err = kill_and_teardown(&killer, "sb", Some(&mut pm)).unwrap_err();
        assert_eq!(err.code, ApiErrorCode::RuntimeUnavailable);
        assert!(clone.exists(), "the supervisor may still be using it");
    }
}
