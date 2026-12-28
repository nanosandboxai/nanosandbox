//! What `nanosb` keeps, gives back and cleans up around real sandboxes, on every
//! system: the environment of a sandbox that is started again, the files a running
//! one needs, the network process of a killed one, its ports, the VM limit, and the
//! console of a name that is used again.
//!
//!   cargo build -p nanosb-cli
//!   (macOS: codesign the two programs with runtime/entitlements.plist)
//!   cargo test -p nanosb-client --test cli_state_live -- --ignored --nocapture
//!
//! `NANOSB_CLI` is `nanosb` (default: beside `NANOSB_RUNTIME_BIN`, else above the
//! test binary). Needs what a sandbox needs, and internet access for the image
//! (`NANOSB_TEST_IMAGE`, default `library/alpine:latest`). The tests take turns:
//! one of them limits the number of VMs.

use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

mod live_common;
use live_common::{images, read_state, runtime_bin, sh_ok, start_daemon};

/// Only one test has sandboxes at a time.
fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

fn nanosb(args: &[&str]) -> Command {
    let cli = match std::env::var_os("NANOSB_CLI") {
        Some(cli) => PathBuf::from(cli),
        None => runtime_bin().with_file_name(format!("nanosb{}", std::env::consts::EXE_SUFFIX)),
    };
    let mut cmd = Command::new(cli);
    cmd.args(args).stdin(Stdio::null());
    // With these its errors end with a backtrace, and the tests look at what a user reads.
    for name in ["RUST_BACKTRACE", "RUST_LIB_BACKTRACE"] {
        cmd.env_remove(name);
    }
    cmd
}

fn text(out: &Output) -> String {
    let text = |bytes| String::from_utf8_lossy(bytes);
    format!("{}{}", text(&out.stdout), text(&out.stderr))
}

/// Run to the end; the output, when it did what it was asked.
#[track_caller]
fn ok(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{cmd:?}: {}", text(&out));
    text(&out)
}

/// The output of a command that is refused.
#[track_caller]
fn fails(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{cmd:?}: {}", text(&out));
    text(&out)
}

fn image() -> String {
    let image =
        std::env::var("NANOSB_TEST_IMAGE").unwrap_or_else(|_| "library/alpine:latest".into());
    images::pull_once(&image, |i| {
        let out = nanosb(&["pull", i]).output().unwrap();
        out.status.success().then_some(()).ok_or(text(&out))
    });
    image
}

/// The name of a sandbox that is removed on drop.
struct Named(String);

impl Named {
    fn new(tag: &str) -> Self {
        Self(format!("state-{tag}-{}", std::process::id()))
    }

    /// `nanosb run -d --exec` of one that waits, with `args`.
    fn run(&self, args: &[&str]) -> Command {
        let image = image();
        let mut all = vec!["run", "-d", "--exec", "--cpus", "1", "--name", &self.0];
        all.extend(args);
        all.push(&image);
        nanosb(&all)
    }

    #[track_caller]
    fn sh(&self, script: &str) -> String {
        ok(&mut nanosb(&["exec", &self.0, "sh", "-c", script]))
    }

    fn state(&self) -> serde_json::Value {
        read_state(&self.0).expect("state.json")
    }

    #[track_caller]
    fn stop(&self) {
        ok(&mut nanosb(&["stop", &self.0]));
        until("it stops", || self.state()["state"] == "stopped");
    }
}

impl Drop for Named {
    fn drop(&mut self) {
        let _ = nanosb(&["rm", "-f", &self.0]).output();
    }
}

#[track_caller]
fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "not in 60 s: {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A free port of this computer.
fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

fn answers(port: u16) -> bool {
    TcpStream::connect(("127.0.0.1", port)).is_ok()
}

const SHOW: &str = "echo $NSB_FILED,$NSB_HOSTED,$NSB_GIVEN";

