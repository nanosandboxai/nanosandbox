//! Disk mode on macOS (HVF) and Linux (KVM), through the helper (WIN-31):
//! the writable disk's fixed size enforces the disk quota, it survives a
//! stop/start, and snapshot create / restore / fork carry it; the workload's
//! exit code, a created user writing into a host share, rootfs patches and
//! scripts work over the disk root; each verb runs with the identity v0.3.0
//! gave it; the workload user's home and shares are its own, and every boot
//! brings this runtime's guest agent (`NANOSB_OLD_AGENT`: an older one to
//! start from).
//!
//!   cargo build --release -p nanosb-cli --no-default-features --features runtime-host --bin nanosb-runtime
//!   (macOS: codesign it with runtime/entitlements.plist)
//!   NANOSB_RUNTIME_BIN=target/release/nanosb-runtime \
//!     cargo test -p nanosb-client --test unix_disk_live -- --ignored --nocapture
//!
//! Needs libkrun + libkrunfw, the exec agent (`<NANOSB_HOME>/guest-bin`) and
//! internet access (image pull).
#![cfg(unix)]

#[path = "live_common/images.rs"]
mod images;

use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use hub::hub;
use nanosb_client::protocol::RootfsPatch;
use nanosb_client::{SandboxBuilder, SandboxClient};

mod disk_formats;
mod disk_size;
#[path = "live_common/hub.rs"]
mod hub;
mod root_image;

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
    start_daemon_with(tag, Some("256"))
}

