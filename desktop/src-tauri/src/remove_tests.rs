use super::*;
use std::cell::RefCell;
use std::process::Command;

use crate::store::NewPane;

/// Records the calls in order. `state` answers from a script (the last
/// answer repeats); the wait answers as configured.
struct FakeOps {
    answers: RefCell<Vec<Result<SandboxRowState, ApiError>>>,
    calls: RefCell<Vec<String>>,
    stop_fails: bool,
    /// The VM never stops within the wait.
    slow: bool,
}

impl FakeOps {
    /// Starts in `state`; once stopped, the runtime says so.
    fn new(state: SandboxRowState) -> Self {
        Self::with_answers(vec![Ok(state), Ok(SandboxRowState::Stopped)])
    }
    fn with_answers(answers: Vec<Result<SandboxRowState, ApiError>>) -> Self {
        Self {
            answers: RefCell::new(answers),
            calls: RefCell::new(Vec::new()),
            stop_fails: false,
            slow: false,
        }
    }
    fn log(&self, s: &str) {
        self.calls.borrow_mut().push(s.to_string());
    }
}

impl RemoveOps for FakeOps {
    fn state(&self, _: &str) -> Result<SandboxRowState, ApiError> {
        self.log("state");
        let mut a = self.answers.borrow_mut();
        if a.len() > 1 {
            a.remove(0)
        } else {
            a[0].clone()
        }
    }
    fn stop(&self, _: &str) -> Result<(), ApiError> {
        self.log("stop");
        if self.stop_fails {
            return Err(ApiError::new(ApiErrorCode::Conflict, "busy"));
        }
        Ok(())
    }
    fn wait_stopped(&self, name: &str, timeout: Duration) -> Result<(), ApiError> {
        self.log(&format!("wait {}s", timeout.as_secs()));
        if self.slow {
            Err(still_stopping(name))
        } else {
            Ok(())
        }
    }
    fn remove(&self, _: &str) -> Result<(), ApiError> {
        self.log("remove");
        Ok(())
    }
}

fn run(ops: &FakeOps, save_result: Result<(), String>) -> Result<Removed, ApiError> {
    let calls = &ops.calls;
    let mut save = || {
        calls.borrow_mut().push("save".into());
        save_result.clone()
    };
    stop_and_remove(ops, "web", STOP_WAIT, &mut save)
}

/// Quitting while a clone is saved keeps the pane's link to it; a second save
/// of the same clone is refused meanwhile, and a failed one changes nothing.
#[test]
fn a_pane_names_its_clone_until_it_is_saved() {
    let ws = Workspace::default();
    let id = ws.add(NewPane::default(), None);
    let mut mount = sandbox::ProjectMount::detect(&std::env::temp_dir()).unwrap();
    mount.worktree_base = Some("/clones/x".into());
    assert!(ws.set_project(id, Some(mount)).is_ok());
    let linked = || {
        serde_json::to_string(&ws.persisted())
            .unwrap()
            .contains("/clones/x")
    };
    let r = ws.save_project(id, |m| {
        assert!(linked(), "while it is saved");
        assert!(ws.save_project(id, |_| ()).is_err());
        assert!(m.is_some());
    });
    assert!(r.is_ok() && linked(), "it was not torn down");
    ws.save_project(id, |m| m.unwrap().worktree_base = None)
        .unwrap();
    assert!(!linked() && !ws.has_clone(id));
}

