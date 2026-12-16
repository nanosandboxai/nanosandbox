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
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join("nanosb-runtime.exe"))
        .find(|p| p.exists())
        .unwrap_or_else(|| panic!("nanosb-runtime.exe not found above {}", exe.display()))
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

/// Write `raw` as a qcow2 (version 2, 64 KiB clusters) image at `out`,
/// allocating only the clusters that hold data. Enough for a test fixture;
/// no qemu-img on the test machine.
fn raw_to_qcow2(raw: &Path, out: &Path) {
    use std::io::{Seek, SeekFrom, Write};
    const CB: u32 = 16;
    const CS: u64 = 1 << CB;
    let data = std::fs::read(raw).unwrap();
    let size = data.len() as u64;
    let clusters = size.div_ceil(CS);
    let per_l2 = CS / 8;
    let n_l2 = clusters.div_ceil(per_l2);
    let used: Vec<u64> = (0..clusters)
        .filter(|c| {
            let s = (c * CS) as usize;
            let e = ((c + 1) * CS).min(size) as usize;
            data[s..e].iter().any(|b| *b != 0)
        })
        .collect();
    // Layout: header, refcount table, refcount block, L1, L2s, data.
    let (rt, rb, l1) = (CS, 2 * CS, 3 * CS);
    let l2_at = |i: u64| (4 + i) * CS;
    let first_data = 4 + n_l2;
    let total = first_data + used.len() as u64;
    assert!(total <= CS / 2, "fixture too large for one refcount block");
    let mut f = std::fs::File::create(out).unwrap();
    let mut h = Vec::new();
    h.extend(0x5146_49fbu32.to_be_bytes());
    h.extend(2u32.to_be_bytes());
    h.extend(0u64.to_be_bytes()); // backing file offset
    h.extend(0u32.to_be_bytes()); // backing file size
    h.extend(CB.to_be_bytes());
    h.extend(size.to_be_bytes());
    h.extend(0u32.to_be_bytes()); // crypt method
    h.extend((n_l2 as u32).to_be_bytes());
    h.extend(l1.to_be_bytes());
    h.extend(rt.to_be_bytes());
    h.extend(1u32.to_be_bytes()); // refcount table clusters
    h.extend(0u32.to_be_bytes()); // snapshots
    h.extend(0u64.to_be_bytes());
    f.write_all(&h).unwrap();
    let copied = 1u64 << 63;
    f.seek(SeekFrom::Start(rt)).unwrap();
    f.write_all(&rb.to_be_bytes()).unwrap();
    f.seek(SeekFrom::Start(rb)).unwrap();
    for _ in 0..total {
        f.write_all(&1u16.to_be_bytes()).unwrap();
    }
    f.seek(SeekFrom::Start(l1)).unwrap();
    for i in 0..n_l2 {
        f.write_all(&(l2_at(i) | copied).to_be_bytes()).unwrap();
    }
    for (n, c) in used.iter().enumerate() {
        let at = (first_data + n as u64) * CS;
        f.seek(SeekFrom::Start(l2_at(c / per_l2) + (c % per_l2) * 8))
            .unwrap();
        f.write_all(&(at | copied).to_be_bytes()).unwrap();
        f.seek(SeekFrom::Start(at)).unwrap();
        let s = (c * CS) as usize;
        let mut cluster = data[s..((c + 1) * CS).min(size) as usize].to_vec();
        cluster.resize(CS as usize, 0);
        f.write_all(&cluster).unwrap();
    }
    f.set_len(total * CS).unwrap();
}