/// A helper with this `NANOSB_SANDBOX_DISK_MB`, or none.
fn start_daemon_with(tag: &str, disk_mb: Option<&str>) -> Daemon {
    // Short: the helper socket path must fit a sockaddr_un.
    let dir = PathBuf::from("/tmp").join(format!("nsbd-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("helper.sock");
    let mut helper = Command::new(runtime_bin());
    match disk_mb {
        Some(mb) => helper.env("NANOSB_SANDBOX_DISK_MB", mb),
        None => helper.env_remove("NANOSB_SANDBOX_DISK_MB"),
    };
    let child = helper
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
        test \"$TERM\" = xterm-256color; \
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

/// `(uid, home)` a verb runs with in the guest, by verb.
fn identities(
    sb: &nanosb_client::Sandbox,
    command: bool,
    v030: bool,
) -> Vec<(&'static str, String)> {
    use nanosb_client::protocol::{ExecDefaultRequest, ExecRequest, GuestEvent};
    const ID: &str = "echo $(id -u) $HOME";
    let mut out = Vec::new();
    let (c, first, err) = sh(sb, ID);
    assert_eq!(c, 0, "{err}");
    out.push(("exec", first));
    let mut req = ExecRequest::new("sh");
    req.args = vec!["-c".into(), ID.into()];
    // Ignored on macOS and Linux.
    req.user = Some("nobody".into());
    req.name = Some(sb.name().to_string());
    out.push(("exec with user", sb.exec_with(req.clone()).unwrap().stdout));
    out.push(("shell", sb.shell(ID).unwrap().stdout));
    let mut streamed = String::new();
    sb.exec_stream(req, |ev| {
        if let GuestEvent::Stdout { data } = ev {
            streamed.push_str(&data);
        }
    })
    .unwrap();
    out.push(("exec_stream", streamed));
    let dflt = sb
        .exec_default(ExecDefaultRequest {
            name: Some(sb.name().to_string()),
            args: if command {
                vec![ID.into()]
            } else {
                vec!["-c".into(), ID.into()]
            },
            ..Default::default()
        })
        .unwrap();
    out.push(("exec_default", dflt.stdout));
    // Guest file operations: the owner of what they create.
    sb.fs_write("/tmp/written", b"x").unwrap();
    sb.fs_mkdir("/tmp/made/deep", true).unwrap();
    let mut made = vec![("fs_write", "/tmp/written"), ("fs_mkdir", "/tmp/made")];
    if !v030 {
        // The v0.3.0 helper does not relay it.
        sb.fs_write_stream("/tmp/streamed", b"xyz", 2).unwrap();
        made.push(("fs_write_stream", "/tmp/streamed"));
    }
    for (verb, path) in made {
        let (c, o, e) = sh(sb, &format!("stat -c %u {path}"));
        assert_eq!(c, 0, "{verb}: {e}");
        out.push((verb, o));
    }
    for (_, v) in &mut out {
        *v = v.trim().to_string();
    }
    out
}

/// Who each verb runs as in the guest, with and without a spec `user` and
/// `command`. These are v0.3.0's identities: the test passes against a v0.3.0
/// helper as well (`NANOSB_IDENTITY_V030=1` leaves out what came later).
#[test]
#[ignore = "boots microVMs"]
fn each_verb_runs_with_the_sandboxs_identity() {
    use nanosb_client::protocol::{ExecRequest, GuestEvent};
    let v030 = std::env::var_os("NANOSB_IDENTITY_V030").is_some();
    let d = start_daemon("i");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let pid = std::process::id();
    let me = {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(&d.dir).unwrap().uid().to_string()
    };
    let cases = [
        (
            "user",
            Some("developer"),
            false,
            me.as_str(),
            "/home/developer",
        ),
        ("user-cmd", Some("developer"), true, "0", "/root"),
        ("root", None, false, "0", "/root"),
    ];
    for (tag, user, command, uid, home) in cases {
        let mut b = SandboxBuilder::new(image())
            .memory_mb(512)
            .name(format!("udisk-id-{tag}-{pid}"));
        if let Some(u) = user {
            b = b.user(u).home("/home/developer");
        }
        if command {
            // Also what `exec_default` runs again, with its own arguments.
            b = b.command(
                "sh",
                &["-c", "test -z \"$1\" && exec sleep 3600; eval \"$1\"", "sh"],
            );
        }
        let sb = client.create_with(b).expect("create");
        for (verb, got) in identities(&sb, command, v030) {
            eprintln!("{tag:9} {verb:16} {got}");
            let want = match verb {
                v if v.starts_with("fs_") => uid.to_string(),
                _ => format!("{uid} {home}"),
            };
            assert_eq!(got, want, "{tag}: {verb}");
        }
        if !v030 {
            // The workload user on request, where exec is root's.
            let mut req = ExecRequest::new("sh");
            req.args = vec!["-c".into(), "echo $(id -u) $HOME".into()];
            req.workload_user = true;
            req.name = Some(sb.name().to_string());
            let mut out = String::new();
            sb.exec_stream(req.clone(), |ev| {
                if let GuestEvent::Stdout { data } = ev {
                    out.push_str(&data);
                }
            })
            .unwrap();
            let want = match user {
                Some(_) => format!("{me} /home/developer"),
                None => "0 /root".to_string(),
            };
            assert_eq!(out.trim(), want, "{tag}: workload_user exec_stream");
            let buffered = sb.exec_with(req).unwrap().stdout;
            assert_eq!(buffered.trim(), want, "{tag}: workload_user exec");
        }
        // A command can open its own streams again.
        let (c, out, err) = sh(
            &sb,
            "echo again > /proc/self/fd/1; echo e > /proc/self/fd/2",
        );
        assert_eq!(
            (c, out.as_str(), err.as_str()),
            (0, "again\n", "e\n"),
            "{tag}"
        );
        sb.remove(true).unwrap();
    }
}

/// With Docker, exec and file verbs are root's and a request may ask for the
/// workload user. (Only the identities: the image has no dockerd, whose start
/// then fails on its own.)
#[test]
#[ignore = "boots microVMs"]
fn with_docker_the_user_is_asked_for() {
    use nanosb_client::protocol::{DockerConfig, ExecRequest};
    let d = start_daemon("k");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let mut spec = SandboxBuilder::new(image())
        .memory_mb(1024)
        .name(format!("udisk-dk-{}", std::process::id()))
        .user("developer")
        .home("/home/developer")
        .build();
    spec.docker = Some(DockerConfig {
        enabled: true,
        ..DockerConfig::default()
    });
    let sb = client.create(spec).expect("create");
    for (verb, got) in identities(&sb, false, false) {
        let want = if verb.starts_with("fs_") {
            "0"
        } else {
            "0 /root"
        };
        assert_eq!(got, want, "{verb}");
    }
    let mut req = ExecRequest::new("sh");
    req.args = vec!["-c".into(), "echo $(id -un) $HOME".into()];
    req.name = Some(sb.name().to_string());
    req.workload_user = true;
    let out = sb.exec_with(req).unwrap().stdout;
    assert_eq!(out, "developer /home/developer\n");
    let mine = sb.clone().files_as_workload_user();
    mine.fs_mkdir("/home/developer/up", true).unwrap();
    mine.fs_write_stream("/home/developer/up/f", b"x", 1)
        .unwrap();
    let (_, out, _) = sh(&sb, "stat -c %U /home/developer/up /home/developer/up/f");
    assert_eq!(out, "developer\ndeveloper\n");
    sb.remove(true).unwrap();
}

/// Single files from the host: their content, both ways, with nothing else of
/// their folder in the guest.
#[test]
#[ignore = "boots microVMs"]
fn single_files_are_mounted_alone() {
    let d = start_daemon("f");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let dir = d.dir.join("conf");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("secret"), "not shared\n").unwrap();
    std::fs::write(dir.join("rw.conf"), "rw\n").unwrap();
    std::fs::write(dir.join("ro.conf"), "ro\n").unwrap();
    std::os::unix::fs::symlink("ro.conf", dir.join("link.conf")).unwrap();
    let file = |host: &std::path::Path, guest: &str, readonly: bool| {
        let mut spec = SandboxBuilder::new("x")
            .mount_file(host.to_string_lossy(), guest)
            .build();
        let mut m = spec.mounts.remove(0);
        m.readonly = readonly;
        m
    };
    let sb = client
        .create_with(
            SandboxBuilder::new(image())
                .memory_mb(512)
                .name(format!("udisk-file-{}", std::process::id()))
                .user("developer")
                .home("/home/developer")
                // With a command, exec is root's unless it asks for the user.
                .command("sleep", &["3600"])
                .mount_spec(file(
                    &dir.join("rw.conf"),
                    "/home/developer/.c/rw.conf",
                    false,
                ))
                .mount_spec(file(&dir.join("ro.conf"), "/etc/ro.conf", true))
                .mount_spec(file(&dir.join("link.conf"), "/etc/link.conf", true))
                // A path that exists in the guest as well, and is root's here.
                .mount_spec(file(std::path::Path::new("/etc/hosts"), "/opt/hosts", true))
                .agent_config(".agent/settings.json", "{\"a\":1}"),
        )
        .expect("create");
    let sh = |sb: &nanosb_client::Sandbox, script: &str| {
        let mut req = nanosb_client::protocol::ExecRequest::new("sh");
        req.args = vec!["-c".into(), script.into()];
        req.workload_user = true;
        req.name = Some(sb.name().to_string());
        let out = sb.exec_with(req).unwrap();
        (out.exit_code, out.stdout, out.stderr)
    };
    for boot in 1..=2 {
        let (c, out, err) = sh(
            &sb,
            "cat ~/.c/rw.conf /etc/ro.conf /etc/link.conf ~/.agent/settings.json; echo; \
             echo x 2>/dev/null >> /etc/ro.conf || echo refused; \
             grep -r 'not shared' /etc /home 2>/dev/null",
        );
        assert!(
            out.starts_with("rw\nro\nro\n{\"a\":1}\nrefused\n"),
            "{boot} {c}: {out}{err}"
        );
        assert!(
            !out.contains("secret") && !out.contains("not shared"),
            "{out}"
        );
        let (_, hosts, _) = sh(&sb, "cat /opt/hosts");
        assert_eq!(hosts, std::fs::read_to_string("/etc/hosts").unwrap());
        // The folders they are shared from: only root gets there, and the
        // files are all there is.
        let (_, out, _) = sh(
            &sb,
            "ls /.nanosb/mnt 2>/dev/null || echo unlisted; \
             cd /.nanosb/mnt 2>/dev/null || echo closed; \
             ls /.nanosb/mnt/mount0 2>/dev/null || echo unlisted; \
             echo x 2>/dev/null > /.nanosb/mnt/mount0/new || echo unwritten",
        );
        assert_eq!(out, "unlisted\nclosed\nunlisted\nunwritten\n");
        let as_root = |script: &str| {
            let (_, out, err) = self::sh(&sb, script);
            format!("{out}{err}")
        };
        let out = as_root(
            "id -u; stat -c '%a %u' /.nanosb/mnt; ls -A /.nanosb/mnt/*; \
             grep -r 'not shared' /.nanosb/mnt; \
             cat /home/developer/.c/rw.conf; unshare -m cat /home/developer/.c/rw.conf",
        );
        assert!(out.starts_with("0\n700 0\n"), "{out}");
        assert!(out.ends_with("rw\nrw\n"), "{out}");
        assert!(
            out.contains("rw.conf\n") && out.contains("ro.conf\n"),
            "{out}"
        );
        assert!(
            !out.contains("secret") && !out.contains("not shared"),
            "{out}"
        );
        // Root writes to it as well, and the file stays the user's.
        assert_eq!(as_root("echo root >> /home/developer/.c/rw.conf"), "");
        assert_eq!(
            std::fs::read_to_string(dir.join("rw.conf")).unwrap(),
            "rw\nroot\n"
        );
        // Written on either side, seen on the other.
        let (c, _, err) = sh(&sb, "echo guest >> ~/.c/rw.conf");
        assert_eq!(c, 0, "{err}");
        assert_eq!(
            std::fs::read_to_string(dir.join("rw.conf")).unwrap(),
            "rw\nroot\nguest\n"
        );
        sb.stop(false).unwrap();
        sb.wait_until_stopped(Duration::from_secs(30)).unwrap();
        // Replaced on the host while it was stopped, as editors do.
        std::fs::write(dir.join("new"), "rw\n").unwrap();
        std::fs::rename(dir.join("new"), dir.join("rw.conf")).unwrap();
        sb.start().unwrap();
        // At most that another user's file is a copy.
        for n in notices(&nanosb_client::sandbox_dir(sb.name())) {
            assert!(n.starts_with("/opt/hosts is a copy of /etc/hosts"), "{n}");
        }
    }
    sb.remove(true).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("rw.conf")).unwrap(),
        "rw\n"
    );
}

