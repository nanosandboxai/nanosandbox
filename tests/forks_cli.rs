//! A fork that v0.3.0 made says that it is its source, and runs while that does. The
//! real `nanosb` and helper take it for what it is: a stopped sandbox of its own.
#![cfg(unix)]

#[allow(dead_code)]
#[path = "../crates/client/tests/upgrade/pty.rs"]
mod pty;

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

/// The sandbox `web`, whose supervisor is a program that lives and does not answer,
/// and its copy `web-fork`.
struct Home {
    tmp: tempfile::TempDir,
    supervisor: Child,
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = self.supervisor.kill();
        let _ = self.supervisor.wait();
    }
}

impl Home {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let supervisor = Command::new("sleep").arg("600").spawn().unwrap();
        let web = tmp.path().join("sandboxes/web");
        let config = serde_json::json!({
            "name": "web", "image": "alpine", "vsock_socket": web.join("exec.sock"),
        })
        .to_string();
        let deploy = serde_json::json!({ "config_json": config, "extra_mounts_json": "[]" });
        let state = serde_json::json!({
            "sandbox_name": "web", "state": "running", "pid": supervisor.id(), "exit_code": null,
            "started_at": chrono::Utc::now().to_rfc3339(), "config_hash": "h",
            "exited_at_ms": null, "supervisor_pid": supervisor.id(),
        });
        for dir in [&web, &web.with_file_name("web-fork")] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("config.json"), &config).unwrap();
            std::fs::write(dir.join("deploy.json"), deploy.to_string()).unwrap();
            std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
        }
        Self { tmp, supervisor }
    }

    fn command(&self, program: &str) -> Command {
        let mut cmd = Command::new(program);
        cmd.env("NANOSB_HOME", self.tmp.path())
            .env("HOME", self.tmp.path())
            .current_dir(self.tmp.path());
        cmd
    }

    fn nanosb(&self, args: &[&str]) -> String {
        let mut cmd = self.command(env!("CARGO_BIN_EXE_nanosb"));
        let out = cmd.args(args).output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(out.status.success(), "{args:?}: {out:?}");
        said
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.tmp.path().join("sandboxes").join(name)
    }
}

fn status_of(ps: &str, name: &str) -> String {
    let rows: serde_json::Value = serde_json::from_str(ps).unwrap();
    let mut rows = rows.as_array().unwrap().iter();
    let row = rows.find(|row| row["name"] == name).expect(name);
    row["status"].as_str().unwrap().to_string()
}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap()
}

#[test]
fn a_fork_is_not_taken_for_its_source_that_runs() {
    let mut home = Home::new();
    let before = read(&home.dir("web").join("state.json"));
    let ps = home.nanosb(&["--format", "json", "ps", "-a"]);
    assert_eq!(status_of(&ps, "web"), "Running");
    assert_eq!(status_of(&ps, "web-fork"), "Stopped");

    let started = Instant::now();
    home.nanosb(&["rm", "-f", "web-fork"]);
    assert!(started.elapsed() < Duration::from_secs(20));
    assert!(!home.dir("web-fork").exists());
    assert!(
        home.supervisor.try_wait().unwrap().is_none(),
        "its source was ended"
    );
    assert_eq!(read(&home.dir("web").join("state.json")), before);
}

