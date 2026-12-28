//! A disk image of the user's as the root: the same on every system
//! (`unix_disk_live`, `windows_disk_live`).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use nanosb_client::protocol::{MountSpec, RootfsKind, RootfsSpec};
use nanosb_client::{Sandbox, SandboxBuilder, SandboxClient};

fn root(path: &Path, fstype: &str, format: &str) -> RootfsSpec {
    RootfsSpec {
        kind: RootfsKind::DiskImage,
        path: Some(path.to_string_lossy().into_owned()),
        fstype: Some(fstype.into()),
        format: Some(format.into()),
        read_only: true,
    }
}

/// `NANOSB_CLI`, else the one above the test binary.
fn nanosb() -> PathBuf {
    if let Some(cli) = std::env::var_os("NANOSB_CLI") {
        return cli.into();
    }
    let name = format!("nanosb{}", std::env::consts::EXE_SUFFIX);
    let exe = std::env::current_exe().unwrap();
    let mut above = exe.ancestors().skip(1).map(|dir| dir.join(&name));
    above.find(|p| p.exists()).expect("nanosb is not built")
}

/// `script` in the sandbox, once its agent answers.
fn sh(sb: &Sandbox, script: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match sb.exec("sh", &["-c", script]) {
            Ok(out) => break out.stdout,
            Err(e) if Instant::now() < deadline => {
                eprintln!("exec not ready yet: {e}");
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(e) => panic!("{script}: {e}"),
        }
    }
}