/// A Kill whose save fails keeps the pane and its clone, says why and where,
/// and another Kill saves it.
#[test]
fn a_kill_that_could_not_save_can_be_repeated() {
    /// Where its sandboxes are.
    struct Down(PathBuf);
    impl crate::agents::SandboxKiller for Down {
        fn kill(&self, _: &str) -> Result<(), ApiError> {
            Ok(())
        }
        fn wait_down(&self, _: &str, _: Duration) -> bool {
            true
        }
        fn sandbox_dir(&self, sandbox: &str) -> PathBuf {
            self.0.join(sandbox)
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let down = Down(tmp.path().join("sandboxes"));
    let pane = || NewPane {
        sandbox: "web".into(),
        ..NewPane::default()
    };
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    let git = |dir: &Path, args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    };
    git(&src, &["init", "-q", "-b", "main"]);
    git(&src, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let mut pm = sandbox::ProjectMount::detect(&src).unwrap();
    let auto = sandbox::BranchStrategy::Auto;
    let clone = pm
        .setup_in(&tmp.path().join("clones"), "again001", &auto)
        .unwrap();
    std::fs::write(clone.join("work"), "w").unwrap();
    let ws = Workspace::default();
    let id = ws.add(pane(), None);
    assert!(ws.set_project(id, Some(pm)).is_ok());
    // The project was moved.
    let away = tmp.path().join("away");
    std::fs::rename(&src, &away).unwrap();
    let e = ws.kill_pane(id, &down).unwrap_err();
    let path = clone.display().to_string();
    assert_eq!(e.code, ApiErrorCode::SaveFailed);
    for part in [
        "web is stopped, but",
        "cannot be opened",
        path.as_str(),
        "Kill it again",
    ] {
        assert!(e.message.contains(part), "{part}: {}", e.message);
    }
    // Somebody starts it again meanwhile.
    let start = nanosb_host::starting::claim(&down.0.join("web")).unwrap();
    let e = ws.kill_pane(id, &down).unwrap_err();
    assert!(
        e.message.starts_with("web was started again, so"),
        "{}",
        e.message
    );
    drop(start);
    assert!(ws.has_pane(id) && ws.has_clone(id) && clone.exists());
    std::fs::rename(&away, &src).unwrap();
    ws.kill_pane(id, &down).unwrap();
    assert!(!ws.has_pane(id) && !clone.exists());

    // Or the pane is closed and the clone stays, for `nanosb cleanup` only.
    let mut pm = sandbox::ProjectMount::detect(&src).unwrap();
    let clones = tmp.path().join("clones");
    let clone = pm.setup_in(&clones, "again002", &auto).unwrap();
    std::fs::write(clone.join("work"), "w").unwrap();
    let id = ws.add(pane(), None);
    assert!(ws.set_project(id, Some(pm)).is_ok());
    std::fs::rename(&src, &away).unwrap();
    assert!(ws.kill_pane(id, &down).is_err());
    let (_, left) = ws.kill_pane_keeping_clone(id, &down).unwrap();
    let path = clone.display().to_string();
    assert!(left.message("web").contains(&path), "{left:?}");
    let cleanup = nanosb_host::clone_ops::cleanup_command(&path);
    assert_eq!(
        left,
        crate::agents::Teardown::Left {
            clone: path,
            cleanup
        }
    );
    assert!(!ws.has_pane(id) && clone.join("work").exists());
    assert!(sandbox::project::is_kept_clone(&clone));
}

/// The clone the user chose to keep: a later Remove of the sandbox, and the
/// orphan clean-up at launch, leave it alone.
#[test]
fn a_kept_clone_is_left_by_a_remove() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, _pm, clone) = project_with_work(tmp.path(), "keep0001");
    let root = tmp.path().join("sandboxes");
    std::fs::create_dir_all(root.join("web")).unwrap();
    std::fs::write(
        root.join("web/config.json"),
        serde_json::json!({ "mount": clone }).to_string(),
    )
    .unwrap();
    let clones = tmp.path().join("clones");
    let scan = CloneScan {
        sandboxes_root: &root,
        projects: &[src],
        referenced: &HashSet::new(),
        clones_dir: &|_: &Path| clones.clone(),
        sessions: &|_: &Path| Ok(Default::default()),
    };
    let kept = keep_config_clones(&scan, "web").unwrap();
    assert_eq!(kept, [clone.display().to_string()]);
    let mut notes = Vec::new();
    save_config_clones(&scan, "web", &mut notes).unwrap();
    assert!(notes.is_empty() && clone.exists());
}

