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

/// `(uid, home)` a verb runs with in the guest, by verb.
fn identities(sb: &nanosb_client::Sandbox, v030: bool) -> Vec<(&'static str, String)> {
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
            args: vec!["-c".into(), ID.into()],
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
            b = b.command("sleep", &["3600"]);
        }
        let sb = client.create_with(b).expect("create");
        for (verb, got) in identities(&sb, v030) {
            eprintln!("{tag:9} {verb:16} {got}");
            let want = match verb {
                v if v.starts_with("fs_") => uid.to_string(),
                // `sleep -c ...`: the configured command, not a shell.
                "exec_default" if command => continue,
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
        "cd ~ && mv .local .moved && ln -s /etc .local && ls .local/passwd",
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
    let staged = dir.join("agent").join("exec-agent");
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
        "cd ~ && test ! -L .local && stat -c '%U %n' .local .local/share && cat .local/share/app/file; \
         ls -d /etc/share /etc/share/app 2>/dev/null; stat -c '%u %n' /etc /etc/shadow /etc/passwd",
    );
    let want =
        "developer .local\ndeveloper .local/share\ndata\n0 /etc\n0 /etc/shadow\n0 /etc/passwd\n";
    assert_eq!((c, out.as_str()), (0, want), "{err}");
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
            .join("agent")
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

/// Add a share to a stopped sandbox's stored spec, as the host layer does for
/// an agent's folders.
fn add_extra_mount(dir: &std::path::Path, host: &std::path::Path, target: &str) {
    let file = dir.join("deploy.json");
    let mut spec: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let mut mounts: Vec<serde_json::Value> =
        serde_json::from_str(spec["extra_mounts_json"].as_str().unwrap()).unwrap();
    mounts.push(serde_json::json!({
        "tag": "nanosb-0", "host_path": host, "target": target, "readonly": false,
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
