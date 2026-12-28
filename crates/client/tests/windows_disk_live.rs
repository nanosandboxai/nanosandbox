//! The writable disk of a real WHP microVM (WIN-31), through the helper:
//! its fixed size enforces the disk quota, it survives a stop/start, and
//! snapshot create / restore / fork carry it.
//!
//!   cargo build -p nanosb-cli --no-default-features --features runtime-host --bin nanosb --bin nanosb-runtime
//!   cargo test -p nanosb-client --test windows_disk_live -- --ignored --nocapture
//!
//! Needs the WHP support files (`NANOSB_DEPS_DIR`), the exec agent and
//! internet access (image pull).
#![cfg(windows)]

#[path = "live_common/images.rs"]
mod images;

use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

#[path = "live_common/hub.rs"]
mod hub;
use hub::hub;
use nanosb_client::{SandboxBuilder, SandboxClient};
use nanosb_protocol::RootfsPatch;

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

fn runtime_bin() -> PathBuf {
    if let Some(p) = std::env::var_os("NANOSB_RUNTIME_BIN") {
        return PathBuf::from(p);
    }
    let exe = std::env::current_exe().unwrap();
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join("nanosb-runtime.exe"))
        .find(|p| p.exists())
        .unwrap_or_else(|| panic!("nanosb-runtime.exe not found above {}", exe.display()))
}