/// A folder on a file system of its own: `/dev/shm`, or on macOS a small disk
/// image (detached on drop).
struct OtherDisk(PathBuf);

impl OtherDisk {
    fn new(dir: &std::path::Path) -> OtherDisk {
        if cfg!(target_os = "linux") {
            let d = PathBuf::from(format!("/dev/shm/nsbt-{}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            return OtherDisk(d);
        }
        let at = dir.join("other");
        let image = dir.join("other.dmg");
        std::fs::create_dir_all(&at).unwrap();
        let run = |args: &[&str]| {
            let o = Command::new("hdiutil").args(args).output().unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        };
        let image = image.to_str().unwrap();
        run(&[
            "create", "-size", "8m", "-fs", "HFS+", "-volname", "nsbt", image,
        ]);
        run(&[
            "attach",
            "-nobrowse",
            "-mountpoint",
            at.to_str().unwrap(),
            image,
        ]);
        OtherDisk(at)
    }
}

impl Drop for OtherDisk {
    fn drop(&mut self) {
        if cfg!(target_os = "linux") {
            let _ = std::fs::remove_dir_all(&self.0);
        } else {
            let _ = Command::new("hdiutil").arg("detach").arg(&self.0).output();
        }
    }
}

/// Files that cannot be hard-linked, as a Pod's `/etc/hosts` and termination
/// log on a kubelet's disk: a plain mount never fails the start.
#[test]
#[ignore = "boots microVMs"]
fn files_on_another_disk_do_not_fail_a_pod() {
    let d = start_daemon("o");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let other = OtherDisk::new(&d.dir);
    for f in ["hosts", "log", "asked"] {
        std::fs::write(other.0.join(f), format!("{f}\n")).unwrap();
    }
    let builder = |tag: &str| {
        SandboxBuilder::new(image())
            .memory_mb(512)
            .name(format!("udisk-{tag}-{}", std::process::id()))
    };
    let at = |f: &str| other.0.join(f).to_string_lossy().into_owned();
    let sb = client
        .create_with(
            builder("pod")
                .mount_readonly(at("hosts"), "/etc/hosts")
                .mount(at("log"), "/dev/termination-log"),
        )
        .expect("a Pod's mounts");
    let (_, out, _) = sh(&sb, "cat /etc/hosts");
    assert_eq!(out, "hosts\n");
    let said = notices(&nanosb_client::sandbox_dir(sb.name()));
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].starts_with("/etc/hosts is a copy of"), "{said:?}");
    assert!(
        said[1].starts_with("/dev/termination-log is not mounted"),
        "{said:?}"
    );
    sb.remove(true).unwrap();
    let e = client
        .create_with(builder("asked").mount_file(at("asked"), "/etc/asked"))
        .expect_err("asked for as a file, and writable");
    assert!(e.to_string().contains("cannot be mounted writable"), "{e}");
}

