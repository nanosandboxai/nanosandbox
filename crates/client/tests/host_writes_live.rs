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
#[path = "live_common/hub.rs"]
mod hub;
#[path = "live_common/images.rs"]
mod images;
use hub::hub;

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use nanosb_client::{Sandbox, SandboxBuilder, SandboxClient};

struct Daemon {
    child: Child,
    dir: PathBuf,
    /// The sandbox, removed also when a test fails.
    name: String,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Ok(client) = SandboxClient::connect(self.dir.join("helper.sock")) {
            let _ = client.sandbox(&self.name).remove(true);
        }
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
    start_with(tag, image, 1)
}

fn start_with(tag: &str, image: &str, cpus: u32) -> (Daemon, Sandbox, PathBuf) {
    let image = hub(image);
    let bin = std::env::var_os("NANOSB_RUNTIME_BIN").expect("NANOSB_RUNTIME_BIN");
    // Short: the helper socket path must fit a sockaddr_un.
    let dir = PathBuf::from("/tmp").join(format!("nsbw-{tag}-{}", std::process::id()));
    let project = dir.join("p");
    std::fs::create_dir_all(&project).unwrap();
    let one = dir.join("one.conf");
    std::fs::write(&one, SHORT).unwrap();
    let socket = dir.join("helper.sock");
    // As an app that macOS starts: 256 open files, unless the runtime sees to it.
    let child = Command::new("sh")
        .args(["-c", "ulimit -Sn 256; exec \"$0\" \"$@\""])
        .arg(bin)
        .arg("serve")
        .arg("--socket")
        .arg(&socket)
        .spawn()
        .expect("spawn nanosb-runtime");
    let name = format!("hostw-{tag}-{}", std::process::id());
    let d = Daemon { child, dir, name };
    let deadline = Instant::now() + Duration::from_secs(15);
    while SandboxClient::connect(&socket).is_err() {
        assert!(Instant::now() < deadline, "helper never answered");
        std::thread::sleep(Duration::from_millis(100));
    }
    let client = SandboxClient::connect(&socket).unwrap();
    images::pull_once(&image, |i| client.image_pull(i, |_| ()));
    let sb = client
        .create_with(
            SandboxBuilder::new(image)
                .memory_mb(512)
                .cpus(cpus)
                .name(&d.name)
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

/// The host deletes a file the guest knows, or its whole folder and makes that anew.
/// The guest's kernel still believes in the name and sends a plain open, also where
/// the program wants to create the file. Needs the fork's change, as above.
#[test]
#[ignore = "boots microVMs; needs the libkrun fork's fix/virtiofs-append"]
fn a_guest_creates_a_file_the_host_deleted() {
    let node = "require('fs').writeFileSync(process.argv[1],'x\\n'";
    let images = [
        (
            "node:22-alpine",
            vec![
                ("over", "echo x > @F".to_string()),
                ("append", "echo x >> @F".into()),
                ("node", format!("node -e \"{node})\" @F")),
                // Creates with O_EXCL.
                ("node-excl", format!("node -e \"{node},{{flag:'wx'}})\" @F")),
            ],
        ),
        (
            "python:3.13-alpine",
            vec![
                (
                    "python",
                    "python3 -c \"open('@F','w').write('x\\n')\"".into(),
                ),
                (
                    "python-excl",
                    "python3 -c \"open('@F','x').write('x\\n')\"".into(),
                ),
            ],
        ),
    ];
    let mut ok = true;
    for (image, cases) in images {
        let (_d, sb, p) = start_image("n", image);
        for (name, script) in cases {
            for folder in [false, true] {
                for wait in [0, 900] {
                    let what = if folder { "folder" } else { "file" };
                    ok &= rounds(&format!("deleted-{what}-{name}-{wait}ms"), |f| {
                        let dir = p.join(format!("del-{f}"));
                        std::fs::create_dir_all(&dir).unwrap();
                        std::fs::write(dir.join("f"), LONG).unwrap();
                        let guest = format!("/p/del-{f}/f");
                        sh(&sb, &format!("cat {guest} && stat {guest}"));
                        if folder {
                            std::fs::remove_dir_all(&dir).unwrap();
                            std::fs::create_dir(&dir).unwrap();
                        } else {
                            std::fs::remove_file(dir.join("f")).unwrap();
                        }
                        std::thread::sleep(Duration::from_millis(wait));
                        let said = sh(&sb, &script.replace("@F", &guest));
                        let got = std::fs::read_to_string(dir.join("f"));
                        let error = said
                            .lines()
                            .find(|l| l.contains("rror") || l.contains("sh:"));
                        (
                            got.unwrap_or("not there".into())
                                + &error.unwrap_or_default().replace(f, "F"),
                            "x\n".into(),
                        )
                    });
                }
            }
        }
        sb.stop(true).unwrap();
        sb.remove(true).unwrap();
    }
    assert!(ok, "see the RESULT lines");
}

/// Each file that a program of the guest has open is one of the VM process, too.
#[test]
#[ignore = "boots a microVM"]
fn a_program_opens_thousands_of_files() {
    let (_d, sb, p) = start_image("o", "node:22-alpine");
    std::fs::create_dir(p.join("many")).unwrap();
    let script = "const fs = require('fs'); let n = 0; const open = [];\n\
         try { for (; n < 3000; n++) open.push(fs.openSync('/p/many/f' + n, 'w+')); }\n\
         catch (e) { console.log(e.code); }\n\
         open.forEach((fd, i) => fs.writeSync(fd, String(i)));\n\
         console.log('opened ' + n);";
    std::fs::write(p.join("open.js"), script).unwrap();
    let out = sh(&sb, "node /p/open.js 2>&1");
    println!("RESULT open files: {out:?}");
    assert_eq!(out, "opened 3000\n");
    assert_eq!(
        std::fs::read_to_string(p.join("many/f2999")).unwrap(),
        "2999"
    );
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
}

/// The known limit of `stat`, with and without the fork's change: for up to 5 s it can say
/// that a file is there which the host deleted, but no longer. `set -C` of busybox asks it
/// first, and then does not even try to create the file.
#[test]
#[ignore = "boots a microVM"]
fn a_deleted_file_can_seem_to_be_there_for_five_seconds() {
    let (_d, sb, p) = start("x");
    let mut early = 0;
    for (n, wait) in [0, 900, 6000, 0, 900, 6000].into_iter().enumerate() {
        let f = p.join(format!("f{n}"));
        std::fs::write(&f, LONG).unwrap();
        sh(&sb, &format!("cat /p/f{n} && stat /p/f{n}"));
        std::fs::remove_file(&f).unwrap();
        std::thread::sleep(Duration::from_millis(wait));
        let said = sh(&sb, &format!("set -C; echo x > /p/f{n}"));
        let made = std::fs::read_to_string(&f).ok();
        println!("RESULT set -C after {wait} ms: {made:?} {said:?}");
        if wait < 5000 {
            assert!(made.is_some() || said.contains("File exists"), "{said}");
            early += usize::from(made.is_none());
        } else {
            assert_eq!(made.as_deref(), Some("x\n"), "{said}");
        }
    }
    println!("RESULT set -C: {early} of 4 too early");
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
}

/// Calls on a file whose name is gone. By descriptor they work, whoever removed the
/// file. By path the guest's kernel repeats them after a fresh lookup, so they reach the
/// file that has the name now. Needs the fork's change, as above.
#[test]
#[ignore = "boots a microVM; needs the libkrun fork's fix/virtiofs-append"]
fn calls_on_a_file_whose_name_is_gone() {
    let (_d, sb, p) = start_image("g", "python:3.13-alpine");
    std::fs::write(
        p.join("t.py"),
        r#"
import os, sys, time
def tell(what, f):
    try: f(); r = "ok"
    except OSError as e: r = os.strerror(e.errno)
    print(what, r, flush=True)
def wait(name):
    end = time.time() + 60
    while not os.path.lexists(name):
        if time.time() > end: sys.exit("timed out waiting for " + name)
        time.sleep(0.005)
by_fd = [
    ("fstat", lambda fd: os.fstat(fd)),
    ("fchmod", lambda fd: os.fchmod(fd, 0o640)),
    ("fchown", lambda fd: os.fchown(fd, os.getuid(), os.getgid())),
    ("futimens", lambda fd: os.utime(fd)),
    ("fsetxattr", lambda fd: os.setxattr(fd, "user.x", b"v")),
    ("fgetxattr", lambda fd: os.getxattr(fd, "user.x")),
    ("ftruncate", lambda fd: os.ftruncate(fd, 2)),
    ("write", lambda fd: os.write(fd, b"more")),
    ("fsync", lambda fd: os.fsync(fd)),
    ("fstat again", lambda fd: os.fstat(fd)),
    ("read", lambda fd: os.pread(fd, 9, 0)),
]
for who in ["guest-unlink", "guest-rename", "host-unlink", "host-rename"]:
    n = "/p/" + who
    fd = os.open(n, os.O_RDWR)
    os.fstat(fd)
    if who == "guest-unlink": os.unlink(n)
    elif who == "guest-rename":
        open(n + ".new", "w").close()
        os.rename(n + ".new", n)
    else:
        open(n + ".ready", "w").close()
        wait(n + ".done")
    for name, f in by_fd: tell(who + " " + name, lambda: f(fd))
by_path = [
    ("stat", os.stat), ("access", lambda n: os.access(n, os.R_OK) or os.stat(n)),
    ("chmod", lambda n: os.chmod(n, 0o640)), ("utime", os.utime),
    ("chown", lambda n: os.chown(n, os.getuid(), os.getgid())),
    ("truncate", lambda n: os.truncate(n, 1)), ("statvfs", os.statvfs),
    ("setxattr", lambda n: os.setxattr(n, "user.x", b"v")), ("listxattr", os.listxattr),
    ("open", lambda n: open(n).close()), ("exec", lambda n: os.spawnv(os.P_WAIT, n, [n])),
    ("link", lambda n: os.link(n, n + ".l")), ("rename", lambda n: os.rename(n, n + ".r")),
    ("unlink", os.unlink),
]
for name, f in by_path:
    n = "/p/path-" + name
    open(n).read(); os.stat(n)
    open(n + ".ready", "w").close()
    wait(n + ".done")
    tell("path " + name, lambda: f(n))
"#,
    )
    .unwrap();
    let paths = [
        "stat",
        "access",
        "chmod",
        "utime",
        "chown",
        "truncate",
        "statvfs",
        "setxattr",
        "listxattr",
        "open",
        "exec",
        "link",
        "rename",
        "unlink",
    ];
    let names: Vec<String> = ["guest-unlink", "guest-rename", "host-unlink", "host-rename"]
        .into_iter()
        .map(String::from)
        .chain(paths.map(|n| format!("path-{n}")))
        .collect();
    for n in &names {
        std::fs::write(p.join(n), SHORT).unwrap();
    }
    let out = std::thread::scope(|s| {
        s.spawn(|| {
            for n in names.iter().filter(|n| !n.starts_with("guest")) {
                let deadline = Instant::now() + Duration::from_secs(60);
                while !p.join(format!("{n}.ready")).exists() {
                    assert!(Instant::now() < deadline, "{n}: the guest is not there");
                    std::thread::sleep(Duration::from_millis(2));
                }
                if n == "host-unlink" {
                    std::fs::remove_file(p.join(n)).unwrap();
                } else {
                    std::fs::write(p.join("next"), LONG).unwrap();
                    // Whatever the umask is here.
                    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o604);
                    std::fs::set_permissions(p.join("next"), mode).unwrap();
                    std::fs::rename(p.join("next"), p.join(n)).unwrap();
                }
                std::fs::write(p.join(format!("{n}.done")), "").unwrap();
            }
        });
        sh(&sb, "python3 /p/t.py 2>&1")
    });
    println!("RESULT calls:\n{out}");
    let bad: Vec<_> = out
        .lines()
        // Not executable, and no permission to be: any answer but ESTALE will do.
        .filter(|l| !l.ends_with(" ok") && (!l.starts_with("path exec") || l.contains("tale")))
        .collect();
    assert!(bad.is_empty(), "{bad:?}");
    assert_eq!(out.lines().count(), 4 * 11 + paths.len(), "{out}");
    // The calls by descriptor changed the old file, not the one of its name.
    let new = std::fs::read_to_string(p.join("host-rename")).unwrap();
    assert_eq!(new, LONG);
    // `stat` opens nothing, so wait until the guest asks again.
    std::thread::sleep(Duration::from_secs(6));
    let mode = sh(&sb, "stat -c %a /p/host-rename /p/path-chmod");
    assert_eq!(mode.split_whitespace().last(), Some("640"), "{mode}");
    assert_eq!(mode.split_whitespace().next(), Some("604"), "{mode}");
    // Those by path reached the new file.
    let new = std::fs::read_to_string(p.join("path-truncate")).unwrap();
    assert_eq!(new, "o");
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
}

/// Real programs that keep files or folders whose name is gone. None may see "Stale
/// file handle", and none lose what it wrote. Needs the fork's change, as above.
#[test]
#[ignore = "boots microVMs; needs the libkrun fork's fix/virtiofs-append"]
fn programs_that_keep_files_without_a_name() {
    let python = r#"
import os, sqlite3, tempfile
with tempfile.TemporaryFile(dir='/p') as f:
    f.write(b'x' * 100000); f.flush(); os.fchmod(f.fileno(), 0o600); f.seek(0)
    print('TemporaryFile', len(f.read()), os.fstat(f.fileno()).st_size)
with tempfile.NamedTemporaryFile(dir='/p') as f:
    os.unlink(f.name); f.write(b'y' * 10); f.flush(); os.truncate(f.fileno(), 5)
    print('unlinked', os.fstat(f.fileno()).st_size)
    open(f.name, 'w').close()
fd, n = tempfile.mkstemp(dir='/p'); os.write(fd, b'new'); os.fchmod(fd, 0o644)
os.replace(n, '/p/t.txt'); print('mkstemp', os.fstat(fd).st_size, open('/p/t.txt').read())
for mode in ['delete', 'wal', 'truncate']:
    n = '/p/' + mode + '.db'
    c = sqlite3.connect(n); c.execute('pragma journal_mode=' + mode)
    c.execute('create table t(a)')
    for i in range(20):
        with c: c.executemany('insert into t values(?)', [(j,) for j in range(50)])
    d = sqlite3.connect(n)
    print('sqlite', mode, d.execute('select count(*), sum(a) from t').fetchone(),
          d.execute('pragma integrity_check').fetchone()[0])
    c.close(); d.close()
"#;
    let git = r#"
cd /p; git config --global user.name a; git config --global user.email a@b.c
git config --global --add safe.directory '*'; git init -q g; cd g
for i in $(seq 60); do echo $i > f$i; git add f$i; git commit -qm $i; done
git checkout -q -b b HEAD~20; echo b > b; git add b; git commit -qm b; git rebase -q -
echo c >> f1; git stash -q; git stash pop -q; git add .; git commit -qm c
git gc -q --prune=now; git fsck --full; git repack -adq; git status --short | wc -l
git clone -q . ../g2; cd ../g2; git log --oneline | wc -l; cat f1
"#;
    let node = r#"
const fs = require('fs'), f = '/p/n.txt', big = 'z'.repeat(200000);
fs.writeFileSync(f + '.tmp', big); fs.renameSync(f + '.tmp', f);
const fd = fs.openSync(f, 'r+'); fs.unlinkSync(f);
fs.fchmodSync(fd, 0o600); fs.futimesSync(fd, 1, 2); fs.ftruncateSync(fd, 7);
console.log('unlinked', fs.fstatSync(fd).size, fs.readFileSync(fd, 'utf8')); fs.closeSync(fd);
fs.mkdtempSync('/p/tmp-'); fs.cpSync('/p/tree', '/p/tree2', {recursive: true});
fs.rmSync('/p/tree', {recursive: true}); console.log(fs.readdirSync('/p/tree2').length);
"#;
    // In a folder that is deleted: `ls` finds nothing, a new file has no place.
    let shell = "mkdir -p /p/d1 /p/d2; cd /p/d1; rmdir /p/d1; ls; stat -c %F .; echo x > f; \
                 cd /p/d2; touch /p/d2.ready; until [ -e /p/d2.done ]; do sleep 0.01; done; \
                 ls; stat -c %F .; cat f; echo x > f; cd /p; echo end";
    let mut ok = true;
    let mut check = |what: &str, out: String, want: &[&str]| {
        let good = want.iter().all(|w| out.contains(w)) && !out.contains("tale file");
        println!(
            "RESULT {what}: {}\n{out}",
            if good { "good" } else { "WRONG" }
        );
        ok &= good;
    };
    let run = |sb: &Sandbox, program: &str, p: &Path, text: &str| {
        std::fs::write(p.join("script"), text).unwrap();
        sh(sb, &format!("{program} /p/script 2>&1"))
    };
    {
        let (_d, sb, p) = start_image("p", "python:3.13-alpine");
        let want = [
            "TemporaryFile 100000 100000",
            "unlinked 5",
            "mkstemp 3 new",
            "sqlite delete (1000, 24500) ok",
            "sqlite wal (1000, 24500) ok",
            "sqlite truncate (1000, 24500) ok",
        ];
        check("python", run(&sb, "python3", &p, python), &want);
        let out = std::thread::scope(|s| {
            s.spawn(|| {
                let deadline = Instant::now() + Duration::from_secs(30);
                while !p.join("d2.ready").exists() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(5));
                }
                let _ = std::fs::remove_dir(p.join("d2"));
                std::fs::write(p.join("d2.done"), "").unwrap();
            });
            sh(&sb, shell)
        });
        check("shell in a deleted folder", out, &["end"]);
    }
    {
        let (_d, sb, p) = start_image("p2", "node:22-alpine");
        std::fs::create_dir(p.join("tree")).unwrap();
        for i in 0..50 {
            std::fs::write(p.join("tree").join(i.to_string()), "x").unwrap();
        }
        let want = ["unlinked 7 zzzzzzz", "\n50\n"];
        check("node", run(&sb, "node", &p, node), &want);
    }
    {
        let (_d, sb, p) = start_image("p3", "docker.io/alpine/git:latest");
        let out = run(&sb, "sh", &p, git);
        let good = !["error", "fatal", "missing", "dangling"]
            .iter()
            .any(|w| out.contains(w));
        check("git", out, &["0\n62\n1\nc\n"]);
        assert!(good, "git complains");
    }
    assert!(ok, "see the RESULT lines");
}