/// A Recreate that failed once the old sandbox was gone is retried as one, and
/// its folder is never taken for a failed create's leftover.
#[test]
fn a_failed_recreate_keeps_its_request() {
    use crate::commands::workspace::RecreateRetry;
    let ws = Workspace::default();
    let id = ws.add(NewPane::default(), None);
    let retry = RecreateRetry {
        clone: crate::new_agent::PaneClone::Git,
        repos: Some(vec![("/p/a".into(), "nanosb/x-2".into())]),
    };
    ws.keep_recreate(id, crate::new_agent::NewAgentReq::default(), retry);
    assert!(ws.failed_recreate(id).is_none(), "it did not fail");
    ws.set_startup(id, crate::startup::StartupProgress::new(true, true, 1));
    ws.fail_startup(id, "no".into(), 2);
    ws.set_leftover(id, true);
    let (_, record) = ws.retry_request(id).unwrap();
    assert!(!record.leftover);
    assert_eq!(ws.failed_recreate(id).unwrap().repos.unwrap().len(), 1);
}

/// The "wait 75s" below: Remove waits as long as `nanosb apply` for a stop,
/// which includes the guest's flush.
#[test]
fn remove_waits_as_long_as_a_graceful_stop() {
    assert_eq!(STOP_WAIT.as_secs(), nanosb_host::apply::STOP_WAIT_SECS);
    assert_eq!(STOP_WAIT.as_secs(), 75);
}

const STOPPED_THEN_REMOVED: [&str; 6] = ["state", "stop", "wait 75s", "state", "save", "remove"];

#[test]
fn a_running_sandbox_is_stopped_waited_for_confirmed_saved_then_removed() {
    for state in [
        SandboxRowState::Running,
        SandboxRowState::Starting,
        SandboxRowState::Paused,
    ] {
        let ops = FakeOps::new(state);
        assert_eq!(run(&ops, Ok(())).unwrap(), Removed::Removed);
        assert_eq!(*ops.calls.borrow(), STOPPED_THEN_REMOVED, "{state:?}");
    }
}

#[test]
fn a_stopped_sandbox_is_saved_then_removed_without_a_stop() {
    for state in [SandboxRowState::Stopped, SandboxRowState::Error] {
        let ops = FakeOps::new(state);
        run(&ops, Ok(())).unwrap();
        assert_eq!(
            *ops.calls.borrow(),
            ["state", "save", "remove"],
            "{state:?}"
        );
    }
}

// The client's wait counts a transport error as "stopped" (a helper restart
// mid-wait): the fresh query afterwards must confirm it, or nothing happens.
#[test]
fn a_stop_that_cannot_be_confirmed_saves_and_removes_nothing() {
    for after in [
        Err(ApiError::runtime_unavailable("helper restarting")),
        Ok(SandboxRowState::Running),
        Ok(SandboxRowState::Starting),
    ] {
        let ops = FakeOps::with_answers(vec![Ok(SandboxRowState::Running), after]);
        let err = run(&ops, Ok(())).unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert_eq!(
            err.message,
            "Couldn't confirm that web stopped, so nothing was saved or removed. Try again."
        );
        assert_eq!(*ops.calls.borrow(), ["state", "stop", "wait 75s", "state"]);
    }
}

#[test]
fn a_sandbox_already_gone_still_saves_its_work_and_counts_as_removed() {
    let gone = || {
        Err(ApiError::new(
            ApiErrorCode::NotFound,
            "no sandbox named 'web'",
        ))
    };
    let ops = FakeOps::with_answers(vec![gone()]);
    assert_eq!(run(&ops, Ok(())).unwrap(), Removed::AlreadyGone);
    assert_eq!(*ops.calls.borrow(), ["state", "save"]);
    // Gone while it was stopping.
    let ops = FakeOps::with_answers(vec![Ok(SandboxRowState::Running), gone()]);
    assert_eq!(run(&ops, Ok(())).unwrap(), Removed::AlreadyGone);
    assert_eq!(
        *ops.calls.borrow(),
        ["state", "stop", "wait 75s", "state", "save"]
    );
    // Any other state error stops everything.
    let ops = FakeOps::with_answers(vec![Err(ApiError::runtime_unavailable("down"))]);
    assert!(run(&ops, Ok(())).is_err());
    assert_eq!(*ops.calls.borrow(), ["state"]);
}

#[test]
fn a_stop_that_times_out_removes_nothing() {
    let mut ops = FakeOps::new(SandboxRowState::Running);
    ops.slow = true;
    let err = run(&ops, Ok(())).unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);
    assert_eq!(
        err.message,
        "web is still stopping, so it was not removed. Try again in a moment."
    );
    assert_eq!(*ops.calls.borrow(), ["state", "stop", "wait 75s"]);
}