/// A helper whose sandboxes get a 256 MiB disk quota.
fn start_daemon(tag: &str) -> Daemon {
    let dir = std::env::temp_dir().join(format!("nsb-disk-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("helper.sock");
    let child = Command::new(runtime_bin())
        .env("NANOSB_SANDBOX_DISK_MB", "256")
        .arg("serve")
        .arg("--socket")
        .arg(&socket)
        .spawn()
        .expect("spawn nanosb-runtime");
    let deadline = Instant::now() + Duration::from_secs(15);
    while SandboxClient::connect(&socket).is_err() {
        assert!(Instant::now() < deadline, "helper never answered");
        std::thread::sleep(Duration::from_millis(100));
    }
    let d = Daemon { child, socket, dir };
    images::pull_once(&image(), |i| {
        SandboxClient::connect(&d.socket)?.image_pull(i, |_| ())
    });
    d
}

fn image() -> String {
    std::env::var("NANOSB_TEST_IMAGE").unwrap_or_else(|_| hub("library/alpine:latest"))
}

fn sh(sb: &nanosb_client::Sandbox, script: &str) -> (i32, String, String) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match sb.exec("sh", &["-c", script]) {
            Ok(out) => return (out.exit_code, out.stdout, out.stderr),
            Err(e) if Instant::now() < deadline => {
                eprintln!("exec not ready yet: {e}");
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(e) => panic!("exec: {e}"),
        }
    }
}

#[test]
#[ignore = "boots WHP microVMs"]
fn disk_quota_and_snapshots_of_the_writable_disk() {
    let d = start_daemon("q");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let pid = std::process::id();
    let name = format!("wdisk-{pid}");
    let sb = client
        .create_with(SandboxBuilder::new(image()).memory_mb(512).name(&name))
        .expect("create");

    // The root's writable layer is the 256 MiB disk.
    let (c, out, err) = sh(&sb, "df -m / | tail -1 | awk '{print $2}'");
    assert_eq!(c, 0, "{err}");
    let total: u64 = out.trim().parse().unwrap_or(0);
    assert!((200..=256).contains(&total), "root size {total} MiB");

    // Writing past the quota fails inside the guest...
    let (c, out, err) = sh(
        &sb,
        "dd if=/dev/zero of=/big bs=1M count=400 2>&1; echo rc=$?; rm -f /big; sync",
    );
    assert_eq!(c, 0, "{err}");
    assert!(out.contains("No space left on device"), "{out}");
    assert!(out.contains("rc=1"), "{out}");
    // ...and the host-side disk check does not stop the sandbox for the
    // disk file's size (it runs every 30 s).
    std::thread::sleep(Duration::from_secs(35));
    let (c, out, _) = sh(&sb, "echo snap > /data.txt && sync && cat /data.txt");
    assert_eq!(
        (c, out.as_str()),
        (0, "snap\n"),
        "sandbox stopped by the quota check"
    );

    // Stop/start keeps the disk.
    sb.stop(false).unwrap();
    sb.wait_until_stopped(Duration::from_secs(30)).unwrap();
    sb.start().unwrap();
    let (c, out, err) = sh(&sb, "cat /data.txt");
    assert_eq!((c, out.as_str()), (0, "snap\n"), "{err}");

    // A snapshot of the running sandbox carries the disk.
    let snap = format!("wdisk-snap-{pid}");
    let info = sb.snapshot_create(Some(&snap)).expect("snapshot");
    let snap_dir = PathBuf::from(info.path.clone().unwrap());
    let disk = snap_dir.join("state").join("rw.ext4");
    assert!(disk.is_file(), "no disk in {}", snap_dir.display());
    assert_eq!(std::fs::metadata(&disk).unwrap().len(), 256 << 20);
    let (c, _, err) = sh(&sb, "echo after > /data.txt && sync");
    assert_eq!(c, 0, "{err}");
    sb.stop(false).unwrap();
    sb.wait_until_stopped(Duration::from_secs(30)).unwrap();

    // Restore and fork boot from the snapshot's disk, independently.
    for (verb, new) in [
        ("restore", format!("wdisk-r-{pid}")),
        ("fork", format!("wdisk-f-{pid}")),
    ] {
        if verb == "restore" {
            sb.snapshot_restore(&snap, &new).expect("restore");
        } else {
            sb.snapshot_fork(&snap, &new).expect("fork");
        }
        let copy = client.sandbox(&new);
        copy.start()
            .unwrap_or_else(|e| panic!("start {verb}d sandbox: {e}"));
        let (c, out, err) = sh(&copy, "cat /data.txt");
        assert_eq!((c, out.as_str()), (0, "snap\n"), "{verb}: {err}");
        let (c, _, _) = sh(&copy, &format!("echo {verb} > /data.txt"));
        assert_eq!(c, 0);
        copy.stop(true).unwrap();
        copy.remove(true).unwrap();
    }
    sb.start().unwrap();
    let (_, out, _) = sh(&sb, "cat /data.txt");
    assert_eq!(out, "after\n", "the source sandbox kept its own disk");
    sb.snapshot_remove(&snap).unwrap();
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
}

/// What `unix_disk_live` expects of the same name: the exit code, the user, a share,
/// and `patches` and `scripts` on every boot.
#[test]
#[ignore = "boots WHP microVMs"]
fn exit_code_user_share_patches_and_scripts() {
    let d = start_daemon("u");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let pid = std::process::id();
    let share = d.dir.join("share");
    std::fs::create_dir_all(&share).unwrap();
    let payload = d.dir.join("payload.txt");
    std::fs::write(&payload, "from-host\n").unwrap();
    // More than the boot disk has room for by itself.
    let folder = d.dir.join("folder");
    std::fs::create_dir_all(folder.join("sub")).unwrap();
    std::fs::write(folder.join("large"), vec![7u8; 40 << 20]).unwrap();
    std::fs::write(folder.join("sub").join("deep"), "deep\n").unwrap();
    let script = "set -e; \
        test \"$(id -un)\" = developer; \
        test \"$TERM\" = xterm-256color; \
        echo written >> /work/out.txt; \
        test \"$(stat -c %U /work/out.txt)\" = developer; \
        test \"$(cat /etc/patched.txt /opt/payload.txt)\" = \"$(printf 'patched\\nfrom-host')\"; \
        test \"$(stat -c %a /opt/payload.txt)\" = 444; \
        test \"$(cat /opt/folder/sub/deep)\" = deep; \
        test \"$(stat -c %s /opt/folder/large)\" = 41943040; \
        test \"$(stat -c %U /home/developer/mine)\" = developer; \
        test -x /.nanosb/scripts/hello; \
        test \"$(/.nanosb/scripts/hello)\" = hello-script; \
        test ! -e /etc/motd; \
        exit 7";
    let text = |path: &str, content: &str| RootfsPatch::Text {
        path: path.into(),
        content: content.into(),
        mode: None,
    };
    let sb = client
        .create_with(
            SandboxBuilder::new(image())
                .memory_mb(512)
                .name(format!("wdisk-u-{pid}"))
                .user("developer")
                .mount(share.to_string_lossy(), "/work")
                .patch(text("/etc/patched.txt", "patched\n"))
                .patch(text("/home/developer/mine", ""))
                .patch(RootfsPatch::CopyFile {
                    from: payload.to_string_lossy().into_owned(),
                    to: "/opt/payload.txt".into(),
                    mode: Some(0o444),
                })
                .patch(RootfsPatch::CopyDir {
                    from: folder.to_string_lossy().into_owned(),
                    to: "/opt/folder".into(),
                })
                .patch(RootfsPatch::Remove {
                    path: "/etc/motd".into(),
                    recursive: false,
                })
                .script("hello", "#!/bin/sh\necho hello-script\n")
                .command("sh", &["-c", script]),
        )
        .expect("create");
    let ended = |boot: &str| {
        sb.wait_until_stopped(Duration::from_secs(180))
            .unwrap_or_else(|e| panic!("{boot}: {e}"));
        assert_eq!(sb.info().expect("info").exit_code, Some(7), "{boot}");
    };
    ended("the first boot");
    let out = share.join("out.txt");
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "written\n");
    // They run again on the next boot over the kept disk (the Remove of a file
    // already gone must not fail the boot).
    sb.start().unwrap();
    ended("the second boot");
    assert_eq!(
        std::fs::read_to_string(&out).unwrap(),
        "written\nwritten\n",
        "the workload ran on both boots"
    );
    // A source that is gone fails the start and is named.
    std::fs::remove_file(&payload).unwrap();
    let e = sb.start().expect_err("nothing to copy").to_string();
    assert!(e.contains("payload.txt"), "{e}");
    sb.remove(true).unwrap();
}