/// Root in the guest cannot write to a read-only share, however it mounts it.
#[test]
#[ignore = "boots microVMs"]
fn a_read_only_share_is_read_only_on_the_host() {
    let d = start_daemon("e");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let dir = d.dir.join("ro");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("f"), "host\n").unwrap();
    let file = d.dir.join("conf");
    std::fs::write(&file, "host\n").unwrap();
    let mut spec = SandboxBuilder::new(image())
        .memory_mb(512)
        .name(format!("udisk-ro-{}", std::process::id()))
        .mount_readonly(dir.to_string_lossy(), "/data")
        .mount_file(file.to_string_lossy(), "/etc/app.conf")
        .build();
    spec.mounts[1].readonly = true;
    let sb = client.create(spec).expect("create");
    let (_, out, err) = sh(
        &sb,
        "id -u; cat /data/f /etc/app.conf; \
         mount -o remount,rw /data; mount -o remount,rw /.nanosb/mnt/mount1; \
         mount -o remount,rw,bind /etc/app.conf; mkdir -p /m0 /m1; \
         mount -t virtiofs mount0 /m0; mount -t virtiofs mount1 /m1; \
         for d in /data /m0 /m1 /.nanosb/mnt/mount1; do \
           echo guest > $d/new; echo guest > $d/f; echo guest > $d/app.conf; \
           echo guest > $d/conf; rm -f $d/f $d/conf; chmod 777 $d/f; done; \
         echo guest > /etc/app.conf; true",
    );
    assert!(out.starts_with("0\nhost\nhost\n"), "{out}{err}");
    let want: Vec<_> = vec![(
        "f".to_string(),
        "100644 file [104, 111, 115, 116, 10]".to_string(),
    )];
    assert_eq!(tree_of(&dir).into_iter().collect::<Vec<_>>(), want, "{err}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "host\n", "{err}");
    sb.remove(true).unwrap();
}

/// What the user mounts over a file that root writes at boot is the user's.
#[test]
#[ignore = "boots microVMs"]
fn files_mounted_over_etc_are_not_overwritten() {
    use nanosb_client::protocol::DockerConfig;
    let d = start_daemon("c");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let mut b = SandboxBuilder::new(image())
        .memory_mb(1024)
        .name(format!("udisk-etc-{}", std::process::id()))
        .user("developer")
        .home("/home/developer")
        .hostname("from-the-spec");
    let files = [
        "hostname",
        "hosts",
        "resolv.conf",
        "passwd",
        "group",
        "docker/daemon.json",
    ];
    std::fs::create_dir_all(d.dir.join("docker")).unwrap();
    for f in files {
        std::fs::write(d.dir.join(f), format!("my {f}\n")).unwrap();
        b = b.mount_file(d.dir.join(f).to_string_lossy(), format!("/etc/{f}"));
    }
    let mut spec = b.build();
    spec.docker = Some(DockerConfig {
        enabled: true,
        ..DockerConfig::default()
    });
    let sb = client.create(spec).expect("create");
    for f in files {
        let (_, out, err) = sh(&sb, &format!("cat /etc/{f}"));
        assert_eq!(out, format!("my {f}\n"), "{err}");
        let host = std::fs::read_to_string(d.dir.join(f)).unwrap();
        assert_eq!(host, format!("my {f}\n"));
    }
    sb.remove(true).unwrap();
}

/// A workload that ends at once has run: the create succeeds and the sandbox is
/// stopped with its exit code. One whose program does not exist failed to
/// start.
#[test]
#[ignore = "boots microVMs"]
fn a_short_workload_is_a_finished_sandbox() {
    let d = start_daemon("s");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let b = |tag: &str, cmd: &str, args: &[&str]| {
        SandboxBuilder::new(image())
            .memory_mb(512)
            .name(format!("udisk-short-{tag}-{}", std::process::id()))
            .command(cmd, args)
    };
    for code in [0, 1, 7, 125, 137] {
        let sb = client
            .create_with(b(&code.to_string(), "sh", &["-c", &format!("exit {code}")]))
            .unwrap_or_else(|e| panic!("exit {code}: {e}"));
        sb.wait_until_stopped(Duration::from_secs(30)).unwrap();
        assert_eq!(sb.info().unwrap().exit_code, Some(code));
        sb.remove(true).unwrap();
    }
    let t = Instant::now();
    client
        .create_with(b("eph", "true", &[]).ephemeral(true))
        .expect("an ephemeral one");
    assert!(t.elapsed() < Duration::from_secs(20), "{:?}", t.elapsed());
    let e = client
        .create_with(b("none", "/no/such/program", &[]))
        .expect_err("a program that does not exist");
    let why = "\"/no/such/program\" was not found in the sandbox, or its interpreter";
    assert!(e.to_string().contains(why), "{e}");
    // The guest's own rules, set at each boot.
    let sb = client.create_with(b("rules", "sleep", &["3600"])).unwrap();
    let (_, out, _) = sh(
        &sb,
        "cat /proc/sys/fs/protected_hardlinks; /.nanosb/exec-agent nope; echo $?",
    );
    assert_eq!(out, "1\n2\n");
    sb.remove(true).unwrap();
    // A program that is gone when the sandbox restarts, also in place.
    let sb = client
        .create_with(b("gone", "/bin/busybox", &["sleep", "3600"]))
        .expect("create");
    let (c, _, err) = sh(
        &sb,
        "cp /bin/busybox /root/; rm /bin/busybox; /root/busybox sync",
    );
    assert_eq!(c, 0, "{err}");
    let e = sb.restart().expect_err("its program is gone");
    let why = "\"/bin/busybox\" was not found in the sandbox";
    assert!(e.to_string().contains(why), "{e}");
    sb.remove(true).unwrap();
}