#[test]
fn a_failed_stop_or_save_removes_nothing() {
    let mut ops = FakeOps::new(SandboxRowState::Running);
    ops.stop_fails = true;
    assert!(run(&ops, Ok(())).is_err());
    assert_eq!(*ops.calls.borrow(), ["state", "stop"]);

    let ops = FakeOps::new(SandboxRowState::Stopped);
    let err = run(&ops, Err("fetch failed".into())).unwrap_err();
    assert!(
        err.message
            .contains("project work could not be saved: fetch failed"),
        "{}",
        err.message
    );
    assert_eq!(err.code, ApiErrorCode::SaveFailed);
    assert!(err.message.contains("The sandbox and its clone were kept."));
    assert_eq!(*ops.calls.borrow(), ["state", "save", "state"]);

    let ops = FakeOps::with_answers(vec![
        Ok(SandboxRowState::Stopped),
        Ok(SandboxRowState::Running),
    ]);
    let err = run(&ops, Err("its clone stays".into())).unwrap_err();
    assert!(
        err.message.starts_with("web was started again, so"),
        "{}",
        err.message
    );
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

/// A source repo and a clone of it under `<tmp>/clones` (never the real
/// `~/.nanosandbox/clones`), with uncommitted agent work in the clone.
fn project_with_work(tmp: &Path, id: &str) -> (PathBuf, sandbox::ProjectMount, PathBuf) {
    let src = tmp.join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    std::fs::write(src.join("README"), "hi").unwrap();
    git(&src, &["add", "README"]);
    git(&src, &["commit", "-q", "-m", "init"]);
    let mut pm = sandbox::ProjectMount::detect(&src).unwrap();
    let clone = pm
        .setup_in(&tmp.join("clones"), id, &sandbox::BranchStrategy::Auto)
        .unwrap();
    std::fs::write(clone.join("agent-work.txt"), "done").unwrap();
    (
        nanosb_platform::path::simplify(&src.canonicalize().unwrap()),
        pm,
        clone,
    )
}

fn work_fetched_back(src: &Path, id: &str) -> bool {
    let files = git(
        src,
        &[
            "show",
            "--name-only",
            "--format=%s",
            &format!("refs/nanosb/{id}"),
        ],
    );
    files.contains("agent-work.txt")
}

// Bulk delete of a running project sandbox with a pane: stop, wait, the
// pane's clone is committed and fetched back, then the sandbox is removed.
#[test]
fn removing_a_running_pane_sandbox_fetches_its_work_back_first() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, pm, clone) = project_with_work(tmp.path(), "a3f9c1d2");
    let ws = Workspace::default();
    let id = ws.add(
        NewPane {
            sandbox: "web".into(),
            ..NewPane::default()
        },
        Some(pm),
    );
    let ops = FakeOps::new(SandboxRowState::Running);
    let calls = &ops.calls;
    let mut save = || {
        calls
            .borrow_mut()
            .push(format!("save (clone there: {})", clone.exists()));
        save_pane_work(&ws, tmp.path(), &[id], &mut Vec::new())
    };
    stop_and_remove(&ops, "web", STOP_WAIT, &mut save).unwrap();
    assert_eq!(
        *ops.calls.borrow(),
        [
            "state",
            "stop",
            "wait 75s",
            "state",
            "save (clone there: true)",
            "remove"
        ]
    );
    assert!(!clone.exists(), "clone removed after the fetch");
    assert!(work_fetched_back(&src, "a3f9c1d2"));
    assert!(ws.take_project(id).is_none());
}