#[test]
#[ignore = "boots microVMs"]
fn a_stopped_sandbox_starts_with_its_environment_or_not_at_all() {
    let _turn = turn();
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("my.env"), "NSB_FILED=f\n").unwrap();
    let sb = Named::new("env");
    let flags = [
        "--env-file",
        "my.env",
        "-e",
        "NSB_HOSTED",
        "-e",
        "NSB_GIVEN=g",
    ];
    ok(sb
        .run(&flags)
        .current_dir(tmp.path())
        .env("NSB_HOSTED", "h"));
    assert_eq!(sb.sh(SHOW).trim(), "f,h,g");
    // In place it keeps what it has.
    ok(&mut nanosb(&["restart", &sb.0]));
    assert_eq!(sb.sh(SHOW).trim(), "f,h,g");
    sb.stop();

    let before = sb.state();
    let why = fails(&mut nanosb(&["restart", &sb.0]));
    assert!(why.contains("no value for NSB_GIVEN, NSB_HOSTED"), "{why}");
    assert_eq!(sb.state(), before, "nothing was started");
    ok(nanosb(&["restart", "-e", "NSB_GIVEN=g2", &sb.0]).env("NSB_HOSTED", "h2"));
    assert_eq!(sb.sh(SHOW).trim(), "f,h2,g2");
    sb.stop();
    let said = ok(&mut nanosb(&["restart", "--allow-no-env", &sb.0]));
    assert!(said.contains("NSB_GIVEN, NSB_HOSTED"), "{said}");
    assert_eq!(sb.sh(SHOW).trim(), "f,,");

    // Through the helper, as an SDK starts it.
    sb.stop();
    let daemon = start_daemon("state-env");
    let client = nanosb_client::SandboxClient::connect(&daemon.socket).unwrap();
    let sandbox = client.sandbox(sb.0.clone());
    let why = sandbox.start().unwrap_err().to_string();
    assert!(why.contains("no value for NSB_GIVEN, NSB_HOSTED"), "{why}");
    let env = [("NSB_GIVEN", "g3"), ("NSB_HOSTED", "h3")];
    let env = env.map(|(k, v)| (k.to_string(), v.to_string()));
    let env = env.into();
    sandbox.start_with_env(&env).unwrap();
    assert_eq!(sh_ok(&sandbox, SHOW).trim(), "f,h3,g3");

    // A copy of it needs the same.
    let (fork, restored) = (Named::new("env-fork"), Named::new("env-back"));
    sb.stop();
    let snapshot = sandbox.snapshot_create(None).unwrap();
    sandbox.snapshot_fork(&snapshot.id, &fork.0).unwrap();
    sandbox.snapshot_restore(&snapshot.id, &restored.0).unwrap();
    for copy in [&fork, &restored] {
        let copy = client.sandbox(copy.0.clone());
        let why = copy.start().unwrap_err().to_string();
        assert!(why.contains("no value for NSB_GIVEN, NSB_HOSTED"), "{why}");
        copy.start_with_env(&env).unwrap();
        assert_eq!(sh_ok(&copy, SHOW).trim(), "f,h3,g3");
    }
    let _ = sandbox.snapshot_remove(&snapshot.id);
}

/// Nothing says whether a sandbox of an earlier version had an environment: it
/// starts, and says so.
#[test]
#[ignore = "boots microVMs"]
fn a_sandbox_of_an_earlier_version_starts_with_a_notice() {
    let _turn = turn();
    let sb = Named::new("old");
    ok(&mut sb.run(&["-e", "NSB_GIVEN=g"]));
    sb.stop();
    // As 0.3 left one of the TUI or an SDK.
    let dir = nanosb_client::sandbox_dir(&sb.0);
    let old = r#"{"source":"cli","env_keys":[],"env_files":[],"manifest_path":null}"#;
    std::fs::write(dir.join("origin.json"), old).unwrap();
    std::fs::remove_file(dir.join("env.salt")).unwrap();
    let said = ok(&mut nanosb(&["restart", &sb.0]));
    assert!(said.contains("did not record which environment"), "{said}");
    assert_eq!(sb.sh(SHOW).trim(), ",,");
    sb.stop();
    let said = ok(&mut nanosb(&["restart", "-e", "NSB_GIVEN=g", &sb.0]));
    assert!(!said.contains("did not record"), "{said}");
    assert_eq!(sb.sh(SHOW).trim(), ",,g");
}