/// What a disk-mode boot does for the workload user's home and for shares a
/// root session left files in, and that each boot brings this runtime's agent.
#[test]
#[ignore = "boots microVMs"]
fn the_home_the_shares_and_the_agent_are_ready_for_the_user() {
    use nanosb_client::protocol::{ExecRequest, GuestEvent};
    let d = start_daemon("h");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let pid = std::process::id();
    let share = d.dir.join("share");
    std::fs::create_dir_all(&share).unwrap();
    let cfg = d.dir.join("app.conf");
    std::fs::write(&cfg, "conf\n").unwrap();
    let name = format!("udisk-home-{pid}");
    let sb = client
        .create_with(
            SandboxBuilder::new(image())
                .memory_mb(512)
                .name(&name)
                .user("developer")
                .home("/home/developer")
                // Patches are applied as root; what they make in the home is
                // the user's all the same.
                .patch(RootfsPatch::Mkdir {
                    path: "/home/developer/patched/dir".into(),
                    mode: None,
                })
                .patch(RootfsPatch::Text {
                    path: "/home/developer/patched/file".into(),
                    content: "from a patch\n".into(),
                    mode: None,
                })
                .mount(share.to_string_lossy(), "/home/developer/.local/share/app")
                .mount(share.to_string_lossy(), "/opt/app/data")
                .mount_file(
                    cfg.to_string_lossy(),
                    "/home/developer/.config/app/app.conf",
                ),
        )
        .expect("create");
    let ready = "set -e; id -un; cd ~; \
        for d in . .local .local/share .config .config/app patched patched/dir patched/file; do stat -c '%U %n' $d; done; \
        stat -c '%u %n' /opt /opt/app; \
        mkdir -p .local/share/other .local/state/x .config/app/more patched/more; \
        echo more >> patched/file; \
        echo data > .local/share/app/file";
    let (c, out, err) = sh(&sb, ready);
    assert_eq!(c, 0, "{out}{err}");
    let want = "developer\ndeveloper .\ndeveloper .local\ndeveloper .local/share\n\
        developer .config\ndeveloper .config/app\ndeveloper patched\n\
        developer patched/dir\ndeveloper patched/file\n0 /opt\n0 /opt/app\n";
    assert_eq!(out, want);
    assert_eq!(
        std::fs::read_to_string(share.join("file")).unwrap(),
        "data\n"
    );
    let (_, out, _) = sh(&sb, "cat ~/.config/app/app.conf");
    assert_eq!(out, "conf\n", "the single-file mount");

    // What is root's stays refused to the user, over every channel.
    let (c, _, _) = sh(&sb, "cat /etc/shadow");
    assert_ne!(c, 0, "the user reads /etc/shadow");
    assert!(sb.fs_read("/etc/shadow").is_err());
    assert!(sb.fs_write("/etc/passwd", b"x").is_err());
    assert!(sb.fs_mkdir("/etc/made", true).is_err());

    // The user leads the mount's folder to /etc: the mount keeps its folder
    // busy, but not the one above.
    let (c, _, err) = sh(
        &sb,
        "cd ~ && mv .local .moved && ln -s /etc .local && ls .local/passwd; \
         mkdir -p dotfiles/app && mv .config/app/app.conf /tmp 2>/dev/null; mv .config .config-old; ln -s dotfiles .config",
    );
    assert_eq!(c, 0, "{err}");
    sb.stop(false).unwrap();
    sb.wait_until_stopped(Duration::from_secs(30)).unwrap();

    // A share of the sandbox's own `state/`, as agent sandboxes have, and
    // root's private files in it and in the user's own folder, as sandboxes of
    // the disk-boot pre-release left them.
    let dir = nanosb_client::sandbox_dir(&name);
    let state = dir.join("state").join("app");
    std::fs::create_dir_all(&state).unwrap();
    add_extra_mount(&dir, &state, "/home/developer/.app");
    let rooted = client
        .create_with(
            SandboxBuilder::new(image())
                .memory_mb(512)
                .name(format!("udisk-root-{pid}"))
                .mount(share.to_string_lossy(), "/share")
                .mount(state.to_string_lossy(), "/state"),
        )
        .expect("create");
    let (c, out, err) = sh(
        &rooted,
        "umask 077; for s in /share /state; do mkdir -p $s/db/deep; echo secret > $s/db/deep/app.db; \
         ln -s /etc/shadow $s/db/link; done",
    );
    assert_eq!(c, 0, "{out}{err}");
    rooted.remove(true).unwrap();
    // An agent of another version, as an update leaves it.
    let staged = dir.join("agent-bin").join("exec-agent");
    let current = std::fs::read(&staged).unwrap();
    let old = std::env::var_os("NANOSB_OLD_AGENT")
        .map(|p| std::fs::read(p).unwrap())
        .unwrap_or_else(|| b"#!/bin/false\n".to_vec());
    assert_ne!(current, old);
    std::fs::write(&staged, &old).unwrap();
    sb.start().unwrap();
    assert!(
        std::fs::read(&staged).unwrap() == current,
        "start kept the old agent"
    );
    // The planted link is gone, nothing was made behind it, and the mount is
    // where it belongs.
    let (c, out, err) = sh(
        &sb,
        "cd ~ && test ! -L .local && test -L .local.nanosb-moved-0 && test -L .config && \
         cat dotfiles/app/app.conf && stat -c '%U %n' .local .local/share && cat .local/share/app/file; \
         ls -d /etc/share /etc/share/app 2>/dev/null; stat -c '%u %n' /etc /etc/shadow /etc/passwd",
    );
    let want =
        "conf\ndeveloper .local\ndeveloper .local/share\ndata\n0 /etc\n0 /etc/shadow\n0 /etc/passwd\n";
    assert_eq!((c, out.as_str()), (0, want), "{err}");
    let said = notices(&dir);
    assert!(
        said.len() == 1 && said[0].starts_with("/home/developer/.local was in the way"),
        "{said:?}"
    );
    // Root's files in the state folder are the user's now, the target of the
    // link there is not.
    let (c, out, err) = sh(
        &sb,
        "cd ~/.app/db && cat deep/app.db && echo more >> deep/app.db && touch deep/new && stat -c %U deep; \
         stat -c '%u %U' /etc/shadow",
    );
    assert_eq!(
        (c, out.as_str()),
        (0, "secret\ndeveloper\n0 root\n"),
        "{err}"
    );
    // The user's own folder is not walked: root's files there stay root's.
    let (c, _, _) = sh(&sb, "cat ~/.local/share/app/db/deep/app.db");
    assert_ne!(c, 0, "a user mount was given away");

    // A restart in place brings the agent as well.
    std::fs::write(&staged, &old).unwrap();
    sb.restart().unwrap();
    assert!(
        std::fs::read(&staged).unwrap() == current,
        "restart kept the old agent"
    );
    let (c, out, _) = sh(&sb, "id -un");
    assert_eq!((c, out.as_str()), (0, "developer\n"));

    // So do a restore and a fork, whose snapshot carries no agent.
    let snap = format!("udisk-home-snap-{pid}");
    sb.snapshot_create(Some(&snap)).expect("snapshot");
    for (verb, new) in [
        ("restore", format!("udisk-home-r-{pid}")),
        ("fork", format!("udisk-home-f-{pid}")),
    ] {
        match verb {
            "restore" => sb.snapshot_restore(&snap, &new).unwrap(),
            _ => sb.snapshot_fork(&snap, &new).unwrap(),
        }
        let mine = nanosb_client::sandbox_dir(&new)
            .join("agent-bin")
            .join("exec-agent");
        std::fs::create_dir_all(mine.parent().unwrap()).unwrap();
        std::fs::write(&mine, &old).unwrap();
        let copy = client.sandbox(&new);
        copy.start().unwrap_or_else(|e| panic!("start {verb}: {e}"));
        assert!(
            std::fs::read(&mine).unwrap() == current,
            "{verb} kept the old agent"
        );
        let mut req = ExecRequest::new("sh");
        req.args = vec!["-c".into(), "id -un; tty; echo via > $(tty)".into()];
        req.tty = true;
        (req.cols, req.rows) = (80, 24);
        req.name = Some(new.clone());
        req.workload_user = true;
        let mut out = String::new();
        copy.exec_stream(req, |ev| {
            if let GuestEvent::Stdout { data } = ev {
                out.push_str(&data);
            }
        })
        .unwrap();
        assert!(
            out.starts_with("developer\r\n") && out.contains("via"),
            "{verb}: {out:?}"
        );
        copy.remove(true).unwrap();
    }
    sb.snapshot_remove(&snap).unwrap();
    sb.remove(true).unwrap();
}