/// The sandbox a fork was made of is removed while the fork is there, whether a
/// pane holds the clone or only the saved config names it: the clone stays, and
/// a note says why. Removing the fork then saves the work.
#[test]
fn removing_a_sandbox_leaves_the_clone_its_fork_works_in() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, pm, clone) = project_with_work(tmp.path(), "c0ffee11");
    let root = tmp.path().join("sandboxes");
    for name in ["web", "web-fork"] {
        std::fs::create_dir_all(root.join(name)).unwrap();
        let config = serde_json::json!({ "mounts": [{ "host_path": clone }] });
        std::fs::write(root.join(name).join("config.json"), config.to_string()).unwrap();
    }
    let clones_root = tmp.path().join("clones");
    let clones_dir = move |_: &Path| clones_root.clone();
    let referenced = HashSet::new();
    let projects = [src.clone()];
    let no_sessions = |_: &Path| -> Result<Vec<PathBuf>, String> { Ok(Vec::new()) };
    let scan = CloneScan {
        sandboxes_root: &root,
        projects: &projects,
        referenced: &referenced,
        clones_dir: &clones_dir,
        sessions: &no_sessions,
    };
    let ws = Workspace::default();
    let pane = NewPane {
        sandbox: "web".into(),
        ..NewPane::default()
    };
    let id = ws.add(pane, Some(pm));
    let mut notes = Vec::new();
    save_pane_work(&ws, &root, &[id], &mut notes).unwrap();
    assert!(
        clone.exists() && notes[0].contains("'web-fork'"),
        "{notes:?}"
    );
    save_config_clones(&scan, "web", &mut notes).unwrap();
    assert!(clone.exists() && notes.len() == 1, "{notes:?}");

    std::fs::remove_dir_all(root.join("web")).unwrap();
    save_config_clones(&scan, "web-fork", &mut notes).unwrap();
    assert!(!clone.exists());
    assert!(work_fetched_back(&src, "c0ffee11"));
}

// No pane: the clone is found through the sandbox's saved config (the
// orphan scan's evidence) and saved the same way before the removal.
#[test]
fn removing_a_sandbox_saves_the_clone_its_config_names() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, _pm, clone) = project_with_work(tmp.path(), "b4e0aa11");
    let root = tmp.path().join("sandboxes");
    std::fs::create_dir_all(root.join("web")).unwrap();
    std::fs::write(
        root.join("web/config.json"),
        serde_json::json!({ "mounts": [format!("{}:/workspace", clone.display())] }).to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(root.join("other")).unwrap();
    let clones_root = tmp.path().join("clones");
    let clones_dir = move |_: &Path| clones_root.clone();
    let referenced = HashSet::new();
    let projects = [src.clone()];
    let no_sessions = |_: &Path| -> Result<Vec<PathBuf>, String> { Ok(Vec::new()) };
    let scan = CloneScan {
        sandboxes_root: &root,
        projects: &projects,
        referenced: &referenced,
        clones_dir: &clones_dir,
        sessions: &no_sessions,
    };
    // Another sandbox's config does not name it.
    assert!(
        clones_of_sandbox(&root, "other", &projects, &referenced, &clones_dir)
            .unwrap()
            .is_empty()
    );
    // A pane holds it: left alone.
    let held: HashSet<PathBuf> = [clone.clone()].into();
    assert!(
        clones_of_sandbox(&root, "web", &projects, &held, &clones_dir)
            .unwrap()
            .is_empty()
    );
    // A TUI session has it open: refused, nothing removed.
    let open = |_: &Path| -> Result<Vec<PathBuf>, String> { Ok(vec![clone.clone()]) };
    let busy = CloneScan {
        sessions: &open,
        ..scan
    };
    let ops = FakeOps::new(SandboxRowState::Running);
    let err = stop_and_remove(&ops, "web", STOP_WAIT, &mut || {
        save_config_clones(&busy, "web", &mut Vec::new())
    })
    .unwrap_err();
    assert!(
        err.message.contains("open in a TUI session"),
        "{}",
        err.message
    );
    assert!(clone.exists());

    let scan = CloneScan {
        sessions: &no_sessions,
        ..busy
    };
    let ops = FakeOps::new(SandboxRowState::Running);
    stop_and_remove(&ops, "web", STOP_WAIT, &mut || {
        save_config_clones(&scan, "web", &mut Vec::new())
    })
    .unwrap();
    assert_eq!(
        *ops.calls.borrow(),
        ["state", "stop", "wait 75s", "state", "remove"]
    );
    assert!(!clone.exists());
    assert!(work_fetched_back(&src, "b4e0aa11"));
}

