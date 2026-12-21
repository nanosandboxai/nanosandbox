//! Files in a share that the host changes while the guest works with them.
//!
//! The guest keeps a file's attributes for up to 5 s (virtio-fs). With the libkrun
//! fork's branch `fix/virtiofs-append` its server appends at the host's end of the
//! file, and an open sees the file as it is on the host now. Without it, the tests
//! that name the branch fail: the host's new content is overwritten or cut off.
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
    let image = std::env::var("NANOSB_TEST_IMAGE").unwrap_or("library/alpine:latest".into());
    start_image(tag, &image)
}

fn start_image(tag: &str, image: &str) -> (Daemon, Sandbox, PathBuf) {
    let bin = std::env::var_os("NANOSB_RUNTIME_BIN").expect("NANOSB_RUNTIME_BIN");
    // Short: the helper socket path must fit a sockaddr_un.
    let dir = PathBuf::from("/tmp").join(format!("nsbw-{tag}-{}", std::process::id()));
    let project = dir.join("p");
    std::fs::create_dir_all(&project).unwrap();
    let one = dir.join("one.conf");
    std::fs::write(&one, SHORT).unwrap();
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
    let sb = SandboxClient::connect(&socket)
        .unwrap()
        .create_with(
            SandboxBuilder::new(image)
                .memory_mb(512)
                .name(format!("hostw-{tag}-{}", std::process::id()))
                .mount(project.to_string_lossy(), "/p")
                .mount_file(one.to_string_lossy(), "/etc/one.conf"),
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

/// The guest appends within 5 s of a save on the host. Needs two changes of our
/// libkrun fork (branch `fix/virtiofs-append`): the server appends at the host's
/// end of the file, not at the guest's offset, and a file the host replaced by
/// rename is looked up again (ESTALE) instead of being "not there".
#[test]
#[ignore = "boots a microVM; needs the libkrun fork\'s fix/virtiofs-append"]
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

/// What the guest reads right after a save on the host, and its size. Needs the
/// fork's change, as above.
#[test]
#[ignore = "boots a microVM; needs the libkrun fork's fix/virtiofs-append"]
fn a_guest_reads_what_the_host_just_saved() {
    let (_d, sb, p) = start("r");
    let mut ok = true;
    let same = LONG.replace("two", "TWO");
    for (name, before, after, rename) in [
        ("read-longer", SHORT, LONG, false),
        ("read-shorter", LONG, SHORT, false),
        ("read-same-size", LONG, same.as_str(), false),
        ("read-replaced", SHORT, LONG, true),
    ] {
        ok &= rounds(name, |f| {
            save(&sb, &p, f, before, after, rename);
            (
                sh(&sb, &format!("cat /p/{f}")).replace(f, "F"),
                after.into(),
            )
        });
        ok &= rounds(&format!("{name}-dd"), |f| {
            save(&sb, &p, f, before, after, rename);
            let dd = sh(
                &sb,
                &format!("dd if=/p/{f} bs=4k 2>/dev/null || echo failed"),
            );
            (dd, after.into())
        });
        ok &= rounds(&format!("{name}-size"), |f| {
            save(&sb, &p, f, before, after, rename);
            let size = sh(&sb, &format!("stat -c %s /p/{f}"));
            (size.replace(f, "F"), format!("{}\n", after.len()))
        });
    }
    let (kernel, mount) = (sh(&sb, "uname -r"), sh(&sb, "grep ' /p ' /proc/mounts"));
    println!("RESULT kernel {kernel}RESULT mount {mount}");
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
    assert!(ok, "see the RESULT lines");
}

/// How agents edit. The guest knows a file, the user saves
/// a longer version on the host, and at once the guest reads the whole file,
/// changes a word and writes it back, in place or as a new file renamed over it.
/// Without the fork's change an open does not refresh the guest's attributes: the
/// read ends at the size the guest remembers, and the user's new lines are written
/// away.
#[test]
#[ignore = "boots microVMs; needs the libkrun fork\'s fix/virtiofs-append"]
fn an_agent_edits_what_the_host_just_saved() {
    let node = "const fs=require('fs');const f=process.argv[1];\
                const t=fs.readFileSync(f,'utf8').replace('one','ONE');";
    let py = "import sys,os;f=sys.argv[1];t=open(f).read().replace('one','ONE');";
    let edits = [
        (
            "node:22-alpine",
            vec![
                (
                    "node-in-place",
                    format!("node -e \"{node}fs.writeFileSync(f,t)\" @F"),
                ),
                (
                    "node-rename",
                    format!(
                        "node -e \"{node}fs.writeFileSync(f+'.t',t);fs.renameSync(f+'.t',f)\" @F"
                    ),
                ),
                ("sed-i", "sed -i s/one/ONE/ @F".to_string()),
            ],
        ),
        (
            "python:3.13-alpine",
            vec![
                (
                    "python-in-place",
                    format!("python3 -c \"{py}open(f,'w').write(t)\" @F"),
                ),
                (
                    "python-rename",
                    format!("python3 -c \"{py}open(f+'.t','w').write(t);os.rename(f+'.t',f)\" @F"),
                ),
            ],
        ),
    ];
    let mut ok = true;
    for (image, cases) in edits {
        let (_d, sb, p) = start_image("e", image);
        for (name, script) in cases {
            for (how, rename) in [("saved", false), ("replaced", true)] {
                ok &= rounds(&format!("{name}-{how}"), |f| {
                    // Read and looked at before, as by an agent and its git.
                    std::fs::write(p.join(f), SHORT).unwrap();
                    sh(&sb, &format!("cat /p/{f} && stat /p/{f}"));
                    if rename {
                        std::fs::write(p.join("new"), LONG).unwrap();
                        std::fs::rename(p.join("new"), p.join(f)).unwrap();
                    } else {
                        std::fs::write(p.join(f), LONG).unwrap();
                    }
                    let said = sh(&sb, &script.replace("@F", &format!("/p/{f}")));
                    let host = std::fs::read_to_string(p.join(f)).unwrap();
                    let said = said
                        .lines()
                        .find(|l| l.contains("rror") || l.contains("No such"));
                    (
                        host + &said.unwrap_or_default().replace(f, "F"),
                        LONG.replace("one", "ONE"),
                    )
                });
            }
        }
        sb.stop(true).unwrap();
        sb.remove(true).unwrap();
    }
    assert!(ok, "see the RESULT lines");
}

/// The host moves the file the guest knows out of the way, and another one takes
/// its name: an editor that keeps a backup (`f` to `f~`, then a new `f`), two moves,
/// or the whole folder replaced. The old file is still there, so the guest must not
/// take it for the one of that name. Needs the fork's change, as above.
#[test]
#[ignore = "boots microVMs; needs the libkrun fork's fix/virtiofs-append"]
fn a_file_the_host_moved_aside_is_not_the_one_of_its_name() {
    let node = "const fs=require('fs');const f=process.argv[1];\
                const t=fs.readFileSync(f,'utf8').replace('one','ONE');fs.writeFileSync(f,t)";
    let py = "import sys;f=sys.argv[1];t=open(f).read().replace('one','ONE');open(f,'w').write(t)";
    let edited = LONG.replace("one", "ONE");
    let images = [
        (
            "node:22-alpine",
            vec![
                ("read", "cat @F".to_string(), LONG.to_string()),
                ("size", "stat -c %s @F".into(), LONG.into()),
                ("append", "echo x >> @F".into(), format!("{LONG}x\n")),
                ("overwrite", "echo x > @F".into(), "x\n".into()),
                ("sed-i", "sed -i s/one/ONE/ @F".into(), edited.clone()),
                ("node", format!("node -e \"{node}\" @F"), edited.clone()),
            ],
        ),
        (
            "python:3.13-alpine",
            vec![("python", format!("python3 -c \"{py}\" @F"), edited)],
        ),
    ];
    let mut ok = true;
    for (image, cases) in images {
        let (_d, sb, p) = start_image("m", image);
        for (name, script, want) in cases {
            for how in ["backup", "moves", "folder"] {
                for wait in [0, 900] {
                    let good = rounds(&format!("{how}-{name}-{wait}ms"), |f| {
                        let dir = p.join(format!("d-{f}"));
                        std::fs::create_dir_all(&dir).unwrap();
                        let file = dir.join("f");
                        std::fs::write(&file, SHORT).unwrap();
                        let guest = format!("/p/d-{f}/f");
                        sh(&sb, &format!("cat {guest} && stat {guest}"));
                        let aside = match how {
                            "backup" => {
                                std::fs::rename(&file, dir.join("f~")).unwrap();
                                std::fs::write(&file, LONG).unwrap();
                                dir.join("f~")
                            }
                            "moves" => {
                                std::fs::write(dir.join("h"), LONG).unwrap();
                                std::fs::rename(&file, dir.join("g")).unwrap();
                                std::fs::rename(dir.join("h"), &file).unwrap();
                                dir.join("g")
                            }
                            _ => {
                                let old = p.join(format!("old-{f}"));
                                std::fs::rename(&dir, &old).unwrap();
                                std::fs::create_dir(&dir).unwrap();
                                std::fs::write(&file, LONG).unwrap();
                                old.join("f")
                            }
                        };
                        std::thread::sleep(Duration::from_millis(wait));
                        let said = sh(&sb, &script.replace("@F", &guest));
                        let mut got = std::fs::read_to_string(&file).unwrap();
                        if name == "read" {
                            got = said;
                        } else if name == "size" && said != format!("{}\n", LONG.len()) {
                            got = format!("size {said}");
                        }
                        // What was moved aside is the user's backup.
                        let old = std::fs::read_to_string(aside).unwrap();
                        if old != SHORT {
                            got += &format!(" and the old file is {old:?}");
                        }
                        (got, want.clone())
                    });
                    // `stat` opens nothing: it may still see the old file for up to 5 s.
                    ok &= good || name == "size";
                }
            }
        }
        // In a folder that was replaced: what is only in the new one, and a listing.
        ok &= rounds("folder-new-names", |f| {
            let (dir, old) = (p.join(format!("n-{f}")), p.join(format!("o-{f}")));
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("a"), "").unwrap();
            sh(&sb, &format!("ls /p/n-{f}; stat /p/n-{f}"));
            std::fs::rename(&dir, &old).unwrap();
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("b"), "new\n").unwrap();
            let got = sh(
                &sb,
                &format!("cd /p; cat n-{f}/b; ls n-{f}; echo x > n-{f}/c"),
            );
            let in_new = std::fs::read_to_string(dir.join("c")).unwrap_or("not there".into());
            (got.replace(f, "F") + &in_new, "new\nb\nx\n".into())
        });
        sb.stop(true).unwrap();
        sb.remove(true).unwrap();
    }
    assert!(ok, "see the RESULT lines");
}

