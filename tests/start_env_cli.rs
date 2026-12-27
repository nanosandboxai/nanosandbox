//! A stopped sandbox is started again with the environment it had, or not at all:
//! the real `nanosb` and helper, with a stand-in for the supervisor that writes
//! down what it is given.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Home(tempfile::TempDir);

/// It is `running` at once, and gone.
const SUPERVISOR: &str = r#"#!/bin/sh
[ "$1" = __supervise ] || exit 1
dir="$NANOSB_HOME/sandboxes/$2"
cd "$dir" || exit 1
printf '%s' "$NANOSB_BOOT_ENV" > given
printf '{"sandbox_name":"s","state":"running","pid":null,"exit_code":null,"started_at":"%s","config_hash":"h"}' $$ > s.tmp
mv s.tmp state.json
"#;

impl Home {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let stub = tmp.path().join("supervisor.sh");
        std::fs::write(&stub, SUPERVISOR).unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::create_dir(tmp.path().join("guest-bin")).unwrap();
        std::fs::write(tmp.path().join("guest-bin/exec-agent"), "agent").unwrap();
        std::fs::create_dir(tmp.path().join("elsewhere")).unwrap();
        Self(tmp)
    }

    fn path(&self, at: &str) -> PathBuf {
        self.0.path().join(at)
    }

    fn command(&self, program: &str) -> Command {
        let mut cmd = Command::new(program);
        cmd.env("NANOSB_HOME", self.0.path())
            .env("HOME", self.0.path())
            .env("NANOSB_GUEST_BIN_DIR", self.path("guest-bin"))
            .env("NANOSB_REGISTRY_PATH", self.path("no-registry"))
            .env("NANOSB_BINARY_PATH", self.path("supervisor.sh"))
            .current_dir(self.0.path());
        cmd
    }

    fn nanosb(&self, args: &[&str], host: &[(&str, &str)], folder: &str) -> Output {
        let mut cmd = self.command(env!("CARGO_BIN_EXE_nanosb"));
        cmd.args(args)
            .envs(host.iter().copied())
            .current_dir(self.path(folder))
            .output()
            .unwrap()
    }

    /// A helper with the variables `host`, for as long as it is held.
    fn helper(&self, host: &[(&str, &str)]) -> (Helper, nanosb_client::SandboxClient) {
        let socket = self.path("h.sock");
        let helper = self
            .command(env!("CARGO_BIN_EXE_nanosb-runtime"))
            .args(["serve", "--socket", socket.to_str().unwrap()])
            .envs(host.iter().copied())
            .spawn()
            .unwrap();
        let helper = Helper(helper);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            match nanosb_client::SandboxClient::connect(&socket) {
                Ok(client) => return (helper, client),
                Err(e) => assert!(std::time::Instant::now() < until, "{e}"),
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    /// The environment of the last start, taken away. (An agent's `TMPDIR` is not
    /// looked at.)
    fn given(&self, name: &str) -> BTreeMap<String, String> {
        let file = self.path("sandboxes").join(name).join("given");
        let text = std::fs::read_to_string(&file).expect("it was started");
        std::fs::remove_file(file).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn not_started(&self, name: &str) {
        let dir = self.path("sandboxes").join(name);
        assert!(!dir.join("given").exists(), "it was started");
    }

    /// No file of the home says one of these values, but those the test wrote.
    fn has_no_file_with(&self, values: &[&str]) {
        fn look(dir: &Path, values: &[&str]) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                if e.path().is_dir() {
                    look(&e.path(), values);
                    continue;
                }
                let text = std::fs::read(e.path()).unwrap_or_default();
                let text = String::from_utf8_lossy(&text);
                for v in values {
                    assert!(!text.contains(v), "{v} is in {}", e.path().display());
                }
            }
        }
        look(&self.path("sandboxes"), values);
    }
}

