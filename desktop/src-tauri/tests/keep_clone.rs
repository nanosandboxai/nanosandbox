//! The user keeps a clone while a Kill saves it. Without a VM: the sandbox takes its
//! time to stop, and the worker that saves is a program that does not end by itself.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use nanosb_desktop::agents::{SandboxKiller, Teardown};
use nanosb_desktop::commands::workspace::Workspace;
use nanosb_desktop::error::ApiError;
use nanosb_desktop::store::NewPane;

/// Its sandboxes take a second to stop.
struct Slow(PathBuf);

impl SandboxKiller for Slow {
    fn kill(&self, _: &str) -> Result<(), ApiError> {
        Ok(())
    }
    fn wait_down(&self, _: &str, _: Duration) -> bool {
        std::thread::sleep(Duration::from_secs(1));
        true
    }
    fn sandbox_dir(&self, sandbox: &str) -> PathBuf {
        self.0.join(sandbox)
    }
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// Asked for while the sandbox still stops, so before the save itself began.
#[test]
fn a_clone_can_be_kept_before_its_save_begins() {
    let tmp = tempfile::tempdir().unwrap();
    let worker = tmp.path().join("worker");
    std::fs::write(&worker, "#!/bin/sh\nexec sleep 300\n").unwrap();
    std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o755)).unwrap();

    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    git(&src, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let mut pm = sandbox::ProjectMount::detect(&src).unwrap();
    let auto = sandbox::BranchStrategy::Auto;
    let clones = tmp.path().join("clones");
    let clone = pm.setup_in(&clones, "keep0002", &auto).unwrap();
    std::fs::write(clone.join("work"), "w").unwrap();
    // (From here on: the clone above was made without it.)
    sandbox::clone_worker::use_program(worker);

    let killer = Slow(tmp.path().join("sandboxes"));
    let ws = Workspace::default();
    let pane = NewPane {
        sandbox: "web".into(),
        ..NewPane::default()
    };
    let id = ws.add(pane, None);
    assert!(ws.set_project(id, Some(pm)).is_ok());
    let (kept, took) = std::thread::scope(|scope| {
        let kill = scope.spawn(|| ws.kill_pane(id, &killer));
        while !ws.is_saving(id) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let t = Instant::now();
        let kept = ws.kill_pane_keeping_clone(id, &killer);
        let took = t.elapsed();
        assert!(kill.join().unwrap().is_err(), "the save was stopped");
        (kept, took)
    });
    assert!(matches!(kept, Ok((_, Teardown::Left { .. }))), "{kept:?}");
    assert!(took < Duration::from_secs(10), "{took:?}");
    assert_eq!(std::fs::read_to_string(clone.join("work")).unwrap(), "w");
    assert!(sandbox::project::is_kept_clone(&clone));
}