/// Every entry below `dir`: its kind, mode, and content or link target.
fn tree_of(dir: &std::path::Path) -> std::collections::BTreeMap<String, String> {
    use std::os::unix::fs::PermissionsExt;
    let mut out = std::collections::BTreeMap::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            let m = std::fs::symlink_metadata(&p).unwrap();
            let what = if m.is_symlink() {
                format!("link to {}", std::fs::read_link(&p).unwrap().display())
            } else if m.is_dir() {
                todo.push(p.clone());
                "folder".to_string()
            } else {
                format!("file {:?}", std::fs::read(&p).unwrap())
            };
            let name = p.strip_prefix(dir).unwrap().display().to_string();
            out.insert(name, format!("{:o} {what}", m.permissions().mode()));
        }
    }
    out
}

/// A volume whose VM was stopped by force has a journal to recover, which ext4
/// refuses on a read-only device. It is mounted without that then, in every
/// disk format, and the user is told. Mounted writable, it recovers.
#[test]
#[ignore = "boots microVMs"]
fn a_volume_of_a_killed_sandbox_mounts_read_only() {
    use nanosb_client::protocol::MountSpec;
    let d = start_daemon("j");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let pid = std::process::id();
    let b = |tag: &str| {
        SandboxBuilder::new(image())
            .memory_mb(512)
            .name(format!("udisk-j{tag}-{pid}"))
    };
    let mount = |path: &std::path::Path, format: &str, guest: &str, ro: bool| {
        let mut m = MountSpec::bind(path.to_string_lossy(), guest);
        m.disk_image = Some(format.into());
        m.fstype = Some("ext4".into());
        m.readonly = ro;
        m
    };
    // Any ext4 image with a journal will do, and the runtime makes one for each
    // sandbox. Its files are in the overlay's upper folder.
    let sb = client.create_with(b("a")).expect("create");
    let (c, _, err) = sh(&sb, "echo seeded > /root/seed && sync");
    assert_eq!(c, 0, "{err}");
    let raw = d.dir.join("vol.raw");
    let disk = nanosb_client::sandbox_dir(sb.name()).join("rw.ext4");
    sb.stop(true).unwrap();
    std::fs::copy(&disk, &raw).unwrap();
    sb.remove(true).unwrap();
    // `needs_recovery`: incompat feature 0x4 in the superblock at 1024.
    let dirty = || std::fs::read(&raw).unwrap()[1024 + 0x60] & 0x4 != 0;
    assert!(dirty(), "the image has nothing to recover");
    let (qcow, vmdk) = (d.dir.join("vol.qcow2"), d.dir.join("vol.vmdk"));
    disk_formats::raw_to_qcow2(&raw, &qcow);
    disk_formats::raw_to_vmdk(&raw, &vmdk);
    let find = "cat $(find /r /q /v -name seed -type f 2>/dev/null | sort) < /dev/null";

    let ro = |tag: &str| {
        let mut b = b(tag);
        for (path, format, at) in [
            (&raw, "raw", "/r"),
            (&qcow, "qcow2", "/q"),
            (&vmdk, "vmdk", "/v"),
        ] {
            b = b.mount_spec(mount(path, format, at, true));
        }
        client.create_with(b).expect("create")
    };
    let sb = ro("ro");
    let said = notices(&nanosb_client::sandbox_dir(sb.name()));
    let (_, out, err) = sh(&sb, find);
    assert_eq!(out, "seeded\nseeded\nseeded\n", "{err} {said:?}");
    let (c, _, _) = sh(&sb, "echo x > /r/new");
    assert_ne!(c, 0, "a read-only volume was written");
    assert_eq!(said.len(), 3, "{said:?}");
    for (n, at) in said.iter().zip(["/r", "/q", "/v"]) {
        assert!(n.starts_with(&format!("{at} was not closed")), "{n}");
    }
    sb.remove(true).unwrap();
    assert!(dirty(), "a read-only mount changed the image");

    // Writable: recovered, with nothing to say, and clean after a normal stop.
    let sb = client
        .create_with(b("rw").mount_spec(mount(&raw, "raw", "/r", false)))
        .expect("create");
    let (_, out, err) = sh(&sb, &format!("{find}; echo more > /r/more; umount /r"));
    assert_eq!(out, "seeded\n", "{err}");
    let said = notices(&nanosb_client::sandbox_dir(sb.name()));
    assert!(said.is_empty(), "{said:?}");
    sb.remove(true).unwrap();
    assert!(!dirty(), "the journal was not recovered");
    disk_formats::raw_to_qcow2(&raw, &qcow);
    let sb = ro("clean");
    assert!(notices(&nanosb_client::sandbox_dir(sb.name())).is_empty());
    sb.remove(true).unwrap();
}

