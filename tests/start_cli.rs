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
        "agent-bin/exec-agent",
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

/// `nanosb run` under the name of an earlier run shows and returns the output of
/// this one only.
#[cfg(unix)]
#[test]
fn a_run_under_a_used_name_shows_its_own_output() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let stub = tmp.path().join("supervisor.sh");
    // As the real one: it clears the last run's console (`begin_logs`), says `running`,
    // appends to the console, and ends.
    let text = r#"#!/bin/sh
cd "$NANOSB_HOME/sandboxes/$2" || exit 1
state() {
  printf '{"sandbox_name":"s","state":"%s","pid":null,"exit_code":%s,"started_at":"%s","config_hash":"h","supervisor_pid":%s}' "$1" "$2" $$ $$ > s.tmp
  mv s.tmp state.json
}
sleep 0.2
rm -f logs/console.log
state running null
sleep 0.3
echo "output of $$" >> logs/console.log
echo $$ > pid
state stopped 0
"#;
    std::fs::write(&stub, text).unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    for how in [
        &["--format", "json", "run"][..],
        &["run", "-f"],
        &["run", "-f"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_nanosb"))
            .args(how)
            .args(["--name", NAME, "alpine", "true"])
            .env("NANOSB_HOME", tmp.path())
            .env("NANOSB_BINARY_PATH", &stub)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let said = String::from_utf8(out.stdout).unwrap();
        let pid = std::fs::read_to_string(tmp.path().join("sandboxes").join(NAME).join("pid"));
        let own = format!("output of {}", pid.unwrap().trim());
        assert!(said.contains(&own), "{said}");
        assert_eq!(said.matches("output of").count(), 1, "{said}");
    }
}

/// A start that left no state does not end with the code of an earlier run.
#[cfg(unix)]
#[test]
fn a_failed_start_is_not_told_as_the_run_before_it() {
    use std::os::unix::fs::PermissionsExt;
    let home = home("stopped");
    let state = serde_json::json!({
        "sandbox_name": NAME, "state": "error", "pid": null, "exit_code": 127,
        "started_at": "t", "config_hash": "h",
        "failure": {"phase": nanosb_host::supervisor::boot::GUEST, "reason": "no such program"},
    });
    std::fs::write(home.dir.join("state.json"), state.to_string()).unwrap();
    let stub = home.tmp.path().join("supervisor.sh");
    std::fs::write(&stub, "#!/bin/sh\necho 'no room' >&2\n").unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_nanosb"))
        .args(["run", "--name", NAME, "alpine", "true"])
        .env("NANOSB_HOME", home.tmp.path())
        .env("NANOSB_BINARY_PATH", &stub)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let said = String::from_utf8(out.stderr).unwrap();
    assert!(said.contains("its supervisor exited at once"), "{said}");
}

/// `nanosb stop` while the claim is held for a save, not a start: it says that, and
/// asks nobody to end the program that saves.
#[test]
fn a_stop_during_the_save_of_the_last_run_says_so() {
    let home = home("stopped");
    let claim = nanosb_host::starting::claim(&home.dir).unwrap();
    claim.saves_last_run();
    let out = Command::new(env!("CARGO_BIN_EXE_nanosb"))
        .args(["stop", NAME])
        .env("NANOSB_HOME", home.tmp.path())
        .output()
        .unwrap();
    drop(claim);
    assert!(!out.status.success(), "{out:?}");
    let said = String::from_utf8(out.stderr).unwrap();
    assert!(said.contains("the last run of 'busy' is saved"), "{said}");
    assert!(said.contains("still being saved"), "{said}");
    assert!(
        !said.contains("start") && !said.contains("end the program"),
        "{said}"
    );
}

/// `nanosb run` ends when its supervisor goes without a word, and says so: it is no
/// success, and 255 is no exit code of the program.
#[cfg(unix)]
#[test]
fn a_run_whose_supervisor_was_killed_ends_and_says_so() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let stub = tmp.path().join("supervisor.sh");
    let text = r#"#!/bin/sh