#[test]
#[ignore = "boots WHP microVMs"]
fn qcow2_and_vmdk_disk_image_volumes() {
    let d = start_daemon("fmt");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let pid = std::process::id();
    let sb = client
        .create_with(
            SandboxBuilder::new(image())
                .name(format!("wfmt-a-{pid}"))
                .memory_mb(1024),
        )
        .expect("create");
    let raw = sb
        .volume_create(
            VolumeBuilder::new(format!("wfmt-raw-{pid}"))
                .disk_image("raw")
                .fstype("ext4")
                .volume_quota(32 << 20)
                .build(),
        )
        .expect("raw volume");
    let raw_path = PathBuf::from(raw.disk_image.clone().unwrap());
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();

    let mount = |path: &Path, format: &str, guest: &str, ro: bool| {
        let mut m = MountSpec::bind(path.to_string_lossy(), guest);
        m.disk_image = Some(format.into());
        m.fstype = Some("ext4".into());
        m.readonly = ro;
        m
    };
    // Seed the raw image with a file.
    let sb = client
        .create_with(
            SandboxBuilder::new(image())
                .name(format!("wfmt-b-{pid}"))
                .memory_mb(1024)
                .mount_spec(mount(&raw_path, "raw", "/raw", false)),
        )
        .expect("create with raw");
    let (code, _, err) = sh(&sb, "echo seeded > /raw/seed.txt && sync");
    assert_eq!(code, 0, "{err}");
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();

    // qcow2 (read-write) and a flat VMDK over the raw image (read-only:
    // libkrun opens VMDK through imago, which has no VMDK write support).
    let qcow = d.dir.join("vol.qcow2");
    raw_to_qcow2(&raw_path, &qcow);
    let vmdk = d.dir.join("vol.vmdk");
    let sectors = std::fs::metadata(&raw_path).unwrap().len() / 512;
    std::fs::write(
        &vmdk,
        format!(
            "# Disk DescriptorFile\nversion=1\nCID=fffffffe\nparentCID=ffffffff\n\
             createType=\"monolithicFlat\"\n\nRW {sectors} FLAT \"{}\" 0\n",
            raw_path.display()
        ),
    )
    .unwrap();
    let boot = |n: &str| {
        client
            .create_with(
                SandboxBuilder::new(image())
                    .name(format!("wfmt-{n}-{pid}"))
                    .memory_mb(1024)
                    .mount_spec(mount(&qcow, "qcow2", "/q", false))
                    .mount_spec(mount(&vmdk, "vmdk", "/v", true)),
            )
            .expect("create with qcow2 + vmdk")
    };
    let sb = boot("c");
    let (code, out, err) = sh(
        &sb,
        "cat /q/seed.txt /v/seed.txt && echo qcow-write > /q/new.txt && sync",
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out.split_whitespace().collect::<Vec<_>>(),
        ["seeded", "seeded"]
    );
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
    // The qcow2 write survived into a new VM.
    let sb = boot("e");
    let (code, out, err) = sh(&sb, "cat /q/new.txt");
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), "qcow-write");
    sb.volume_remove(&raw.name).unwrap();
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
}

/// The exec agent's unit tests are Linux binaries: run them in a microVM.
/// `NANOSB_AGENT_TEST_BIN` is the test executable from
/// `cargo test --target x86_64-unknown-linux-musl --no-run` in
/// `guest/crates/exec-agent`; required. The image has git (workspace tests).
#[test]
#[ignore = "boots a WHP microVM"]
fn exec_agent_unit_tests_in_a_microvm() {
    let bin = std::env::var_os("NANOSB_AGENT_TEST_BIN")
        .map(PathBuf::from)
        .expect("NANOSB_AGENT_TEST_BIN: the exec agent's x86_64 musl test binary");
    let d = start_daemon("agentut");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let dir = d.dir.join("t");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(&bin, dir.join("agent-tests")).unwrap();
    let sb = client
        .create_with(
            // The workspace tests run git.
            SandboxBuilder::new("docker.io/alpine/git:latest")
                .name(format!("wagentut-{}", std::process::id()))
                .memory_mb(1024)
                .mount(dir.to_string_lossy(), "/t"),
        )
        .expect("create");
    let (code, out, err) = sh(
        &sb,
        "cp /t/agent-tests /tmp/agent-tests && chmod +x /tmp/agent-tests && cd /tmp && ./agent-tests --test-threads=1 2>&1",
    );
    println!("{out}{err}");
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("test result: ok"), "{out}");
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
}

/// Probe: a directory junction inside a share, as `mount_add` would use it.
#[test]
#[ignore = "boots a WHP microVM"]
fn junction_inside_a_share() {
    let d = start_daemon("junction");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let share = d.dir.join("hot");
    let target = d.dir.join("target dir");
    std::fs::create_dir_all(&share).unwrap();
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("f.txt"), "through\n").unwrap();
    let st = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(share.join("m0"))
        .arg(&target)
        .status()
        .unwrap();
    assert!(st.success(), "mklink /J");
    let sb = client
        .create_with(
            SandboxBuilder::new(image())
                .name(format!("wjunc-{}", std::process::id()))
                .mount(share.to_string_lossy(), "/hot"),
        )
        .expect("create");
    let (code, out, err) = sh(
        &sb,
        "ls -la /hot; readlink /hot/m0; cat /hot/m0/f.txt; echo w > /hot/m0/g.txt; echo rc=$?",
    );
    println!("JUNCTION PROBE code={code}\n{out}\n{err}");
    println!("host sees guest write: {}", target.join("g.txt").exists());
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
}