#[test]
#[ignore = "boots microVMs"]
fn a_sandbox_of_a_sandbox_yml_starts_with_its_environment() {
    let _turn = turn();
    let tmp = tempfile::tempdir().unwrap();
    let sb = Named::new("yml");
    let yml = format!(
        "sandboxes:\n  {}:\n    image: {}\n    cpus: 1\n    env:\n      NSB_HOSTED: x${{NSB_T_HOST}}\n",
        sb.0,
        image()
    );
    std::fs::write(tmp.path().join("sandbox.yml"), yml).unwrap();
    ok(nanosb(&["apply"])
        .current_dir(tmp.path())
        .env("NSB_T_HOST", "h"));
    // (Without an agent it has no exec channel: its workload's environment is the
    // supervisor's word, by the digest in its state.)
    let digest = |state: serde_json::Value| state["config_hash"].clone();
    let first = digest(sb.state());
    sb.stop();
    let why = fails(&mut nanosb(&["restart", &sb.0]));
    assert!(
        why.contains("NSB_HOSTED") && why.contains("NSB_T_HOST"),
        "{why}"
    );
    ok(nanosb(&["restart", &sb.0]).env("NSB_T_HOST", "h"));
    assert_eq!(digest(sb.state()), first);
}

/// Its bundle folder has files that the sandbox reads while it runs, and again at
/// a restart in place.
#[test]
#[ignore = "boots microVMs"]
fn cache_prune_keeps_what_a_running_sandbox_has() {
    let _turn = turn();
    let sandbox = nanosb_client::sandbox_dir("x");
    let bundles = sandbox.ancestors().nth(2).unwrap().join("bundles");
    let list = || -> Vec<PathBuf> {
        let entries = std::fs::read_dir(&bundles).into_iter().flatten().flatten();
        entries.map(|e| e.path()).collect()
    };
    let before = list();
    let sb = Named::new("prune");
    ok(&mut sb.run(&[]));
    let own = list().into_iter().find(|b| !before.contains(b));
    let own = own.expect("a bundle folder");
    let old = std::time::SystemTime::now() - Duration::from_secs(7200);
    filetime::set_file_mtime(&own, old.into()).unwrap();
    // (All of the cache goes but what it has: also the disk of its image.)
    for args in [&["cache", "prune"][..], &["cache", "prune", "--all"]] {
        ok(&mut nanosb(args));
        assert!(own.exists(), "{} was removed", own.display());
    }
    ok(&mut nanosb(&["restart", &sb.0]));
    assert_eq!(sb.sh("echo works").trim(), "works");
    sb.stop();
    until("its bundle is removed", || !own.exists());
}

