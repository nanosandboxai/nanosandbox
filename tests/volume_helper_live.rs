//! The volume helper with real microVMs, on macOS (HVF) and Linux (KVM): the files
//! that look like secrets are listed, a copy is cleaned before it leaves the device, a
//! disk grows, and an old volume is copied into a shared one. A damaged disk and a
//! volume in use are refused, and the volume stays as it was.
//!
//!   (build and codesign `nanosb` and `nanosb-runtime` as for `unix_disk_live`)
//!   NANOSB_RUNTIME_BIN=target/release/nanosb-runtime \
//!     cargo test -p nanosb-cli --test volume_helper_live -- --ignored --nocapture
//!
//! `nanosb` is `NANOSB_CLI`, else beside `NANOSB_RUNTIME_BIN`. Needs libkrun +
//! libkrunfw, gvproxy, the exec agent and internet access (image pull). Everything
//! lies in a `NANOSB_HOME` of its own, which `NANOSB_TEST_KEEP=1` keeps.
#![cfg(unix)]

use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use nanosb_client::protocol::{MountSpec, VolumeSpec};
use nanosb_client::{Sandbox, SandboxBuilder, SandboxClient};

const MIB: u64 = 1 << 20;

/// A nanosandbox home with a helper.
struct Host {
    daemon: Child,
    dir: PathBuf,
    client: SandboxClient,
}

