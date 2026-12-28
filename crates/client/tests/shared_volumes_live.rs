//! Shared volumes with real microVMs, on macOS (HVF), Linux (KVM) and Windows (WHP),
//! through the helper: what one sandbox writes is in the next one, one writer at a
//! time, versions, copies, and the first contents of a home. How a disk is saved
//! depends on the file system of the temp folder (`/tmp` on Unix): run it on one that
//! clones (APFS, Btrfs, XFS) and on one that does not (ext4, NTFS).
//!
//!   (build and codesign `nanosb-runtime` as for `unix_disk_live`)
//!   NANOSB_RUNTIME_BIN=target/release/nanosb-runtime \
//!     cargo test -p nanosb-client --test shared_volumes_live -- --ignored --nocapture
//!
//! Needs libkrun + libkrunfw, gvproxy, the exec agent and internet access
//! (image pull). Everything lies in a `NANOSB_HOME` of its own, which
//! `NANOSB_TEST_KEEP=1` keeps.
use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use nanosb_client::protocol::{CheckpointReason, ErrorCode, MountSpec};
use nanosb_client::{Error, Sandbox, SandboxBuilder, SandboxClient, VolumeBuilder};

const HOME: &str = "/home/developer";
const MIB: u64 = 1 << 20;

struct Daemon {
    child: Child,
    dir: PathBuf,
    client: SandboxClient,
}

