//! Mounts and volumes in a real WHP microVM (WIN-45), through the helper.
//!
//! Bind mounts (read-write and read-only), single-file mounts, tmpfs,
//! dir-backed volumes and ext4 disk-image volumes, each checked from both
//! sides: what the guest sees and what lands on the host.
//!
//!   cargo build -p nanosb-cli --no-default-features --features runtime-host --bin nanosb --bin nanosb-runtime
//!   cargo test -p nanosb-client --test windows_mounts_live -- --ignored --nocapture
//!
//! Needs the WHP support files (`NANOSB_DEPS_DIR`), the exec agent and
//! network access for the image. `NANOSB_RUNTIME_BIN` overrides the helper.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use nanosb_client::{SandboxBuilder, SandboxClient, VolumeBuilder};
use nanosb_protocol::MountSpec;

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
    exe.parent()
        .and_then(Path::parent)
        .unwrap()
        .join("nanosb-runtime.exe")
}

fn start_daemon(tag: &str) -> Daemon {
    // A path with a space and non-ASCII characters, as user profiles have.
    let dir = std::env::temp_dir().join(format!("nsb mnt-{tag}-ü-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("helper.sock");
    let child = Command::new(runtime_bin())
        .arg("serve")
        .arg("--socket")
        .arg(&socket)
        .spawn()
        .expect("spawn nanosb-runtime");
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if SandboxClient::connect(&socket).is_ok() {
            break;
        }
        assert!(Instant::now() < deadline, "helper never answered");
        std::thread::sleep(Duration::from_millis(100));
    }
    Daemon { child, socket, dir }
}

fn image() -> String {
    std::env::var("NANOSB_TEST_IMAGE").unwrap_or_else(|_| "library/alpine:latest".into())
}

fn sh(sb: &nanosb_client::Sandbox, script: &str) -> (i32, String, String) {
    let out = sb.exec("sh", &["-c", script]).expect("exec");
    (out.exit_code, out.stdout, out.stderr)
}

#[test]
#[ignore = "boots WHP microVMs"]
fn bind_ro_file_and_tmpfs_mounts() {
    let d = start_daemon("bind");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let rw = d.dir.join("rw dir");
    let ro = d.dir.join("ro");
    std::fs::create_dir_all(&rw).unwrap();
    std::fs::create_dir_all(&ro).unwrap();
    std::fs::write(rw.join("from-host.txt"), "host-data\n").unwrap();
    std::fs::write(ro.join("readme.txt"), "read-only\n").unwrap();
    let file = d.dir.join("app.conf");
    std::fs::write(&file, "key=value\n").unwrap();

    let name = format!("wmnt-{}", std::process::id());
    let sb = client
        .create_with(
            SandboxBuilder::new(image())
                .name(&name)
                .memory_mb(1024)
                .mount(rw.to_string_lossy(), "/data")
                .mount_readonly(ro.to_string_lossy(), "/ro")
                .mount_file(file.to_string_lossy(), "/etc/app.conf")
                .mount_tmpfs("/scratch"),
        )
        .expect("create with mounts");

    // Read-write bind: both directions.
    let (code, out, err) = sh(
        &sb,
        "cat /data/from-host.txt && echo guest-data > /data/from-guest.txt",
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), "host-data");
    assert_eq!(
        std::fs::read_to_string(rw.join("from-guest.txt"))
            .unwrap()
            .trim(),
        "guest-data"
    );
    // Case-distinct names (NTFS share made case-sensitive).
    let (code, out, err) = sh(
        &sb,
        "echo a > /data/Case && echo b > /data/case && cat /data/Case /data/case",
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.split_whitespace().collect::<Vec<_>>(), ["a", "b"]);

    // Read-only bind: readable, not writable, and mounted ro.
    let (code, out, _) = sh(&sb, "cat /ro/readme.txt");
    assert_eq!((code, out.trim()), (0, "read-only"));
    let (code, _, _) = sh(&sb, "echo x > /ro/new.txt");
    assert_ne!(code, 0, "write to a read-only mount succeeded");
    assert!(!ro.join("new.txt").exists());
    let (_, mounts, _) = sh(&sb, "grep ' /ro ' /proc/mounts");
    assert!(
        mounts.contains(" ro,") || mounts.contains(" ro "),
        "{mounts}"
    );

    // Single file.
    let (code, out, err) = sh(&sb, "cat /etc/app.conf");
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), "key=value");

    // tmpfs.
    let (_, mounts, _) = sh(&sb, "grep ' /scratch ' /proc/mounts");
    assert!(mounts.contains("tmpfs"), "{mounts}");

    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
}

#[test]
#[ignore = "boots WHP microVMs"]
fn dir_and_disk_image_volumes_persist_across_sandboxes() {
    let d = start_daemon("vol");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let pid = std::process::id();

    // Volume verbs are served by a sandbox's supervisor.
    let first = format!("wvol-a-{pid}");
    let sb = client
        .create_with(SandboxBuilder::new(image()).name(&first).memory_mb(1024))
        .expect("create");
    let dir_vol = sb
        .volume_create(VolumeBuilder::new(format!("wdir-{pid}")).build())
        .expect("dir volume");
    let disk_vol = sb
        .volume_create(
            VolumeBuilder::new(format!("wdisk-{pid}"))
                .disk_image("raw")
                .fstype("ext4")
                .volume_quota(64 << 20)
                .build(),
        )
        .expect("ext4 disk-image volume");
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();

    let dir_path = dir_vol.dir.clone().expect("dir-backed");
    let disk_path = disk_vol.disk_image.clone().expect("disk-backed");
    let mut disk = MountSpec::bind(disk_path.clone(), "/disk");
    disk.disk_image = Some("raw".into());
    disk.fstype = Some("ext4".into());

    let boot = |name: &str| {
        client
            .create_with(
                SandboxBuilder::new(image())
                    .name(name)
                    .memory_mb(1024)
                    .mount(dir_path.clone(), "/vol")
                    .mount_spec(disk.clone()),
            )
            .expect("create with volumes")
    };
    let writer = format!("wvol-b-{pid}");
    let sb = boot(&writer);
    let (code, _, err) = sh(
        &sb,
        "echo dir-vol > /vol/v.txt && echo disk-vol > /disk/d.txt && sync",
    );
    assert_eq!(code, 0, "{err}");
    let (_, mounts, _) = sh(&sb, "grep ' /disk ' /proc/mounts");
    assert!(
        mounts.starts_with("/dev/vdd ") && mounts.contains("ext4"),
        "{mounts}"
    );
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
    assert_eq!(
        std::fs::read_to_string(Path::new(&dir_path).join("v.txt"))
            .unwrap()
            .trim(),
        "dir-vol"
    );

    let reader = format!("wvol-c-{pid}");
    let sb = boot(&reader);
    let (code, out, err) = sh(&sb, "cat /vol/v.txt /disk/d.txt");
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out.split_whitespace().collect::<Vec<_>>(),
        ["dir-vol", "disk-vol"]
    );
    for v in [&dir_vol.name, &disk_vol.name] {
        sb.volume_remove(v).expect("volume remove");
    }
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
}