// A remove whose pane's clone the agent moved off its branch: the work is
// saved under a `-moved-` ref, and so is a config-named clone switched to
// `main` (never over another sandbox's `refs/nanosb/main`); the notes make
// one notice.
#[test]
fn removing_saves_moved_work_under_new_refs_and_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, pm, clone) = project_with_work(tmp.path(), "mvd00001");
    git(&clone, &["checkout", "-q", "--detach"]);
    let ws = Workspace::default();
    let id = ws.add(
        NewPane {
            sandbox: "web".into(),
            ..NewPane::default()
        },
        Some(pm),
    );
    let mut notes = Vec::new();
    save_pane_work(&ws, tmp.path(), &[id], &mut notes).unwrap();
    assert_eq!(
        notes,
        vec!["src: the clone was on a detached HEAD, not nanosb/mvd00001; its work was saved as refs/nanosb/mvd00001-moved-1".to_string()]
    );
    git(
        &src,
        &[
            "cat-file",
            "-e",
            "refs/nanosb/mvd00001-moved-1:agent-work.txt",
        ],
    );
    assert!(!clone.exists());

    // A clone only the saved config names, its HEAD switched to `main`.
    git(&src, &["update-ref", "refs/nanosb/main", "main"]);
    let theirs = git(&src, &["rev-parse", "refs/nanosb/main"]);
    let mut other = sandbox::ProjectMount::detect(&src).unwrap();
    let left = other
        .setup_in(
            &tmp.path().join("clones"),
            "mvd00002",
            &sandbox::BranchStrategy::Auto,
        )
        .unwrap();
    git(&left, &["checkout", "-q", "main"]);
    std::fs::write(left.join("w.txt"), "w").unwrap();
    let root = tmp.path().join("sandboxes");
    std::fs::create_dir_all(root.join("web")).unwrap();
    std::fs::write(
        root.join("web/config.json"),
        serde_json::json!({ "mounts": [format!("{}:/workspace", left.display())] }).to_string(),
    )
    .unwrap();
    let clones_root = tmp.path().join("clones");
    let clones_dir = move |_: &Path| clones_root.clone();
    let referenced = HashSet::new();
    let projects = [src.clone()];
    let no_sessions = |_: &Path| -> Result<Vec<PathBuf>, String> { Ok(Vec::new()) };
    let scan = CloneScan {
        sandboxes_root: &root,
        projects: &projects,
        referenced: &referenced,
        clones_dir: &clones_dir,
        sessions: &no_sessions,
    };
    let mut notes = Vec::new();
    save_config_clones(&scan, "web", &mut notes).unwrap();
    assert_eq!(
        notes,
        vec!["src: the clone was on main, not nanosb/mvd00002; its work was saved as refs/nanosb/mvd00002-moved-1".to_string()]
    );
    assert_eq!(git(&src, &["rev-parse", "refs/nanosb/main"]), theirs);
    git(
        &src,
        &["cat-file", "-e", "refs/nanosb/mvd00002-moved-1:w.txt"],
    );
    assert!(!left.exists());
    assert_eq!(
        crate::commands::sandboxes::removed_saved_notice("web", &notes).unwrap(),
        format!("Removing web: {}.", notes[0])
    );
    assert!(crate::commands::sandboxes::removed_saved_notice("web", &[]).is_none());
}

// One pane's teardown fails after another's succeeded: the first one's note
// (its moved work) is still collected for the notice.
#[test]
fn notes_of_saved_panes_are_kept_when_a_later_save_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, pm, clone) = project_with_work(tmp.path(), "nts00001");
    git(&clone, &["checkout", "-q", "--detach"]);
    let mut broken = sandbox::ProjectMount::detect(&src).unwrap();
    let other = broken
        .setup_in(
            &tmp.path().join("clones"),
            "nts00002",
            &sandbox::BranchStrategy::Auto,
        )
        .unwrap();
    // Not a repository any more.
    std::fs::rename(other.join(".git"), other.join("git")).unwrap();
    let ws = Workspace::default();
    let first = ws.add(
        NewPane {
            sandbox: "web".into(),
            ..NewPane::default()
        },
        Some(pm),
    );
    let second = ws.add(
        NewPane {
            sandbox: "web".into(),
            ..NewPane::default()
        },
        Some(broken),
    );
    let mut notes = Vec::new();
    let err = save_pane_work(&ws, tmp.path(), &[first, second], &mut notes).unwrap_err();
    assert!(err.contains("it has no .git directory any more"), "{err}");
    assert_eq!(
        notes,
        vec!["src: the clone was on a detached HEAD, not nanosb/nts00001; its work was saved as refs/nanosb/nts00001-moved-1".to_string()]
    );
    assert!(other.exists(), "the failed one is kept");
    assert!(
        ws.take_project(second).is_some(),
        "and given back to its pane"
    );
}

