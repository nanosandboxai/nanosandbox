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
//!
//! The tests named `patch_0007_…` need a `krun.dll` with libkrun patch 0007
//! (a file without a stored owner has the owner of its share's root) and the
//! exec agent of this tree. With an older one: `--skip patch_0007`. The host
//! needs `git`.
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

/// A single file comes without its folder: nothing beside it is in the guest,
/// changes show on both sides, and a root guest cannot write to a read-only
/// one. Also after a restart, with the file replaced meanwhile.
#[test]
#[ignore = "boots WHP microVMs"]
fn single_files_are_mounted_alone() {
    let d = start_daemon("files");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let dir = d.dir.join("conf dir");
    std::fs::create_dir_all(&dir).unwrap();
    for (f, text) in [
        ("secret", "not shared\n"),
        ("rw.conf", "rw\n"),
        ("ro.conf", "ro\n"),
        ("log", ""),
    ] {
        std::fs::write(dir.join(f), text).unwrap();
    }
    let at = |f: &str| dir.join(f).to_string_lossy().into_owned();
    let mut spec = SandboxBuilder::new(image())
        .name(format!("wfile-{}", std::process::id()))
        .memory_mb(1024)
        .mount_file(at("rw.conf"), "/etc/rw.conf")
        .mount_file(at("ro.conf"), "/etc/ro.conf")
        // Not marked as a file, as a Pod's mounts.
        .mount(at("log"), "/var/termination-log")
        .agent_config(".agent/settings.json", "{\"a\":1}")
        .build();
    spec.mounts[1].readonly = true;
    let sb = client.create(spec).expect("create");
    for boot in 1..=2 {
        let (_, out, err) = sh(
            &sb,
            "cat /etc/rw.conf /etc/ro.conf /home/developer/.agent/settings.json; echo; \
             ls -A /.nanosb/mnt/*; grep -r 'not shared' /.nanosb/mnt /etc 2>/dev/null; \
             mount -o remount,rw /.nanosb/mnt/mount1; mount -o remount,rw,bind /etc/ro.conf; \
             echo guest > /etc/ro.conf; echo guest > /.nanosb/mnt/mount1/ro.conf; \
             echo guest >> /etc/rw.conf; echo ended > /var/termination-log",
        );
        assert!(
            out.starts_with("rw\nro\n{\"a\":1}\n"),
            "boot {boot}: {out}{err}"
        );
        assert!(
            !out.contains("secret") && !out.contains("not shared"),
            "{out}"
        );
        let host = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
        assert_eq!(host("ro.conf"), "ro\n", "{err}");
        assert_eq!(host("rw.conf"), "rw\nguest\n", "{err}");
        assert_eq!(host("log"), "ended\n", "{err}");
        sb.stop(false).unwrap();
        sb.wait_until_stopped(Duration::from_secs(60)).unwrap();
        std::fs::write(dir.join("new"), "rw\n").unwrap();
        std::fs::rename(dir.join("new"), dir.join("rw.conf")).unwrap();
        sb.start().unwrap();
    }
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("rw.conf")).unwrap(),
        "rw\n"
    );
}