/// The network process of a sandbox has the published ports of the host. It ends
/// with a supervisor that is killed, and the next start has them.
#[test]
#[ignore = "boots microVMs"]
fn a_killed_supervisor_leaves_no_network_process() {
    let _turn = turn();
    let sb = Named::new("net");
    let port = free_port();
    ok(&mut sb.run(&["-p", &format!("{port}:80")]));
    assert!(answers(port));
    let pid = sb.state()["supervisor_pid"].as_i64().unwrap() as i32;
    let processes = || nanosb_platform::process::list_processes().unwrap();
    let is_gvproxy = |exe: &Path| exe.file_stem().is_some_and(|name| name == "gvproxy");
    let network = processes()
        .into_iter()
        .find(|p| p.ppid == pid as u32 && is_gvproxy(&p.exe))
        .expect("the sandbox's gvproxy");
    let kill = nanosb_platform::process::StopKind::Force;
    nanosb_platform::process::terminate(pid, kill).unwrap();
    // (No look at the port before that: one could end it.) Gone altogether, not only
    // without a program: Linux takes a process's memory first, and with it what
    // `/proc/<pid>/exe` says, and closes its ports after that. One with threads is a
    // zombie before the last of them has closed them.
    until("its gvproxy ends", || {
        !nanosb_platform::process::is_alive(network.pid as i32)
    });
    assert!(!answers(port));
    ok(&mut nanosb(&["restart", &sb.0]));
    assert!(answers(port));
    assert_eq!(sb.sh("echo works").trim(), "works");
    // In place, where the port is still its own.
    ok(&mut nanosb(&["restart", &sb.0]));
    assert!(answers(port));
    assert_eq!(sb.sh("echo works").trim(), "works");
}

/// The network process of a run that was killed may have the port for a moment more: the
/// next start waits for it.
#[test]
#[ignore = "boots microVMs"]
fn a_port_that_is_let_go_is_waited_for() {
    let _turn = turn();
    let sb = Named::new("late");
    let other = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = other.local_addr().unwrap().port();
    let log = nanosb_client::sandbox_dir(&sb.0).join("logs/supervisor.log");
    std::thread::scope(|s| {
        s.spawn(|| {
            // Let go once the start was refused it.
            until("the port is asked for", || {
                let log = std::fs::read_to_string(&log).unwrap_or_default();
                log.contains(&format!("port {port} is taken, trying again"))
            });
            drop(other);
        });
        ok(&mut sb.run(&["-p", &format!("{port}:80")]));
    });
    assert!(answers(port));
    assert_eq!(sb.sh("echo works").trim(), "works");
}

/// A port that leads to another program is no published port.
#[test]
#[ignore = "boots microVMs"]
fn a_taken_port_fails_the_start() {
    let _turn = turn();
    let sb = Named::new("port");
    let other = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = other.local_addr().unwrap().port();
    // (Asked for twice it is still one port.)
    let publish = format!("{port}:80");
    let why = fails(&mut sb.run(&["-p", &publish, "-p", &publish]));
    assert!(why.contains(&port.to_string()), "{why}");
    assert_eq!(sb.state()["state"], "error");

    // Nothing of its workload runs: it could be half of a migration.
    let daemon = start_daemon("state-port");
    let client = nanosb_client::SandboxClient::connect(&daemon.socket).unwrap();
    let shared = tempfile::tempdir().unwrap();
    let create = |name: &Named, host_port: u16, bind: Option<&str>| {
        let mut spec = nanosb_protocol::SandboxSpec::new(image());
        spec.name = Some(name.0.clone());
        spec.cpus = Some(1);
        spec.command = Some("/bin/sh".into());
        spec.command_args = vec!["-c".into(), "echo ran > /shared/ran; sleep 600".into()];
        spec.mounts = vec![nanosb_protocol::MountSpec::bind(
            shared.path().to_str().unwrap(),
            "/shared",
        )];
        spec.network.publish = vec![nanosb_protocol::PortPublish {
            host_port,
            container_port: 80,
            protocol: "tcp".into(),
            bind_address: bind.map(str::to_string),
        }];
        client.create(spec).map(drop).map_err(|e| e.to_string())
    };
    let ran = shared.path().join("ran");
    let (taken, lan) = (Named::new("taken"), Named::new("lan"));
    let why = create(&taken, port, None).unwrap_err();
    assert!(why.contains(&port.to_string()), "{why}");
    // Nor is one published that is asked for on another address.
    let why = create(&lan, free_port(), Some("0.0.0.0")).unwrap_err();
    assert!(why.contains("0.0.0.0"), "{why}");
    std::thread::sleep(Duration::from_secs(1));
    assert!(!ran.exists(), "its workload ran");
    drop(other);
    let _ = nanosb(&["rm", "-f", &taken.0]).output();
    create(&taken, port, None).unwrap();
    until("its workload runs", || ran.exists());
    ok(&mut nanosb(&["rm", "-f", &taken.0]));
    ok(&mut nanosb(&["restart", &sb.0]));
    assert!(answers(port));
}