// Prune stopped: each candidate goes through the safe remove (no stop for a
// stopped one), its config-named clone is saved under its `nanosb.branch`
// label (never a `-moved-` ref the next launch would make), and a failed
// save keeps that sandbox and goes on with the next.
#[test]
fn prune_saves_each_stopped_sandbox_under_its_label_and_goes_on() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    std::fs::write(src.join("README"), "hi").unwrap();
    git(&src, &["add", "README"]);
    git(&src, &["commit", "-q", "-m", "init"]);
    let src = nanosb_platform::path::simplify(&src.canonicalize().unwrap());
    let clones_root = tmp.path().join("clones");
    let clone_for = |id: &str, branch: &str| {
        let mut pm = sandbox::ProjectMount::detect(&src).unwrap();
        let c = pm
            .setup_in(
                &clones_root,
                id,
                &sandbox::BranchStrategy::Named(branch.into()),
            )
            .unwrap();
        std::fs::write(c.join("agent-work.txt"), id).unwrap();
        c
    };
    let hand = clone_for("prn00001", "feature/x");
    let busy = clone_for("prn00002", "feature/y");
    let root = tmp.path().join("sandboxes");
    for (name, clone, branch) in [("hand", &hand, "feature/x"), ("busy", &busy, "feature/y")] {
        std::fs::create_dir_all(root.join(name)).unwrap();
        std::fs::write(
            root.join(name).join("config.json"),
            serde_json::json!({
                "mounts": [format!("{}:/workspace", clone.display())],
                "labels": { "nanosb.branch": branch },
            })
            .to_string(),
        )
        .unwrap();
    }
    let dir = clones_root.clone();
    let clones_dir = move |_: &Path| dir.clone();
    let referenced = HashSet::new();
    let projects = [src.clone()];
    // A TUI session still has `busy`'s clone open.
    let busy_clone = busy.clone();
    let sessions = move |_: &Path| -> Result<Vec<PathBuf>, String> { Ok(vec![busy_clone.clone()]) };
    let scan = CloneScan {
        sandboxes_root: &root,
        projects: &projects,
        referenced: &referenced,
        clones_dir: &clones_dir,
        sessions: &sessions,
    };
    let calls = RefCell::new(Vec::new());
    let report = crate::commands::sandboxes::prune_with(vec!["busy".into(), "hand".into()], |n| {
        let ops = FakeOps::new(SandboxRowState::Stopped);
        let r = stop_and_remove(&ops, n, STOP_WAIT, &mut || {
            save_config_clones(&scan, n, &mut Vec::new())
        });
        calls
            .borrow_mut()
            .push((n.to_string(), ops.calls.borrow().clone()));
        r.map(|_| ())
    });
    assert_eq!(report.removed, vec!["hand"]);
    assert_eq!(report.failed.len(), 1);
    assert_eq!(report.failed[0].name, "busy");
    assert_eq!(
        *calls.borrow(),
        vec![
            // (Asked again for the message: whether it was started meanwhile.)
            (
                "busy".to_string(),
                vec!["state".to_string(), "state".to_string()]
            ),
            (
                "hand".to_string(),
                vec!["state".to_string(), "remove".to_string()]
            ),
        ]
    );
    // The work is where Resume reads it, not under `-moved-`.
    git(
        &src,
        &["cat-file", "-e", "refs/nanosb/feature/x:agent-work.txt"],
    );
    assert!(git(&src, &["for-each-ref", "refs/nanosb/"])
        .lines()
        .all(|l| !l.contains("-moved-")));
    assert!(!hand.exists());
    assert!(busy.exists(), "a failed save keeps the clone");
}
