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
//! `NANOSB_OLD_RUNTIME_BIN`: a runtime from before the disk had a journal,
//! for the repair of a disk it damaged.
//! `NANOSB_E2FSCK` names `e2fsck`; without it the image is not checked on the
//! host. Needs what `unix_disk_live` needs.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use nanosb_client::{Sandbox, SandboxBuilder, SandboxClient};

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
    start_daemon_of(
        "n",
        &std::env::var_os("NANOSB_RUNTIME_BIN").expect("NANOSB_RUNTIME_BIN"),
    )
}

fn start_daemon_of(tag: &str, bin: &std::ffi::OsStr) -> Daemon {
    // Short: the helper socket path must fit a sockaddr_un.
    let dir = PathBuf::from("/tmp").join(format!("nsbk{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("helper.sock");
    let child = Command::new(bin)
        // Its supervisors are this binary too.
        .env("NANOSB_BINARY_PATH", bin)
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

/// The disk as the next boot's kernel sees it: its journal replayed, then
/// checked in full, on a copy-on-write copy.
fn check_disk(disk: &Path) -> Result<(), String> {
    let Some(fsck) = std::env::var_os("NANOSB_E2FSCK") else {
        return Ok(());
    };
    let copy = disk.with_extension("check");
    let cp = if cfg!(target_os = "macos") {
        Command::new("cp").arg("-c").arg(disk).arg(&copy).status()
    } else {
        Command::new("cp")
            .args(["--sparse=always", "--reflink=auto"])
            .arg(disk)
            .arg(&copy)
            .status()
    };
    assert!(cp.unwrap().success());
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

/// A sandbox an earlier runtime made (no journal) and whose disk a kill
/// damaged starts with this one: its disk is rebuilt with a journal, sound,
/// and what was synced is there.
#[test]
#[ignore = "boots microVMs; needs NANOSB_OLD_RUNTIME_BIN"]
fn a_disk_an_old_runtime_damaged_is_repaired() {
    let Some(old) = std::env::var_os("NANOSB_OLD_RUNTIME_BIN") else {
        panic!("NANOSB_OLD_RUNTIME_BIN is not set");
    };
    let image = std::env::var("NANOSB_TEST_IMAGE").unwrap_or("library/alpine:latest".into());
    let rounds: usize = env("NANOSB_KILL_ROUNDS", 10);
    let how = How("kill".into());
    let mut damaged = 0;
    for round in 0..rounds {
        let name = format!("kold{}-{round}", std::process::id());
        let dir = nanosb_client::sandbox_dir(&name);
        {
            let d = start_daemon_of("o", &old);
            // An older runtime would take a journaled spare as its disk.
            let home = dir.parent().unwrap().parent().unwrap().join("ext4");
            for e in std::fs::read_dir(&home).into_iter().flatten().flatten() {
                if e.file_name().to_string_lossy().starts_with("spare-rw") {
                    let _ = std::fs::remove_file(e.path());
                }
            }
            let client = SandboxClient::connect(&d.socket).unwrap();
            let sb = client
                .create_with(SandboxBuilder::new(&image).memory_mb(512).name(&name))
                .expect("create");
            // Faster than the other test's, so the guest writes back meanwhile.
            sh(&sb, &LOAD.replace("sleep 0.02; ", "")).unwrap();
            sh(
                &sb,
                "mkdir /keep; echo 1 > /keep/synced1; rm /etc/motd; sync",
            )
            .unwrap();
            std::thread::sleep(Duration::from_secs(10));
            how.down(&sb, &dir).unwrap();
        }
        damaged += check_disk(&dir.join("rw.ext4")).is_err() as usize;
        let d = start_daemon();
        let client = SandboxClient::connect(&d.socket).unwrap();
        let sb = client.sandbox(&name);
        let t = Instant::now();
        sb.start().expect("start with the new runtime");
        let took = t.elapsed();
        // Also the deletion of an image file (an overlay whiteout).
        let out = sh(&sb, "cat /keep/synced1; test ! -e /etc/motd; find /load -type f | wc -l; find / -xdev -type f -exec cat {} + > /dev/null").expect("read");
        assert!(out.starts_with("1\n"), "{out}");
        eprintln!(
            "round {round}: started in {took:?}; files of the load left: {}",
            out.lines().nth(1).unwrap_or("?")
        );
        let log =
            std::fs::read_to_string(dir.join("logs").join("supervisor.log")).unwrap_or_default();
        for l in log
            .lines()
            .filter(|l| l.contains("with a journal") || l.contains("was damaged"))
        {
            eprintln!("    {}", &l[..l.len().min(400)]);
        }
        how.down(&sb, &dir).unwrap();
        check_disk(&dir.join("rw.ext4")).expect("sound from now on");
        let _ = sb.remove(true);
        let _ = std::fs::remove_dir_all(&dir);
    }
    eprintln!("{damaged} of {rounds} disks were damaged before");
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