cd "$NANOSB_HOME/sandboxes/$2" || exit 1
printf '{"sandbox_name":"s","state":"running","pid":null,"exit_code":null,"started_at":"%s","config_hash":"h","supervisor_pid":%s}' $$ $$ > s.tmp
mv s.tmp state.json
sleep 0.5
kill -9 $$
"#;
    std::fs::write(&stub, text).unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let run = |how: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_nanosb"))
            .args(how)
            .args(["--name", NAME, "alpine", "true"])
            .env("NANOSB_HOME", tmp.path())
            .env("NANOSB_BINARY_PATH", &stub)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(255), "{out:?}");
        out
    };
    let said = String::from_utf8(run(&["run", "-f"]).stderr).unwrap();
    assert_eq!(said.matches("It ended without a word").count(), 1, "{said}");
    let json = run(&["--format", "json", "run"]).stdout;
    let json: serde_json::Value = serde_json::from_slice(&json).unwrap();
    let error = json["error"].as_str().unwrap();
    assert!(error.starts_with("It ended without a word"), "{json}");
    assert_eq!(json["exit_code"], 255);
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
    // Nor is asked meanwhile whether work on its disk may go.
    let work = r#"{"run":"t","state":"unsaved","why":"the disk was full"}"#;
    std::fs::write(home.dir.join("work.json"), work).unwrap();
    // (On Windows a config that can't be read counts as one with work.)
    std::fs::write(home.dir.join("config.json"), "{}").unwrap();
    let file = home.tmp.path().join("sandbox.yml");
    let first = nanosb_host::starting::claim(&home.dir).unwrap();
    home.unchanged(
        "nanosb stop busy",
        &[
            &["rm", NAME],
            &["rm", "-f", NAME],
            &["restart", "--new-disk", "--allow-no-env", NAME],
            &["run", "--name", NAME, "-d", "alpine"],
        ],
    );
    for (text, args) in [
        ("sandboxes:\n  busy:\n    image: alpine\n", &["apply"][..]),
        ("sandboxes: {}\n", &["apply", "--prune"]),
    ] {
        std::fs::write(&file, text).unwrap();
        let before = files(&home.dir);
        let out = Command::new(env!("CARGO_BIN_EXE_nanosb"))
            .args(args)
            .arg("-f")
            .arg(&file)
            .env("NANOSB_HOME", home.tmp.path())
            .env("NANOSB_REGISTRY_PATH", home.tmp.path().join("none"))
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(!out.status.success(), "{args:?}: {said}");
        assert!(said.contains("already being started"), "{args:?}: {said}");
        assert!(!said.contains("--discard-unsaved"), "{args:?}: {said}");
        assert_eq!(files(&home.dir), before, "{args:?}");
    }
    drop(first);
    std::fs::remove_file(home.dir.join("work.json")).unwrap();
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

#[cfg(unix)]
struct Helper {
    process: std::process::Child,
    socket: PathBuf,
}

#[cfg(unix)]
impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// A helper of `home`, whose supervisors are `supervisor`.
#[cfg(unix)]
fn helper(home: &Path, supervisor: &Path) -> Helper {
    let socket = home.join("h.sock");
    let process = Command::new(env!("CARGO_BIN_EXE_nanosb-runtime"))
        .args(["serve", "--socket", socket.to_str().unwrap()])
        .env("NANOSB_HOME", home)
        .env("NANOSB_BINARY_PATH", supervisor)
        .spawn()
        .unwrap();
    let helper = Helper { process, socket };
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while nanosb_client::SandboxClient::connect(&helper.socket).is_err() {
        assert!(
            std::time::Instant::now() < until,
            "the helper did not start"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    helper
}

/// A start by the helper waits for a run that is ending. A client that gives up
/// meanwhile gets no sandbox later that it does not know of; one that waits does.
#[cfg(unix)]
#[test]
fn a_start_whose_client_has_gone_is_given_up() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;
    let home = home("running");
    let started = home.tmp.path().join("started");
    let stub = home.tmp.path().join("supervisor.sh");
    std::fs::write(&stub, format!("#!/bin/sh\n: > '{}'\n", started.display())).unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let deploy = r#"{"config_json":"{}","extra_mounts_json":"[]"}"#;
    std::fs::write(home.dir.join("deploy.json"), deploy).unwrap();
    std::fs::write(
        home.dir.join("origin.json"),
        r#"{"source":"cli","names_env":true}"#,
    )
    .unwrap();
    let state = |state: &str, pid: Option<u32>| {
        let state = serde_json::json!({
            "sandbox_name": NAME, "state": state, "ending": true, "pid": null,
            "exit_code": null, "started_at": "t", "config_hash": "h", "supervisor_pid": pid,
        });
        let tmp = home.dir.join("state.tmp");
        std::fs::write(&tmp, state.to_string()).unwrap();
        std::fs::rename(&tmp, home.dir.join("state.json")).unwrap();
    };
    let helper = helper(home.tmp.path(), &stub);
    for (waits, starts) in [
        (Duration::from_millis(500), false),
        (Duration::from_secs(20), true),
    ] {
        // This process stands for the supervisor.
        state("running", Some(std::process::id()));
        let client = nanosb_client::SandboxClient::connect(&helper.socket).unwrap();
        std::thread::scope(|s| {
            s.spawn(|| {
                let client = client.with_timeout(waits);
                assert!(client.sandbox(NAME).start().is_err());
            });
            std::thread::sleep(Duration::from_secs(1));
            state("stopped", None);
        });
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(started.exists(), starts, "it waited for {waits:?}");
        // Nothing of the last run was touched.
        let log = std::fs::read_to_string(home.dir.join("logs/supervisor.log"));
        assert_eq!(log.is_ok_and(|log| log == "as it was"), !starts);
    }
}

/// Nor is a snapshot restored for a client that has hung up while the last run of
/// the sandbox was ending.
#[cfg(unix)]
#[test]
fn a_restore_whose_client_has_gone_is_given_up() {
    use std::time::Duration;
    let home = home("stopped");
    let source = home.dir.with_file_name("source");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("config.json"), r#"{"name":"source"}"#).unwrap();
    let helper = helper(home.tmp.path(), Path::new("none"));
    let client = nanosb_client::SandboxClient::connect(&helper.socket).unwrap();
    let made = client.sandbox("source").snapshot_create(None).unwrap();
    let state = |state: &str, pid: Option<u32>| {
        let state = serde_json::json!({
            "sandbox_name": NAME, "state": state, "ending": true, "pid": null,
            "exit_code": null, "started_at": "t", "config_hash": "h", "supervisor_pid": pid,
        });
        std::fs::write(home.dir.join("state.tmp"), state.to_string()).unwrap();
        std::fs::rename(home.dir.join("state.tmp"), home.dir.join("state.json")).unwrap();
    };
    for (waits, restored) in [
        (Duration::from_millis(500), false),
        (Duration::from_secs(20), true),
    ] {
        // This process stands for the supervisor.
        state("running", Some(std::process::id()));
        let client = nanosb_client::SandboxClient::connect(&helper.socket).unwrap();
        std::thread::scope(|s| {
            s.spawn(|| {
                let client = client.with_timeout(waits);
                let answer = client.sandbox("source").snapshot_restore(&made.id, NAME);
                assert_eq!(answer.is_ok(), restored, "{answer:?}");
            });
            std::thread::sleep(Duration::from_secs(1));
            state("stopped", None);
        });
        std::thread::sleep(Duration::from_secs(1));
        let config = std::fs::read_to_string(home.dir.join("config.json")).unwrap();
        assert_eq!(config != "as it was", restored, "{waits:?}: {config}");
    }
}

/// The helper's own folder is not the one that a relative path in a record of
/// `nanosb apply` started at: its start says so and starts nothing.
#[cfg(unix)]
#[test]
fn a_start_of_a_record_with_a_relative_path_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let home = home("stopped");
    let started = home.tmp.path().join("started");
    let stub = home.tmp.path().join("supervisor.sh");
    std::fs::write(&stub, format!("#!/bin/sh\n: > '{}'\n", started.display())).unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mounts = r#"{"mounts":[{"host_path":"./src","container_path":"/src"}]}"#;
    let deploy = serde_json::json!({ "config_json": mounts, "extra_mounts_json": "[]" });
    std::fs::write(home.dir.join("deploy.json"), deploy.to_string()).unwrap();
    let origin = r#"{"source":"manifest","manifest_path":"sandbox.yml"}"#;
    std::fs::write(home.dir.join("origin.json"), origin).unwrap();
    let helper = helper(home.tmp.path(), &stub);
    let client = nanosb_client::SandboxClient::connect(&helper.socket).unwrap();
    let why = client.sandbox(NAME).start().unwrap_err().to_string();
    assert!(
        why.contains("`./src`")
            && why.contains("nanosb restart --from <folder> busy")
            && !started.exists(),
        "{why}"
    );
}