/// Many processes read one file at the same moment, right after the host has saved a longer
/// version. Each must get all of it; some only `stat`, whose size may be up to 5 s old.
#[test]
#[ignore = "boots a microVM; needs the libkrun fork's fix/virtiofs-append"]
fn many_processes_read_a_file_right_after_a_save() {
    let (_d, sb, p) = start_with("many", "python:3.13-alpine", 4);
    std::fs::write(
        p.join("c.py"),
        r#"
import multiprocessing as mp, os, sys, time
mode, n, rounds = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
hot = '/p/hot-' + mode
def text(r): return b'%d:' % r + b'x' * (100 + r * 37) + b'end\n'
def read():
    with open(hot, 'rb', buffering=0) as f:
        size = os.fstat(f.fileno()).st_size
        data = b''
        while part := f.read(65536): data += part
        return size, data
def work(i, barrier, out):
    for r in range(1, rounds + 1):
        read(); os.stat(hot)
        barrier.wait()
        # Requests are under way when the VM is paused.
        while mode.startswith('pause') and not os.path.exists(f'/p/go-{mode}-{r}'): read()
        barrier.wait()
        if i % 8 == 7:
            os.stat(hot); got = None
        else:
            size, data = read()
            got = None
            if data != text(r): got = f'{len(data)} of {len(text(r))} bytes, fstat {size}'
            elif size != len(data): got = 'fstat only'
        out.put((r, i, got)); barrier.wait()
ctx = mp.get_context('fork')
barrier, out = ctx.Barrier(n + 1), ctx.SimpleQueue()
ps = [ctx.Process(target=work, args=(i, barrier, out)) for i in range(n)]
for p in ps: p.start()
bad = {}
for r in range(1, rounds + 1):
    barrier.wait()
    open(f'/p/ready-{mode}-{r}', 'w').close()
    while not os.path.exists(f'/p/go-{mode}-{r}'): pass
    barrier.wait()
    for _ in range(n):
        _, i, got = out.get()
        if got:
            kind = 'fstat' if got == 'fstat only' else 'short'
            if kind == 'fstat': print('OLDSIZE round', r, 'process', i, flush=True)
            bad.setdefault(kind, set()).add(r)
            if kind == 'short': print('SHORT round', r, 'process', i, got, flush=True)
    barrier.wait()
for p in ps: p.join()
print(mode, n, {k: len(v) for k, v in bad.items()}, 'of', rounds)
"#,
    )
    .unwrap();
    let rounds: usize = std::env::var("NANOSB_ROUNDS").map_or(200, |v| v.parse().unwrap());
    let text = |r: usize| format!("{r}:{}end\n", "x".repeat(100 + r * 37));
    let mut short = false;
    for (how, n) in [
        ("place", 32),
        ("rename", 32),
        ("place", 64),
        ("rename", 64),
        ("pause", 32),
    ] {
        let rounds = if how == "pause" { 8 } else { rounds };
        let mode = format!("{how}{n}");
        let hot = p.join(format!("hot-{mode}"));
        std::fs::write(&hot, text(0)).unwrap();
        let out = std::thread::scope(|s| {
            s.spawn(|| {
                for r in 1..=rounds {
                    let deadline = Instant::now() + Duration::from_secs(60);
                    while !p.join(format!("ready-{mode}-{r}")).exists() {
                        assert!(Instant::now() < deadline, "{mode} {r}: no guest");
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    if how == "pause" {
                        sb.pause().unwrap();
                        std::fs::write(&hot, text(r)).unwrap();
                        std::thread::sleep(Duration::from_secs(if r % 2 == 0 { 7 } else { 2 }));
                        sb.resume().unwrap();
                    } else if how == "place" {
                        std::fs::write(&hot, text(r)).unwrap();
                    } else {
                        std::fs::write(p.join("next"), text(r)).unwrap();
                        std::fs::rename(p.join("next"), &hot).unwrap();
                    }
                    std::fs::write(p.join(format!("go-{mode}-{r}")), "").unwrap();
                }
            });
            // In the background: an exec does not wait through a pause.
            let run = format!("python3 /p/c.py {mode} {n} {rounds} >/p/out-{mode} 2>&1 &");
            sh(&sb, &run);
            let deadline = Instant::now() + Duration::from_secs(300);
            loop {
                let out = std::fs::read_to_string(p.join(format!("out-{mode}"))).unwrap();
                if out.contains(&format!("of {rounds}")) {
                    break out;
                }
                // Not a wrong read: the guest did not get to the end.
                assert!(Instant::now() < deadline, "{mode} timed out: {out}");
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        println!("RESULT concurrent {out}");
        short |= out.contains("SHORT") || out.contains("OLDSIZE");
    }
    assert!(!short, "a process got part of the file, or its old size");
}

/// A file that is served past the guest's cache can still be mapped, shared and private.
#[test]
#[ignore = "boots a microVM; needs the libkrun fork's fix/virtiofs-append"]
fn a_file_the_host_just_saved_can_be_mapped() {
    let (d, sb, p) = start_image("t", "python:3.13-alpine");
    let script = r#"
import mmap, os, sys, time
n = sys.argv[1]
def read(): return open(n, 'rb').read()
read(); os.stat(n)
open('/p/ready' + sys.argv[2], 'w').close()
while not os.path.exists('/p/go' + sys.argv[2]): pass
for flags, prot in [(mmap.MAP_SHARED, mmap.PROT_READ), (mmap.MAP_PRIVATE, mmap.PROT_READ),
                    (mmap.MAP_SHARED, mmap.PROT_READ | mmap.PROT_WRITE)]:
    fd = os.open(n, os.O_RDWR)
    try: print(flags, prot, mmap.mmap(fd, 3, flags, prot)[:].decode())
    except OSError as e: print(flags, prot, e)
    os.close(fd)
"#;
    std::fs::write(p.join("t.py"), script).unwrap();
    std::fs::write(p.join("hot"), "one\n").unwrap();
    // By a mount of its own, which has no name to look up; and by its name.
    for (guest, host) in [
        ("/etc/one.conf", d.dir.join("one.conf")),
        ("/p/hot", p.join("hot")),
    ] {
        // The guest remembers names for a while, so another for each round.
        let n = guest.len();
        let out = std::thread::scope(|s| {
            s.spawn(|| {
                let deadline = Instant::now() + Duration::from_secs(60);
                while !p.join(format!("ready{n}")).exists() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(2));
                }
                std::fs::write(&host, "new and longer\n").unwrap();
                std::fs::write(p.join(format!("go{n}")), "").unwrap();
            });
            sh(&sb, &format!("python3 /p/t.py {guest} {n} 2>&1"))
        });
        println!("RESULT mapped {guest}: {out:?}");
        assert_eq!(out, "1 1 new\n2 1 new\n1 3 new\n");
    }
}

/// What must go on working beside it: a file the guest deleted and still holds, a
/// file with two names, a single-file mount, and opens while the host renames.
#[test]
#[ignore = "boots a microVM; needs the libkrun fork's fix/virtiofs-append"]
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
    // A single file is a mount of its own, whose name the kernel does not look up. read(2)
    // gets all of it at once; sendfile(2), as busybox's cat, and stat go by a size that
    // can be up to 5 s old.
    let one = d.dir.join("one.conf");
    let known = sh(&sb, "cat /etc/one.conf; stat /etc/one.conf >/dev/null");
    assert_eq!(known, SHORT);
    std::fs::write(&one, LONG).unwrap();
    let now = sh(&sb, "dd if=/etc/one.conf bs=4k 2>/dev/null");
    println!(
        "RESULT single file at once: {now:?}, {:?} by cat",
        sh(&sb, "cat /etc/one.conf")
    );
    assert_eq!(now, LONG);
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

/// A listing hands the guest's kernel the files' attributes too (READDIRPLUS, on macOS
/// since libkrun 1.19.8), and it looks several names up at once. Programs that list a
/// folder and read its files while the host replaces them see every file, whole, with no
/// error, and the last content once the host is done.
#[test]
#[ignore = "boots a microVM"]
fn a_folder_is_listed_and_read_while_the_host_replaces_its_files() {
    const FILES: usize = 300;
    let (_d, sb, p) = start_with("list", "python:3.13-alpine", 4);
    let dir = p.join("d");
    std::fs::create_dir(&dir).unwrap();
    // Every content says its own length.
    let text = |n: usize, round: usize| {
        let body = format!("{n}:{round}:{}", "x".repeat((n * 7 + round * 131) % 5000));
        format!("{}|{body}", body.len())
    };
    let save = |n: usize, round: usize| {
        let new = p.join("new");
        std::fs::write(&new, text(n, round)).unwrap();
        std::fs::rename(&new, dir.join(format!("f{n}"))).unwrap();
    };
    (0..FILES).for_each(|n| save(n, 0));
    std::fs::write(
        p.join("list.py"),
        r#"
import collections, multiprocessing as mp, os, sys
files = int(sys.argv[1])
def look(wrong):
    seen = 0
    with os.scandir('/p/d') as entries:
        for e in entries:
            seen += 1
            try:
                e.stat()
                with open(e.path) as f: size, body = f.read().split('|', 1)
                if int(size) != len(body): wrong['cut off'] += 1
            except Exception as x: wrong[repr(x)[:80]] += 1
    if seen != files: wrong[f'{seen} names'] += 1
def work(out):
    wrong, rounds = collections.Counter(), 0
    while not os.path.exists('/p/stop'): look(wrong); rounds += 1
    out.put((rounds, dict(wrong)))
ctx = mp.get_context('fork'); out = ctx.Queue()
ps = [ctx.Process(target=work, args=(out,)) for _ in range(6)]
[x.start() for x in ps]; open('/p/ready', 'w').close()
got = [out.get() for _ in ps]; [x.join() for x in ps]
print('listings', sum(r for r, _ in got), 'wrong', [w for _, w in got if w])
"#,
    )
    .unwrap();
    let (out, rounds) = std::thread::scope(|scope| {
        let guest = scope.spawn(|| sh(&sb, &format!("python3 /p/list.py {FILES}")));
        while !p.join("ready").exists() {
            assert!(!guest.is_finished(), "{:?}", guest.join());
            std::thread::sleep(Duration::from_millis(20));
        }
        let (t, mut rounds) = (Instant::now(), 0);
        while t.elapsed() < Duration::from_secs(20) {
            rounds += 1;
            (0..FILES).for_each(|n| save(n, rounds));
        }
        std::fs::write(p.join("stop"), "").unwrap();
        (guest.join().unwrap(), rounds)
    });
    println!("RESULT listed while {rounds} times replaced: {out:?}");
    assert!(out.contains("wrong []"), "{out}");
    let last = sh(
        &sb,
        "cd /p/d; ls -l >/dev/null; for n in $(seq 0 299); do cat f$n; echo; done",
    );
    let want: String = (0..FILES).map(|n| text(n, rounds) + "\n").collect();
    assert!(last == want, "not the last content of every file");
}

/// Large files in a share, both ways: 500 MB with every byte the same, read by several
/// programs at once, and what stands behind 4 GiB.
#[test]
#[ignore = "boots a microVM; writes 1.5 GB"]
fn large_files_go_both_ways() {
    let (_d, sb, p) = start_with("large", "python:3.13-alpine", 4);
    // No two of its blocks are the same.
    let make = "import hashlib,sys\n\
        h=hashlib.sha256()\n\
        with open(sys.argv[1],'wb') as f:\n\
        \x20for n in range(500):\n\
        \x20 b=hashlib.shake_128(b'%s-%d'%(sys.argv[2].encode(),n)).digest(1<<20); f.write(b); h.update(b)\n\
        print(h.hexdigest())";
    std::fs::write(p.join("make.py"), make).unwrap();
    let host = |args: &[&str]| {
        let out = Command::new(args[0]).args(&args[1..]).output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        let out = String::from_utf8(out.stdout).unwrap();
        out.split_whitespace().next().unwrap().to_string()
    };
    let at = |f: &str| p.join(f).to_string_lossy().into_owned();
    let sha = if cfg!(target_os = "macos") {
        ["shasum", "-a", "256"].as_slice()
    } else {
        ["sha256sum"].as_slice()
    };
    let host_sha = |f: &str| host(&[sha, &[&at(f)]].concat());

    let t = Instant::now();
    let made = sh(&sb, "python3 /p/make.py /p/guest guest")
        .trim()
        .to_string();
    assert_eq!(host_sha("guest"), made, "from the guest to the host");
    let made = host(&["python3", &at("make.py"), &at("host"), "host"]);
    let read = sh(
        &sb,
        "for i in 1 2 3; do sha256sum /p/host & done; wait; cp /p/host /p/copy; sha256sum /p/copy",
    );
    let read: Vec<_> = read.lines().filter_map(|l| l.split(' ').next()).collect();
    assert_eq!(read, [made.as_str(); 4], "from the host to the guest");
    assert_eq!(host_sha("copy"), made, "copied by the guest");

    // (Sparse: it takes no room.)
    let far = sh(
        &sb,
        "cd /p; printf end | dd of=far bs=1 seek=5368709120 conv=notrunc 2>/dev/null; stat -c %s far",
    );
    assert_eq!(far.trim(), "5368709123");
    use std::os::unix::fs::FileExt;
    let far = std::fs::File::options()
        .read(true)
        .write(true)
        .open(p.join("far"))
        .unwrap();
    let mut end = [0; 3];
    far.read_exact_at(&mut end, 5 << 30).unwrap();
    assert_eq!(&end, b"end");
    far.write_all_at(b"host", 6 << 30).unwrap();
    std::thread::sleep(Duration::from_secs(6));
    assert_eq!(
        sh(&sb, "tail -c 4 /p/far; stat -c ' %s' /p/far").trim(),
        "host 6442450948"
    );
    println!("RESULT large files: {:?}", t.elapsed());
}