impl Host {
    fn start(tag: &str) -> Host {
        // Short: the socket paths must fit a sockaddr_un.
        let dir = PathBuf::from(format!("/tmp/nsbw-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("helper.sock");
        let daemon = Command::new(runtime_bin())
            .env("NANOSB_HOME", &dir)
            .args(["serve", "--socket"])
            .arg(&socket)
            .spawn()
            .expect("spawn nanosb-runtime");
        let deadline = Instant::now() + Duration::from_secs(15);
        let client = loop {
            match SandboxClient::connect(&socket) {
                Ok(c) => break c,
                Err(e) => assert!(Instant::now() < deadline, "helper never answered: {e}"),
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        Host {
            daemon,
            dir,
            client,
        }
    }

    /// `nanosb volume ARGS`.
    fn volume(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(cli_bin());
        cmd.env("NANOSB_HOME", &self.dir)
            .stdin(Stdio::null())
            .arg("volume")
            .args(args);
        cmd
    }

    fn done(&self, args: &[&str]) -> String {
        let out = self.volume(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", said(&out));
        said(&out)
    }

    fn refused(&self, args: &[&str]) -> String {
        let out = self.volume(args).output().unwrap();
        assert!(!out.status.success(), "{args:?}: {}", said(&out));
        said(&out)
    }

    /// A root sandbox with `mounts`.
    fn sandbox(&self, name: &str, mounts: &[MountSpec]) -> Sandbox {
        let mut b = SandboxBuilder::new(image())
            .cpus(1)
            .memory_mb(512)
            .name(name);
        for m in mounts {
            b = b.mount_spec(m.clone());
        }
        self.client.create_with(b).expect("create")
    }

    fn disk(&self, volume: &str) -> PathBuf {
        self.dir.join("volumes").join(volume).join("disk.raw")
    }

    /// Nothing of a helper is left: neither its files nor a half volume.
    fn nothing_left(&self) {
        let work = self.dir.join("volumes/.helper");
        let left = std::fs::read_dir(work).unwrap();
        let left: Vec<_> = left.map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["lock"]);
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // Its sandboxes run on without it.
        for name in ["one", "two"] {
            let _ = self.client.sandbox(name).stop(true);
        }
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
        if std::env::var_os("NANOSB_TEST_KEEP").is_none() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

fn runtime_bin() -> PathBuf {
    let bin = std::env::var_os("NANOSB_RUNTIME_BIN").expect("NANOSB_RUNTIME_BIN");
    PathBuf::from(bin).canonicalize().unwrap()
}

fn cli_bin() -> PathBuf {
    let bin = std::env::var_os("NANOSB_CLI").map(PathBuf::from);
    bin.unwrap_or_else(|| runtime_bin().with_file_name("nanosb"))
}

fn image() -> String {
    std::env::var("NANOSB_TEST_IMAGE").unwrap_or("library/alpine:latest".into())
}

fn said(out: &Output) -> String {
    String::from_utf8_lossy(&[&out.stdout[..], &out.stderr[..]].concat()).into_owned()
}

fn sh(sb: &Sandbox, script: &str) -> String {
    let out = sb.exec("sh", &["-c", script]).expect("exec");
    assert_eq!(out.exit_code, 0, "{script}: {}{}", out.stdout, out.stderr);
    out.stdout.trim().to_string()
}

/// End the sandbox; `kill`: as a crash, which leaves work in the journal.
fn end(sb: &Sandbox, kill: bool) {
    sb.stop(kill).unwrap();
    sb.wait_until_stopped(Duration::from_secs(30)).unwrap();
    sb.remove(true).unwrap();
}

fn at_v(volume: &str) -> MountSpec {
    MountSpec::volume(volume, "/v", false)
}

/// How often `what` is in the file. Holes are not read.
fn count(file: &Path, what: &[u8]) -> usize {
    let f = std::fs::File::open(file).unwrap();
    let mut n = 0;
    for (start, len) in nanosb_platform::sparse::data_ranges(file).unwrap() {
        let mut part = vec![0; len as usize];
        f.read_exact_at(&mut part, start).unwrap();
        n += part.windows(what.len()).filter(|w| *w == what).count();
    }
    n
}

fn same(a: &Path, b: &Path) -> bool {
    let done = Command::new("cmp").arg("-s").arg(a).arg(b).status();
    done.unwrap().success()
}

/// What a sandbox sees of the files below a folder.
const LOOK: &str = "find . ! -path './lost+found*' | sort | while read -r f; do \
     if [ -L \"$f\" ]; then stat -c '%N %u:%g %Y' \"$f\"; \
     elif [ -d \"$f\" ]; then stat -c '%n %F %u:%g %a %Y' \"$f\"; \
     else stat -c '%n %F %u:%g %a %h %Y %s' \"$f\"; sha256sum \"$f\"; fi; done";

/// Files with everything that a copy has to keep.
const MAKE: &str = "mkdir -p sub/empty && echo one > sub/one && ln sub/one two && \
     ln -s ../../etc/passwd sub/link && chown 1000:1001 sub/one && chmod 4751 sub/one && \
     chown -h 7:8 sub/link && chown 5:6 sub && chmod 2770 sub && echo x > 'a name' && \
     dd if=/dev/urandom of=big bs=1M count=3 2>/dev/null && \
     touch -d '2001-02-03 04:05:06' sub/one 'a name' big sub/empty sub && \
     chown 1000:1000 . && chmod 711 . && touch -d '2002-03-04 05:06:07' .";

#[test]
#[ignore = "boots microVMs"]
fn a_disk_grows_and_keeps_its_content() {
    let h = Host::start("g");
    h.done(&["create", "v", "--size", "64m"]);
    let one = h.sandbox("one", &[at_v("v")]);
    let before = sh(&one, &format!("cd /v && {MAKE} && {LOOK} && sync"));
    let e = h.refused(&["grow", "v", "128m"]);
    assert!(e.contains("'v' is in use"), "{e}");
    end(&one, true);

    let first = h.done(&["save", "v"]);
    let first = first.trim().rsplit(' ').next().unwrap().to_string();
    // Into the last group, by one group, by many.
    for size in ["65m", "128m", "300m", "9g"] {
        let text = h.done(&["grow", "v", size]);
        assert!(text.contains("larger now"), "{text}");
    }
    for small in ["9g", "1g"] {
        let e = h.refused(&["grow", "v", small]);
        assert!(e.contains("can only grow"), "{e}");
    }
    h.nothing_left();

    let two = h.sandbox("two", &[at_v("v")]);
    assert_eq!(sh(&two, &format!("cd /v && {LOOK}")), before);
    let mib: u64 = sh(&two, "df -m /v | tail -1 | awk '{print $2}'")
        .parse()
        .unwrap();
    assert!((8 * 1024..=9 * 1024).contains(&mib), "{mib} MiB");
    // The new space is really there.
    sh(
        &two,
        "dd if=/dev/zero of=/v/new bs=1M count=500 && sync && rm /v/new",
    );
    end(&two, false);

    // The version from before has the size it had, and says so.
    h.done(&["restore", "v", &first]);
    assert_eq!(
        h.client.volume_get("v").unwrap().quota_bytes,
        Some(64 * MIB)
    );
    h.done(&["grow", "v", "128m"]);
}

#[test]
#[ignore = "boots microVMs"]
fn secrets_are_listed_and_nothing_is_changed() {
    let h = Host::start("s");
    h.done(&["create", "v", "--size", "64m"]);
    assert!(h.done(&["secrets", "v"]).starts_with("No file"));
    let one = h.sandbox("one", &[at_v("v")]);
    sh(
        &one,
        "cd /v && mkdir -p .ssh shop/node_modules/x && echo hidden-content > .ssh/id_ed25519 && \
         touch .ssh/id_ed25519.pub shop/.env shop/node_modules/x/.env && \
         touch \"$(printf 'x\\033[2J\\ny.pem')\" && sync",
    );
    end(&one, true);
    let copy = h.dir.join("before");
    nanosb_platform::sparse::copy_sparse(&h.disk("v"), &copy).unwrap();
    let text = h.done(&["secrets", "v"]);
    assert!(
        text.contains("\n  .ssh/id_ed25519\n  shop/.env\n"),
        "{text}"
    );
    assert!(text.contains("\n  x [2J y.pem\n"), "{text}");
    for no in ["hidden-content", ".pub", "node_modules", "\u{1b}"] {
        assert!(!text.contains(no), "{no:?} in {text:?}");
    }
    assert!(same(&copy, &h.disk("v")), "the volume was changed");
    let json = h.volume(&["secrets", "v", "--format", "json"]).output();
    let json: serde_json::Value = serde_json::from_slice(&json.unwrap().stdout).unwrap();
    assert_eq!(json["paths"].as_array().unwrap().len(), 3);
    assert_eq!(json["more"], false);

    // While a sandbox writes, a copy is looked through, where one can be made.
    let one = h.sandbox("one", &[at_v("v")]);
    sh(&one, "touch /v/.netrc");
    let out = h.volume(&["secrets", "v"]).output().unwrap();
    match out.status.success() {
        true => assert!(said(&out).contains(".netrc"), "{}", said(&out)),
        false => assert!(
            said(&out).contains("stop the sandbox first"),
            "{}",
            said(&out)
        ),
    }
    assert_eq!(sh(&one, "cat /v/.ssh/id_ed25519"), "hidden-content");
    end(&one, false);
    h.nothing_left();
}

#[test]
#[ignore = "boots microVMs"]
fn what_was_deleted_is_not_in_an_export() {
    let h = Host::start("c");
    h.done(&["create", "v", "--size", "256m"]);
    let one = h.sandbox("one", &[at_v("v")]);
    // Without `discard`, as after a crash before the blocks were freed. The marker
    // is not in the command, which the shell could store.
    let marker = b"nsb-token-0123456789";
    sh(
        &one,
        "mount -o remount,nodiscard /v && cd /v && \
         m=$(printf 'nsb-%s-%s' token 0123456789) && \
         for i in $(seq 1 2000); do echo \"$m\"; done > auth.json && \
         dd if=/dev/urandom of=junk bs=1M count=50 2>/dev/null && \
         echo kept > kept && touch .env && sync && rm auth.json junk && sync",
    );
    end(&one, true);
    let disk = h.disk("v");
    assert!(count(&disk, marker) > 0, "the test has nothing to clean");
    let versions = h.done(&["versions", "v", "--format", "json"]);
    let versions: serde_json::Value = serde_json::from_str(&versions).unwrap();
    let version = versions[0]["id"].as_str().unwrap();
    let out = h.dir.join("out");
    std::fs::create_dir(&out).unwrap();
    let copy = out.join("copy.raw");
    let file = copy.to_str().unwrap();
    let made = h.done(&[
        "export",
        "v",
        file,
        "--version",
        version,
        "--format",
        "json",
    ]);
    let made: serde_json::Value = serde_json::from_str(&made).unwrap();
    assert_eq!(made["secrets"]["paths"], serde_json::json!([".env"]));
    assert_eq!(made["version"], version);
    assert_eq!(made["disk_bytes"], 256 * MIB);
    let meta = std::fs::metadata(&copy).unwrap();
    assert_eq!((meta.mode() & 0o777, meta.len()), (0o600, 256 * MIB));
    assert_eq!(count(&copy, marker), 0, "the marker is still there");
    // It replaces no file, and leaves none that is not whole.
    let said = h.refused(&["export", "v", file]);
    assert!(said.contains("copy.raw"), "{said}");
    let other = out.join("other.raw");
    h.refused(&["export", "v", other.to_str().unwrap(), "--version", "none"]);
    let left = std::fs::read_dir(&out).unwrap().count();
    assert_eq!(left, 1, "something else is left beside the export");
    let bytes = |p: &Path| nanosb_platform::sparse::data_bytes(p).unwrap();
    assert!(
        bytes(&copy) + 40 * MIB < bytes(&disk),
        "{} of {}",
        bytes(&copy),
        bytes(&disk)
    );
    assert!(count(&disk, marker) > 0, "the volume itself was worked on");
    h.nothing_left();

    // The copy is whole: as the disk of the volume it has the files.
    std::fs::rename(&copy, &disk).unwrap();
    let two = h.sandbox("two", &[at_v("v")]);
    assert_eq!(
        sh(&two, "cat /v/kept; ls -A /v"),
        "kept\n.env\nkept\nlost+found"
    );
    end(&two, false);
}

type Harm<'a> = &'a dyn Fn(&std::fs::File);

#[test]
#[ignore = "boots microVMs"]
fn a_damaged_disk_is_refused_and_left_as_it_is() {
    let h = Host::start("d");
    h.done(&["create", "good", "--size", "64m"]);
    let one = h.sandbox("one", &[at_v("good")]);
    sh(&one, "cd /v && mkdir d && echo x > d/f && touch .env");
    end(&one, false);
    let damage: [(&str, Harm); 3] = [
        ("zeros", &|f| f.write_all_at(&[0; 1 << 20], 0).unwrap()),
        ("noise", &|f| {
            let noise: Vec<u8> = (0..8u32 << 20).map(|n| (n * 31 % 251) as u8).collect();
            f.write_all_at(&noise, 4096).unwrap()
        }),
        // `s_error_count`: the kernel has found an error before.
        ("marked", &|f| {
            f.write_all_at(&[3, 0, 0, 0], 1024 + 0x194).unwrap()
        }),
    ];
    for (name, harm) in damage {
        h.done(&["copy", "good", name]);
        let disk = h.disk(name);
        harm(&std::fs::File::options().write(true).open(&disk).unwrap());
        let before = h.dir.join("before");
        nanosb_platform::sparse::copy_sparse(&disk, &before).unwrap();
        for args in [&["grow", name, "128m"][..], &["secrets", name]] {
            let e = h.refused(args);
            assert!(
                e.contains("cannot be used") || e.contains("is damaged"),
                "{name} {args:?}: {e}"
            );
            assert!(same(&before, &disk), "{name} {args:?}: changed");
        }
        // What cannot be cleaned is not exported.
        let out = h.dir.join(format!("out-{name}"));
        std::fs::create_dir(&out).unwrap();
        let e = h.refused(&["export", name, out.join("copy.raw").to_str().unwrap()]);
        assert!(
            e.contains("cannot be used") || e.contains("is damaged"),
            "{name}: {e}"
        );
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0, "{name}");
    }
    assert_eq!(h.done(&["secrets", "good"]).matches(".env").count(), 1);
    h.nothing_left();
}

/// A sandbox and a hold that come at the same moment: one of them gets the volume.
#[test]
#[ignore = "boots microVMs"]
fn a_sandbox_and_a_hold_do_not_both_get_a_volume() {
    let h = Host::start("h");
    h.done(&["create", "v", "--size", "64m"]);
    let (mut started, mut held) = (0, 0);
    for round in 0..8 {
        // Around the moment at which the VM takes the lock.
        let hold = h.volume(&["hold", "v", "--reason", "moved"]);
        let wait = Duration::from_millis(round * 60);
        let hold = std::thread::spawn(move || {
            std::thread::sleep(wait);
            let mut hold = hold;
            hold.output().unwrap()
        });
        let one = SandboxBuilder::new(image())
            .cpus(1)
            .memory_mb(512)
            .name("one")
            .mount_spec(at_v("v"));
        let one = h.client.create_with(one);
        let hold = hold.join().unwrap();
        match (&one, hold.status.success()) {
            (Ok(one), false) => {
                assert!(said(&hold).contains("is in use"), "{}", said(&hold));
                sh(one, "echo x >> /v/f");
                started += 1;
            }
            (Err(e), true) => {
                let e = e.to_string();
                assert!(e.contains("is held") && e.contains(": moved"), "{e}");
                held += 1;
            }
            (one, _) => panic!("{}: {}, {}", round, one.is_ok(), said(&hold)),
        }
        if let Ok(one) = &one {
            end(one, false);
        }
        // (It can be gone already.)
        let _ = h.client.sandbox("one").remove(true);
        h.done(&["release", "v"]);
    }
    eprintln!("{started} sandboxes started, {held} holds");
    assert!(started > 0, "no sandbox ever got it");

    // A hold outlives the helper, and readers go on.
    h.done(&["hold", "v", "--reason", "moved"]);
    assert!(h.done(&["ls"]).contains("Volume 'v' is held: moved"));
    let reads = h.sandbox("two", &[MountSpec::volume("v", "/v", true)]);
    assert!(sh(&reads, "cat /v/f").starts_with('x'));
    end(&reads, false);
}

#[test]
#[ignore = "boots microVMs"]
fn an_old_volume_is_copied_into_a_shared_one() {
    let h = Host::start("o");
    let old = |name: &str, dir: &Path, disk: bool| VolumeSpec {
        name: name.into(),
        dir: Some(dir.to_string_lossy().into_owned()),
        disk_image: disk.then(|| "raw".into()),
        fstype: disk.then(|| "ext4".into()),
        quota_bytes: None,
        managed: false,
    };
    let folder = h.dir.join("folder");
    h.client
        .volume_create(old("folder", &folder, false))
        .unwrap();
    // A disk image of the user's: an ext4 file system in a file.
    h.done(&["create", "tmp", "--size", "64m"]);
    let image = h.dir.join("image.raw");
    nanosb_platform::sparse::copy_sparse(&h.disk("tmp"), &image).unwrap();
    h.client.volume_create(old("image", &image, true)).unwrap();
    let mut disk = MountSpec::bind(image.to_string_lossy(), "/i");
    (disk.disk_image, disk.fstype) = (Some("raw".into()), Some("ext4".into()));

    let one = h.sandbox(
        "one",
        &[MountSpec::bind(folder.to_string_lossy(), "/f"), disk],
    );
    let look = |sb: &Sandbox, at: &str| sh(sb, &format!("cd {at} && {LOOK}"));
    sh(&one, &format!("cd /f && {MAKE}; cd /i && {MAKE} && sync"));
    let (folder_was, image_was) = (look(&one, "/f"), look(&one, "/i"));
    let e = h.refused(&["copy", "folder", "new"]);
    assert!(e.contains("running sandbox(es): one"), "{e}");
    let e = h.refused(&["copy", "image", "new"]);
    assert!(e.contains("in use"), "{e}");
    end(&one, true);

    // What a new sandbox sees in the folder is what a copy can keep: all of it, but on
    // Linux not the owner of a link. A shared folder has no place for that there, so the
    // link has the owner that it has on the host.
    let again = h.sandbox("again", &[MountSpec::bind(folder.to_string_lossy(), "/f")]);
    let folder_is = look(&again, "/f");
    end(&again, true);
    let link = |owner: &str| format!("'./sub/link' -> '../../etc/passwd' {owner} ");
    assert_eq!(folder_was.matches(&link("7:8")).count(), 1, "{folder_was}");
    let on_host = std::fs::symlink_metadata(folder.join("sub/link")).unwrap();
    let on_host = format!("{}:{}", on_host.uid(), on_host.gid());
    let kept = if cfg!(target_os = "linux") {
        folder_was.replace(&link("7:8"), &link(&on_host))
    } else {
        folder_was
    };
    assert_eq!(folder_is, kept);

    let before = h.dir.join("before");
    nanosb_platform::sparse::copy_sparse(&image, &before).unwrap();
    h.done(&["copy", "folder", "from-folder", "--size", "128m"]);
    h.done(&["copy", "image", "from-image"]);
    assert!(same(&before, &image), "the image was changed");
    let two = h.sandbox(
        "two",
        &[
            MountSpec::volume("from-folder", "/f", false),
            MountSpec::volume("from-image", "/i", false),
        ],
    );
    assert_eq!(look(&two, "/f"), folder_is);
    assert_eq!(look(&two, "/i"), image_was);
    end(&two, false);
    let made = h.client.volume_get("from-image").unwrap();
    assert_eq!((made.managed, made.quota_bytes), (true, Some(16 << 30)));
    // Its own copy is as large; another size is not guessed at.
    let e = h.refused(&["copy", "from-folder", "x", "--size", "1g"]);
    assert!(e.contains("volume grow"), "{e}");

    // Too small, or with a pipe in it: a reason, and no half volume.
    let e = h.refused(&["copy", "image", "x", "--size", "1m"]);
    assert!(e.contains("64 MiB"), "{e}");
    let one = h.sandbox("one", &[MountSpec::bind(folder.to_string_lossy(), "/f")]);
    sh(&one, "mkfifo /f/sub/pipe");
    end(&one, false);
    let e = h.refused(&["copy", "folder", "x"]);
    assert!(e.contains("sub/pipe: it is a device"), "{e}");
    let names: Vec<_> = h.client.volume_list().unwrap();
    let names: Vec<_> = names.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(
        names,
        ["folder", "from-folder", "from-image", "image", "tmp"]
    );
    h.nothing_left();
}

/// The helper's VM ends with the command that started it, and the next one
/// removes what it left.
#[test]
#[ignore = "boots microVMs"]
fn a_killed_command_leaves_no_vm() {
    let h = Host::start("k");
    h.done(&["create", "v", "--size", "64m"]);
    let vms = |of: u32| -> Vec<String> {
        let out = Command::new("ps")
            .args(["-axo", "pid=,ppid=,args="])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.lines()
            .filter(|l| l.contains("internal-volume-vm"))
            .map(|l| l.split_whitespace().map(String::from).collect::<Vec<_>>())
            .filter(|l| l[1] == of.to_string())
            .map(|l| l[0].clone())
            .collect()
    };
    let caught = (0..20).find_map(|_| {
        let mut cmd = h.volume(&["secrets", "v"]);
        let mut cmd = cmd
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        while cmd.try_wait().unwrap().is_none() {
            if let Some(vm) = vms(cmd.id()).pop() {
                cmd.kill().unwrap();
                cmd.wait().unwrap();
                return Some(vm);
            }
        }
        None
    });
    let vm = caught.expect("no VM was seen");
    let lives = || {
        let out = Command::new("ps").args(["-o", "stat=", "-p", &vm]).output();
        !out.unwrap().stdout.is_empty()
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while lives() {
        assert!(Instant::now() < deadline, "the VM {vm} runs on");
        std::thread::sleep(Duration::from_millis(50));
    }
    h.done(&["secrets", "v"]);
    h.nothing_left();
}
