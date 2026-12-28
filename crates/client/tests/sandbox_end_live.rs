//! What a client of the helper is told when a real sandbox ends, however it ends:
//! everyone who waits, follows the log or asks for the state gets an answer.
//!
//!   NANOSB_RUNTIME_BIN=<signed helper> NANOSB_TEST_IMAGE=<alpine> \
//!     cargo test -p nanosb-client --test sandbox_end_live -- --ignored --nocapture
//!
//! `NANOSB_END_ROUNDS` (default 120): sandboxes of `many_ends_under_load`;
//! `NANOSB_START_ROUNDS` (default 60): of `the_first_output_is_there_on_a_busy_host`.

mod live_common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use live_common::{images, read_state, start_daemon, Daemon, SandboxGuard};
use nanosb_client::{Error, SandboxBuilder, SandboxClient};
use nanosb_platform::process::{terminate, StopKind};
use nanosb_protocol::{ErrorCode, SandboxState};

/// No answer about a sandbox that ends takes longer.
const LIMIT: Duration = Duration::from_secs(25);

/// The runtime gives a start 90 s for its guest (docs/runtime-capability-contract.md),
/// more than a client waits by itself.
const START_LIMIT: Duration = Duration::from_secs(120);

fn image() -> String {
    std::env::var("NANOSB_TEST_IMAGE").unwrap_or_else(|_| "library/alpine:latest".into())
}

/// Says "log one", and ends with 3 once `/tmp/go` is there.
const UNTIL_TOLD: &str =
    "echo 'log one'; while [ ! -e /tmp/go ]; do sleep 0.05; done; echo 'log two'; exit 3";

fn sandbox(d: &Daemon, name: &str, script: &str) -> SandboxGuard {
    sandbox_within(d, name, script, Duration::from_secs(30))
}

fn sandbox_within(d: &Daemon, name: &str, script: &str, limit: Duration) -> SandboxGuard {
    let client = SandboxClient::connect(&d.socket).unwrap();
    let client = client.with_timeout(limit);
    images::pull_once(&image(), |i| client.image_pull(i, |_| ()));
    let spec = SandboxBuilder::new(image())
        .name(name)
        .cpus(1)
        .memory_mb(256)
        .command("sh", &["-c", script]);
    client.create_with(spec).expect("create");
    SandboxGuard {
        client,
        name: name.into(),
    }
}

/// How a sandbox is ended here, and the exit code that a `wait` tells.
#[derive(Debug, Clone, Copy, PartialEq)]
enum How {
    ByItself,
    Stop,
    Kill,
    Remove,
    SupervisorKilled,
}

const HOWS: [How; 5] = [
    How::ByItself,
    How::Stop,
    How::Kill,
    How::Remove,
    How::SupervisorKilled,
];

impl How {
    fn exit_code(self) -> i32 {
        match self {
            How::ByItself => 3,
            How::Stop | How::Kill | How::Remove => 0,
            How::SupervisorKilled => 255,
        }
    }

    fn end(self, sb: &nanosb_client::Sandbox) -> Result<(), Error> {
        match self {
            How::ByItself => sb.fs_write("/tmp/go", b"").or(Ok(())),
            How::Stop => sb.stop(false),
            How::Kill => sb.kill(),
            How::Remove => sb.remove(true),
            How::SupervisorKilled => {
                let state = read_state(sb.name()).expect("state.json");
                let pid = state["supervisor_pid"].as_i64().unwrap() as i32;
                let network = network_of(pid);
                terminate(pid, StopKind::Force)?;
                // (It outlives a supervisor that is killed on macOS.)
                for pid in network {
                    let _ = terminate(pid, StopKind::Force);
                }
                Ok(())
            }
        }
    }
}