#[test]
#[ignore = "boots microVMs"]
fn a_limit_of_one_vm_is_one_vm() {
    let _turn = turn();
    let ps = ok(&mut nanosb(&["--format", "json", "ps"]));
    let running: serde_json::Value = serde_json::from_str(&ps).unwrap();
    let limit = (running.as_array().unwrap().len() + 1).to_string();
    let (one, two) = (Named::new("one"), Named::new("two"));
    ok(one.run(&[]).env("NANOSB_MAX_VMS", &limit));
    assert_eq!(one.sh("echo works").trim(), "works");
    let why = fails(two.run(&[]).env("NANOSB_MAX_VMS", &limit));
    assert!(why.contains("VM cap reached"), "{why}");
}

#[test]
#[ignore = "boots microVMs"]
fn a_used_name_has_a_console_of_its_own() {
    let _turn = turn();
    let sb = Named::new("name");
    for said in ["the first run", "the second run"] {
        let out = nanosb(&["run", "-f", "--cpus", "1", "--name", &sb.0, &image()])
            .args(["echo", said])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", text(&out));
        let shown = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(shown.matches(" run").count(), 1, "{shown}");
        assert!(shown.contains(said), "{shown}");
        let logs = ok(&mut nanosb(&["logs", &sb.0]));
        assert!(
            logs.contains(said) && logs.matches(" run").count() == 1,
            "{logs}"
        );
    }
}

