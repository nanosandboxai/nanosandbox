//! `nanosb run` and `nanosb supervise` of a sandbox that runs, or that is being
//! started, with the real program: refused before anything of it is changed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

const NAME: &str = "busy";

struct Home {
    tmp: tempfile::TempDir,
    dir: PathBuf,
}

/// A sandbox with what a start would replace. The guest agent is there to be
/// staged: only the refusal keeps the start from it.
fn home(state: &str) -> Home {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("sandboxes").join(NAME);
    std::fs::create_dir_all(dir.join("logs")).unwrap();
    std::fs::create_dir_all(tmp.path().join("guest-bin")).unwrap();
    std::fs::write(tmp.path().join("guest-bin/exec-agent"), "new").unwrap();
    // This process stands for the supervisor.
    let state = serde_json::json!({
        "sandbox_name": NAME, "state": state, "pid": null, "exit_code": null,
        "started_at": "t", "config_hash": "h", "supervisor_pid": std::process::id(),
    });
    std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
    for file in [
        "exec.sock",
        "config.json",
        "deploy.json",
        "origin.json",
        "logs/supervisor.log",
        "agent-config/a.json",
        "agent/exec-agent",
    ] {
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "as it was").unwrap();
    }
    let spec = r#"{"image":"alpine","agent_config":{"a.json":"new"}}"#;
    std::fs::write(tmp.path().join("spec.json"), spec).unwrap();
    Home { tmp, dir }
}

fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let path = e.path();
        if path.is_dir() {
            out.extend(files(&path));
        } else if e.file_name() != "start.lock" {
            out.insert(path.clone(), std::fs::read(&path).unwrap());
        }
    }
    out
}

impl Home {
    fn refused(&self, why: &str) {
        let spec = self.tmp.path().join("spec.json");
        let spec = spec.to_str().unwrap();
        let before = files(&self.dir);
        assert_eq!(before.len(), 8);
        for args in [
            &["supervise", "--name", NAME, "--spec", spec][..],
            &["supervise", "--foreground", "--name", NAME, "--spec", spec],
            &["run", "--name", NAME, "-d", "alpine", "true"],
            &["run", "--name", NAME, "--exec", "-d", "alpine"],
        ] {
            let out = Command::new(env!("CARGO_BIN_EXE_nanosb"))
                .args(args)
                .env("NANOSB_HOME", self.tmp.path())
                .env("NANOSB_GUEST_BIN_DIR", self.tmp.path().join("guest-bin"))
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(1), "{args:?}: {out:?}");
            let said = String::from_utf8_lossy(&out.stderr).into_owned();
            assert!(said.contains(why), "{args:?}: {said}");
            assert_eq!(files(&self.dir), before, "{args:?}");
        }
    }
}

#[test]
fn a_start_of_a_running_sandbox_changes_nothing() {
    home("running").refused("sandbox 'busy' is already running");
}

#[test]
fn a_second_start_at_the_same_time_changes_nothing() {
    let home = home("stopped");
    let _first = nanosb_host::starting::claim(&home.dir).unwrap();
    home.refused("sandbox 'busy' is already being started");
}