/// Images with each file system that a root can have start, and a sandbox on one is a
/// sandbox like any other. `dir` is an empty folder.
pub fn check(client: &SandboxClient, image: &str, dir: &Path) {
    let name = |what: &str| format!("rimg-{what}-{}", std::process::id());
    let of = |what: &str| SandboxBuilder::new(image).memory_mb(512).name(name(what));
    let run = |b: SandboxBuilder, what: &str| {
        let sb = client
            .create_with(b)
            .unwrap_or_else(|e| panic!("{what}: {e}"));
        sb.wait_until_stopped(Duration::from_secs(180))
            .unwrap_or_else(|e| panic!("{what}: {e}"));
        let code = sb.info().expect("info").exit_code;
        assert_eq!(code, Some(7), "{what}");
        sb
    };
    // Made in a sandbox by e2fsprogs, of that sandbox's own root.
    let make = "set -e; apk add -q e2fsprogs; \
        mkdir -p /r/dev /r/proc /r/run /r/sys /r/tmp; \
        cp -a /bin /etc /home /lib /root /sbin /usr /var /r/; \
        for t in ext4 ext3 ext2; do \
            echo $t > /r/of-the-image; truncate -s 96M /tmp/$t; \
            mke2fs -q -t $t -d /r /tmp/$t; cp /tmp/$t /out/$t.img; \
        done; exit 7";
    let b = of("make").mount(dir.to_string_lossy(), "/out");
    let made = run(b.command("sh", &["-c", make]), "make");
    made.remove(true).unwrap();
    let raw = |fs: &str| dir.join(format!("{fs}.img"));
    let before = std::fs::read(raw("ext4")).unwrap();
    let qcow2 = dir.join("ext4.qcow2");
    crate::disk_formats::raw_to_qcow2(&raw("ext4"), &qcow2);

    for (fs, path, format) in [
        ("ext4", raw("ext4"), "raw"),
        ("ext3", raw("ext3"), "raw"),
        ("ext2", raw("ext2"), "raw"),
        ("ext4", qcow2, "qcow2"),
    ] {
        let what = format!("{fs}-{format}");
        // The second time what the first one wrote is there.
        let script = format!(
            "echo $(cat /of-the-image) >> /seen; echo new > /of-the-image; cat /seen; \
             grep -q {fs} /seen && exit 7"
        );
        let b = of(&what).rootfs(root(&path, fs, format));
        let sb = run(b.command("sh", &["-c", &script]), &what);
        sb.start().unwrap();
        sb.wait_until_stopped(Duration::from_secs(180)).unwrap();
        assert_eq!(sb.info().unwrap().exit_code, Some(7), "{what} again");
        sb.remove(true).unwrap();
    }

    // Restarted in place, stopped, started, copied: it has its own disk over the image.
    let b = of("box").rootfs(root(&raw("ext4"), "ext4", "raw"));
    let sb = client.create_with(b).expect("a box");
    assert_eq!(sh(&sb, "echo mine > /mine; cat /of-the-image"), "ext4\n");
    sb.restart().expect("restart");
    assert_eq!(sh(&sb, "cat /mine"), "mine\n");
    let snapshot = name("snap");
    sb.snapshot_create(Some(&snapshot)).expect("snapshot");
    sb.stop(false).unwrap();
    sb.wait_until_stopped(Duration::from_secs(60)).unwrap();
    sb.start().expect("start");
    assert_eq!(sh(&sb, "cat /mine; echo later > /mine"), "mine\n");
    for verb in ["restore", "fork"] {
        let copy = client.sandbox(name(verb));
        match verb {
            "restore" => sb.snapshot_restore(&snapshot, copy.name()),
            _ => sb.snapshot_fork(&snapshot, copy.name()),
        }
        .unwrap_or_else(|e| panic!("{verb}: {e}"));
        // Beside the first one: both only read the image.
        copy.start().unwrap_or_else(|e| panic!("{verb}: {e}"));
        assert_eq!(sh(&copy, "cat /mine"), "mine\n", "{verb}");
        copy.remove(true).unwrap();
    }
    sb.snapshot_remove(&snapshot).unwrap();
    // Nobody writes to it meanwhile.
    let mut disk = MountSpec::bind(raw("ext4").to_string_lossy(), "/d");
    disk.disk_image = Some("raw".into());
    disk.fstype = Some("ext4".into());
    let e = client.create_with(of("writer").mount_spec(disk)).map(drop);
    let e = e.expect_err("a writer").to_string();
    assert!(e.contains("is in use by"), "{e}");
    let _ = client.sandbox(name("writer")).remove(true);
    sb.remove(true).unwrap();

    // Another image at the same path: the sandbox's disk holds changes to the first one.
    let path = dir.join("again.img");
    std::fs::copy(raw("ext4"), &path).unwrap();
    let b = of("again").rootfs(root(&path, "ext4", "raw"));
    let sb = client.create_with(b).expect("again");
    assert_eq!(sh(&sb, "echo mine > /mine; cat /of-the-image"), "ext4\n");
    sb.snapshot_create(Some(&snapshot)).expect("snapshot");
    sb.stop(false).unwrap();
    sb.wait_until_stopped(Duration::from_secs(60)).unwrap();
    // A copy is the same image, whenever it was made.
    std::fs::remove_file(&path).unwrap();
    std::fs::copy(raw("ext4"), &path).unwrap();
    let file = std::fs::File::options().write(true).open(&path).unwrap();
    let long_ago = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    file.set_modified(long_ago).unwrap();
    drop(file);
    sb.start().expect("over a copy of the image");
    assert_eq!(sh(&sb, "cat /mine"), "mine\n");
    let stop = || {
        sb.stop(false).unwrap();
        sb.wait_until_stopped(Duration::from_secs(60)).unwrap();
    };
    stop();
    std::fs::copy(raw("ext3"), &path).unwrap();
    let copy = client.sandbox(name("copy"));
    sb.snapshot_fork(&snapshot, copy.name()).expect("fork");
    for sb in [&sb, &copy] {
        let e = sb.start().expect_err("over another image").to_string();
        assert!(
            e.contains("is another one") && e.contains("--new-disk"),
            "{e}"
        );
        assert!(e.contains("again.img"), "{e}");
    }
    copy.remove(true).unwrap();
    sb.snapshot_remove(&snapshot).unwrap();
    let new_disk = || {
        std::process::Command::new(nanosb())
            .args(["restart", "--new-disk", sb.name()])
            // (As the helper has it: with another quota the next start makes the disk anew.)
            .env("NANOSB_SANDBOX_DISK_MB", "256")
            .output()
            .unwrap()
    };
    let out = new_disk();
    assert!(out.status.success(), "{out:?}");
    let seen = sh(&sb, "cat /of-the-image; test -e /mine || echo gone");
    assert_eq!(seen, "ext3\ngone\n");
    // The old disk is sound: it is kept, and the user is told where.
    let its = nanosb_platform::sys::nanosb_home()
        .join("sandboxes")
        .join(sb.name());
    let (disk, kept) = (its.join("rw.ext4"), its.join("rw-other-image.ext4"));
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(said.contains("It stays at") && kept.exists(), "{said}");
    // With the first image again, that one goes on.
    stop();
    std::fs::copy(raw("ext4"), &path).unwrap();
    let e = sb.start().expect_err("over another image").to_string();
    assert!(e.contains("rw-other-image.ext4"), "{e}");
    std::fs::rename(&disk, its.join("of-ext3")).unwrap();
    std::fs::rename(&kept, &disk).unwrap();
    sb.start().expect("with its first disk");
    assert_eq!(sh(&sb, "cat /mine /of-the-image"), "mine\next4\n");
    // One whose file system is destroyed is damaged, and over no other image.
    stop();
    {
        use std::io::Write;
        let mut file = std::fs::File::options().write(true).open(&disk).unwrap();
        file.write_all(&[0xff; 8192]).unwrap();
    }
    let e = sb.start().expect_err("a destroyed disk").to_string();
    assert!(
        e.contains("disk is damaged") && !e.contains("is another one"),
        "{e}"
    );
    // So it is replaced, and not kept.
    let out = new_disk();
    assert!(out.status.success() && !kept.exists(), "{out:?}");
    assert_eq!(sh(&sb, "test -e /mine || echo gone"), "gone\n");
    sb.remove(true).unwrap();
    std::fs::remove_file(&path).unwrap();

    // An ephemeral one goes with its stop.
    let b = of("eph").rootfs(root(&raw("ext4"), "ext4", "raw"));
    let sb = client.create_with(b.ephemeral(true)).expect("ephemeral");
    assert_eq!(sh(&sb, "echo up"), "up\n");
    sb.stop(false).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while sb.info().is_ok() {
        assert!(Instant::now() < deadline, "the ephemeral one stays");
        std::thread::sleep(Duration::from_millis(200));
    }

    // What can't be one is refused before anything is made.
    let mut writable = root(&raw("ext4"), "ext4", "raw");
    writable.read_only = false;
    let empty = dir.join("empty.img");
    std::fs::write(&empty, vec![0; 1 << 20]).unwrap();
    for (wrong, says) in [
        (writable, "read_only"),
        (root(&raw("ext4"), "xfs", "raw"), "xfs"),
        (root(&raw("ext4"), "ext4", "vhd"), "vhd"),
        (root(&dir.join("none"), "ext4", "raw"), "none"),
        (root(&empty, "ext4", "raw"), "no ext4"),
    ] {
        let e = client.create_with(of("no").rootfs(wrong)).map(drop);
        let e = e.expect_err(says).to_string();
        assert!(e.contains(says), "{says}: {e}");
        assert!(client.sandbox(name("no")).info().is_err(), "{says}");
    }

    std::fs::remove_file(&empty).unwrap();

    // The image is as it was, and the user's folder has nothing of ours.
    assert!(std::fs::read(raw("ext4")).unwrap() == before);
    let mut left: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, ["ext2.img", "ext3.img", "ext4.img", "ext4.qcow2"]);
}
