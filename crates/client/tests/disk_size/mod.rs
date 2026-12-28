//! A sandbox's own disk is never made anew because a start wants another size, or because its
//! file is shorter than the disk: the same on every system (`unix_disk_live`,
//! `windows_disk_live`).

use std::path::Path;
use std::time::{Duration, Instant};

use nanosb_client::{Sandbox, SandboxBuilder, SandboxClient};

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

fn stop(sb: &Sandbox) {
    sb.stop(false).unwrap();
    sb.wait_until_stopped(Duration::from_secs(60)).unwrap();
}

/// Write into the superblock of the ext4 in the file `disk` that it has `mb` MiB, as root in
/// the sandbox can.
fn claim(disk: &Path, mb: u64) {
    use std::io::{Read, Seek, SeekFrom, Write};
    let mut options = std::fs::File::options();
    let mut file = options.read(true).write(true).open(disk).unwrap();
    let mut sb = [0u8; 1024];
    file.seek(SeekFrom::Start(1024)).unwrap();
    file.read_exact(&mut sb).unwrap();
    // (No `metadata_csum`, with which it would need a checksum too; blocks of 4 KiB.)
    assert!(sb[0x65] & 4 == 0 && sb[24] == 2 && sb[0x60] & 0x80 == 0);
    let blocks = u32::try_from(mb << 8).unwrap();
    file.seek(SeekFrom::Start(1024 + 4)).unwrap();
    file.write_all(&blocks.to_le_bytes()).unwrap();
    file.sync_all().unwrap();
}

/// What a helper that was started for it is used for.
type Use<'a> = &'a dyn Fn(&SandboxClient);

