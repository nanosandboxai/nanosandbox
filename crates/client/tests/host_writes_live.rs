//! Files in a share that the host changes while the guest works with them.
//!
//! The guest keeps a file's size for up to 5 s (virtio-fs attribute timeout).
//! Its kernel turns an append into a write at the size it remembers, and the
//! server on macOS and Windows writes there, also when the file was opened with
//! `O_APPEND`: the host's new content is overwritten, or a hole is left.
//!
//!   cargo test -p nanosb-client --test host_writes_live -- --ignored --nocapture
//!
//! Needs what `unix_disk_live` needs. `NANOSB_ROUNDS` sets the repetitions (20).
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use nanosb_client::{Sandbox, SandboxBuilder, SandboxClient};

struct Daemon {
    child: Child,
    dir: PathBuf,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A sandbox with a shared folder at `/p`, and that folder on the host.
fn start(tag: &str) -> (Daemon, Sandbox, PathBuf) {
    let bin = std::env::var_os("NANOSB_RUNTIME_BIN").expect("NANOSB_RUNTIME_BIN");
    // Short: the helper socket path must fit a sockaddr_un.
    let dir = PathBuf::from("/tmp").join(format!("nsbw-{tag}-{}", std::process::id()));
    let project = dir.join("p");
    std::fs::create_dir_all(&project).unwrap();
    let socket = dir.join("helper.sock");
    let child = Command::new(bin)
        .arg("serve")
        .arg("--socket")
        .arg(&socket)
        .spawn()
        .expect("spawn nanosb-runtime");
    let d = Daemon { child, dir };
    let deadline = Instant::now() + Duration::from_secs(15);
    while SandboxClient::connect(&socket).is_err() {
        assert!(Instant::now() < deadline, "helper never answered");
        std::thread::sleep(Duration::from_millis(100));
    }
    let image = std::env::var("NANOSB_TEST_IMAGE").unwrap_or("library/alpine:latest".into());
    let sb = SandboxClient::connect(&socket)
        .unwrap()
        .create_with(
            SandboxBuilder::new(image)
                .memory_mb(512)
                .name(format!("hostw-{tag}-{}", std::process::id()))
                .mount(project.to_string_lossy(), "/p"),
        )
        .expect("create");
    (d, sb, project)
}

fn sh(sb: &Sandbox, script: &str) -> String {
    let out = sb.exec("sh", &["-c", script]).expect("exec");
    out.stdout + &out.stderr
}

const SHORT: &str = "one\n";
const LONG: &str = "one\ntwo two two two\nthree\n";

/// Run `case` on a new file each round and report every kind of wrong result.
fn rounds(name: &str, case: impl Fn(&str) -> (String, String)) -> bool {
    let n: usize = std::env::var("NANOSB_ROUNDS").map_or(20, |v| v.parse().unwrap());
    let mut wrong = std::collections::BTreeMap::<String, usize>::new();
    for i in 0..n {
        let (got, want) = case(&format!("{name}-{i}"));
        if got != want {
            *wrong
                .entry(format!("got {got:?}, want {want:?}"))
                .or_default() += 1;
        }
    }
    let bad: usize = wrong.values().sum();
    println!("RESULT {name}: {bad} of {n} wrong {wrong:?}");
    bad == 0
}

/// The guest knows a file with `before` in it; then the host saves `after`.
fn save(sb: &Sandbox, p: &Path, f: &str, before: &str, after: &str, rename: bool) {
    std::fs::write(p.join(f), before).unwrap();
    assert_eq!(sh(sb, &format!("cat /p/{f}")), before);
    if rename {
        std::fs::write(p.join("new"), after).unwrap();
        std::fs::rename(p.join("new"), p.join(f)).unwrap();
    } else {
        std::fs::write(p.join(f), after).unwrap();
    }
}

/// OPEN, fails on macOS until the libkrun pin moves. The guest appends within 5 s
/// of a save on the host. Two causes: the server writes an append at the guest's
/// offset (upstream libkrun c65ef3e1 fixes that), and a file the host replaced by
/// rename is "not there" for the guest, because an open of its old inode answers
/// ENOENT instead of ESTALE, which would make the guest look the name up again.
#[test]
#[ignore = "boots a microVM; fails until libkrun has upstream c65ef3e1 and answers ESTALE"]
fn a_guest_appends_to_what_the_host_just_saved() {
    let (_d, sb, p) = start("a");
    let host = |f: &str| std::fs::read_to_string(p.join(f)).unwrap();
    let mut ok = true;
    for (name, before, after, rename, wait) in [
        ("longer", SHORT, LONG, false, 0),
        ("shorter", LONG, SHORT, false, 0),
        ("replaced-longer", SHORT, LONG, true, 0),
        ("replaced-shorter", LONG, SHORT, true, 0),
        ("longer-after-900ms", SHORT, LONG, false, 900),
    ] {
        ok &= rounds(name, |f| {
            save(&sb, &p, f, before, after, rename);
            std::thread::sleep(Duration::from_millis(wait));
            let said = sh(
                &sb,
                &format!("echo guest >> /p/{f} && echo again >> /p/{f}"),
            );
            // An error is a wrong result too: the file is there.
            (
                host(f) + &said.replace(f, "F"),
                format!("{after}guest\nagain\n"),
            )
        });
    }
    // What the guest reads back, at once and once its attributes ran out: with
    // read(2), and with sendfile(2) as busybox's cat.
    let f = "back";
    let mut back = vec![];
    for wait in [0, 6] {
        if wait == 0 {
            save(&sb, &p, f, SHORT, LONG, false);
            sh(&sb, &format!("echo guest >> /p/{f}"));
        }
        std::thread::sleep(Duration::from_secs(wait));
        let read = sh(&sb, &format!("dd if=/p/{f} bs=4k 2>/dev/null"));
        let cat = sh(&sb, &format!("cat /p/{f}"));
        println!("RESULT read back after {wait} s: dd {read:?} cat {cat:?}");
        back.push((read, cat));
    }
    println!("RESULT on the host: {:?}", host(f));
    let want = format!("{LONG}guest\n");
    ok &= back[1] == (want.clone(), want.clone()) && back[0].0 == want;
    // Two processes in the guest and one on the host append to one file.
    ok &= rounds("three-writers", |f| {
        std::fs::write(p.join(f), "").unwrap();
        std::thread::scope(|s| {
            let guest = s.spawn(|| {
                sh(
                    &sb,
                    &format!(
                        "for w in a b; do (i=0; while [ $i -lt 100 ]; do \
                         echo $w$i >> /p/{f}; i=$((i+1)); done) & done; wait"
                    ),
                )
            });
            for i in 0..100 {
                use std::io::Write;
                let mut h = std::fs::File::options()
                    .append(true)
                    .open(p.join(f))
                    .unwrap();
                h.write_all(format!("h{i}\n").as_bytes()).unwrap();
                std::thread::sleep(Duration::from_millis(2));
            }
            guest.join().unwrap();
        });
        let bytes = std::fs::read(p.join(f)).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        let whole: std::collections::BTreeSet<_> = text
            .lines()
            .filter(|l| {
                l.len() > 1
                    && l[1..].parse::<u32>().is_ok_and(|n| n < 100)
                    && l.starts_with(['a', 'b', 'h'])
            })
            .collect();
        let intact = whole.len() == 300 && text.lines().count() == 300;
        (
            if intact { "all" } else { "lines lost" }.into(),
            "all".to_string(),
        )
    });
    // The guest holds the file open for append while the host appends to it.
    ok &= rounds("open-for-append", |f| {
        std::fs::write(p.join(f), SHORT).unwrap();
        std::thread::scope(|s| {
            let held = s.spawn(|| {
                sh(
                    &sb,
                    &format!(
                        "exec 3>>/p/{f}; echo g1 >&3; \
                         while [ ! -e /p/{f}.go ]; do :; done; echo g2 >&3"
                    ),
                )
            });
            while !host(f).ends_with("g1\n") {
                std::thread::sleep(Duration::from_millis(2));
            }
            use std::io::Write;
            let mut h = std::fs::File::options()
                .append(true)
                .open(p.join(f))
                .unwrap();
            h.write_all(b"host\n").unwrap();
            std::fs::write(p.join(format!("{f}.go")), "").unwrap();
            held.join().unwrap();
        });
        (host(f), format!("{SHORT}g1\nhost\ng2\n"))
    });
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
    assert!(ok, "see the RESULT lines");
}

/// The same after the attribute timeout, and what an editor does: a new file
/// renamed over the old one.
#[test]
#[ignore = "boots a microVM"]
fn a_guest_appends_and_saves_when_its_size_is_right() {
    let (_d, sb, p) = start("c");
    let host = |f: &str| std::fs::read_to_string(p.join(f)).unwrap();
    let mut ok = true;
    let f = "waited";
    save(&sb, &p, f, SHORT, LONG, false);
    std::thread::sleep(Duration::from_secs(6));
    sh(&sb, &format!("echo guest >> /p/{f}"));
    println!("RESULT append after 6 s: {:?}", host(f));
    ok &= host(f) == format!("{LONG}guest\n");
    for (name, before, after) in [
        ("save-over", SHORT, LONG),
        ("save-over-shorter", LONG, SHORT),
    ] {
        ok &= rounds(name, |f| {
            save(&sb, &p, f, before, after, false);
            sh(
                &sb,
                &format!("echo edited > /p/{f}.tmp && mv /p/{f}.tmp /p/{f}"),
            );
            (host(f), "edited\n".into())
        });
        // Truncated and written in place (`>`).
        ok &= rounds(&format!("{name}-in-place"), |f| {
            save(&sb, &p, f, before, after, false);
            sh(&sb, &format!("echo edited > /p/{f}"));
            (host(f), "edited\n".into())
        });
    }
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
    assert!(ok, "see the RESULT lines");
}

/// What the guest reads right after a save on the host. Old content for up to
/// 5 s is the cost of the cache; it only reports.
#[test]
#[ignore = "boots a microVM"]
fn a_guest_reads_what_the_host_just_saved() {
    let (_d, sb, p) = start("r");
    let same = LONG.replace("two", "TWO");
    for (name, before, after, rename) in [
        ("read-longer", SHORT, LONG, false),
        ("read-shorter", LONG, SHORT, false),
        ("read-same-size", LONG, same.as_str(), false),
        ("read-replaced", SHORT, LONG, true),
    ] {
        rounds(name, |f| {
            save(&sb, &p, f, before, after, rename);
            (
                sh(&sb, &format!("cat /p/{f}")).replace(f, "F"),
                after.into(),
            )
        });
        rounds(&format!("{name}-dd"), |f| {
            save(&sb, &p, f, before, after, rename);
            let dd = sh(
                &sb,
                &format!("dd if=/p/{f} bs=4k 2>/dev/null || echo failed"),
            );
            (dd, after.into())
        });
        rounds(&format!("{name}-size"), |f| {
            save(&sb, &p, f, before, after, rename);
            let size = sh(&sb, &format!("stat -c %s /p/{f}"));
            (size.replace(f, "F"), format!("{}\n", after.len()))
        });
    }
    let (kernel, mount) = (sh(&sb, "uname -r"), sh(&sb, "grep ' /p ' /proc/mounts"));
    println!("RESULT kernel {kernel}RESULT mount {mount}");
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
}