/// A guest whose clock is behind, as after a night of its host's sleep, gets the
/// host's time, and one that is ahead. (Told every minute, at once after a pause, and
/// at once after a sleep, which no test here can bring about.)
#[test]
#[ignore = "boots a microVM, and waits for up to a minute"]
fn a_guest_that_is_behind_gets_the_hosts_time() {
    let _turn = turn();
    let sb = Named::new("clock");
    ok(&mut sb.run(&[]));
    let behind = || {
        let guest: i64 = sb.sh("date +%s").trim().parse().unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        now.unwrap().as_secs() as i64 - guest
    };
    for off in ["- 3600", "+ 3600"] {
        sb.sh(&format!("date -s @$(( $(date +%s) {off} ))"));
        assert!(behind().abs() > 3000, "{off}");
        let deadline = Instant::now() + Duration::from_secs(75);
        while behind().abs() > 2 {
            assert!(Instant::now() < deadline, "{} s behind", behind());
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    // Paused, it is told as soon as it goes on, not at the next minute.
    let client = nanosb_client::SandboxClient::for_sandbox(&sb.0).unwrap();
    let sandbox = client.sandbox(&sb.0);
    sb.sh("date -s @$(( $(date +%s) - 3600 ))");
    sandbox.pause().unwrap();
    std::thread::sleep(Duration::from_secs(12));
    sandbox.resume().unwrap();
    let resumed = Instant::now();
    while behind().abs() > 2 {
        assert!(resumed.elapsed() < Duration::from_secs(15), "{}", behind());
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// A boot that ends before the workload says why, in the same words on every system.
/// What the workload says itself is never taken for that.
#[test]
#[ignore = "boots microVMs"]
fn a_boot_that_the_guest_ends_says_why() {
    use nanosb_protocol::{RootfsPatch, SandboxSpec};
    let _turn = turn();
    let daemon = start_daemon("state-why");
    let client = nanosb_client::SandboxClient::connect(&daemon.socket).unwrap();
    let spec = |sb: &Named, script: &str| {
        let mut spec = SandboxSpec::new(image());
        spec.name = Some(sb.0.clone());
        spec.cpus = Some(1);
        spec.memory_mb = Some(512);
        spec.command = Some("/bin/sh".into());
        spec.command_args = vec!["-c".into(), script.into()];
        spec
    };
    let failure = |sb: &Named| {
        let state = sb.state();
        assert_eq!(state["state"], "error", "{state}");
        state["failure"]["reason"].as_str().unwrap().to_string()
    };

    // The guest's agent refuses a patch.
    let files = tempfile::tempdir().unwrap();
    let note = files.path().join("note.txt");
    std::fs::write(&note, "note").unwrap();
    let copy = RootfsPatch::CopyFile {
        from: note.to_str().unwrap().into(),
        // The cause stands behind it.
        to: format!("/proc/nsb/{}.txt", "n".repeat(240)),
        mode: None,
    };
    let remove = RootfsPatch::Remove {
        path: "/etc".into(),
        recursive: false,
    };
    for (what, patch, says) in [
        ("copy", copy, "copy a file to /proc/nsb/nnn"),
        ("remove", remove, "remove /etc: Is a directory"),
    ] {
        let sb = Named::new(&format!("why-{what}"));
        let mut spec = spec(&sb, "sleep 600");
        spec.patches = vec![patch];
        let created = client.create(spec).expect_err(what).to_string();
        let stored = failure(&sb);
        let again = fails(&mut nanosb(&["restart", &sb.0]));
        for told in [&created, &stored, &again, &failure(&sb)] {
            eprintln!("{what}: {told}");
            for part in ["(code 125)", "exec-agent boot: rootfs patches: ", says] {
                assert!(told.contains(part), "no {part:?} in: {told}");
            }
            assert!(told.trim_end().ends_with(')'), "cut off: {told}");
        }
    }

    // Nobody can be this user.
    let sb = Named::new("why-user");
    let mut spec_ = spec(&sb, "sleep 600");
    spec_.user = Some("4294967295:4294967295".into());
    let told = client.create(spec_).expect_err("no such user").to_string();
    assert!(
        told.contains("exec-agent boot: drop to uid 4294967295: "),
        "{told}"
    );

    // Its program is not there.
    let sb = Named::new("why-none");
    let mut none = spec(&sb, "");
    none.command = Some("/no/such/program".into());
    let told = client.create(none).expect_err("no program").to_string();
    let why = "\"/no/such/program\" was not found in the sandbox";
    assert!(told.contains(why) && failure(&sb).contains(why), "{told}");

    // A workload that says the same and ends the same.
    let sb = Named::new("why-own");
    let its = "echo 'exec-agent boot: rootfs patches: its own' >&2; exit 125";
    let sandbox = client.create(spec(&sb, its)).expect("a workload that ran");
    sandbox.wait_until_stopped(Duration::from_secs(60)).unwrap();
    let state = sb.state();
    assert_eq!(state["state"], "stopped", "{state}");
    assert_eq!(state["exit_code"], 125, "{state}");
    assert!(state["failure"].is_null(), "{state}");
    let dir = nanosb_client::sandbox_dir(&sb.0).join("logs");
    let mut logs = String::new();
    for file in std::fs::read_dir(dir).unwrap() {
        logs += &String::from_utf8_lossy(&std::fs::read(file.unwrap().path()).unwrap());
    }
    assert!(logs.contains("patches: its own"), "{logs}");
    assert!(!logs.contains("nanosb-boot-end"), "{logs}");
}

/// Whoever asks for the end or the state of a sandbox that is being stopped is told
/// it, at every moment of the stop, by the helper and by the sandbox itself.
#[test]
#[ignore = "boots microVMs"]
fn a_sandbox_that_stops_answers_until_it_is_over() {
    use nanosb_protocol::SandboxState::Stopped;
    let _turn = turn();
    let daemon = start_daemon("state-end");
    let client = nanosb_client::SandboxClient::connect(&daemon.socket).unwrap();
    let mut wrong = Vec::new();
    for round in 0..16u64 {
        let sb = Named::new(&format!("end{round}"));
        ok(&mut sb.run(&[]));
        let sandbox = client.sandbox(&sb.0);
        // (Killed too, which is over sooner.)
        sandbox.kill_with([15, 9][round as usize % 2]).unwrap();
        std::thread::sleep(Duration::from_millis(25 * (round / 2)));
        let minute = Some(Duration::from_secs(60));
        std::thread::scope(|s| {
            let state = s.spawn(|| sandbox.state().map(drop));
            let direct = s.spawn(|| match nanosb_client::SandboxClient::for_sandbox(&sb.0) {
                Ok(own) => own.sandbox(&sb.0).wait(minute).map(|end| end.2),
                // Nothing listens any more: it is over.
                Err(nanosb_client::Error::Connect(_)) => Ok(Stopped),
                Err(e) => Err(e),
            });
            let mut say = |what: &str, e: String| wrong.push(format!("{round} {what}: {e}"));
            match sandbox.wait(minute) {
                Ok((_, _, Stopped)) => {}
                other => say("wait", format!("{other:?}")),
            }
            match direct.join().unwrap() {
                Ok(Stopped) => {}
                other => say("its own wait", format!("{other:?}")),
            }
            if let Err(e) = state.join().unwrap() {
                say("status", e.to_string());
            }
        });
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A folder with the helper `docker-credential-<name>`, which never answers, and a
/// Docker config that names it.
#[cfg(unix)]
fn silent_helper(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let helper = dir.join("docker-credential-nsb-silent");
    std::fs::write(&helper, "#!/bin/sh\nexec sleep 600\n").unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(dir.join("config.json"), r#"{"credsStore":"nsb-silent"}"#).unwrap();
}

#[cfg(unix)]
#[test]
#[ignore = "pulls an image, and waits 30 s for a program that does not answer"]
fn a_pull_goes_on_without_dockers_credential_helper() {
    let _turn = turn();
    let tmp = tempfile::tempdir().unwrap();
    silent_helper(tmp.path());
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::iter::once(tmp.path().to_path_buf()).chain(std::env::split_paths(&path));
    let start = Instant::now();
    let said = ok(nanosb(&["pull", &image()])
        .env("DOCKER_CONFIG", tmp.path())
        .env("PATH", std::env::join_paths(dirs).unwrap()));
    assert!(said.contains("docker-credential-nsb-silent"), "{said}");
    assert!(start.elapsed() < Duration::from_secs(300));
}

/// The one pull that needs Docker Hub itself, whatever the other tests use: a name
/// without a registry is Docker Hub's. In a home of its own, so no copy in a cache
/// answers. Docker Hub's refusal of too many pulls says as much as an image: it is the
/// answer of Docker Hub, for this very image.
#[test]
#[ignore = "asks Docker Hub"]
fn a_short_name_is_docker_hubs() {
    let _turn = turn();
    let home = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        nanosb(args)
            .env("NANOSB_HOME", home.path())
            .output()
            .unwrap()
    };
    let pull = run(&["pull", "alpine"]);
    let said = text(&pull);
    if !pull.status.success() {
        for part in [
            "docker.io/library/alpine:latest",
            "https://index.docker.io/v2/library/alpine/manifests/latest",
            "You have reached your unauthenticated pull rate limit",
        ] {
            assert!(said.contains(part), "no {part:?} in: {said}");
        }
        return;
    }
    let images = run(&["--format", "json", "images"]);
    let images: serde_json::Value = serde_json::from_slice(&images.stdout).unwrap();
    let reference = &images[0]["reference"];
    assert_eq!(reference["registry"], "docker.io", "{images}");
    assert_eq!(reference["repository"], "library/alpine", "{images}");
}
