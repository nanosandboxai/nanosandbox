//! A sandbox's root disk survives its VM being killed: whenever the VM goes
//! (Kill, Stop, a crash of the VM process, Pause then Kill) while the guest
//! writes, the disk is a consistent ext4 (its journal replayed), the sandbox
//! starts again, and what the guest had synced is there.
//!
//! Each round boots a sandbox, writes under load for a given time, takes the
//! VM down, checks the disk image on the host and starts it again, then does
//! the same to the second boot.
//!
//!   NANOSB_RUNTIME_BIN=<a codesigned nanosb-runtime> \
//!     cargo test -p nanosb-client --test kill_durability_live -- --ignored --nocapture
//!
//! `NANOSB_KILL_ROUNDS` (default 10), `NANOSB_KILL_SECS` (default
//! `1,3,10,30`), `NANOSB_KILL_HOW` (default `kill`; `stop`, `crash`,
//! `pause`), `NANOSB_KILL_JOBS` (sandboxes at a time, default 3).
//! `NANOSB_E2FSCK` names `e2fsck` (required where a disk is checked). Needs
//! what `unix_disk_live` needs. On Windows run `a_kill_does_not_wait` and
//! `a_snapshot_holds`, which need no `e2fsck`. `a_snapshot_holds` needs a host
//! that copies disks: on macOS (APFS clones them within a volume) set
//! `NANOSB_TEST_SNAPSHOTS` to a folder on another APFS volume, e.g. a mounted
//! `hdiutil create -type SPARSE -fs APFS` image; `$NANOSB_HOME/snapshots` is
//! then a link to it, and what was there is put back at the end. Not HFS+ or ExFAT: without sparse files the copy of a
//! sparse disk fills them, and the snapshot fails before it holds the VM.

#[path = "live_common/hub.rs"]
mod hub;
use hub::hub;

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

use nanosb_client::{Sandbox, SandboxBuilder, SandboxClient};
use nanosb_protocol::{ErrorCode, SandboxState};

/// Whether `$NANOSB_HOME/snapshots` is where the others' snapshots are: written while a
/// test has it lead elsewhere ([`Elsewhere`]).
static SNAPSHOTS: RwLock<()> = RwLock::new(());