/// A disk image that one sandbox writes to is refused to any other, by name, for as
/// long as the VM lives; readers share it.
#[test]
#[ignore = "boots microVMs"]
fn a_disk_image_has_one_writer() {
    use nanosb_client::protocol::MountSpec;
    let d = start_daemon("l");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let pid = std::process::id();
    let vol = d.dir.join("vol.raw");
    std::fs::File::create(&vol)
        .unwrap()
        .set_len(8 << 20)
        .unwrap();
    // Another name for the same file.
    let link = d.dir.join("link.raw");
    std::fs::hard_link(&vol, &link).unwrap();
    let start = |tag: &str, path: &std::path::Path, ro: bool| {
        let mut m = MountSpec::bind(path.to_string_lossy(), "/vol");
        m.disk_image = Some("raw".into());
        // Not formatted, so the guest cannot mount it; it has the device.
        m.fstype = Some("ext4".into());
        m.readonly = ro;
        let b = SandboxBuilder::new(image())
            .memory_mb(512)
            .name(format!("udisk-l{tag}-{pid}"))
            .mount_spec(m);
        client.create_with(b)
    };
    // The sandboxes go also when the test fails.
    struct Remove<'a>(&'a SandboxClient, u32);
    impl Drop for Remove<'_> {
        fn drop(&mut self) {
            for tag in ["a", "b", "r1", "r2"] {
                let name = format!("udisk-l{tag}-{}", self.1);
                let _ = self.0.sandbox(&name).remove(true);
            }
        }
    }
    let _remove = Remove(&client, pid);
    let a = start("a", &vol, false).expect("the first writer");
    for (path, ro) in [(&vol, false), (&vol, true), (&link, false)] {
        let e = start("b", path, ro).expect_err("a second one").to_string();
        assert!(e.contains("is in use by "), "{e}");
        // Also by the hard link.
        assert!(e.contains(a.name()), "{e}");
        let _ = client.sandbox(format!("udisk-lb-{pid}")).remove(true);
    }
    // In place, and stopped by force: the next one gets it at once.
    a.restart().expect("the same sandbox again");
    a.stop(true).unwrap();
    let r1 = start("r1", &vol, true).expect("a reader");
    let r2 = start("r2", &vol, true).expect("another reader");
    let e = a.start().expect_err("a writer beside readers").to_string();
    assert!(e.contains("is in use by "), "{e}");
    r1.remove(true).unwrap();
    r2.remove(true).unwrap();
    a.start().expect("alone again");
    a.remove(true).unwrap();
}

/// What the sandbox's last boot said to the user (`state.json`).
fn notices(dir: &std::path::Path) -> Vec<String> {
    let state = std::fs::read_to_string(dir.join("state.json")).unwrap();
    let state: serde_json::Value = serde_json::from_str(&state).unwrap();
    serde_json::from_value(state["notices"].clone()).unwrap_or_default()
}