/// What must go on working beside it: a file the guest deleted and still holds, a
/// file with two names, a single-file mount, and opens while the host renames.
#[test]
#[ignore = "boots a microVM"]
fn files_the_guest_holds_and_files_in_motion() {
    let (d, sb, p) = start("h");
    std::fs::write(p.join("held"), SHORT).unwrap();
    let out = sh(
        &sb,
        "exec 3</p/held 4>>/p/held; rm /p/held; echo more >&4; cat /proc/self/fd/3; \
         stat -Lc %h /proc/self/fd/3; ls /p/held 2>/dev/null || echo gone",
    );
    assert_eq!(out, format!("{SHORT}more\n0\ngone\n"));
    // Two names: one goes, the other stays the same file, also when it changes.
    std::fs::write(p.join("a"), SHORT).unwrap();
    std::fs::hard_link(p.join("a"), p.join("b")).unwrap();
    assert_eq!(sh(&sb, "cat /p/a /p/b"), format!("{SHORT}{SHORT}"));
    std::fs::remove_file(p.join("a")).unwrap();
    std::fs::write(p.join("b"), LONG).unwrap();
    let out = sh(
        &sb,
        "cat /p/a 2>/dev/null || echo gone; cat /p/b; echo x >> /p/b",
    );
    assert_eq!(out, format!("gone\n{LONG}"));
    let b = std::fs::read_to_string(p.join("b")).unwrap();
    assert_eq!(b, format!("{LONG}x\n"));
    // A single file is a mount of its own, whose name the kernel does not look up:
    // it opens, but its size can be up to 5 s old, as before.
    let one = d.dir.join("one.conf");
    assert_eq!(
        sh(&sb, "cat /etc/one.conf; stat /etc/one.conf >/dev/null"),
        SHORT
    );
    std::fs::write(&one, LONG).unwrap();
    let now = sh(&sb, "cat /etc/one.conf");
    println!("RESULT single file at once: {now:?}");
    assert!(now == SHORT || now == LONG, "{now:?}");
    std::thread::sleep(Duration::from_secs(6));
    assert_eq!(sh(&sb, "cat /etc/one.conf"), LONG);
    sh(&sb, "echo guest >> /etc/one.conf");
    assert_eq!(
        std::fs::read_to_string(&one).unwrap(),
        format!("{LONG}guest\n")
    );

    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
}