struct Daemon {
    child: Child,
    socket: PathBuf,
    dir: PathBuf,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn start_daemon() -> Daemon {
    start_daemon_at("nsbk")
}

fn start_daemon_at(tag: &str) -> Daemon {
    let bin = std::env::var_os("NANOSB_RUNTIME_BIN").expect("NANOSB_RUNTIME_BIN");
    // Short: the helper socket path must fit a sockaddr_un.
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::SeqCst);
    let base = if cfg!(windows) {
        std::env::temp_dir()
    } else {
        PathBuf::from("/tmp")
    };
    let dir = base.join(format!("{tag}{n}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("helper.sock");
    let child = Command::new(&bin)
        // Its supervisors are this binary too.
        .env("NANOSB_BINARY_PATH", &bin)
        .arg("serve")
        .arg("--socket")
        .arg(&socket)
        .spawn()
        .expect("spawn nanosb-runtime");
    let d = Daemon { child, socket, dir };
    let deadline = Instant::now() + Duration::from_secs(15);
    while SandboxClient::connect(&d.socket).is_err() {
        assert!(Instant::now() < deadline, "helper never answered");
        std::thread::sleep(Duration::from_millis(100));
    }
    d
}

fn env<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn sh(sb: &Sandbox, script: &str) -> Result<String, String> {
    let out = sb
        .exec("sh", &["-c", script])
        .map_err(|e| format!("exec: {e}"))?;
    if out.exit_code == 0 {
        Ok(out.stdout)
    } else {
        Err(format!(
            "exit {}: {}{}",
            out.exit_code, out.stdout, out.stderr
        ))
    }
}

/// Creates, renames, deletes and appends in many directories, for ever, in
/// the background: at most 60 MiB at a time, about 3 MiB/s (freed blocks are
/// not given back to the host, so the disk image grows by that).
const LOAD: &str = "mkdir -p /load; (i=0; while :; do \
    d=/load/d$((i % 40)); mkdir -p $d/s$((i % 7)); \
    dd if=/dev/urandom of=$d/t bs=16k count=$((i % 8 + 1)) 2>/dev/null; \
    mv $d/t $d/s$((i % 7))/f$((i % 11)); echo line $i >> /load/log; \
    [ $((i % 5)) = 0 ] && rm -rf /load/d$(((i + 20) % 40)); \
    i=$((i + 1)); sleep 0.02; done) >/dev/null 2>&1 &";

struct How(String);

impl How {
    /// Take the VM of `sb` down and wait until the sandbox stopped.
    fn down(&self, sb: &Sandbox, dir: &Path) -> Result<(), String> {
        let e = |e: nanosb_client::Error| e.to_string();
        match self.0.as_str() {
            "stop" => sb.stop(false).map_err(e)?,
            "crash" => {
                let raw = std::fs::read_to_string(dir.join("state.json")).unwrap();
                let state: serde_json::Value = serde_json::from_str(&raw).unwrap();
                let pid = state["pid"].as_i64().unwrap() as i32;
                nanosb_platform::process::terminate(pid, nanosb_platform::process::StopKind::Force)
                    .map_err(|e| e.to_string())?;
            }
            "pause" => {
                sb.pause().map_err(e)?;
                std::thread::sleep(Duration::from_millis(300));
                sb.kill().map_err(e)?;
            }
            _ => sb.kill().map_err(e)?,
        }
        match sb.wait_until_stopped(Duration::from_secs(60)) {
            Ok(_) => Ok(()),
            // A crash ends in the error state.
            Err(_) if self.0 == "crash" => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// Without it a damaged disk would go unnoticed.
fn e2fsck() -> std::ffi::OsString {
    std::env::var_os("NANOSB_E2FSCK").expect("NANOSB_E2FSCK must name e2fsck")
}

/// The disk as the next boot's kernel sees it: its journal replayed, then
/// checked in full, on a copy-on-write copy.
fn check_disk(disk: &Path) -> Result<(), String> {
    let fsck = e2fsck();
    let copy = disk.with_extension("check");
    nanosb_platform::sparse::copy_sparse(disk, &copy).unwrap();
    let _ = Command::new(&fsck)
        .args(["-y", "-E", "journal_only"])
        .arg(&copy)
        .output();
    let out = Command::new(&fsck).arg("-fn").arg(&copy).output().unwrap();
    let _ = std::fs::remove_file(&copy);
    if out.status.code() == Some(0) {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    Err(format!(
        "e2fsck {:?}: {}",
        out.status.code(),
        lines[..lines.len().min(6)].join(" / ")
    ))
}

/// What one boot went through.
#[derive(Default, Debug)]
struct Seen {
    disk: Option<String>,
    start: Option<String>,
    lost_synced: Vec<String>,
    /// Unsynced files written this long (s) before the end: kept or not.
    unsynced: Vec<(u64, bool)>,
}

/// One boot under load for `secs`, its VM taken down, checked and started.
fn one_boot(sb: &Sandbox, dir: &Path, how: &How, secs: u64, boot: u32) -> Seen {
    let mut seen = Seen::default();
    let t0 = Instant::now();
    sh(sb, LOAD).expect("load");
    sh(
        sb,
        &format!("mkdir -p /keep && echo {boot} > /keep/synced{boot} && sync"),
    )
    .expect("sync");
    // Unsynced files, written 8, 3 and 0 s before the end.
    let mut wrote = Vec::new();
    for before in [8u64, 3, 0] {
        if before > secs {
            continue;
        }
        let at = Duration::from_secs(secs - before);
        if let Some(d) = at.checked_sub(t0.elapsed()) {
            std::thread::sleep(d);
        }
        sh(
            sb,
            &format!("echo {boot}-{before} > /keep/late{boot}-{before}"),
        )
        .expect("write");
        wrote.push(before);
    }
    if let Err(e) = how.down(sb, dir) {
        seen.start = Some(format!("not stopped: {e}"));
        return seen;
    }
    seen.disk = check_disk(&dir.join("rw.ext4")).err();
    if let Err(e) = sb.start() {
        seen.start = Some(e.to_string().chars().take(300).collect());
        return seen;
    }
    for b in 1..=boot {
        match sh(sb, &format!("cat /keep/synced{b}")) {
            Ok(s) if s.trim() == b.to_string() => {}
            other => seen.lost_synced.push(format!("synced{b}: {other:?}")),
        }
    }
    for before in wrote {
        let kept = sh(sb, &format!("cat /keep/late{boot}-{before}"))
            .is_ok_and(|s| s.trim() == format!("{boot}-{before}"));
        seen.unsynced.push((before, kept));
    }
    // Every file and directory reads, and the kernel has no complaint.
    if let Err(e) = sh(
        sb,
        "set -e; find /load /keep -type f -exec cat {} + > /dev/null; echo x > /keep/w; \
         ! dmesg | grep -E 'EXT4-fs (error|warning)|I/O error'",
    ) {
        seen.start = Some(format!("after the start: {}", &e[..e.len().min(300)]));
    }
    seen
}

#[test]
#[ignore = "boots microVMs; about 10 minutes with the defaults"]
fn a_killed_vm_leaves_a_disk_that_starts() {
    // Before any boot.
    e2fsck();
    let d = start_daemon();
    let rounds: usize = env("NANOSB_KILL_ROUNDS", 10);
    let jobs: usize = env("NANOSB_KILL_JOBS", 3);
    let how = How(env("NANOSB_KILL_HOW", "kill".to_string()));
    let secs: Vec<u64> = env("NANOSB_KILL_SECS", "1,3,10,30".to_string())
        .split(',')
        .map(|s| s.parse().unwrap())
        .collect();
    let image = std::env::var("NANOSB_TEST_IMAGE").unwrap_or("library/alpine:latest".into());
    let cases: Vec<(u64, usize)> = secs
        .iter()
        .flat_map(|s| (0..rounds).map(move |r| (*s, r)))
        .collect();
    let next = AtomicUsize::new(0);
    let results = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..jobs {
            s.spawn(|| loop {
                let Some((secs, round)) = cases.get(next.fetch_add(1, Ordering::SeqCst)) else {
                    return;
                };
                let client = SandboxClient::connect(&d.socket).unwrap();
                let name = format!("k{}-{secs}-{round}", std::process::id());
                let sb = client
                    .create_with(SandboxBuilder::new(&image).memory_mb(512).name(&name))
                    .expect("create");
                let dir = nanosb_client::sandbox_dir(&name);
                for boot in 1..=2 {
                    let seen = one_boot(&sb, &dir, &how, *secs, boot);
                    let started = seen.start.is_none();
                    results.lock().unwrap().push((*secs, boot, seen));
                    if !started {
                        break;
                    }
                }
                let _ = sb.stop(true);
                let _ = sb.wait_until_stopped(Duration::from_secs(60));
                let _ = sb.remove(true);
                let _ = std::fs::remove_dir_all(&dir);
            });
        }
    });
    let results = results.into_inner().unwrap();
    let mut bad = 0;
    for s in &secs {
        for boot in 1..=2 {
            let of: Vec<_> = results
                .iter()
                .filter(|(a, b, _)| a == s && *b == boot)
                .map(|(_, _, r)| r)
                .collect();
            let disk = of.iter().filter(|r| r.disk.is_some()).count();
            let start = of.iter().filter(|r| r.start.is_some()).count();
            let lost = of.iter().filter(|r| !r.lost_synced.is_empty()).count();
            bad += disk + start + lost;
            let late: Vec<String> = [8u64, 3, 0]
                .iter()
                .filter_map(|b| {
                    let k: Vec<bool> = of
                        .iter()
                        .flat_map(|r| &r.unsynced)
                        .filter(|(x, _)| x == b)
                        .map(|(_, k)| *k)
                        .collect();
                    (!k.is_empty()).then(|| {
                        format!(
                            "{b}s before {}/{}",
                            k.iter().filter(|k| **k).count(),
                            k.len()
                        )
                    })
                })
                .collect();
            eprintln!(
                "{} at {s:>2} s, boot {boot}: {} rounds, damaged disk {disk}, failed start {start}, lost synced {lost}; unsynced kept: {}",
                how.0, of.len(), late.join(", ")
            );
            if let Some(r) = of
                .iter()
                .find(|r| r.disk.is_some() || r.start.is_some() || !r.lost_synced.is_empty())
            {
                eprintln!("    e.g. {r:?}");
            }
        }
    }
    assert_eq!(bad, 0, "see above");
}

/// The guest does not decide how long the end of its sandbox takes: with its
/// exec agent frozen, and with a `sync` that prints for ever, a Kill is done
/// within 3 s, also one asked for during a graceful Stop; a Stop ends within
/// its sync's 5 s, and a restart comes back.
#[test]
#[ignore = "boots microVMs"]
fn a_kill_does_not_wait_for_the_guest() {
    let d = start_daemon();
    let client = SandboxClient::connect(&d.socket).unwrap();
    let image = std::env::var("NANOSB_TEST_IMAGE").unwrap_or("library/alpine:latest".into());
    let hang = "nohup sh -c 'sleep 1; kill -STOP $(pidof exec-agent)' >/dev/null 2>&1 &";
    let talk = "rm -f /bin/sync; printf '#!/bin/sh\\nexec yes xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\\n' > /bin/sync; chmod +x /bin/sync";
    for (what, script) in [("hangs", hang), ("talks", talk)] {
        for how in ["kill", "stop", "kill after stop", "restart"] {
            let name = format!("kfast{}-{what}-{}", std::process::id(), how.len());
            let dir = nanosb_client::sandbox_dir(&name);
            let sb = client
                .create_with(SandboxBuilder::new(&image).memory_mb(512).name(&name))
                .expect("create");
            sh(&sb, script).unwrap();
            std::thread::sleep(Duration::from_secs(2));
            if what == "hangs" {
                let (tx, rx) = std::sync::mpsc::channel();
                let other = client.sandbox(&name);
                std::thread::spawn(move || tx.send(other.exec("true", &[]).is_ok()));
                assert!(
                    rx.recv_timeout(Duration::from_millis(500)) != Ok(true),
                    "the agent still answers"
                );
            }
            let mut t = Instant::now();
            let within = match how {
                "kill" => {
                    sb.kill().unwrap();
                    3
                }
                "stop" => {
                    sb.stop(false).unwrap();
                    8
                }
                "kill after stop" => {
                    // `stop` returns once the stop has begun: the kill follows
                    // at once, from a connection of its own.
                    let second = SandboxClient::connect(&d.socket).unwrap();
                    sb.stop(false).unwrap();
                    t = Instant::now();
                    if let Err(e) = second.sandbox(&name).kill() {
                        // The stop may be done already: the one refusal there is.
                        let gone = matches!(&e, nanosb_client::Error::Protocol(p)
                            if p.code == ErrorCode::InvalidState
                                && p.message.contains("is not running"));
                        assert!(
                            gone && sb.state().unwrap() == SandboxState::Stopped,
                            "a kill while it stops: {e}"
                        );
                    }
                    3
                }
                _ => {
                    sb.restart().expect("restart");
                    assert!(sh(&sb, "echo back").is_ok());
                    15
                }
            };
            if how != "restart" {
                sb.wait_until_stopped(Duration::from_secs(60)).unwrap();
            }
            let took = t.elapsed();
            eprintln!("guest {what}: {how} took {took:?}");
            let _ = sb.stop(true);
            let _ = sb.wait_until_stopped(Duration::from_secs(60));
            let _ = sb.remove(true);
            let _ = std::fs::remove_dir_all(&dir);
            assert!(
                took < Duration::from_secs(within),
                "{what}, {how}: {took:?}"
            );
        }
    }
}

/// A disk made without a journal (by an earlier development version) boots
/// as it is; one the guest finds damaged fails the start, which says what to
/// do and leaves the disk alone.
#[test]
#[ignore = "boots microVMs; needs tune2fs and debugfs beside NANOSB_E2FSCK"]
fn an_old_disk_boots_and_a_damaged_one_says_so() {
    let tool = |name: &str, args: &[&str], disk: &Path| {
        let bin = PathBuf::from(e2fsck()).with_file_name(name);
        let out = Command::new(bin).args(args).arg(disk).output().unwrap();
        assert!(out.status.success(), "{name}: {out:?}");
    };
    let d = start_daemon();
    let client = SandboxClient::connect(&d.socket).unwrap();
    let image = std::env::var("NANOSB_TEST_IMAGE").unwrap_or("library/alpine:latest".into());
    let name = format!("kold{}", std::process::id());
    let dir = nanosb_client::sandbox_dir(&name);
    let disk = dir.join("rw.ext4");
    let sb = client
        .create_with(SandboxBuilder::new(&image).memory_mb(512).name(&name))
        .expect("create");
    sh(&sb, "echo mine > /mine").unwrap();
    let stop = || {
        sb.stop(false).unwrap();
        sb.wait_until_stopped(Duration::from_secs(60)).unwrap();
    };
    stop();
    tool("tune2fs", &["-f", "-O", "^has_journal"], &disk);
    sb.start().expect("start without a journal");
    assert_eq!(sh(&sb, "cat /mine").unwrap().trim(), "mine");
    stop();
    // Its root directory's inode is gone.
    tool("debugfs", &["-w", "-R", "clri <2>"], &disk);
    let said = sb.start().expect_err("a damaged disk starts").to_string();
    eprintln!("{said}");
    let reason = "disk is damaged: give it a new one";
    assert!(said.contains(reason), "{said}");
    let state = std::fs::read_to_string(dir.join("state.json")).unwrap();
    assert!(state.contains(reason), "{state}");
    assert!(disk.exists() && !dir.join("rw-damaged.ext4").exists());
    // `nanosb restart --new-disk`: it runs on a new one, `state/` as it was.
    std::fs::create_dir_all(dir.join("state")).unwrap();
    std::fs::write(dir.join("state/talk"), "kept").unwrap();
    let new_disk = || {
        let runtime = std::env::var_os("NANOSB_RUNTIME_BIN").unwrap();
        let cli = std::env::var_os("NANOSB_CLI")
            .map_or_else(|| Path::new(&runtime).with_file_name("nanosb"), Into::into);
        let args = ["restart", "--new-disk", &name];
        let out = Command::new(cli).args(args).output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
        eprintln!("{said}");
        (out.status.success(), said.into_owned())
    };
    let (ok, said) = new_disk();
    assert!(ok && said.contains("on a new disk"), "{said}");
    assert!(!dir.join("rw-damaged.ext4").exists());
    assert!(sh(&sb, "test ! -e /mine && echo x > /new").is_ok());
    let talk = std::fs::read_to_string(dir.join("state/talk")).unwrap();
    assert_eq!(talk, "kept");
    let state = std::fs::read_to_string(dir.join("state.json")).unwrap();
    assert!(!state.contains(reason), "{state}");
    // Refused for a disk that is fine, also with a kept one beside it.
    stop();
    std::fs::write(dir.join("rw-damaged.ext4"), "older").unwrap();
    let (ok, said) = new_disk();
    assert!(!ok && said.contains("is not damaged"), "{said}");
    std::fs::remove_file(dir.join("rw-damaged.ext4")).unwrap();
    // The swap was cut short right after the disk was set aside. (Without its
    // journal: the next mount would replay the inode from it.)
    tool("tune2fs", &["-f", "-O", "^has_journal"], &disk);
    tool("debugfs", &["-w", "-R", "clri <2>"], &disk);
    sb.start().expect_err("a damaged disk starts");
    std::fs::rename(&disk, dir.join("rw-damaged.ext4")).unwrap();
    let (ok, said) = new_disk();
    assert!(ok, "{said}");
    assert!(sh(&sb, "test ! -e /new").is_ok());
    assert!(disk.exists() && !dir.join("rw-damaged.ext4").exists());
    // A restart in place that fails on it: what its message advises works at
    // once, and so does a plain start.
    stop();
    let bad = d.dir.join("bad.ext4");
    nanosb_platform::sparse::copy_sparse(&disk, &bad).unwrap();
    tool("tune2fs", &["-f", "-O", "^has_journal"], &bad);
    tool("debugfs", &["-w", "-R", "clri <2>"], &bad);
    sb.start().expect("start");
    let swap_in = || {
        // Under the VM that runs: it has its own open.
        std::fs::rename(&disk, d.dir.join("was.ext4")).unwrap();
        nanosb_platform::sparse::copy_sparse(&bad, &disk).unwrap();
    };
    swap_in();
    let said = sb
        .restart()
        .expect_err("a damaged disk restarts")
        .to_string();
    assert!(said.contains(reason), "{said}");
    let t = Instant::now();
    let (ok, said) = new_disk();
    assert!(ok, "{said}");
    assert!(sh(&sb, "echo runs").is_ok());
    swap_in();
    sb.restart().expect_err("a damaged disk restarts");
    std::fs::rename(d.dir.join("was.ext4"), &disk).unwrap();
    sb.start().expect("a plain start after a failed restart");
    eprintln!("both ways out took {:?}", t.elapsed());
    assert!(t.elapsed() < Duration::from_secs(40), "{:?}", t.elapsed());
    stop();
    sb.remove(true).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A VM ends by itself once its supervisor is killed: nothing asks for it
/// here, nothing looks at the sandbox until it is gone.
#[test]
#[ignore = "boots microVMs"]
fn a_vm_ends_with_its_supervisor() {
    use nanosb_platform::process::{is_alive, terminate, StopKind};
    let d = start_daemon();
    let client = SandboxClient::connect(&d.socket).unwrap();
    let image = std::env::var("NANOSB_TEST_IMAGE").unwrap_or("library/alpine:latest".into());
    let name = format!("kself{}", std::process::id());
    let dir = nanosb_client::sandbox_dir(&name);
    let sb = client
        .create_with(SandboxBuilder::new(&image).memory_mb(512).name(&name))
        .expect("create");
    sh(&sb, LOAD).unwrap();
    let raw = std::fs::read_to_string(dir.join("state.json")).unwrap();
    let state: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let pid = |key: &str| state[key].as_i64().unwrap() as i32;
    let (supervisor, vm) = (pid("supervisor_pid"), pid("pid"));
    assert!(supervisor != vm && is_alive(vm));
    let t = Instant::now();
    terminate(supervisor, StopKind::Force).unwrap();
    while is_alive(vm) {
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "the VM {vm} still runs"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    eprintln!("the VM ended {:?} after its supervisor", t.elapsed());
    sb.start().expect("start again");
    let _ = sb.stop(true);
    let _ = sb.wait_until_stopped(Duration::from_secs(60));
    let _ = sb.remove(true);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A snapshot of a sandbox that writes all the time holds a sound disk, and
/// the sandbox runs on. Where the host clones files (APFS) it never stops;
/// elsewhere (Linux; on macOS with `$NANOSB_HOME/snapshots` a link to another
/// volume) its VM is suspended for the copy.
#[test]
#[ignore = "boots microVMs"]
fn a_snapshot_under_load_holds_a_sound_disk() {
    let _here = SNAPSHOTS.read().unwrap_or_else(|e| e.into_inner());
    e2fsck();
    let d = start_daemon();
    let client = SandboxClient::connect(&d.socket).unwrap();
    let image = std::env::var("NANOSB_TEST_IMAGE").unwrap_or("library/alpine:latest".into());
    let name = format!("ksnap{}", std::process::id());
    let dir = nanosb_client::sandbox_dir(&name);
    let sb = client
        .create_with(SandboxBuilder::new(&image).memory_mb(512).name(&name))
        .expect("create");
    sh(&sb, LOAD).unwrap();
    sh(
        &sb,
        "dd if=/dev/urandom of=/fill bs=1M count=200 2>/dev/null; echo 1 > /synced; sync",
    )
    .unwrap();
    let mut bad = Vec::new();
    for round in 0..env("NANOSB_KILL_ROUNDS", 5) {
        std::thread::sleep(Duration::from_secs(1));
        let t = Instant::now();
        let snap = sb.snapshot_create(None).expect("snapshot");
        let took = t.elapsed();
        let disk = PathBuf::from(snap.path.as_ref().unwrap()).join("state/rw.ext4");
        let found = check_disk(&disk);
        eprintln!("round {round}: snapshot in {took:?}, disk {found:?}");
        bad.extend(found.err());
        sb.snapshot_remove(&snap.id).unwrap();
        let lines = || sh(&sb, "wc -l < /load/log").unwrap();
        let before = lines();
        std::thread::sleep(Duration::from_millis(500));
        assert_ne!(before, lines(), "the guest runs on");
    }
    let _ = sb.stop(true);
    let _ = sb.wait_until_stopped(Duration::from_secs(60));
    let _ = sb.remove(true);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(bad.is_empty(), "{bad:?}");
}

/// A folder that is a link to `other` until this is dropped, also by a panic. What
/// was there, an earlier suite's, is moved aside meanwhile and never deleted.
struct Elsewhere {
    at: PathBuf,
    /// Where the folder is that belongs at `at`.
    aside: Option<PathBuf>,
}

impl Elsewhere {
    fn link(at: &Path, other: &Path) -> Self {
        let named = |n: u32| {
            let name = at.file_name().unwrap().to_string_lossy();
            at.with_file_name(format!("{name}.aside-{n}"))
        };
        let there = |p: &Path| p.symlink_metadata().is_ok();
        // A link to `other` is what a test that was killed left, with the folder
        // aside.
        let left = at.is_symlink() && at.canonicalize().ok() == other.canonicalize().ok();
        let aside = if left {
            unlink(at).unwrap();
            Some(named(0)).filter(|p| there(p))
        } else if there(at) {
            let free = (0..).map(named).find(|p| !there(p)).unwrap();
            std::fs::rename(at, &free).unwrap();
            Some(free)
        } else {
            None
        };
        let this = Self {
            at: at.to_path_buf(),
            aside,
        };
        #[cfg(unix)]
        std::os::unix::fs::symlink(other, at).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(other, at).unwrap();
        this
    }
}

impl Drop for Elsewhere {
    fn drop(&mut self) {
        if self.at.is_symlink() {
            let _ = unlink(&self.at);
        }
        if let Some(aside) = &self.aside {
            if let Err(e) = std::fs::rename(aside, &self.at) {
                eprintln!("{} stays at {}: {e}", self.at.display(), aside.display());
            }
        }
    }
}

/// Remove the link to a folder `at`, not the folder.
fn unlink(at: &Path) -> std::io::Result<()> {
    match cfg!(windows) {
        true => std::fs::remove_dir(at),
        false => std::fs::remove_file(at),
    }
}

#[cfg(unix)]
#[test]
fn a_folder_that_was_there_is_back_after_the_link() {
    let tmp = tempfile::tempdir().unwrap();
    let (at, other) = (tmp.path().join("snapshots"), tmp.path().join("other"));
    std::fs::create_dir(&other).unwrap();
    // Nothing was there.
    drop(Elsewhere::link(&at, &other));
    assert!(!at.is_symlink() && other.is_dir());
    // A folder with something in it, also when the test panics.
    std::fs::create_dir(&at).unwrap();
    std::fs::write(at.join("kept"), "k").unwrap();
    let failed = std::panic::catch_unwind(|| {
        let _elsewhere = Elsewhere::link(&at, &other);
        std::fs::write(at.join("made"), "m").unwrap();
        panic!("a test that fails");
    });
    assert!(failed.is_err() && other.join("made").exists());
    let back = || !at.is_symlink() && std::fs::read(at.join("kept")).is_ok_and(|t| t == b"k");
    assert!(back() && !at.join("made").exists());
    // One that was killed left its link: the next one puts the folder back.
    std::mem::forget(Elsewhere::link(&at, &other));
    assert!(at.is_symlink());
    drop(Elsewhere::link(&at, &other));
    assert!(back());
    // A link of the user's own is put back too.
    let own = tmp.path().join("own");
    std::fs::rename(&at, &own).unwrap();
    std::os::unix::fs::symlink(&own, &at).unwrap();
    drop(Elsewhere::link(&at, &other));
    assert_eq!(std::fs::read_link(&at).unwrap(), own);
    std::fs::remove_file(&at).unwrap();
    std::fs::rename(&own, &at).unwrap();
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 2);
}

/// While a snapshot copies the disks (byte for byte: `$NANOSB_HOME/snapshots`
/// is a link to another volume on macOS, or the host is Linux), nobody else
/// moves the VM: Pause, Resume and a second snapshot are refused, the sandbox
/// is listed as being snapshotted, not paused. A Kill goes ahead and the
/// snapshot is discarded. A helper that dies leaves the sandbox paused, and
/// Resume works.
#[test]
#[ignore = "boots microVMs; needs a host that copies, about 3 GiB free"]
fn a_snapshot_holds_the_sandbox_still() {
    let _alone = SNAPSHOTS.write().unwrap_or_else(|e| e.into_inner());
    // Before the daemon: put back once that has ended.
    let _elsewhere = std::env::var_os("NANOSB_TEST_SNAPSHOTS").map(|other| {
        let home = nanosb_platform::sys::nanosb_home();
        std::fs::create_dir_all(&home).unwrap();
        Elsewhere::link(&home.join("snapshots"), Path::new(&other))
    });
    let d = start_daemon();
    let client = SandboxClient::connect(&d.socket).unwrap();
    let image = std::env::var("NANOSB_TEST_IMAGE").unwrap_or("library/alpine:latest".into());
    let name = format!("khold{}", std::process::id());
    let dir = nanosb_client::sandbox_dir(&name);
    let sb = client
        .create_with(SandboxBuilder::new(&image).memory_mb(512).name(&name))
        .expect("create");
    sh(
        &sb,
        "dd if=/dev/urandom of=/fill bs=1M count=1000 2>/dev/null; sync",
    )
    .unwrap();
    let snapshots = || {
        let all = client.snapshots().unwrap();
        all.iter().filter(|s| s.sandbox == name).count()
    };
    // Taken on a connection of its own; returns once the VM is held.
    let start = |d: &Daemon| {
        let (socket, of) = (d.socket.clone(), name.clone());
        let t = std::thread::spawn(move || {
            let client = SandboxClient::connect(&socket).unwrap();
            client.sandbox(&of).snapshot_create(None)
        });
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let info = client.get(&name).unwrap();
            if info.snapshotting {
                assert!(!info.paused);
                let pid = info.pid.unwrap();
                if nanosb_platform::process::is_suspended(pid).unwrap() {
                    return t;
                }
            }
            if t.is_finished() {
                panic!(
                    "the snapshot ended before the VM was held: {:?}",
                    t.join().unwrap().map(|s| s.id)
                );
            }
            assert!(Instant::now() < until, "never held");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let busy = |r: Result<(), nanosb_client::Error>| {
        let e = r.expect_err("not refused").to_string();
        assert!(e.contains("is being taken"), "{e}");
    };
    let t = start(&d);
    // At once: each waits a moment for its turn.
    let refused: Vec<_> = std::thread::scope(|s| {
        let other = || SandboxClient::connect(&d.socket).unwrap().sandbox(&name);
        let asked = [
            s.spawn(move || other().pause()),
            s.spawn(move || other().resume()),
            s.spawn(move || other().snapshot_create(None).map(|_| ())),
        ];
        asked.map(|t| t.join().unwrap()).into_iter().collect()
    });
    refused.into_iter().for_each(busy);
    let snap = t.join().unwrap().expect("the snapshot itself");
    sb.snapshot_remove(&snap.id).unwrap();
    assert!(sh(&sb, "echo on").is_ok(), "the guest runs on");

    // Paused by the user before: it stays so.
    sb.pause().unwrap();
    let snap = sb.snapshot_create(None).unwrap();
    sb.snapshot_remove(&snap.id).unwrap();
    assert!(client.get(&name).unwrap().paused, "the Pause was lost");
    sb.resume().unwrap();

    // The helper dies: paused, and Resume works.
    let mut d2 = start_daemon_at("nsbk2");
    let t = start(&d2);
    d2.child.kill().unwrap();
    assert!(t.join().unwrap().is_err());
    let info = client.get(&name).unwrap();
    assert!(info.paused && !info.snapshotting, "{info:?}");
    sb.resume().unwrap();
    assert!(sh(&sb, "echo on").is_ok());

    // A Kill goes ahead; its snapshot is gone.
    let t = start(&d);
    let at = Instant::now();
    sb.kill().unwrap();
    sb.wait_until_stopped(Duration::from_secs(60)).unwrap();
    let took = at.elapsed();
    let e = t
        .join()
        .unwrap()
        .expect_err("a torn copy was kept")
        .to_string();
    eprintln!("killed in {took:?}; {e}");
    assert!(
        took < Duration::from_secs(3) && e.contains("discarded"),
        "{took:?} {e}"
    );
    assert_eq!(snapshots(), 0);
    sb.remove(true).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// What the disk costs: time to a first boot, host space, write speeds.
#[test]
#[ignore = "a measurement; boots microVMs"]
fn measure_disk_cost() {
    let d = start_daemon();
    let client = SandboxClient::connect(&d.socket).unwrap();
    let image = std::env::var("NANOSB_TEST_IMAGE").unwrap_or("library/alpine:latest".into());
    for round in 0..env("NANOSB_KILL_ROUNDS", 5usize) {
        let name = format!("kcost{}-{round}", std::process::id());
        let dir = nanosb_client::sandbox_dir(&name);
        let t = Instant::now();
        let sb = client
            .create_with(SandboxBuilder::new(&image).memory_mb(512).name(&name))
            .expect("create");
        let boot = t.elapsed();
        let used = || nanosb_platform::sparse::data_bytes(&dir.join("rw.ext4")).unwrap() >> 10;
        let empty = used();
        let timed = |script: &str| {
            let t = Instant::now();
            sh(&sb, script).unwrap();
            t.elapsed().as_millis()
        };
        let big = timed("dd if=/dev/zero of=/big bs=1M count=200 conv=fsync 2>/dev/null");
        let small = timed(
            "mkdir /s; i=0; while [ $i -lt 5000 ]; do echo x > /s/$i; i=$((i+1)); done; sync",
        );
        let fsyncs = timed("i=0; while [ $i -lt 100 ]; do dd if=/dev/zero of=/s/f$i bs=4k count=1 conv=fsync 2>/dev/null; i=$((i+1)); done");
        let gone = timed("rm -rf /s /big; sync");
        eprintln!("boot {boot:?}; disk {empty} KiB empty, {} KiB after; 200 MiB file {big} ms, 5000 files {small} ms, 100 fsyncs {fsyncs} ms, delete {gone} ms", used());
        let _ = sb.stop(true);
        let _ = sb.wait_until_stopped(Duration::from_secs(60));
        let _ = sb.remove(true);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// What the guest wrote, changed and deleted just before a Restart, a Stop or a
/// snapshot is there afterwards, also in an image without a `sync` program; and a
/// program that writes while the sandbox stops loses nothing it was told is written.
/// A Kill tries for a second only: its result is printed, not checked.
///
///   NANOSB_FLUSH_ROUNDS (default 5) rounds of each.
#[test]
#[ignore = "boots microVMs"]
fn the_last_writes_are_kept_on_every_stop() {
    let _here = SNAPSHOTS.read().unwrap_or_else(|e| e.into_inner());
    use nanosb_client::protocol;
    let daemon = start_daemon();
    let mut bad = 0;
    let client = SandboxClient::connect(&daemon.socket).unwrap();
    let n: usize = env("NANOSB_FLUSH_ROUNDS", 5);
    let pid = std::process::id();
    for (tag, image) in [
        ("sync", hub("library/alpine:latest")),
        ("nosync", hub("library/alpine:latest")),
        (
            "distroless",
            "gcr.io/distroless/static-debian12:latest".into(),
        ),
    ] {
        let name = format!("fl{tag}-{pid}");
        let mut b = SandboxBuilder::new(image).memory_mb(512).name(&name);
        let share = daemon.dir.join(format!("share-{tag}"));
        std::fs::create_dir_all(&share).unwrap();
        if !tag.starts_with("distro") {
            b = b
                .command("sleep", &["36000"])
                .mount(share.to_string_lossy(), "/p");
        }
        let sb = client.create_with(b).unwrap();
        let wait = |sb: &Sandbox| {
            for _ in 0..200 {
                if sb.fs_exists("/").is_ok() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            panic!("no agent");
        };
        wait(&sb);
        if tag == "nosync" {
            let mut req = protocol::ExecRequest::new("rm");
            req.args = vec!["/bin/sync".into()];
            req.name = Some(name.clone());
            sb.exec_with(req).unwrap();
        }
        for how in ["restart", "stop", "kill", "snapshot"] {
            let mut wrong = 0;
            let mut first = String::new();
            for r in 0..n {
                let w = format!("/w-{how}-{r}");
                sb.fs_mkdir(&format!("{w}/dd"), true).unwrap();
                for (f, t) in [
                    ("keep", "keep"),
                    ("chg", "old"),
                    ("del", "x"),
                    ("dd/f", "y"),
                ] {
                    sb.fs_write(&format!("{w}/{f}"), t.as_bytes()).unwrap();
                }
                sb.fs_remove(&format!("{w}/del")).unwrap();
                sb.fs_remove_dir(&format!("{w}/dd"), true).unwrap();
                sb.fs_write(&format!("{w}/chg"), b"changed").unwrap();
                sb.fs_write(&format!("{w}/new"), &vec![b'n'; 300_000])
                    .unwrap();
                sb.fs_rename(&format!("{w}/keep"), &format!("{w}/moved"))
                    .unwrap();
                match how {
                    "restart" => {
                        sb.restart().unwrap();
                    }
                    "stop" => {
                        sb.stop(false).unwrap();
                        sb.wait_until_stopped(std::time::Duration::from_secs(60))
                            .unwrap();
                        sb.start().unwrap();
                    }
                    "kill" => {
                        sb.stop(true).unwrap();
                        sb.wait_until_stopped(std::time::Duration::from_secs(60))
                            .unwrap();
                        sb.start().unwrap();
                    }
                    _ => {
                        let snap = format!("s{tag}{r}-{pid}");
                        let info = sb.snapshot_create(Some(&snap)).unwrap();
                        assert!(info.notice.is_none(), "{:?}", info.notice);
                    }
                }
                let target = if how == "snapshot" {
                    let fork = format!("f{tag}{r}-{pid}");
                    sb.snapshot_fork(&format!("s{tag}{r}-{pid}"), &fork)
                        .unwrap();
                    let f = client.sandbox(&fork);
                    let _ = f.start();
                    f
                } else {
                    client.sandbox(&name)
                };
                wait(&target);
                let mut list: Vec<String> = target
                    .fs_list(&w)
                    .map(|l| l.into_iter().map(|e| e.name).collect())
                    .unwrap_or_default();
                list.sort();
                let chg = target
                    .fs_read_to_string(&format!("{w}/chg"))
                    .unwrap_or_default();
                let len = target
                    .fs_read(&format!("{w}/new"))
                    .map(|v| v.len())
                    .unwrap_or(0);
                let got = format!("{} {chg} {len}", list.join(","));
                if got != "chg,moved,new changed 300000" {
                    wrong += 1;
                    if first.is_empty() {
                        first = got;
                    }
                }
                if how == "snapshot" {
                    let _ = target.remove(true);
                    let _ = sb.snapshot_remove(&format!("s{tag}{r}-{pid}"));
                }
            }
            if how == "kill" {
                println!("RESULT {tag} kill (best effort, 1 s): {wrong} of {n} wrong {first:?}");
            } else {
                println!("RESULT {tag} {how}: {wrong} of {n} wrong {first:?}");
                bad += wrong;
            }
        }
        if !tag.starts_with("distro") {
            // A program that writes while the sandbox stops: what it was told is written
            // (it says so in the share, after each file) must be on the disk.
            let mut lost = 0;
            let mut said = String::new();
            for r in 0..n.min(10) {
                let script = format!("mkdir -p /run{r}; i=0; while :; do echo $i > /run{r}/f$i; echo $i > /p/count{r}; i=$((i+1)); done");
                let mut req = protocol::ExecRequest::new("sh");
                req.args = vec!["-c".into(), format!("({script}) >/dev/null 2>&1 &")];
                req.name = Some(name.clone());
                sb.exec_with(req).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(1500));
                sb.stop(false).unwrap();
                sb.wait_until_stopped(std::time::Duration::from_secs(60))
                    .unwrap();
                let count =
                    std::fs::read_to_string(share.join(format!("count{r}"))).unwrap_or_default();
                sb.start().unwrap();
                wait(&sb);
                let there = sb
                    .fs_read_to_string(&format!("/run{r}/f{}", count.trim()))
                    .unwrap_or_default();
                if there.trim() != count.trim() || count.trim().is_empty() {
                    lost += 1;
                    if said.is_empty() {
                        said = format!("count {:?} file {:?}", count.trim(), there.trim());
                    }
                }
            }
            println!(
                "RESULT {tag} writer during stop: {lost} of {} lost {said:?}",
                n.min(10)
            );
            bad += lost;
        }
        sb.remove(true).unwrap();
    }
    assert_eq!(bad, 0, "see the RESULT lines");
}