/// The helper says that a sandbox is being started before it asks about its disk.
#[cfg(unix)]
#[test]
fn the_helper_says_first_that_a_sandbox_is_being_started() {
    use nanosb_protocol::Request;
    let home = home("stopped");
    let work = r#"{"run":"t","state":"unsaved","why":"the disk was full"}"#;
    std::fs::write(home.dir.join("work.json"), work).unwrap();
    let helper = helper(home.tmp.path(), Path::new("none"));
    let first = nanosb_host::starting::claim(&home.dir).unwrap();
    let before = files(&home.dir);
    let answer = |req: &str| {
        let req: Request = serde_json::from_str(req).unwrap();
        let mut connection = nanosb_client::connection::Connection::dial(&helper.socket).unwrap();
        connection.call(&req).unwrap_err().to_string()
    };
    let asks = [
        r#"{"type":"remove","name":"busy"}"#,
        r#"{"type":"remove","name":"busy","force":true}"#,
        r#"{"type":"create","spec":{"name":"busy","image":"alpine","replace":true}}"#,
    ];
    for req in asks {
        let why = answer(req);
        assert!(why.contains("already being started"), "{req}: {why}");
        assert_eq!(files(&home.dir), before, "{req}");
    }
    drop(first);
    for req in asks {
        let why = answer(req);
        assert!(why.contains("--discard-unsaved busy"), "{req}: {why}");
    }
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
    let helper = helper(home.tmp.path(), Path::new("none"));
    let before = files(&home.dir);
    let client = nanosb_client::SandboxClient::connect(&helper.socket).unwrap();
    let source = client.sandbox("source");
    let made = source.snapshot_create(None);
    let restored = made.and_then(|s| {
        let onto = source
            .snapshot_restore(&s.id, NAME)
            .map_err(|e| e.to_string());
        source.snapshot_restore(&s.id, "fresh").map(|()| onto)
    });
    drop(helper);
    let why = restored.unwrap().unwrap_err();
    assert!(why.contains("already running"), "{why}");
    assert_eq!(files(&home.dir), before);
    assert!(sandboxes.join("fresh/config.json").exists());
}