/// The `gvproxy` that the supervisor `pid` started. Windows ends it itself.
fn network_of(pid: i32) -> Vec<i32> {
    if cfg!(windows) {
        return Vec::new();
    }
    let found = std::process::Command::new("pgrep")
        .args(["-P", &pid.to_string(), "gvproxy"])
        .output()
        .expect("pgrep");
    let pids = String::from_utf8_lossy(&found.stdout);
    pids.lines().filter_map(|l| l.trim().parse().ok()).collect()
}

/// What the supervisor of the sandbox `name` kept of its console, byte for byte.
fn records(name: &str) -> String {
    let logs = nanosb_client::sandbox_dir(name).join("logs");
    let of = |file: &str| match std::fs::read(logs.join(file)) {
        Ok(bytes) => format!("{file}: \"{}\"", bytes.escape_ascii()),
        Err(e) => format!("{file}: {e}"),
    };
    ["stdout.log", "stderr.log", "supervisor.log"]
        .map(of)
        .join(", ")
}

/// End `sb` as `how` says while it is asked from all sides; what went wrong.
fn asked_while_it_ends(sb: &SandboxGuard, how: How) -> Vec<String> {
    let wrong = Mutex::new(Vec::new());
    let says = |who: &str, what: String| wrong.lock().unwrap().push(format!("{who}: {what}"));
    let told = AtomicBool::new(false);
    let begun = AtomicUsize::new(0);
    let socket = sb.client.clone();
    let on = || socket.sandbox(sb.name.clone());
    // One that was removed may be gone for who asks after the end.
    let gone = |e: &Error| how == How::Remove && e.code() == Some(ErrorCode::NotFound);
    std::thread::scope(|scope| {
        // Two that wait from the start, and more that come while it ends.
        for n in 0..8u64 {
            let (on, says, told, begun) = (&on, &says, &told, &begun);
            scope.spawn(move || {
                if n >= 2 {
                    while !told.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    std::thread::sleep(Duration::from_millis((n - 2) * 40));
                } else {
                    begun.fetch_add(1, Ordering::SeqCst);
                }
                let since = Instant::now();
                match on().wait(Some(LIMIT)) {
                    Ok((code, _, SandboxState::Stopped)) if code == how.exit_code() => {}
                    Err(e) if n >= 2 && gone(&e) => {}
                    other => says(
                        "wait",
                        format!("{n}: {other:?} after {:?}", since.elapsed()),
                    ),
                }
            });
        }
        // Follow the log: all of it, then the end.
        let (follow, log) = mpsc::channel();
        let (following, first_line) = mpsc::channel();
        let raw = Arc::new(Mutex::new(Vec::new()));
        let (follower, seen) = (on(), raw.clone());
        std::thread::spawn(move || {
            let mut lines = String::new();
            let end = follower.logs_follow(None, |line| {
                seen.lock().unwrap().push(line.data.clone());
                // (The guest agent says something, too.)
                if line.data.starts_with("log ") {
                    lines.push_str(&line.data);
                    lines.push('\n');
                    let _ = following.send(());
                }
            });
            let _ = follow.send((lines, end));
        });
        if first_line.recv_timeout(LIMIT).is_err() {
            // All that is known of it, and then its end: those that wait wait for that.
            let lines = raw.lock().unwrap().clone();
            says(
                "the first line",
                format!("it did not come: {lines:?}, {}", records(&sb.name)),
            );
            told.store(true, Ordering::SeqCst);
            if let Err(e) = on().remove(true) {
                says("the end", e.to_string());
            }
            return;
        }
        // Ask for the state, over and over.
        scope.spawn(|| {
            begun.fetch_add(1, Ordering::SeqCst);
            let since = Instant::now();
            loop {
                match on().state() {
                    Ok(SandboxState::Running) if since.elapsed() < LIMIT => {}
                    Ok(SandboxState::Stopped) => return,
                    Err(e) if gone(&e) => return,
                    other => {
                        return says("state", format!("{other:?} after {:?}", since.elapsed()))
                    }
                }
            }
        });
        while begun.load(Ordering::SeqCst) < 3 {
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(50));
        told.store(true, Ordering::SeqCst);
        if let Err(e) = how.end(&on()) {
            says("the end", e.to_string());
        }
        match log.recv_timeout(LIMIT) {
            Ok((lines, Ok(()))) => {
                let want = match how {
                    How::ByItself => "log one\nlog two\n",
                    _ => "log one\n",
                };
                if lines != want {
                    says("logs", format!("{lines:?}"));
                }
            }
            Ok((_, Err(e))) => says("logs", e.to_string()),
            Err(_) => says("logs", "the follow did not end".into()),
        }
    });
    wrong.into_inner().unwrap()
}