/// An SDK starts only the helper.
#[test]
fn the_helper_knows_a_fork_too() {
    let home = Home::new();
    let socket = home.tmp.path().join("h.sock");
    let mut helper = home.command(env!("CARGO_BIN_EXE_nanosb-runtime"));
    let mut helper = helper
        .args(["serve", "--socket"])
        .arg(&socket)
        .spawn()
        .unwrap();
    let until = Instant::now() + Duration::from_secs(20);
    let client = loop {
        match nanosb_client::SandboxClient::connect(&socket) {
            Ok(client) => break client,
            Err(e) => assert!(Instant::now() < until, "{e}"),
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let listed = client.list(true);
    let _ = helper.kill();
    let _ = helper.wait();
    let listed = listed.unwrap();
    let state = |name: &str| listed.iter().find(|s| s.name == name).expect(name).state;
    assert_eq!(state("web"), nanosb_protocol::SandboxState::Running);
    assert_eq!(state("web-fork"), nanosb_protocol::SandboxState::Stopped);
}

/// One that v0.3.0 started has its source's exec channel for as long as it runs, and
/// its own supervisor would give it that again: it is not restarted in place.
#[test]
fn a_running_fork_is_not_restarted_with_its_sources_channel() {
    let home = Home::new();
    let state = home.dir("web-fork").join("state.json");
    let mut own: serde_json::Value = serde_json::from_slice(&read(&state)).unwrap();
    own["sandbox_name"] = "web-fork".into();
    std::fs::write(&state, own.to_string()).unwrap();
    let mut restart = home.command(env!("CARGO_BIN_EXE_nanosb"));
    let out = restart.args(["restart", "web-fork"]).output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{out:?}");
    assert!(said.contains("Nothing was stopped"), "{said}");
    assert!(said.contains("nanosb stop web-fork"), "{said}");
    let left: serde_json::Value = serde_json::from_slice(&read(&state)).unwrap();
    assert_eq!(left, own);
}

/// v0.3.0 has a sandbox's root only while it runs. A stop in a terminal asks first, while
/// the files can still be copied. A script's goes on, and says that they are gone.
#[test]
fn a_stop_asks_before_a_run_of_v0_3_0_ends() {
    let home = Home::new();
    let (ends, now) = (
        "(/root, installed packages) end with that run",
        "(/root, installed packages) are deleted now",
    );
    let stop = || {
        let mut stop = home.command(env!("CARGO_BIN_EXE_nanosb"));
        let out = stop.args(["stop", "web"]).output().unwrap();
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    // (Its supervisor here does not answer: it runs on, and each try says so.)
    let tried = "is not running (no control socket";
    let said = stop();
    assert!(said.contains(now) && !said.contains("[y/N]"), "{said}");
    assert!(said.contains(tried), "{said}");

    // `rm -f` deletes all of it anyway: it says so and does not ask. (It waits for
    // the supervisor here, which does not end.)
    let log = home.tmp.path().join("rm.log");
    let mut rm = home.command(env!("CARGO_BIN_EXE_nanosb"));
    rm.args(["rm", "-f", "web"]);
    let mut rm = rm
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    let named = || String::from_utf8_lossy(&read(&log)).contains(now);
    while !named() && Instant::now() < until && rm.try_wait().unwrap().is_none() {
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = rm.kill();
    let _ = rm.wait();
    assert!(named(), "{}", String::from_utf8_lossy(&read(&log)));
    assert!(home.dir("web").exists());

    // What a terminal shows, in one line, once `answer` was given to its question.
    let typed = |args: &[&str], answer: Option<&str>| {
        let env = ["NANOSB_HOME", "HOME"].map(|name| (name, home.tmp.path().as_os_str()));
        let nanosb = Path::new(env!("CARGO_BIN_EXE_nanosb"));
        let tty = pty::Pty::spawn(nanosb, args, home.tmp.path(), &env, 200, 40);
        let line = || {
            tty.screen()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        };
        let until = Instant::now() + Duration::from_secs(20);
        let wait = |done: &dyn Fn() -> bool| {
            while !done() {
                assert!(Instant::now() < until, "{}", tty.screen());
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        if let Some(answer) = answer {
            wait(&|| line().contains("Stop it now? (--yes: without this question) [y/N]"));
            assert!(
                line().contains(ends) && !line().contains(tried),
                "{}",
                line()
            );
            tty.type_line(answer);
        }
        wait(&|| tty.exit_code().is_some());
        std::thread::sleep(Duration::from_millis(200));
        line()
    };
    for no in ["n", ""] {
        let said = typed(&["stop", "web"], Some(no));
        assert!(said.contains("nothing was stopped"), "{said}");
        assert!(!said.contains(tried), "{said}");
    }
    let said = typed(&["stop", "web"], Some("y"));
    assert!(said.contains(tried), "{said}");
    let said = typed(&["stop", "--yes", "web"], None);
    assert!(said.contains(now) && said.contains(tried), "{said}");
    assert!(!said.contains("[y/N]"), "{said}");

    std::fs::write(home.dir("web").join("rw.ext4"), "").unwrap();
    let said = stop();
    assert!(!said.contains("/root"), "{said}");
    let said = typed(&["stop", "web"], None);
    assert!(!said.contains("/root") && said.contains(tried), "{said}");
}