struct Helper(std::process::Child);

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn said(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn map(vars: &[(&str, &str)]) -> BTreeMap<String, String> {
    vars.iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn a_restart_has_the_environment_of_run() {
    let home = Home::new();
    std::fs::write(home.path("my.env"), "FILED=val-f\n").unwrap();
    let run = [
        "run",
        "-d",
        "--name",
        "web",
        "--env-file",
        "my.env",
        "-e",
        "HOSTED",
        "-e",
        "BYHAND=val-b",
        "alpine",
    ];
    let out = home.nanosb(&run, &[("HOSTED", "val-h")], ".");
    assert!(out.status.success(), "{out:?}");
    let all = [("FILED", "val-f"), ("HOSTED", "val-h"), ("BYHAND", "val-b")];
    assert_eq!(home.given("web"), map(&all));
    home.has_no_file_with(&["val-f", "val-h", "val-b"]);

    // Its names are said, and what the shell has under them is not taken unseen.
    let out = home.nanosb(&["restart", "web"], &[("BYHAND", "other")], "elsewhere");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let why = said(&out);
    assert!(why.contains("no value for HOSTED;"), "{why}");
    assert!(why.contains("BYHAND is set here, but"), "{why}");
    assert!(why.contains("nanosb restart -e KEY=VALUE web"), "{why}");
    assert!(!why.contains("other"), "{why}");
    home.not_started("web");

    let host = [("HOSTED", "val-h")];
    let out = home.nanosb(
        &["restart", "-e", "BYHAND=val-b", "web"],
        &host,
        "elsewhere",
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(home.given("web"), map(&all));
    home.has_no_file_with(&["val-f", "val-h", "val-b"]);

    let out = home.nanosb(&["restart", "--allow-no-env", "web"], &host, "elsewhere");
    assert!(out.status.success(), "{out:?}");
    assert!(said(&out).contains("no value for BYHAND"), "{out:?}");
    assert_eq!(home.given("web"), map(&all[..2]));
}

/// Whether a sandbox of an earlier version had an environment is not on record. It
/// starts, and its notice (the supervisor's) is asked for until its user says so.
#[test]
fn a_sandbox_of_an_earlier_version_starts_until_its_user_says_more() {
    let home = Home::new();
    let out = home.nanosb(&["run", "-d", "--name", "old", "alpine"], &[], ".");
    assert!(out.status.success(), "{out:?}");
    let dir = home.path("sandboxes/old");
    let record = dir.join("origin.json");
    let unknown = || nanosb_host::boot_env::unknown_notice(&dir).is_some();
    // As 0.3 wrote it for the TUI and the SDKs.
    let old = r#"{"source":"cli","env_keys":[],"env_files":[],"manifest_path":null}"#;
    let restart = |args: &[&str]| {
        let out = home.nanosb(&[&["restart"], args, &["old"]].concat(), &[], ".");
        assert!(out.status.success(), "{out:?}");
        home.given("old")
    };
    for (args, given) in [
        (&["-e", "KEY=v"][..], &[("KEY", "v")][..]),
        (&["--allow-no-env"], &[]),
    ] {
        std::fs::write(&record, old).unwrap();
        for _ in 0..2 {
            assert_eq!(restart(&[]), map(&[]));
            assert!(unknown());
        }
        assert_eq!(restart(args), map(given));
        assert!(!unknown());
    }
    assert_eq!(restart(&[]), map(&[]));
    assert!(!unknown());
}

#[test]
fn a_restart_has_the_environment_of_its_sandbox_yml() {
    let home = Home::new();
    let yml = "sandboxes:\n  app:\n    image: alpine\n    env:\n      KEY: ${NSB_T_KEY}\n      PLAIN: p\n";
    std::fs::write(home.path("sandbox.yml"), yml).unwrap();
    let host = [("NSB_T_KEY", "val-k")];
    let out = home.nanosb(&["apply"], &host, ".");
    assert!(out.status.success(), "{out:?}");
    let first = home.given("app");
    assert_eq!(first["KEY"], "val-k");
    let out = home.nanosb(&["restart", "app"], &host, "elsewhere");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(home.given("app"), first);

    let out = home.nanosb(&["restart", "app"], &[], "elsewhere");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let why = said(&out);
    assert!(why.contains("no value for KEY;"), "{why}");
    assert!(why.contains("NSB_T_KEY"), "{why}");
    home.not_started("app");
}

/// One that a program made (an SDK, the cloud's node agent) names what it was
/// given, and its next start is refused or given it.
#[test]
fn the_helper_starts_nothing_without_its_environment() {
    let home = Home::new();
    let spec = r#"{"image":"alpine","env":{"PLAIN":"val-p"},"secrets":[{"key":"S","value":"val-s"}],"secret_env":{"TOKEN":"S"}}"#;
    std::fs::write(home.path("spec.json"), spec).unwrap();
    let supervise = ["supervise", "--name", "sdk", "--spec", "spec.json"];
    let out = home.nanosb(&supervise, &[], ".");
    assert!(out.status.success(), "{out:?}");
    let all = map(&[("PLAIN", "val-p"), ("TOKEN", "val-s")]);
    assert_eq!(home.given("sdk"), all);
    home.has_no_file_with(&["val-p", "val-s"]);

    // One of the user's shell, whose value the helper has too: another one.
    let run = ["run", "-d", "--name", "web", "-e", "HOSTED", "alpine"];
    let out = home.nanosb(&run, &[("HOSTED", "val-h")], ".");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(home.given("web"), map(&[("HOSTED", "val-h")]));

    let host = [("TOKEN", "of the helper"), ("HOSTED", "of the helper")];
    let (_helper, client) = home.helper(&host);
    let sandbox = client.sandbox("sdk");
    let refused = [sandbox.start(), sandbox.restart()].map(|r| r.unwrap_err().to_string());
    let hosted = client.sandbox("web").start().unwrap_err().to_string();
    let started_wrongly = ["sdk", "web"]
        .iter()
        .any(|name| home.path("sandboxes").join(name).join("given").exists());
    let given = sandbox.start_with_env(&all.clone().into_iter().collect());
    for why in refused {
        assert!(why.contains("no value for PLAIN"), "{why}");
        // Its caller doesn't see the helper's variables.
        assert!(why.contains("the value of TOKEN may have changed"), "{why}");
        assert!(why.contains("pass them as `env` to `start`"), "{why}");
    }
    assert!(
        hosted.contains("the value of HOSTED may have changed"),
        "{hosted}"
    );
    assert!(!started_wrongly);
    given.unwrap();
    assert_eq!(home.given("sdk"), all);
}

/// The desktop starts a sandbox of `nanosb run` with what its env file has now, a new
/// variable too. After that a restart in a terminal finds that one in the file.
#[test]
fn a_restart_after_the_desktops_start_reads_the_env_file() {
    let home = Home::new();
    let file = home.path("my.env");
    std::fs::write(&file, "OLD=val-o\n").unwrap();
    let run = [
        "run",
        "-d",
        "--name",
        "web",
        "--env-file",
        "my.env",
        "alpine",
    ];
    let out = home.nanosb(&run, &[], ".");
    assert!(out.status.success(), "{out:?}");
    home.given("web");

    std::fs::write(&file, "OLD=val-o\nNEW=val-n\n").unwrap();
    let both = map(&[("OLD", "val-o"), ("NEW", "val-n")]);
    let (_helper, client) = home.helper(&[]);
    let sandbox = client.sandbox("web");
    sandbox
        .start_with_env(&both.clone().into_iter().collect())
        .unwrap();
    assert_eq!(home.given("web"), both);
    let out = home.nanosb(&["restart", "web"], &[], "elsewhere");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(home.given("web"), both);

    // So is one that is in the file at such a restart only.
    std::fs::write(&file, "OLD=val-o\nNEW=val-n\nLAST=val-l\n").unwrap();
    let out = home.nanosb(&["restart", "web"], &[], "elsewhere");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(home.given("web")["LAST"], "val-l");

    // Taken out of the file, they are missed.
    std::fs::write(&file, "OLD=val-o\n").unwrap();
    let out = home.nanosb(&["restart", "web"], &[], "elsewhere");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(said(&out).contains("no value for LAST, NEW"), "{out:?}");
    home.not_started("web");
}