impl Daemon {
    fn start(tag: &str) -> Daemon {
        // Short: the socket paths must fit a sockaddr_un.
        let tmp = match cfg!(unix) {
            true => PathBuf::from("/tmp"),
            false => std::env::temp_dir(),
        };
        let dir = tmp.join(format!("nsbv-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("helper.sock");
        let bin = std::env::var_os("NANOSB_RUNTIME_BIN").expect("NANOSB_RUNTIME_BIN");
        let child = Command::new(bin)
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
        Daemon { child, dir, client }
    }

    fn sandbox(&self, name: &str, mounts: &[MountSpec]) -> Result<Sandbox, Error> {
        let mut b = SandboxBuilder::new(image())
            .memory_mb(512)
            .name(name)
            .user("developer");
        for m in mounts {
            b = b.mount_spec(m.clone());
        }
        self.client.create_with(b)
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        // Its sandboxes run on without it.
        for name in ["one", "two", "three", "four"] {
            let _ = self.client.sandbox(name).stop(true);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        if std::env::var_os("NANOSB_TEST_KEEP").is_none() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

fn image() -> String {
    std::env::var("NANOSB_TEST_IMAGE").unwrap_or("library/alpine:latest".into())
}

/// A stopped sandbox without a volume, with a file of its own.
fn end_with_file(d: &Daemon, name: &str) {
    let sb = d.sandbox(name, &[]).expect("create");
    sh(&sb, "echo kept > ~/kept");
    sb.stop(false).unwrap();
    sb.wait_until_stopped(Duration::from_secs(30)).unwrap();
}

fn sh(sb: &Sandbox, script: &str) -> String {
    let out = sb.exec("sh", &["-c", script]).expect("exec");
    assert_eq!(out.exit_code, 0, "{script}: {}{}", out.stdout, out.stderr);
    out.stdout.trim().to_string()
}

fn end(sb: &Sandbox) {
    sb.stop(false).unwrap();
    sb.wait_until_stopped(Duration::from_secs(30)).unwrap();
    sb.remove(true).unwrap();
}

fn refused(r: Result<Sandbox, Error>) -> String {
    match r {
        Err(Error::Protocol(e)) if e.code == ErrorCode::InvalidState => e.message,
        Err(e) => panic!("another error: {e:?}"),
        Ok(_) => panic!("it started"),
    }
}

/// Whether the file system of `d` makes a copy that shares its blocks (APFS,
/// Btrfs, XFS), so that a disk can be saved while it is written to. On Windows the
/// runtime never does.
fn clones(d: &Daemon) -> bool {
    if cfg!(windows) {
        return false;
    }
    let (from, to) = (d.dir.join("probe"), d.dir.join("probe-copy"));
    std::fs::write(&from, vec![1u8; 1 << 16]).unwrap();
    let how = if cfg!(target_os = "macos") {
        "-c"
    } else {
        "--reflink=always"
    };
    let done = Command::new("cp").arg(how).arg(&from).arg(&to).output();
    done.expect("cp").status.success()
}

#[test]
#[ignore = "boots microVMs"]
fn without_clones_a_volume_is_saved_when_nobody_writes() {
    let d = Daemon::start("w");
    if clones(&d) {
        eprintln!(
            "not run: this file system clones; NANOSB_HOME must lie on one that does not (ext4, NTFS)"
        );
        return;
    }
    let c = &d.client;
    c.volume_create(VolumeBuilder::shared("home", 128 * MIB).build())
        .unwrap();
    let home = |readonly| MountSpec::volume("home", HOME, readonly);
    let busy = |r: Result<(), Error>| match r {
        Err(Error::Protocol(e)) if e.code == ErrorCode::InvalidState => {
            assert!(
                e.message.contains("stop the sandbox first"),
                "{}",
                e.message
            )
        }
        other => panic!("{other:?}"),
    };

    let one = d.sandbox("one", &[home(false)]).expect("create");
    sh(&one, "echo first > ~/a");
    busy(c.volume_checkpoint("home").map(|_| ()));
    busy(c.volume_copy("home", "copy").map(|_| ()));
    let left = c.volume_list().unwrap();
    assert_eq!(left.len(), 1, "a refused copy left a volume: {left:?}");
    end(&one);
    let saved = c.volume_checkpoints("home").unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].reason, CheckpointReason::Stop);

    // One that is asked for stays; of those made at a stop, the newest.
    let first = c.volume_checkpoint("home").unwrap();
    for (name, text) in [("two", "second"), ("three", "third")] {
        let sb = d.sandbox(name, &[home(false)]).expect("create");
        sh(&sb, &format!("echo {text} > ~/a"));
        end(&sb);
    }
    let saved = c.volume_checkpoints("home").unwrap();
    let reasons: Vec<_> = saved.iter().map(|v| v.reason).collect();
    assert_eq!(reasons, [CheckpointReason::Stop, CheckpointReason::Manual]);

    c.volume_copy("home", "copy").unwrap();
    c.volume_restore("home", &first.id).unwrap();
    let mounts = [home(false), MountSpec::volume("copy", "/copy", true)];
    let four = d.sandbox("four", &mounts).expect("after the restore");
    assert_eq!(sh(&four, "cat ~/a /copy/a"), "first\nthird");
    end(&four);
    c.volume_remove("home").unwrap();
    c.volume_remove("copy").unwrap();
}

#[test]
#[ignore = "boots microVMs"]
fn a_home_volume_goes_from_sandbox_to_sandbox() {
    let d = Daemon::start("h");
    if !clones(&d) {
        eprintln!("not run: this file system does not clone; see without_clones_a_volume_is_saved_when_nobody_writes");
        return;
    }
    let c = &d.client;
    c.volume_create(VolumeBuilder::shared("home", 256 * MIB).build())
        .unwrap();
    let home = |readonly| MountSpec::volume("home", HOME, readonly);

    let one = d.sandbox("one", &[home(false)]).expect("create");
    assert_eq!(sh(&one, "id -un; stat -c %U ~; pwd -P >/dev/null; mount | grep -c \" /home/developer type ext4\""), "developer\ndeveloper\n1");
    let flags = sh(&one, "mount | grep ' /home/developer type ext4'");
    assert!(
        flags.contains("nosuid") && flags.contains("nodev"),
        "{flags}"
    );
    sh(&one, "echo first > ~/a && echo upper > ~/README && echo lower > ~/readme && mkdir -p ~/.config/x");

    // One writer, and no version yet for a reader.
    let why = refused(d.sandbox("two", &[home(false)]));
    assert!(why.contains("'home' is in use"), "{why}");

    // A version while it runs, then more work.
    let first = c.volume_checkpoint("home").unwrap();
    assert_eq!(
        (first.reason, first.notice.as_deref()),
        (CheckpointReason::Manual, None)
    );
    sh(&one, "echo second > ~/a");
    let reader = d.sandbox("two", &[home(true)]).expect("a reader");
    assert_eq!(sh(&reader, "cat ~/a"), "first");
    assert_eq!(
        sh(&reader, "echo x > ~/b 2>/dev/null || echo refused"),
        "refused"
    );
    end(&reader);

    // Its disk is no way around the lock.
    let mut by_path = MountSpec::bind(d.dir.join("volumes/home/disk.raw").to_string_lossy(), HOME);
    (by_path.disk_image, by_path.fstype) = (Some("raw".into()), Some("ext4".into()));
    let e = d
        .sandbox("two", &[by_path])
        .map(|_| ())
        .unwrap_err()
        .to_string();
    assert!(e.contains("attach the volume by its name"), "{e}");
    d.client.sandbox("two").remove(true).unwrap();

    // A sandbox stays when the one that is to replace it cannot have the volume.
    end_with_file(&d, "two");
    let next = SandboxBuilder::new(image())
        .memory_mb(512)
        .name("two")
        .user("developer")
        .replace(true)
        .mount_spec(home(false));
    let why = refused(d.client.create_with(next));
    assert!(why.contains("'home' is in use"), "{why}");
    let two = d.client.sandbox("two");
    two.start().unwrap();
    assert_eq!(sh(&two, "cat ~/kept"), "kept");
    end(&two);

    // Copied while it runs.
    c.volume_copy("home", "copy").unwrap();
    assert!(c.volume_remove("home").is_err(), "removed while in use");
    assert!(
        c.volume_restore("home", &first.id).is_err(),
        "restored while in use"
    );

    // Removing the sandbox leaves the volume, and saved it at the stop.
    end(&one);
    let versions = c.volume_checkpoints("home").unwrap();
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0].reason, CheckpointReason::Stop);

    let three = d.sandbox(
        "three",
        &[home(false), MountSpec::volume("copy", "/copy", false)],
    );
    let three = three.expect("the next sandbox");
    assert_eq!(
        sh(&three, "cat ~/a ~/README ~/readme /copy/a"),
        "second\nupper\nlower\nsecond"
    );
    sh(&three, "echo third > ~/a; echo other > /copy/a");
    // A kill, as a crash: what was synced is there.
    sh(&three, "sync");
    three.stop(true).unwrap();
    three.wait_until_stopped(Duration::from_secs(30)).unwrap();

    // Back to the first version; the present one is saved before.
    c.volume_restore("home", &first.id).unwrap();
    let four = d
        .sandbox("four", &[home(false)])
        .expect("after the restore");
    assert_eq!(sh(&four, "cat ~/a"), "first");
    end(&four);
    three.start().unwrap();
    assert_eq!(sh(&three, "cat ~/a /copy/a"), "first\nother");
    end(&three);
    c.volume_remove("home").unwrap();
    c.volume_remove("copy").unwrap();
}

/// A volume that is linked to the cloud (`docs/decisions/volume-sharing.md`), on a device
/// that does not share: nothing is sent, but nothing is forgotten either.
#[test]
#[ignore = "boots microVMs"]
fn a_linked_volume_waits_at_a_stop_and_is_refused_when_it_is_in_the_cloud() {
    let d = Daemon::start("l");
    if !clones(&d) {
        eprintln!("not run: this file system does not clone");
        return;
    }
    let c = &d.client;
    c.volume_create(VolumeBuilder::shared("home", 128 * MIB).build())
        .unwrap();
    let file = d.dir.join("volumes/home/link.json");
    let link = |writes: bool| {
        let id = "8c0f6a52-0000-4000-8000-000000000001";
        let text = format!(
            r#"{{"volume":"{id}","device":"{id}","writes":{writes},"base":null,"changes":1,"saved":1,"saved_at_ms":null,"waiting":null,"sending":null,"problem":null,"notice":null,"ended":false}}"#
        );
        std::fs::write(&file, text).unwrap();
    };
    let home = [MountSpec::volume("home", HOME, false)];
    link(true);
    let one = d.sandbox("one", &home).expect("create");
    sh(&one, "echo x > ~/a");
    end(&one);
    let version = c.volume_checkpoints("home").unwrap()[0].id.clone();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(
        text.contains(&format!("\"version\": \"{version}\"")),
        "{text}"
    );
    let left = ["sync.sock", "cloud/sync.log"].map(|f| d.dir.join(f).exists());
    assert_eq!(left, [false, false], "a process that syncs was started");
    assert!(c.volume_remove("home").is_err(), "removed while linked");

    link(false);
    let why = refused(d.sandbox("one", &home));
    assert!(why.contains("nanosb volume pull 'home'"), "{why}");
}

/// libkrun cuts the disk's file when the guest frees its last blocks.
#[test]
#[ignore = "boots microVMs"]
fn a_volume_that_was_full_and_emptied_starts_again() {
    let d = Daemon::start("f");
    d.client
        .volume_create(VolumeBuilder::shared("home", 64 * MIB).build())
        .unwrap();
    let home = MountSpec::volume("home", HOME, false);
    let one = d
        .sandbox("one", std::slice::from_ref(&home))
        .expect("create");
    sh(
        &one,
        "echo kept > ~/a; yes 2>/dev/null | head -c 100000000 > ~/big 2>/dev/null; \
         sync; rm ~/big; sync; sleep 1",
    );
    end(&one);
    let saved = d.client.volume_checkpoints("home").unwrap();
    assert_eq!(saved[0].disk_bytes, 64 * MIB);
    let two = d.sandbox("two", &[home]).expect("the next sandbox");
    assert_eq!(sh(&two, "cat ~/a"), "kept");
    end(&two);
}

#[test]
#[ignore = "boots microVMs"]
fn a_volume_that_cannot_be_used_stops_the_start() {
    let d = Daemon::start("b");
    let c = &d.client;
    assert!(d
        .sandbox("one", &[MountSpec::volume("none", HOME, false)])
        .is_err());
    let made = c
        .volume_create(VolumeBuilder::shared("broken", 64 * MIB).build())
        .unwrap();
    let disk = PathBuf::from(made.disk_image.unwrap());
    std::fs::File::create(&disk)
        .unwrap()
        .set_len(64 * MIB)
        .unwrap();
    let e = d
        .sandbox("one", &[MountSpec::volume("broken", HOME, false)])
        .expect_err("it started without its volume")
        .to_string();
    assert!(e.contains("the volume at /home/developer"), "{e}");
}
