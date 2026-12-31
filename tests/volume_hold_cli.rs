//! `nanosb volume hold`, `release` and `export` as far as they go without a VM: what is
//! refused, and that a hold and a writer in two processes never both get a volume.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

const REASON: &str = "a backup is being made";
/// Names the disk to the process that stands for a VM ([`stands_for_a_vm`]).
const DISK: &str = "NANOSB_TEST_HOLD_DISK";

fn nanosb(home: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nanosb"));
    cmd.env("NANOSB_HOME", home).arg("volume").args(args);
    cmd.stdin(Stdio::null());
    cmd
}

fn said(out: &Output) -> String {
    String::from_utf8_lossy(&[&out.stdout[..], &out.stderr[..]].concat()).into_owned()
}

fn done(home: &Path, args: &[&str]) -> String {
    let out = nanosb(home, args).output().unwrap();
    assert!(out.status.success(), "{args:?}: {}", said(&out));
    said(&out)
}

fn refused(home: &Path, args: &[&str]) -> String {
    let out = nanosb(home, args).output().unwrap();
    assert!(!out.status.success(), "{args:?}: {}", said(&out));
    said(&out)
}

fn disk(home: &Path, volume: &str) -> PathBuf {
    home.join("volumes").join(volume).join("disk.raw")
}

/// Not a test of its own: takes the volume as a VM does, says whether it got it, and
/// keeps it until its standard input ends.
#[test]
fn stands_for_a_vm() {
    let Some(disk) = std::env::var_os(DISK).map(PathBuf::from) else {
        return;
    };
    let lock = disk.with_file_name(runtime::config::VOLUME_LOCK_FILE);
    let lock = nanosb_platform::sys::try_lock_exclusive(&lock).unwrap();
    let got = lock.is_some() && runtime::config::volume_hold(&disk).is_none();
    let lock = lock.filter(|_| got);
    println!("\ngot:{got}");
    std::io::stdout().flush().unwrap();
    let _ = std::io::stdin().read(&mut [0]);
    drop(lock);
}

/// The process, and whether it got the volume.
fn vm(disk: &Path) -> (Child, bool) {
    let mut vm = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "stands_for_a_vm", "--nocapture"])
        .env(DISK, disk)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(vm.stdout.take().unwrap()).lines();
    let got = lines.find_map(|l| Some(l.unwrap().strip_prefix("got:")? == "true"));
    // (Its output stays open for the rest that a test prints.)
    std::thread::spawn(move || lines.for_each(drop));
    (vm, got.expect("it did not say"))
}

#[test]
fn a_hold_and_a_writer_never_both_get_a_volume() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let rounds: Vec<_> = (0..24u64)
        .map(|n| {
            let name = format!("v{n}");
            done(home, &["create", &name, "--size", "64m"]);
            let (home, disk) = (home.to_path_buf(), disk(home, &name));
            std::thread::spawn(move || {
                let hold = nanosb(&home, &["hold", &name, "--reason", REASON])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                std::thread::sleep(std::time::Duration::from_millis(n * 2));
                let (mut vm, writes) = vm(&disk);
                let hold = hold.wait_with_output().unwrap();
                let held = hold.status.success();
                assert!(!(writes && held), "{name}: both got it");
                assert_eq!(held, runtime::config::volume_hold(&disk).is_some());
                if writes {
                    assert!(said(&hold).contains("is in use"), "{}", said(&hold));
                }
                drop(vm.stdin.take());
                vm.wait().unwrap();
                (writes, held)
            })
        })
        .collect();
    let ended: Vec<_> = rounds.into_iter().map(|r| r.join().unwrap()).collect();
    let held = ended.iter().filter(|e| e.1).count();
    eprintln!("{held} of {} were held", ended.len());
    assert!(held > 0);
}

#[test]
fn a_held_volume_is_refused_with_the_reason_until_it_is_released() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    done(home, &["create", "v", "--size", "64m"]);
    done(home, &["save", "v"]);
    refused(home, &["hold", "v"]);
    refused(home, &["hold", "none", "--reason", REASON]);
    let (mut vm, got) = vm(&disk(home, "v"));
    assert!(got);
    let e = refused(home, &["hold", "v", "--reason", REASON]);
    assert!(e.contains("is in use"), "{e}");
    assert!(!done(home, &["ls"]).contains("held"));
    drop(vm.stdin.take());
    vm.wait().unwrap();

    done(home, &["hold", "v", "--reason", REASON]);
    let versions = done(home, &["versions", "v", "--format", "json"]);
    let versions: serde_json::Value = serde_json::from_str(&versions).unwrap();
    let version = versions[0]["id"].as_str().unwrap();
    for args in [
        &["restore", "v", version][..],
        &["grow", "v", "128m"],
        &["rm", "v"],
        &["hold", "v", "--reason", "another one"],
    ] {
        let e = refused(home, args);
        assert!(e.contains(REASON), "{args:?}: {e}");
        assert!(e.contains("nanosb volume release v"), "{args:?}: {e}");
    }
    assert!(done(home, &["ls"]).contains(&format!("Volume 'v' is held: {REASON}")));
    done(home, &["save", "v"]);
    done(home, &["copy", "v", "copy"]);
    assert_eq!(runtime::config::volume_hold(&disk(home, "copy")), None);
    done(home, &["release", "v"]);
    assert!(done(home, &["release", "v"]).contains("was not held"));
    done(home, &["rm", "v"]);
}

/// One that is only kept from being removed is used as before.
#[test]
fn a_kept_volume_is_used_and_not_removed() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    done(home, &["create", "v", "--size", "64m"]);
    let keep = [
        "hold",
        "v",
        "--only",
        "remove",
        "--reason",
        "its backup is not done",
    ];
    let (mut writer, got) = vm(&disk(home, "v"));
    assert!(got);
    done(home, &keep);
    drop(writer.stdin.take());
    writer.wait().unwrap();
    let (mut writer, got) = vm(&disk(home, "v"));
    assert!(got, "a sandbox does not start");
    drop(writer.stdin.take());
    writer.wait().unwrap();

    done(home, &["hold", "v", "--reason", REASON]);
    let ls = done(home, &["ls"]);
    assert!(
        ls.contains("held from being removed: its backup is not done"),
        "{ls}"
    );
    assert!(ls.contains(REASON), "{ls}");
    done(home, &["release", "v", "--only", "write"]);
    let e = refused(home, &["rm", "v"]);
    assert!(e.contains("not removed: its backup is not done"), "{e}");
    assert!(e.contains("nanosb volume release v"), "{e}");
    // By hand, all of it ends at once.
    done(home, &["hold", "v", "--reason", REASON]);
    done(home, &["release", "v"]);
    done(home, &["rm", "v"]);
}

#[test]
fn an_export_replaces_no_file_and_leaves_none_after_an_error() {
    let home = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let home = home.path();
    done(home, &["create", "v", "--size", "64m"]);
    let there = out.path().join("there");
    std::fs::write(&there, "mine").unwrap();
    refused(home, &["export", "v", there.to_str().unwrap()]);
    assert_eq!(std::fs::read_to_string(&there).unwrap(), "mine");
    let new = out.path().join("new");
    let new = new.to_str().unwrap();
    for args in [
        &["export", "none", new][..],
        &["export", "v", new, "--version", "none"],
        &[
            "export",
            "v",
            out.path().join("no/folder").to_str().unwrap(),
        ],
    ] {
        refused(home, args);
    }
    assert_eq!(std::fs::read_dir(out.path()).unwrap().count(), 1);
}