/// The race at the end of a sandbox, many times, a few sandboxes at once.
#[test]
#[ignore = "boots many microVMs"]
fn many_ends_under_load() {
    let rounds = std::env::var("NANOSB_END_ROUNDS").map_or(120, |v| v.parse().unwrap());
    let d = start_daemon("end");
    let next = AtomicUsize::new(0);
    let wrong = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| loop {
                let n = next.fetch_add(1, Ordering::SeqCst);
                if n >= rounds {
                    return;
                }
                // Most end by themselves: that is the shortest way.
                let how = if n.is_multiple_of(2) {
                    How::ByItself
                } else {
                    HOWS[1 + (n / 2) % 4]
                };
                let name = format!("e{}-{n}", std::process::id());
                let sb = sandbox(&d, &name, UNTIL_TOLD);
                for w in asked_while_it_ends(&sb, how) {
                    eprintln!("round {n}, {how:?}: {w}");
                    wrong
                        .lock()
                        .unwrap()
                        .push(format!("round {n}, {how:?}: {w}"));
                }
            });
        }
    });
    let wrong = wrong.into_inner().unwrap();
    eprintln!(
        "{rounds} sandboxes, {} without the right answer",
        wrong.len()
    );
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The guest adds its console while it boots, on a busy host after its first program
/// has looked for it: all that the workload said was lost then. Each sandbox says a
/// line on both streams at once, while every core of the host has more than enough to
/// do.
#[test]
#[ignore = "boots many microVMs"]
fn the_first_output_is_there_on_a_busy_host() {
    const SCRIPT: &str =
        "echo 'log out'; echo 'log err' >&2; while [ ! -e /tmp/go ]; do sleep 0.05; done";
    let rounds = std::env::var("NANOSB_START_ROUNDS").map_or(60, |v| v.parse().unwrap());
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    // The host admits two sandboxes for each core (`HostBudget`).
    let at_once = (2 * cores).min(16);
    eprintln!("{rounds} sandboxes, {at_once} at once, on {cores} cores");
    let d = start_daemon("first");
    let (over, next) = (AtomicBool::new(false), AtomicUsize::new(0));
    let wrong = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..2 * cores {
            scope.spawn(|| {
                while !over.load(Ordering::Relaxed) {
                    std::hint::spin_loop();
                }
            });
        }
        let starters: Vec<_> = (0..at_once)
            .map(|_| {
                scope.spawn(|| loop {
                    let n = next.fetch_add(1, Ordering::SeqCst);
                    if n >= rounds {
                        return;
                    }
                    let name = format!("f{}-{n}", std::process::id());
                    let asked = Instant::now();
                    let sb = sandbox_within(&d, &name, SCRIPT, START_LIMIT);
                    eprintln!("round {n}: started after {:.1?}", asked.elapsed());
                    let on = sb.client.sandbox(name.clone());
                    let since = Instant::now();
                    let said = loop {
                        let log = on.logs(None).expect("logs");
                        let mut said: Vec<_> = log.into_iter().map(|l| l.data).collect();
                        said.retain(|l| l.starts_with("log "));
                        said.sort();
                        if said.len() >= 2 || since.elapsed() > LIMIT {
                            break said;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    };
                    if said != ["log err", "log out"] {
                        eprintln!("round {n}: {said:?}");
                        wrong.lock().unwrap().push(format!("round {n}: {said:?}"));
                    }
                })
            })
            .collect();
        let ended: Vec<_> = starters.into_iter().map(|t| t.join()).collect();
        over.store(true, Ordering::Relaxed);
        ended.into_iter().for_each(|t| t.unwrap());
    });
    let wrong = wrong.into_inner().unwrap();
    assert!(
        wrong.is_empty(),
        "{} of {rounds} lost output, {at_once} at once:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// A restart in place is no end: a wait goes on until the sandbox ends, and so
/// does a followed log.
#[test]
#[ignore = "boots a microVM"]
fn a_restart_in_place_ends_no_wait() {
    let d = start_daemon("again");
    let name = format!("again{}", std::process::id());
    let sb = sandbox(&d, &name, UNTIL_TOLD);
    let on = || sb.client.sandbox(name.clone());
    let (tx, rx) = mpsc::channel();
    let patient = SandboxClient::connect(&d.socket).unwrap();
    let waiter = patient.with_timeout(2 * LIMIT).sandbox(name.clone());
    std::thread::spawn(move || tx.send(waiter.wait(None)));
    std::thread::sleep(Duration::from_millis(300));
    on().restart().expect("restart");
    assert!(
        rx.recv_timeout(Duration::from_secs(1)).is_err(),
        "the wait ended with the restart"
    );
    assert_eq!(on().state().unwrap(), SandboxState::Running);
    on().fs_write("/tmp/go", b"").unwrap();
    let ended = rx.recv_timeout(LIMIT).expect("the wait did not end");
    let (code, _, state) = ended.expect("wait");
    assert_eq!((code, state), (3, SandboxState::Stopped));
}

/// One who reads slowly keeps no supervisor from ending, and gets all of the log
/// and its end nevertheless.
#[test]
#[ignore = "boots a microVM"]
fn a_slow_reader_gets_the_whole_log() {
    const LINES: usize = 40_000;
    let d = start_daemon("slow");
    let name = format!("slow{}", std::process::id());
    let fill = "x".repeat(100);
    let script = format!(
        "echo 'log one'; while [ ! -e /tmp/go ]; do sleep 0.05; done; \
         i=0; while [ $i -lt {LINES} ]; do echo \"$i {fill}\"; i=$((i+1)); done"
    );
    let sb = sandbox(&d, &name, &script);
    let on = sb.client.sandbox(name.clone());
    let follower = on.clone();
    let (tx, rx) = mpsc::channel();
    let (begin, begun) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        let mut lines = Vec::new();
        let end = follower.logs_follow(None, |line| {
            if line.data == "log one" {
                // Nothing is read until the sandbox is over.
                let _ = begun.recv_timeout(4 * LIMIT);
            }
            lines.push(line.data);
        });
        let _ = tx.send((lines, end));
    });
    let supervisor = read_state(&name).unwrap()["supervisor_pid"]
        .as_i64()
        .unwrap() as i32;
    std::thread::sleep(Duration::from_millis(500));
    on.fs_write("/tmp/go", b"").unwrap();
    let (code, ..) = on.wait(Some(LIMIT)).expect("wait");
    assert_eq!(code, 0);
    let since = Instant::now();
    let ended = |p: nanosb_platform::process::ProcessHandle| p.wait_exit(Duration::ZERO);
    while nanosb_platform::process::ProcessHandle::open(supervisor)
        .is_ok_and(|p| !ended(p).unwrap_or(false))
    {
        assert!(since.elapsed() < LIMIT / 2, "the supervisor stays");
        std::thread::sleep(Duration::from_millis(50));
    }
    begin.send(()).unwrap();
    let (lines, end) = rx.recv_timeout(LIMIT).expect("the follow did not end");
    end.expect("follow");
    let numbered = lines.iter().filter(|l| l.ends_with(&fill)).count();
    assert_eq!(numbered, LINES);
}