/// A workload that ends at once has run, whatever its exit code; a program that
/// does not exist has not.
#[test]
#[ignore = "boots WHP microVMs"]
fn a_short_workload_is_a_finished_sandbox() {
    let d = start_daemon("short");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let b = |tag: &str, cmd: &str, args: &[&str]| {
        SandboxBuilder::new(image())
            .name(format!("wshort-{tag}-{}", std::process::id()))
            .memory_mb(1024)
            .command(cmd, args)
    };
    for code in [0, 1, 7, 125] {
        let sb = client
            .create_with(b(&code.to_string(), "sh", &["-c", &format!("exit {code}")]))
            .unwrap_or_else(|e| panic!("exit {code}: {e}"));
        sb.wait_until_stopped(Duration::from_secs(60)).unwrap();
        assert_eq!(sb.info().unwrap().exit_code, Some(code));
        sb.remove(true).unwrap();
    }
    let e = client
        .create_with(b("none", "/no/such/program", &[]))
        .expect_err("a program that does not exist");
    assert!(e.to_string().contains("127"), "{e}");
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

/// A sandbox of `user` (`uid:gid`) with `project` mounted; `exec` is the user's.
fn project_sandbox(
    client: &SandboxClient,
    tag: &str,
    user: &str,
    project: &Path,
    change: impl FnOnce(&mut MountSpec),
) -> nanosb_client::Sandbox {
    let mut spec = SandboxBuilder::new(image())
        .name(format!("wown-{tag}-{}", std::process::id()))
        .memory_mb(512)
        .user(user)
        .mount(project.to_string_lossy(), "/project")
        .build();
    change(&mut spec.mounts[0]);
    let sb = client.create(spec).expect("create");
    let (_, out, err) = sh(&sb, "echo $(id -u):$(id -g)");
    assert_eq!(out.trim(), user, "exec is the workload user's: {err}");
    sb
}

fn owner(sb: &nanosb_client::Sandbox, path: &str) -> String {
    let (_, out, err) = sh(sb, &format!("stat -c %u:%g '{path}'"));
    format!("{}{}", out.trim(), err.trim())
}

/// Append to a file until it works: what the guest knew of an entry the host
/// replaced lasts for up to 5 s.
fn append(sb: &nanosb_client::Sandbox, path: &str) {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let (code, _, err) = sh(sb, &format!("echo guest >> '{path}'"));
        if code == 0 {
            return;
        }
        let who = owner(sb, path);
        assert!(Instant::now() < deadline, "{path} ({who}): {err}");
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn host(program: &str, args: &[&str], dir: &Path) {
    let out = Command::new(program)
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap_or_else(|e| panic!("{program}: {e}"));
    assert!(out.status.success(), "{program} {args:?}: {out:?}");
}

/// What a program on the host adds, replaces or saves in a project while the
/// sandbox runs is the user's at once, not only from the next boot.
/// Needs patch 0007.
#[test]
#[ignore = "boots a WHP microVM"]
fn patch_0007_host_files_are_the_users_while_it_runs() {
    let d = start_daemon("hostfiles");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let p = d.dir.join("project");
    std::fs::create_dir_all(&p).unwrap();
    let write = |f: &str, text: &str| std::fs::write(p.join(f), text).unwrap();
    let git = |args: &[&str]| {
        let id = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
        host("git", &[&id[..], args].concat(), &p);
    };
    for f in ["recreated", "renamed", "saved"] {
        write(f, "before\n");
    }
    git(&["init", "-q"]);
    for text in ["one\n", "two\n"] {
        write("tracked", text);
        git(&["add", "tracked"]);
        git(&["commit", "-q", "-m", "c"]);
    }
    let sb = project_sandbox(&client, "host", "1000:1000", &p, |_| {});
    // The guest has seen them all, with the owner they have now.
    for f in ["recreated", "renamed", "saved", "tracked"] {
        append(&sb, &format!("/project/{f}"));
    }

    write("added", "host\n");
    std::fs::create_dir(p.join("dir")).unwrap();
    write("dir/inner", "host\n");
    std::fs::remove_file(p.join("recreated")).unwrap();
    write("recreated", "host\n");
    write("renamed.tmp", "host\n");
    std::fs::rename(p.join("renamed.tmp"), p.join("renamed")).unwrap();
    git(&["checkout", "-q", "HEAD~1", "--", "tracked"]);
    // In place, but what is stored beside the file goes.
    host("cmd", &["/c", "echo host> saved"], &p);

    for f in [
        "added",
        "dir/inner",
        "dir/made",
        "recreated",
        "renamed",
        "tracked",
        "saved",
    ] {
        append(&sb, &format!("/project/{f}"));
        let text = std::fs::read_to_string(p.join(f)).unwrap();
        assert!(text.ends_with("guest\n"), "{f}: {text:?}");
        assert!(!text.starts_with("before"), "{f}: {text:?}");
        assert_eq!(owner(&sb, &format!("/project/{f}")), "1000:1000", "{f}");
    }
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
}

/// A single file stays the user's when a program on the host saves it in place
/// and what is stored beside it goes; its folder is closed to the user. A file
/// that another user's id is stored for stays that user's. Needs patch 0007.
#[test]
#[ignore = "boots WHP microVMs"]
fn patch_0007_a_single_file_saved_in_place_stays_the_users() {
    let d = start_daemon("filesave");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let dir = d.dir.join("conf");
    std::fs::create_dir_all(&dir).unwrap();
    let project = d.dir.join("project");
    std::fs::create_dir_all(&project).unwrap();
    for f in ["user.conf", "group.conf"] {
        std::fs::write(dir.join(f), "before\n").unwrap();
    }
    let at = |f: &str| dir.join(f).to_string_lossy().into_owned();
    let start = |tag: &str, user: &str| {
        let mut spec = SandboxBuilder::new(image())
            .name(format!("wsave-{tag}-{}", std::process::id()))
            .memory_mb(512)
            .user(user)
            .mount_file(at("user.conf"), "/etc/user.conf")
            .mount_file(at("group.conf"), "/etc/group.conf")
            .build();
        spec.mounts[1].gid = Some(20);
        client.create(spec).expect("create")
    };
    let sb = start("a", "1000:1000");
    for (f, id) in [("user.conf", "1000:1000"), ("group.conf", "1000:20")] {
        let guest = format!("/etc/{f}");
        append(&sb, &guest);
        assert_eq!(owner(&sb, &guest), id, "{f}");
        host("cmd", &["/c", &format!("echo saved> {f}")], &dir);
        append(&sb, &guest);
        assert_eq!(owner(&sb, &guest), id, "{f}, saved");
        let text = std::fs::read_to_string(dir.join(f)).unwrap();
        assert!(
            text.starts_with("saved") && text.ends_with("guest\n"),
            "{f}: {text:?}"
        );
    }
    let (_, out, _) = sh(
        &sb,
        "ls /.nanosb/mnt 2>/dev/null || echo unlisted; \
         echo x 2>/dev/null > /.nanosb/mnt/mount0/new || echo unwritten",
    );
    assert_eq!(out, "unlisted\nunwritten\n");
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();

    // Stored for the first user, who made it: not the second one's.
    let sb = project_sandbox(&client, "maker", "1000:1000", &project, |_| {});
    append(&sb, "/project/made.conf");
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
    std::fs::rename(project.join("made.conf"), dir.join("made.conf")).unwrap();
    std::fs::remove_file(dir.join("user.conf")).unwrap();
    std::fs::rename(dir.join("made.conf"), dir.join("user.conf")).unwrap();
    let sb = start("b", "1001:1001");
    assert_eq!(owner(&sb, "/etc/user.conf"), "1000:1000");
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
}

/// Root's files in a project (a sandbox without a user, `exec` as root, Docker)
/// are the user's in the next sandbox that has one. Works without patch 0007.
#[test]
#[ignore = "boots WHP microVMs"]
fn a_user_sandbox_gets_what_a_root_one_left_in_the_project() {
    let d = start_daemon("rootfirst");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let p = d.dir.join("project");
    std::fs::create_dir_all(&p).unwrap();
    std::fs::write(p.join("host"), "host\n").unwrap();
    let docker = nanosb_client::protocol::DockerConfig {
        enabled: true,
        ..Default::default()
    };
    for (tag, docker) in [("plain", None), ("docker", Some(docker))] {
        let mut spec = SandboxBuilder::new(image())
            .name(format!("wroot-{tag}-{}", std::process::id()))
            .memory_mb(1024)
            .mount(p.to_string_lossy(), "/project")
            .build();
        if docker.is_some() {
            // The agent is root's service here; its sessions are root's too.
            spec.user = Some("1000:1000".into());
        }
        spec.docker = docker;
        let sb = client.create(spec).expect("create");
        let (code, out, err) = sh(
            &sb,
            &format!(
                "id -u; mkdir -p /project/{tag}; echo root > /project/{tag}/f; \
                 echo root >> /project/host; chown 0:0 /project/host"
            ),
        );
        assert_eq!((code, out.trim()), (0, "0"), "{err}");
        assert_eq!(owner(&sb, &format!("/project/{tag}/f")), "0:0");
        sb.stop(true).unwrap();
        sb.remove(true).unwrap();

        let sb = project_sandbox(&client, tag, "1000:1000", &p, |_| {});
        for f in ["host".to_string(), format!("{tag}/f"), format!("{tag}/new")] {
            append(&sb, &format!("/project/{f}"));
            assert_eq!(owner(&sb, &format!("/project/{f}")), "1000:1000", "{f}");
        }
        sb.stop(true).unwrap();
        sb.remove(true).unwrap();
    }
}

/// A folder and a file added while the sandbox runs are the user's, and the
/// share they come through is not. Works without patch 0007.
#[test]
#[ignore = "boots a WHP microVM"]
fn a_live_mount_is_the_users() {
    let d = start_daemon("livemount");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let p = d.dir.join("project");
    let live = d.dir.join("live dir");
    std::fs::create_dir_all(&p).unwrap();
    std::fs::create_dir_all(live.join("sub")).unwrap();
    std::fs::write(live.join("sub").join("f"), "host\n").unwrap();
    let conf = d.dir.join("conf");
    std::fs::create_dir_all(&conf).unwrap();
    std::fs::write(conf.join("app.conf"), "host\n").unwrap();
    std::fs::write(conf.join("beside"), "host\n").unwrap();
    let sb = project_sandbox(&client, "live", "1000:1000", &p, |_| {});
    sb.mount_add(MountSpec::bind(live.to_string_lossy(), "/live"))
        .expect("a folder");
    let mut file = MountSpec::bind(conf.join("app.conf").to_string_lossy(), "/etc/app.conf");
    file.file = true;
    sb.mount_add(file).expect("a file");
    let mut owned = MountSpec::bind(live.join("sub").to_string_lossy(), "/other");
    (owned.uid, owned.gid) = (Some(1234), Some(20));
    for (path, host) in [
        ("/live/sub/f", live.join("sub").join("f")),
        ("/live/new", live.join("new")),
        ("/live/sub/new", live.join("sub").join("new")),
        ("/etc/app.conf", conf.join("app.conf")),
    ] {
        append(&sb, path);
        assert_eq!(owner(&sb, path), "1000:1000", "{path}");
        let text = std::fs::read_to_string(host).unwrap();
        assert!(text.ends_with("guest\n"), "{path}: {text:?}");
    }
    assert_eq!(owner(&sb, "/live"), "1000:1000");
    assert_eq!(owner(&sb, "/.nanosb/hot"), "0:0");
    let (code, _, _) = sh(&sb, "echo x > /.nanosb/hot/new");
    assert_ne!(code, 0, "the share of the live mounts was written");
    sb.mount_add(owned).expect("a folder with an owner");
    assert_eq!(owner(&sb, "/other"), "1234:20");
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
}

/// The project folder belongs to the user of this run, or to whom the spec
/// says, whoever had it in the run before. Works without patch 0007.
#[test]
#[ignore = "boots WHP microVMs"]
fn a_share_root_follows_the_user_and_the_spec() {
    let d = start_daemon("root");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let p = d.dir.join("project");
    std::fs::create_dir_all(&p).unwrap();
    type Ids = (Option<u32>, Option<u32>);
    let runs: [(&str, &str, Ids, &str); 6] = [
        ("a", "1000:1000", (None, None), "1000:1000"),
        ("b", "1001:1001", (None, None), "1001:1001"),
        ("gid", "1000:1000", (None, Some(20)), "1000:20"),
        ("uid", "1000:1000", (Some(1234), None), "1234:1000"),
        ("zero", "1000:1000", (Some(0), Some(0)), "0:0"),
        ("again", "1000:1000", (None, None), "1000:1000"),
    ];
    for (tag, user, (uid, gid), want) in runs {
        let sb = project_sandbox(&client, tag, user, &p, |m| (m.uid, m.gid) = (uid, gid));
        assert_eq!(owner(&sb, "/project"), want, "{tag}");
        let (code, _, err) = sh(&sb, &format!("echo x > /project/by-{tag}"));
        let mine = want.split(':').next() == user.split(':').next();
        assert_eq!(code == 0, mine, "{tag}: {err}");
        if tag == "b" {
            // An owner that is stored stays: the first user's file.
            assert_eq!(owner(&sb, "/project/by-a"), "1000:1000");
        }
        sb.stop(true).unwrap();
        sb.remove(true).unwrap();
    }
    // A read-only share is left alone, and the boot goes on.
    let q = d.dir.join("ro");
    std::fs::create_dir_all(&q).unwrap();
    std::fs::write(q.join("f"), "host\n").unwrap();
    let sb = project_sandbox(&client, "ro", "1000:1000", &q, |m| m.readonly = true);
    assert_eq!(owner(&sb, "/project"), "0:0");
    let (code, out, _) = sh(&sb, "cat /project/f; echo x > /project/new");
    assert_eq!((code == 0, out.as_str()), (false, "host\n"));
    sb.stop(true).unwrap();
    sb.remove(true).unwrap();
}

/// Files from the host go to the user of each run, and to the group the spec
/// names. Needs patch 0007: without it the first run stores its own user on
/// every file.
#[test]
#[ignore = "boots WHP microVMs"]
fn patch_0007_host_files_follow_a_uid_that_changes() {
    let d = start_daemon("uids");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let p = d.dir.join("project");
    std::fs::create_dir_all(&p).unwrap();
    std::fs::write(p.join("f"), "host\n").unwrap();
    for (tag, user, gid, want) in [
        ("a", "1000:1000", None, "1000:1000"),
        ("b", "1001:1001", None, "1001:1001"),
        ("gid", "1000:1000", Some(20), "1000:20"),
    ] {
        let sb = project_sandbox(&client, tag, user, &p, |m| m.gid = gid);
        assert_eq!(owner(&sb, "/project/f"), want, "{tag}");
        append(&sb, "/project/f");
        sb.stop(true).unwrap();
        sb.remove(true).unwrap();
    }
}

/// Two running sandboxes with different users on one project: the second does
/// not take the folder or the host's files from the first. Needs patch 0007.
#[test]
#[ignore = "boots WHP microVMs"]
fn patch_0007_two_running_sandboxes_share_a_project() {
    let d = start_daemon("two");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let p = d.dir.join("project");
    std::fs::create_dir_all(&p).unwrap();
    std::fs::write(p.join("f"), "host\n").unwrap();
    let a = project_sandbox(&client, "one", "1000:1000", &p, |_| {});
    append(&a, "/project/f");
    let b = project_sandbox(&client, "two", "1001:1001", &p, |_| {});
    // Past what the first guest remembers of the folder.
    std::thread::sleep(Duration::from_secs(6));
    std::fs::write(p.join("later"), "host\n").unwrap();
    for (sb, id) in [(&a, "1000:1000"), (&b, "1001:1001")] {
        assert_eq!(owner(sb, "/project"), id);
        for f in ["f", "later"] {
            append(sb, &format!("/project/{f}"));
            assert_eq!(owner(sb, &format!("/project/{f}")), id, "{f}");
        }
        append(sb, &format!("/project/made-by-{}", &id[..4]));
    }
    // What one of them made is its own, for the other too.
    let (code, _, _) = sh(&b, "echo x >> /project/made-by-1000");
    assert_ne!(code, 0, "another user's file was written");
    for sb in [a, b] {
        sb.stop(true).unwrap();
        sb.remove(true).unwrap();
    }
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