/// The host saves all the time, by rename, in place or with a backup, while the
/// guest opens the file: no open may fail. (One that finds no name, between the two
/// steps of a backup, is right.) Needs the fork's change, as above.
#[test]
#[ignore = "boots a microVM; needs the libkrun fork's fix/virtiofs-append"]
fn no_open_fails_while_the_host_saves() {
    let (_d, sb, p) = start("s");
    let mut ok = true;
    for (how, pause) in [
        ("rename", 10),
        ("rename", 0),
        ("in-place", 10),
        ("in-place", 0),
        ("backup", 10),
        ("backup", 0),
    ] {
        let stop = std::sync::atomic::AtomicBool::new(false);
        let (hot, new) = (p.join("hot"), p.join("hot.new"));
        std::fs::write(&hot, LONG).unwrap();
        let out = std::thread::scope(|s| {
            s.spawn(|| {
                let mut i = 0;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    i += 1;
                    let text = LONG.repeat(1 + i % 40);
                    match how {
                        "rename" => {
                            std::fs::write(&new, &text).unwrap();
                            std::fs::rename(&new, &hot).unwrap();
                        }
                        "in-place" => {
                            // As a log: never empty.
                            use std::io::Write;
                            let mut f = std::fs::File::options().append(true).open(&hot).unwrap();
                            f.write_all(b"more\n").unwrap();
                        }
                        _ => {
                            std::fs::rename(&hot, p.join("hot~")).unwrap();
                            std::fs::write(&new, &text).unwrap();
                            std::fs::rename(&new, &hot).unwrap();
                        }
                    }
                    if pause > 0 {
                        std::thread::sleep(Duration::from_millis(pause));
                    }
                }
            });
            let out = sh(
                &sb,
                "i=0; while [ $i -lt 5000 ]; do read x < /p/hot; [ \"$x\" = one ] || echo bad; \
                 i=$((i+1)); done 2>&1 | sort | uniq -c",
            );
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            out
        });
        println!("RESULT 5000 opens, {how} every {pause} ms: {out:?}");
        ok &= match how {
            "backup" => !out.contains("tale file"),
            _ => out.is_empty(),
        };
    }
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
    assert!(ok, "see the RESULT lines");
}
