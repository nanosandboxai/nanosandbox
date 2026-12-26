//! `nanosb run` and `nanosb supervise` of a sandbox that runs, or that is being
//! started, with the real program: refused before anything of it is changed. So
//! are `nanosb rm` and `restart --new-disk` while it is being started.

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
        assert_eq!(files(&self.dir).len(), 8);
        self.unchanged(
            why,
            &[
                &["supervise", "--name", NAME, "--spec", spec][..],
                &["supervise", "--foreground", "--name", NAME, "--spec", spec],
                &["run", "--name", NAME, "-d", "alpine", "true"],
                &["run", "--name", NAME, "--exec", "-d", "alpine"],
            ],
        );
    }

    /// Each of these is refused and leaves every file as it is.
    fn unchanged(&self, why: &str, commands: &[&[&str]]) {
        let before = files(&self.dir);
        for args in commands {
            let out = Command::new(env!("CARGO_BIN_EXE_nanosb"))
                .args(*args)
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

/// Detached `supervise` under a new name holds the start until its supervisor has
/// written a state, and fails when that ends before.
#[cfg(unix)]
#[test]
fn a_detached_start_is_held_until_its_first_state() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};
    let home = home("stopped");
    let home = home.tmp.path();
    let supervise = |name: &str, supervisor: &str| {
        let stub = home.join(format!("{name}.sh"));
        // (Not under the one that runs.)
        if !stub.exists() {
            std::fs::write(&stub, format!("#!/bin/sh\n{supervisor}\n")).unwrap();
        }
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_nanosb"));
        cmd.args(["supervise", "--name", name, "--spec"])
            .arg(home.join("spec.json"))
            .env("NANOSB_HOME", home)
            .env("NANOSB_GUEST_BIN_DIR", home.join("guest-bin"))
            .env("NANOSB_BINARY_PATH", stub)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        cmd
    };
    let dead = supervise("dead", "echo 'no library'; exit 1")
        .output()
        .unwrap();
    assert_eq!(dead.status.code(), Some(1), "{dead:?}");
    let said = String::from_utf8_lossy(&dead.stderr).into_owned();
    assert!(said.contains("no library"), "{said}");

    let dir = home.join("sandboxes/new");
    let state = r#"{"sandbox_name":"new","state":"starting","pid":null,"exit_code":null,"started_at":"t","config_hash":"h","supervisor_pid":"#;
    let supervisor = format!(
        "cd '{}' || exit 1\nuntil [ -e go ]; do sleep 0.05; done\nprintf '%s%s}}' '{state}' $$ > s.tmp && mv s.tmp state.json\nexec sleep 3",
        dir.display()
    );
    let mut first = supervise("new", &supervisor).spawn().unwrap();
    let until = Instant::now() + Duration::from_secs(20);
    while !dir.join("logs/supervisor.log").exists() {
        assert!(Instant::now() < until, "it was not spawned");
        std::thread::sleep(Duration::from_millis(20));
    }
    let config = std::fs::metadata(dir.join("config.json")).and_then(|m| m.modified());
    let second = supervise("new", &supervisor).output().unwrap();
    let said = String::from_utf8_lossy(&second.stderr).into_owned();
    assert!(said.contains("already being started"), "{second:?}");
    let now = std::fs::metadata(dir.join("config.json")).and_then(|m| m.modified());
    assert_eq!(config.unwrap(), now.unwrap());
    assert!(first.try_wait().unwrap().is_none());
    std::fs::write(dir.join("go"), "").unwrap();
    assert!(first.wait_with_output().unwrap().status.success());
}

/// Neither the folder nor its damaged disk is taken from under a start.
#[test]
fn a_sandbox_that_is_being_started_is_not_removed() {
    let home = home("stopped");
    let state = serde_json::json!({
        "sandbox_name": NAME, "state": "error", "pid": null, "exit_code": 1,
        "started_at": "t", "config_hash": "h",
        "failure": {"phase": "guest", "reason": nanosb_host::supervisor::DISK_DAMAGED},
    });
    std::fs::write(home.dir.join("state.json"), state.to_string()).unwrap();
    std::fs::write(home.dir.join("rw.ext4"), "damaged").unwrap();
    let first = nanosb_host::starting::claim(&home.dir).unwrap();
    home.unchanged(
        "nanosb stop busy",
        &[
            &["rm", NAME],
            &["rm", "-f", NAME],
            &["restart", "--new-disk", "--allow-no-env", NAME],
        ],
    );
    drop(first);
    let rm = Command::new(env!("CARGO_BIN_EXE_nanosb"))
        .args(["rm", NAME])
        .env("NANOSB_HOME", home.tmp.path())
        .output()
        .unwrap();
    assert!(rm.status.success(), "{rm:?}");
    assert!(!home.dir.exists());
}

/// `nanosb stop` of a start that was stopped a moment ago and whose starter
/// still clears up: it says so once that is over.
#[test]
fn a_start_that_was_just_stopped_is_told_as_stopped() {
    let home = home("stopped");
    let starter = nanosb_host::starting::claim(&home.dir).unwrap();
    let state = serde_json::json!({
        "sandbox_name": NAME, "state": "stopped", "pid": null, "exit_code": 0,
        "started_at": chrono::Utc::now().to_rfc3339(), "config_hash": "h",
    });
    std::fs::write(home.dir.join("state.json"), state.to_string()).unwrap();
    let mut stop = Command::new(env!("CARGO_BIN_EXE_nanosb"))
        .args(["stop", NAME])
        .env("NANOSB_HOME", home.tmp.path())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = String::new();
    let mut stderr = std::io::BufReader::new(stop.stderr.take().unwrap());
    std::io::BufRead::read_line(&mut stderr, &mut said).unwrap();
    assert!(said.contains("Waiting for the start"), "{said}");
    drop(starter);
    let stop = stop.wait_with_output().unwrap();
    assert!(stop.status.success(), "{stop:?}");
    assert!(String::from_utf8_lossy(&stop.stdout).contains("Stopped"));
}

/// A snapshot is not restored over a sandbox that runs.
#[cfg(unix)]
#[test]
fn a_restore_does_not_write_over_a_running_sandbox() {
    let home = home("running");
    let sandboxes = home.dir.parent().unwrap();
    let source = sandboxes.join("source");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("config.json"), r#"{"name":"source"}"#).unwrap();
    std::fs::write(source.join("exec.log"), "another").unwrap();
    let socket = home.tmp.path().join("h.sock");
    let mut helper = Command::new(env!("CARGO_BIN_EXE_nanosb-runtime"))
        .args(["serve", "--socket", socket.to_str().unwrap()])
        .env("NANOSB_HOME", home.tmp.path())
        .spawn()
        .unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while nanosb_client::SandboxClient::connect(&socket).is_err() {
        assert!(
            std::time::Instant::now() < until,
            "the helper did not start"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let before = files(&home.dir);
    let client = nanosb_client::SandboxClient::connect(&socket).unwrap();
    let source = client.sandbox("source");
    let made = source.snapshot_create(None);
    let restored = made.and_then(|s| {
        let onto = source
            .snapshot_restore(&s.id, NAME)
            .map_err(|e| e.to_string());
        source.snapshot_restore(&s.id, "fresh").map(|()| onto)
    });
    helper.kill().unwrap();
    helper.wait().unwrap();
    let why = restored.unwrap().unwrap_err();
    assert!(why.contains("already running"), "{why}");
    assert_eq!(files(&home.dir), before);
    assert!(sandboxes.join("fresh/config.json").exists());
}
