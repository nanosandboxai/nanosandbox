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
use live_common::{read_state, runtime_bin, sh_ok, start_daemon};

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
    std::env::var("NANOSB_TEST_IMAGE").unwrap_or_else(|_| "library/alpine:latest".into())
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
    ok(&mut nanosb(&["cache", "prune"]));
    assert!(own.exists(), "{} was removed", own.display());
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
    let processes = || nanosb_platform::process::list_processes().unwrap();
    let is_gvproxy = |exe: &Path| exe.file_stem().is_some_and(|name| name == "gvproxy");
    let mut answered = Vec::new();
    for round in 1..=10 {
        if round > 1 {
            ok(&mut nanosb(&["restart", &sb.0]));
        }
        assert!(answers(port));
        let state = sb.state();
        let pid = state["supervisor_pid"].as_i64().unwrap() as i32;
        let vm = state["pid"].as_i64().unwrap_or(0) as i32;
        let network = processes()
            .into_iter()
            .find(|p| p.ppid == pid as u32 && is_gvproxy(&p.exe))
            .expect("the sandbox's gvproxy");
        let kill = nanosb_platform::process::StopKind::Force;
        nanosb_platform::process::terminate(pid, kill).unwrap();
        let killed = Instant::now();
        let looks = std::cell::RefCell::new(Vec::new());
        // (No look at the port before that: one could end it.)
        until("its gvproxy ends", || {
            let began = killed.elapsed();
            let left = processes().into_iter().find(|p| p.pid == network.pid);
            let exe = left.as_ref().map(|p| p.exe.clone());
            looks.borrow_mut().push((began, killed.elapsed(), exe));
            !left.is_some_and(|p| is_gvproxy(&p.exe))
        });
        let connected = TcpStream::connect(("127.0.0.1", port));
        let at = killed.elapsed();
        // (From, to, and what `ps` and /proc/<pid>/exe said.)
        eprintln!(
            "round {round}: looks {:?}; at {at:?} {connected:?}",
            looks.borrow()
        );
        if let Ok(stream) = connected {
            let own = stream.local_addr().ok() == stream.peer_addr().ok();
            drop(stream);
            let who = [
                ("gvproxy", network.pid as i32),
                ("supervisor", pid),
                ("vm", vm),
            ];
            #[cfg(target_os = "linux")]
            port_after_kill::watch(port, &who, killed);
            #[cfg(not(target_os = "linux"))]
            let _ = who;
            answered.push(format!(
                "round {round} at {at:?} (connected to itself: {own})"
            ));
        }
    }
    assert!(answered.is_empty(), "the port still answers: {answered:#?}");
    ok(&mut nanosb(&["restart", &sb.0]));
    assert!(answers(port));
    assert_eq!(sb.sh("echo works").trim(), "works");
    // In place, where the port is still its own.
    ok(&mut nanosb(&["restart", &sb.0]));
    assert!(answers(port));
    assert_eq!(sb.sh("echo works").trim(), "works");
}

/// DIAGNOSTIC: who has the port of a sandbox whose supervisor was killed.
#[cfg(target_os = "linux")]
mod port_after_kill {
    use super::*;

    fn read(path: String) -> String {
        std::fs::read_to_string(path).unwrap_or_else(|e| format!("({e})"))
    }

    /// Name, state, parent, group and session.
    fn stat(path: String) -> String {
        let stat = read(path);
        let Some((name, rest)) = stat.rsplit_once(')') else {
            return stat;
        };
        let rest: Vec<_> = rest.split_whitespace().take(4).collect();
        format!("{}) {}", name, rest.join(" "))
    }

    fn numbers(dir: &str) -> Vec<String> {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        entries
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
            .collect()
    }

    /// The sockets that listen on `port`: address, user and inode.
    fn listeners(port: u16) -> Vec<(String, String, String)> {
        let end = format!(":{port:04X}");
        let both = read("/proc/net/tcp".into()) + &read("/proc/net/tcp6".into());
        both.lines()
            .map(|l| l.split_whitespace().collect::<Vec<_>>())
            .filter(|f| f.len() > 9 && f[1].ends_with(&end) && f[3] == "0A")
            .map(|f| (f[1].into(), f[7].into(), f[9].into()))
            .collect()
    }

    fn look(port: u16, who: &[(&str, i32)]) {
        for (address, user, inode) in listeners(port) {
            let socket = format!("socket:[{inode}]");
            let (mut have, mut closed) = (Vec::new(), 0);
            for pid in numbers("/proc") {
                match std::fs::read_dir(format!("/proc/{pid}/fd")) {
                    Err(_) => closed += 1,
                    Ok(fds) => have.extend(
                        fds.flatten()
                            .filter(|fd| {
                                let to = std::fs::read_link(fd.path()).unwrap_or_default();
                                to.as_os_str() == &*socket
                            })
                            .map(|fd| {
                                let line = read(format!("/proc/{pid}/cmdline")).replace('\0', " ");
                                format!("{} [{line}]", fd.path().display())
                            }),
                    ),
                }
            }
            eprintln!("    listens: {address} user {user} inode {inode}, open in {have:?} ({closed} processes not readable)");
        }
        for (what, pid) in who {
            let exe = std::fs::read_link(format!("/proc/{pid}/exe"));
            let threads: Vec<_> = numbers(&format!("/proc/{pid}/task"))
                .into_iter()
                .map(|t| stat(format!("/proc/{pid}/task/{t}/stat")))
                .collect();
            let stat = stat(format!("/proc/{pid}/stat"));
            eprintln!("    {what}: {stat}; exe {exe:?}; threads {threads:?}");
        }
    }

    pub fn watch(port: u16, who: &[(&str, i32)], killed: Instant) {
        let began = Instant::now();
        let mut nap = Duration::ZERO;
        loop {
            let answers = answers(port);
            eprintln!("  {:?} after the kill: answers {answers}", killed.elapsed());
            look(port, who);
            if !answers || began.elapsed() > Duration::from_secs(5) {
                return;
            }
            std::thread::sleep(nap);
            // At once, then every 10 ms, after a quarter of a second more rarely.
            let late = began.elapsed() > Duration::from_millis(250);
            nap = Duration::from_millis(if late { 250 } else { 10 });
        }
    }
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