/// A project mounted at the home itself, with the agent's folders mounted on
/// top of it: what the project has in their place is the user's own, on the
/// host, and stays as it is. A link that leads somewhere in the project is
/// followed; any other, or a file, costs that one mount, with a reason the
/// host can show.
#[test]
#[ignore = "boots microVMs"]
fn a_project_at_the_home_is_never_changed() {
    let d = start_daemon("p");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let project = d.dir.join("project");
    for dir in ["app", "shared/cache", "src"] {
        std::fs::create_dir_all(project.join(dir)).unwrap();
    }
    std::fs::write(project.join("src/main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(project.join(".codex"), "my file\n").unwrap();
    for (to, link) in [
        ("/etc", ".claude"),
        ("/nowhere", ".gemini"),
        ("../shared", "app/node_modules"),
    ] {
        std::os::unix::fs::symlink(to, project.join(link)).unwrap();
    }
    // Root's file in the project, where a state folder will be refused.
    let rooted = client
        .create_with(
            SandboxBuilder::new(image())
                .memory_mb(512)
                .name(format!("udisk-projroot-{}", std::process::id()))
                .mount(project.to_string_lossy(), "/p"),
        )
        .expect("create");
    let (c, _, err) = sh(&rooted, "rm /p/.codex && echo 'my file' > /p/.codex");
    assert_eq!(c, 0, "{err}");
    rooted.remove(true).unwrap();
    let before = tree_of(&project);

    let name = format!("udisk-proj-{}", std::process::id());
    let sb = client
        .create_with(
            SandboxBuilder::new(image())
                .memory_mb(512)
                .name(&name)
                .user("developer")
                .home("/home/developer"),
        )
        .expect("create");
    sb.stop(false).unwrap();
    sb.wait_until_stopped(Duration::from_secs(30)).unwrap();
    let dir = nanosb_client::sandbox_dir(&name);
    add_extra_mount(&dir, &project, "/home/developer");
    for (n, target) in [".claude", ".codex", ".gemini", "app/node_modules/cache"]
        .iter()
        .enumerate()
    {
        let state = dir.join("state").join(n.to_string());
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("mounted"), "yes\n").unwrap();
        add_extra_mount(&dir, &state, &format!("/home/developer/{target}"));
    }
    for boot in 1..=2 {
        sb.start().unwrap();
        let (c, out, err) = sh(
            &sb,
            "cd ~ && cat src/main.rs .codex shared/cache/mounted; readlink .claude; \
             ls /etc/mounted .claude/mounted 2>/dev/null; id -un; stat -c %u .codex",
        );
        let want = "fn main() {}\nmy file\nyes\n/etc\ndeveloper\n0\n";
        assert_eq!((c, out.as_str()), (0, want), "boot {boot}: {err}");
        assert_eq!(
            tree_of(&project),
            before,
            "boot {boot}: the project changed"
        );
        // The host knows which mounts failed, and why.
        let said = notices(&dir);
        for target in [".claude", ".codex", ".gemini"] {
            let target = format!("/home/developer/{target} is not mounted");
            assert!(
                said.iter().any(|n| n.starts_with(&target)),
                "{target}: {said:?}"
            );
        }
        assert_eq!(said.len(), 3, "{said:?}");
        sb.stop(false).unwrap();
        sb.wait_until_stopped(Duration::from_secs(30)).unwrap();
    }
    sb.remove(true).unwrap();
}

/// Add a share to a stopped sandbox's stored spec, as the host layer does for
/// an agent's folders.
fn add_extra_mount(dir: &std::path::Path, host: &std::path::Path, target: &str) {
    let file = dir.join("deploy.json");
    let mut spec: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let mut mounts: Vec<serde_json::Value> =
        serde_json::from_str(spec["extra_mounts_json"].as_str().unwrap()).unwrap();
    mounts.push(serde_json::json!({
        "tag": format!("nanosb-{}", mounts.len()), "host_path": host, "target": target, "readonly": false,
    }));
    spec["extra_mounts_json"] = serde_json::to_string(&mounts).unwrap().into();
    std::fs::write(&file, spec.to_string()).unwrap();
}

/// A command without a `cwd` starts in the working directory as it is mounted,
/// not in the folder under the mount. The home, made by a patch and not named
/// in the spec, is the user's.
#[test]
#[ignore = "boots microVMs"]
fn the_working_directory_is_the_mounted_one() {
    let d = start_daemon("w");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let project = d.dir.join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("marker"), "here\n").unwrap();
    for (tag, command) in [("exec", false), ("cmd", true)] {
        let mut b = SandboxBuilder::new(image())
            .memory_mb(512)
            .name(format!("udisk-wd-{tag}-{}", std::process::id()))
            .user("developer")
            .workdir("/home/developer/project")
            .mount(project.to_string_lossy(), "/home/developer/project")
            .patch(RootfsPatch::Mkdir {
                path: "/home/developer/patched".into(),
                mode: None,
            });
        if command {
            b = b.command("sh", &["-c", "cat marker > from-workload; sleep 3600"]);
        }
        let sb = client.create_with(b).expect("create");
        let (c, out, err) = sh(&sb, "pwd; cat marker; stat -c %U /home/developer");
        assert_eq!(
            (c, out.as_str()),
            (0, "/home/developer/project\nhere\ndeveloper\n"),
            "{tag}: {err}"
        );
        if command {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !project.join("from-workload").is_file() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
            let seen = std::fs::read_to_string(project.join("from-workload")).unwrap();
            assert_eq!(seen, "here\n", "the workload's directory");
        }
        sb.remove(true).unwrap();
    }
}

/// Boot time with a project of `NANOSB_BOOT_FILES` files mounted writable.
/// Prints the seconds from the start to an answering terminal.
#[test]
#[ignore = "boots microVMs and writes many files"]
fn boot_time_with_a_large_project() {
    let Some(count) = std::env::var("NANOSB_BOOT_FILES")
        .ok()
        .and_then(|n| n.parse::<usize>().ok())
    else {
        eprintln!("NANOSB_BOOT_FILES not set; skipping");
        return;
    };
    let d = start_daemon("b");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let project = d.dir.join("project");
    for i in 0..count {
        let dir = project.join(format!("d{}/s{}", i / 10_000, i / 100 % 100));
        if i % 100 == 0 {
            std::fs::create_dir_all(&dir).unwrap();
        }
        std::fs::File::create(dir.join(i.to_string())).unwrap();
    }
    let sb = client
        .create_with(
            SandboxBuilder::new(image())
                .memory_mb(1024)
                .name(format!("udisk-big-{}", std::process::id()))
                .user("developer")
                .home("/home/developer"),
        )
        .expect("create");
    sb.stop(false).unwrap();
    sb.wait_until_stopped(Duration::from_secs(30)).unwrap();
    let dir = nanosb_client::sandbox_dir(sb.name());
    add_extra_mount(&dir, &project, "/home/developer/project");
    for run in 1..=2 {
        let t = Instant::now();
        let started = sb.start();
        eprintln!(
            "start {run} with {count} files: {:.1} s {started:?}",
            t.elapsed().as_secs_f64()
        );
        sb.stop(true).ok();
        sb.wait_until_stopped(Duration::from_secs(60)).ok();
    }
    sb.remove(true).ok();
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

/// Boots about eleven sandboxes, one after the other.
#[test]
#[ignore = "boots microVMs"]
fn a_disk_stays_whatever_size_a_start_wants() {
    disk_size::check(&image(), &root_image::nanosb(), &|disk_mb, used| {
        let d = start_daemon_with("size", disk_mb);
        used(&SandboxClient::connect(&d.socket).unwrap());
    });
}

/// Boots about twelve sandboxes.
#[test]
#[ignore = "boots microVMs"]
fn a_disk_image_can_be_the_root() {
    let d = start_daemon("root");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let images = d.dir.join("images");
    std::fs::create_dir_all(&images).unwrap();
    root_image::check(&client, &image(), &images);
}