/// `helper` starts one whose `NANOSB_SANDBOX_DISK_MB` is as given, for one [`Use`]. `cli`: `nanosb`.
pub fn check(image: &str, cli: &Path, helper: &dyn Fn(Option<&str>, Use)) {
    let name = format!("dsize-{}", std::process::id());
    let dir = nanosb_client::sandbox_dir(&name);
    let disk = dir.join("rw.ext4");
    let len = || std::fs::metadata(&disk).unwrap().len();
    let mb = || len() >> 20;
    // What the guest has of it.
    let guest_mb = |sb: &Sandbox| {
        let said = sh(sb, "df -m / | tail -1 | awk '{print $2}'");
        said.trim().parse::<u64>().unwrap()
    };
    let notices = || {
        let state = std::fs::read(dir.join("state.json")).unwrap();
        let state: serde_json::Value = serde_json::from_slice(&state).unwrap();
        state["notices"].to_string()
    };
    // Every file as it was.
    let sound = |sb: &Sandbox, when: &str| {
        let said = sh(sb, "cd /data && sha256sum -c /sums >/dev/null && cat /mine");
        assert_eq!(said, "mine\n", "{when}");
    };
    // After a stop: the file system of the disk, where there is an e2fsck.
    let check_disk = |when: &str| {
        let Some(e2fsck) = std::env::var_os("NANOSB_E2FSCK") else {
            return;
        };
        let out = std::process::Command::new(e2fsck)
            .arg("-fn")
            .arg(&disk)
            .output();
        let out = out.unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{when}: {said}");
    };
    helper(Some("256"), &|client| {
        let b = SandboxBuilder::new(image).memory_mb(512).name(&name);
        let sb = client.create_with(b).expect("create");
        let write = "mkdir /data; for i in 1 2 3 4 5; do \
             dd if=/dev/urandom of=/data/$i bs=1M count=8 2>/dev/null; done; \
             cd /data && sha256sum * > /sums; echo mine > /mine";
        sh(&sb, write);
        assert_eq!(mb(), 256);
        // A guest that gives back what is free on it.
        let trim = "mkdir -p /mnt/own; for d in /dev/vd?; do \
             mount -t ext4 $d /mnt/own 2>/dev/null || continue; \
             test -d /mnt/own/upper && fstrim -v /mnt/own 2>&1; umount /mnt/own; done";
        eprintln!("fstrim: {}", sh(&sb, trim));
        stop(&sb);
        eprintln!("its file has {} of {} bytes", len(), 256u64 << 20);
    });
    // The default is for a new sandbox. This one keeps the size it was made with, whoever
    // starts it: with the same one, none, a smaller one, a larger one. And its file gets its length back,
    // when the end of it is gone as after such a guest. Also when nothing notes its size, or
    // what is noted is the size of another disk.
    let note = |bytes: u64| format!(r#"{{"bytes":{bytes},"file":{:?}}}"#, [7; 16]);
    let noted = dir.join("rw.json");
    for (default, other) in [
        (Some("256"), None),
        (None, None),
        (Some("100"), Some("")),
        (Some("1024"), Some(note(64 << 20).as_str())),
    ] {
        match other {
            Some("") => std::fs::remove_file(&noted).unwrap(),
            Some(note) => std::fs::write(&noted, note).unwrap(),
            None => {}
        }
        let ranges = nanosb_platform::sparse::data_ranges(&disk).unwrap();
        let end = ranges.last().map(|(at, len)| at + len).unwrap();
        assert!(end < 256 << 20, "nothing to cut off");
        let file = std::fs::File::options().write(true).open(&disk).unwrap();
        file.set_len(end).unwrap();
        drop(file);
        helper(default, &|client| {
            let sb = client.sandbox(&name);
            sb.start().expect("start");
            sound(&sb, &format!("{default:?}"));
            assert_eq!(mb(), 256, "{default:?}");
            assert!((200..=256).contains(&guest_mb(&sb)), "{default:?}");
            assert!(!notices().contains("disk"), "{}", notices());
            stop(&sb);
            check_disk(&format!("{default:?}"));
        });
    }
    // As an apply saves another setting for it.
    let wants = |key: &str, value: serde_json::Value| {
        let read = |file: &str| -> serde_json::Value {
            serde_json::from_slice(&std::fs::read(dir.join(file)).unwrap()).unwrap()
        };
        let mut config = read("config.json");
        config[key] = value.clone();
        std::fs::write(dir.join("config.json"), config.to_string()).unwrap();
        let mut deploy = read("deploy.json");
        let mut inner: serde_json::Value =
            serde_json::from_str(deploy["config_json"].as_str().unwrap()).unwrap();
        inner[key] = value;
        deploy["config_json"] = inner.to_string().into();
        std::fs::write(dir.join("deploy.json"), deploy.to_string()).unwrap();
    };
    helper(None, &|client| {
        let sb = client.sandbox(&name);
        // What fills it ends at its size, by what the file has on the host.
        sb.start().unwrap();
        let fill = "dd if=/dev/urandom of=/fill bs=1M count=400 2>&1; sync; df -m / | tail -1";
        let said = sh(&sb, fill);
        assert!(said.contains("No space left on device"), "{said}");
        let used = nanosb_platform::sys::file_usage_bytes(&disk, &disk.metadata().unwrap()) >> 20;
        eprintln!("filled: {used} MB on the host");
        assert!((200..=256).contains(&used) && mb() == 256, "{used}");
        sh(&sb, "rm /fill; sync");
        sound(&sb, "filled");
        stop(&sb);
        // Larger, also past what one block of its group descriptors names (16 GiB): it grows.
        for larger in [1024u64, 64 * 1024] {
            wants("disk_quota_mb", larger.into());
            let t = Instant::now();
            sb.start().expect("start with a larger disk");
            sound(&sb, "larger");
            let (has, took) = (guest_mb(&sb), t.elapsed());
            let used = nanosb_platform::sparse::data_bytes(&disk).unwrap() >> 20;
            eprintln!("{larger} MB: {has} MB in the guest, {used} MB on the host, {took:?}");
            assert_eq!(mb(), larger);
            assert!(has > larger * 9 / 10, "{has}: {}", notices());
            assert!(!notices().contains("disk"), "{}", notices());
            sh(&sb, "echo more > /more; sync");
            stop(&sb);
            check_disk("larger");
        }
        // Nobody noted it, as before 0.4.0, and its end is gone: it has its files and its size,
        // which is told once.
        std::fs::remove_file(&noted).unwrap();
        let ranges = nanosb_platform::sparse::data_ranges(&disk).unwrap();
        let end = ranges.last().map(|(at, len)| at + len).unwrap();
        let file = std::fs::File::options().write(true).open(&disk).unwrap();
        file.set_len(end).unwrap();
        drop(file);
        wants("disk_quota_mb", 0.into());
        for first in [true, false] {
            sb.start()
                .expect("start with a large disk that nobody noted");
            sound(&sb, "not noted");
            assert_eq!(mb(), 64 * 1024);
            assert_eq!(notices().contains("Nothing noted"), first, "{}", notices());
            stop(&sb);
        }
        check_disk("not noted");
        // Smaller: it stays, and that is said.
        wants("disk_quota_mb", 300.into());
        sb.start().expect("start with a smaller disk");
        sound(&sb, "smaller");
        assert_eq!(mb(), 64 * 1024);
        let said = notices();
        assert!(said.contains("keeps its 65536 MB"), "{said}");
        assert!(said.contains("--new-disk"), "{said}");
        stop(&sb);
        // What gives it a new one was killed once the old one was set aside: the next start
        // says where that is.
        let kept = dir.join("rw-other-size.ext4");
        std::fs::write(dir.join("rw-set-aside"), "rw-other-size.ext4").unwrap();
        std::fs::rename(&disk, &kept).unwrap();
        std::fs::remove_file(&noted).unwrap();
        for first in [true, false] {
            sb.start()
                .expect("start after a new disk that was cut short");
            assert_eq!(notices().contains("rw-other-size.ext4"), first);
            assert_eq!(mb(), 300);
            stop(&sb);
        }
        std::fs::rename(&kept, &disk).unwrap();
        // The way that it names: a new disk, and the old one is kept.
        let out = std::process::Command::new(cli)
            .args(["restart", "--new-disk", &name])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(mb(), 300);
        assert_eq!(sh(&sb, "test -e /mine || echo gone; echo x > /x"), "gone\n");
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(notices().contains("rw-other-size.ext4"));
        assert!(
            kept.exists() && said.contains("rw-other-size.ext4"),
            "{said}"
        );
        stop(&sb);
        // Something in the sandbox writes into the superblock that the disk is larger: no start
        // believes it, whatever it is asked for again, and the file stays as it is.
        let len_and_time = || {
            let of = std::fs::metadata(&disk).unwrap();
            (of.len(), of.modified().unwrap())
        };
        let refused = |sb: &Sandbox| {
            let was = len_and_time();
            for _ in 0..2 {
                let e = sb.start().expect_err("it starts").to_string();
                assert!(e.contains("changed inside the sandbox"), "{e}");
                assert!(!e.contains("damaged"), "{e}");
                assert_eq!(len_and_time(), was);
            }
        };
        claim(&disk, 320);
        refused(&sb);
        // A larger `disk` is the user's word for it.
        wants("disk_quota_mb", 1024.into());
        sb.start().expect("start with a disk as large as it says");
        assert_eq!(sh(&sb, "cat /x"), "x\n");
        assert_eq!(mb(), 1024);
        stop(&sb);
        // Or a new disk, which keeps it.
        claim(&disk, 4 << 20);
        refused(&sb);
        let was = std::fs::metadata(&disk).unwrap().len();
        let out = std::process::Command::new(cli)
            .args(["restart", "--new-disk", &name])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let old = dir.join("rw-size-not-believed.ext4");
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(said.contains("rw-size-not-believed.ext4"), "{said}");
        assert_eq!(std::fs::metadata(&old).unwrap().len(), was);
        assert_eq!(sh(&sb, "test -e /x || echo gone; echo x > /x"), "gone\n");
        stop(&sb);
        // One at each start from now on: the one from before is kept, once.
        wants("fresh_rootfs", true.into());
        let kept = dir.join("rw-before-fresh.ext4");
        for first in [true, false] {
            sb.start().expect("start with a fresh disk");
            assert_eq!(sh(&sb, "test -e /x || echo gone; echo x > /x"), "gone\n");
            assert_eq!(notices().contains("rw-before-fresh.ext4"), first);
            assert!(kept.exists() && !dir.join("rw-before-fresh-2.ext4").exists());
            stop(&sb);
        }
        sb.remove(true).unwrap();
    });
}