/// The guest's one ext4 driver also mounts the older two: a root of each starts.
#[test]
#[ignore = "boots WHP microVMs"]
fn a_root_image_can_have_ext3_or_ext2() {
    use nanosb_protocol::{RootfsKind, RootfsSpec};
    let d = start_daemon("e");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let pid = std::process::id();
    let out = d.dir.join("images");
    std::fs::create_dir_all(&out).unwrap();
    let run = |b: SandboxBuilder, name: &str| {
        let sb = client
            .create_with(b.memory_mb(512).name(format!("wdisk-e{name}-{pid}")))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        sb.wait_until_stopped(Duration::from_secs(180))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let code = sb.info().expect("info").exit_code;
        sb.remove(true).unwrap();
        assert_eq!(code, Some(7), "{name}");
    };
    // Made in a sandbox by e2fsprogs, of that sandbox's own root.
    let make = "set -e; apk add -q e2fsprogs; \
        mkdir -p /r/dev /r/proc /r/run /r/sys /r/tmp; \
        cp -a /bin /etc /home /lib /root /sbin /usr /var /r/; \
        for t in ext3 ext2; do \
            echo $t > /r/of-the-image; truncate -s 96M /tmp/$t; \
            mke2fs -q -t $t -d /r /tmp/$t; cp /tmp/$t /out/$t.img; \
        done; exit 7";
    let b = SandboxBuilder::new(image()).mount(out.to_string_lossy(), "/out");
    run(b.command("sh", &["-c", make]), "make");
    for fs in ["ext3", "ext2"] {
        let root = RootfsSpec {
            kind: RootfsKind::DiskImage,
            path: Some(out.join(format!("{fs}.img")).to_string_lossy().into_owned()),
            fstype: Some(fs.into()),
            format: Some("raw".into()),
            read_only: true,
        };
        let look = format!(
            "test \"$(cat /of-the-image)\" = {fs} && echo new > /of-the-image && \
             test \"$(cat /of-the-image)\" = new && exit 7"
        );
        let b = SandboxBuilder::new(image()).rootfs(root);
        run(b.command("sh", &["-c", &look]), fs);
    }
}
