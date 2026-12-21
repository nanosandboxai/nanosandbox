//! Disk mode on macOS (HVF) and Linux (KVM), through the helper (WIN-31):
//! the writable disk's fixed size enforces the disk quota, it survives a
//! stop/start, and snapshot create / restore / fork carry it; the workload's
//! exit code, a created user writing into a host share, rootfs patches and
//! scripts work over the disk root.
//!
//!   cargo build --release -p nanosb-cli --no-default-features --features runtime-host --bin nanosb-runtime
//!   (macOS: codesign it with runtime/entitlements.plist)
//!   NANOSB_RUNTIME_BIN=target/release/nanosb-runtime \
//!     cargo test -p nanosb-client --test unix_disk_live -- --ignored --nocapture
//!
//! Needs libkrun + libkrunfw, the exec agent (`<NANOSB_HOME>/guest-bin`) and
//! internet access (image pull).
#![cfg(unix)]

use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use nanosb_client::protocol::RootfsPatch;
use nanosb_client::{SandboxBuilder, SandboxClient};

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
        .map(|dir| dir.join("nanosb-runtime"))
        .find(|p| p.exists())
        .unwrap_or_else(|| panic!("nanosb-runtime not found above {}", exe.display()))
}

/// A helper whose sandboxes get a 256 MiB disk quota.
fn start_daemon(tag: &str) -> Daemon {
    // Short: the helper socket path must fit a sockaddr_un.
    let dir = PathBuf::from("/tmp").join(format!("nsbd-{tag}-{}", std::process::id()));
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
    Daemon { child, socket, dir }
}

fn image() -> String {
    std::env::var("NANOSB_TEST_IMAGE").unwrap_or_else(|_| "library/alpine:latest".into())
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
#[ignore = "boots microVMs"]
fn disk_quota_and_snapshots_of_the_writable_disk() {
    let d = start_daemon("q");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let pid = std::process::id();
    let name = format!("udisk-{pid}");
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
    let snap = format!("udisk-snap-{pid}");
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
        ("restore", format!("udisk-r-{pid}")),
        ("fork", format!("udisk-f-{pid}")),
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

#[test]
#[ignore = "boots microVMs"]
fn exit_code_user_share_patches_and_scripts() {
    let d = start_daemon("u");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let pid = std::process::id();
    let share = d.dir.join("share");
    std::fs::create_dir_all(&share).unwrap();
    let payload = d.dir.join("payload.txt");
    std::fs::write(&payload, "from-host\n").unwrap();
    let script = "set -e; \
        test \"$(id -un)\" = developer; \
        echo written >> /work/out.txt; \
        cat /etc/patched.txt /opt/payload.txt; \
        test -x /.nanosb/scripts/hello; /.nanosb/scripts/hello; \
        test ! -e /etc/motd; \
        df -m / | tail -1 | awk '{print \"root=\" $2}'; \
        exit 7";
    let sb = client
        .create_with(
            SandboxBuilder::new(image())
                .memory_mb(512)
                .name(format!("udisk-u-{pid}"))
                .user("developer")
                .mount(share.to_string_lossy(), "/work")
                .patch(RootfsPatch::Text {
                    path: "/etc/patched.txt".into(),
                    content: "patched\n".into(),
                    mode: None,
                })
                .patch(RootfsPatch::CopyFile {
                    from: payload.to_string_lossy().into_owned(),
                    to: "/opt/payload.txt".into(),
                    mode: Some(0o644),
                })
                .patch(RootfsPatch::Remove {
                    path: "/etc/motd".into(),
                    recursive: false,
                })
                .script("hello", "#!/bin/sh\necho hello-script\n")
                .command("sh", &["-c", script]),
        )
        .expect("create");
    sb.wait_until_stopped(Duration::from_secs(180))
        .expect("stopped");
    let code = sb.info().expect("info").exit_code;
    assert_eq!(code, Some(7), "the workload's exit code is the sandbox's");
    // The created user has the host's uid: its file in the share is ours.
    let out = share.join("out.txt");
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "written\n");
    {
        use std::os::unix::fs::MetadataExt;
        let mine = std::fs::metadata(&payload).unwrap().uid();
        assert_eq!(std::fs::metadata(&out).unwrap().uid(), mine);
    }
    // Patches run again on the next boot over the kept disk (the Remove of
    // a file already gone must not fail the boot).
    sb.start().unwrap();
    sb.wait_until_stopped(Duration::from_secs(180))
        .expect("stopped 2");
    let code = sb.info().expect("info 2").exit_code;
    assert_eq!(code, Some(7), "second boot");
    assert_eq!(
        std::fs::read_to_string(&out).unwrap(),
        "written\nwritten\n",
        "the workload ran on both boots"
    );
    sb.remove(true).unwrap();
}

/// The exec agent's own unit tests, run in a disk-mode guest:
/// `NANOSB_AGENT_TESTS_DIR` holds the guest-target test binaries
/// (`cargo test --no-run --target <arch>-unknown-linux-musl` in
/// guest/crates/exec-agent); every executable in it must pass.
#[test]
#[ignore = "boots microVMs"]
fn exec_agent_unit_tests_in_the_guest() {
    let Some(dir) = std::env::var_os("NANOSB_AGENT_TESTS_DIR") else {
        eprintln!("NANOSB_AGENT_TESTS_DIR not set; skipping");
        return;
    };
    let d = start_daemon("a");
    let client = SandboxClient::connect(&d.socket).unwrap();
    // The workspace tests need git (alpine has none).
    let script = "command -v git >/dev/null || apk add --no-cache git >/dev/null; \
        cd /tmp; rc=0; for t in /t/*; do \"$t\" -q || rc=1; done; exit $rc";
    let sb = client
        .create_with(
            SandboxBuilder::new(image())
                .memory_mb(1024)
                .name(format!("udisk-a-{}", std::process::id()))
                .user("root")
                .mount_readonly(PathBuf::from(dir).to_string_lossy(), "/t")
                .command("sh", &["-c", script]),
        )
        .expect("create");
    sb.wait_until_stopped(Duration::from_secs(300))
        .expect("stopped");
    let info = sb.info().expect("info");
    let logs = std::fs::read_to_string(
        nanosb_client::sandbox_dir(sb.name())
            .join("logs")
            .join("console.log"),
    )
    .unwrap_or_default();
    eprintln!("{logs}");
    assert_eq!(info.exit_code, Some(0), "agent unit tests failed");
    sb.remove(true).unwrap();
}
