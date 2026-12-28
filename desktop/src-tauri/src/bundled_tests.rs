//! Tests for `bundled` (the app's own runtime folder, one per version).
//!
//! They use the Unix layout on every platform (the install logic is the
//! same; on Windows it runs against NTFS); the Windows layout has its own
//! tests at the end.

use super::*;

fn write(path: &Path, body: &str, mode: u32) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(windows)]
    let _ = mode;
}

/// A bundle with every file of the layout (contents tagged `tag`).
fn bundle(root: &Path, tag: &str) -> Bundle {
    let sidecars = root.join("MacOS");
    let res = root.join("Resources").join(RESOURCE_SUBDIR);
    write(
        &sidecars.join("nanosb-runtime"),
        &format!("helper-{tag}"),
        0o755,
    );
    write(&sidecars.join("gvproxy"), &format!("gvproxy-{tag}"), 0o755);
    write(
        &res.join("libs/libkrunfw.5.dylib"),
        &format!("fw-{tag}"),
        0o644,
    );
    write(
        &res.join("guest-bin/exec-agent"),
        &format!("agent-{tag}"),
        0o755,
    );
    write(&res.join("entitlements.plist"), "plist", 0o644);
    Bundle {
        helper: sidecars.join("nanosb-runtime"),
        sidecar_dir: sidecars,
        resources: res,
        layout: Layout::Unix,
    }
}

fn no_limit(_: &Path) -> Option<u64> {
    None
}

fn quiet(_: u64, _: u64) {}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap()
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn installs_into_the_version_folder_with_a_completion_record() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), "new");
    let home = tmp.path().join("home");
    let dir = version_dir(&home, "0.4.0");
    assert_eq!(dir, home.join("desktop/runtime/0.4.0"));
    assert_eq!(
        install(&b, &dir, "0.4.0", false, &no_limit, &quiet).unwrap(),
        Outcome::Installed
    );
    assert_eq!(read(&dir.join("bin/nanosb-runtime")), "helper-new");
    assert_eq!(read(&dir.join("bin/gvproxy")), "gvproxy-new");
    assert_eq!(read(&dir.join("libs/libkrunfw.5.dylib")), "fw-new");
    assert_eq!(read(&dir.join("guest-bin/exec-agent")), "agent-new");
    assert_eq!(read(&dir.join("entitlements.plist")), "plist");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("guest-bin/exec-agent"))
            .unwrap()
            .permissions()
            .mode();
        assert_ne!(mode & 0o111, 0, "exec-agent stays executable");
    }
    let record: Record = serde_json::from_str(&read(&dir.join(COMPLETE_FILE))).unwrap();
    assert_eq!(record.version, "0.4.0");
    assert_eq!(record.files.len(), 5);
    assert!(record
        .files
        .iter()
        .any(|f| f.path == "bin/gvproxy" && f.size == "gvproxy-new".len() as u64));
    assert!(
        record.files.iter().all(|f| f.sha256.is_some()),
        "every file with its checksum (the set stamp)"
    );
    assert_eq!(
        record.files.last().map(|f| f.path.as_str()),
        Some("bin/nanosb-runtime"),
        "the helper last"
    );
    assert!(is_complete(&dir));
    // Only the version folder is left: no staging, nothing in the CLI's places.
    assert_eq!(names(&runtime_root(&home)), vec!["0.4.0".to_string()]);
    assert_eq!(names(&home), vec!["desktop".to_string()]);
    assert_eq!(
        names(&home.join("desktop")),
        vec!["runtime".to_string(), "runtime-install.lock".to_string()]
    );
}

#[test]
fn a_complete_version_folder_is_left_untouched() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), "new");
    let dir = version_dir(&tmp.path().join("home"), "0.4.0");
    install(&b, &dir, "0.4.0", false, &no_limit, &quiet).unwrap();
    // A marker that a copy would wipe out.
    std::fs::write(dir.join("bin/touched"), "x").unwrap();
    assert_eq!(
        install(&b, &dir, "0.4.0", false, &no_limit, &quiet).unwrap(),
        Outcome::Present
    );
    assert!(dir.join("bin/touched").exists(), "no copy on every launch");
}

#[test]
fn an_incomplete_version_folder_is_replaced() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), "new");
    let dir = version_dir(&tmp.path().join("home"), "0.4.0");
    // Made at launch, empty: the rename replaces it.
    std::fs::create_dir_all(&dir).unwrap();
    assert!(!is_complete(&dir));
    assert_eq!(
        install(&b, &dir, "0.4.0", false, &no_limit, &quiet).unwrap(),
        Outcome::Installed
    );
    assert!(is_complete(&dir));
    // A file gone missing (or cut short): not complete, copied again.
    std::fs::remove_file(dir.join("libs/libkrunfw.5.dylib")).unwrap();
    assert!(!is_complete(&dir));
    install(&b, &dir, "0.4.0", false, &no_limit, &quiet).unwrap();
    assert_eq!(read(&dir.join("libs/libkrunfw.5.dylib")), "fw-new");
    // A file of another size (a damaged copy): not complete either.
    std::fs::write(dir.join("bin/gvproxy"), "short").unwrap();
    assert!(!is_complete(&dir));
    // No record at all (a copy cut short before its end): not complete.
    std::fs::remove_file(dir.join(COMPLETE_FILE)).unwrap();
    assert!(!is_complete(&dir));
    install(&b, &dir, "0.4.0", false, &no_limit, &quiet).unwrap();
    assert_eq!(read(&dir.join("bin/gvproxy")), "gvproxy-new");
    assert_eq!(
        names(dir.parent().unwrap()),
        vec!["0.4.0".to_string()],
        "the folder moved aside is removed"
    );
}

#[test]
fn repair_copies_a_complete_folder_again() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), "new");
    let dir = version_dir(&tmp.path().join("home"), "0.4.0");
    install(&b, &dir, "0.4.0", false, &no_limit, &quiet).unwrap();
    std::fs::write(dir.join("bin/extra"), "x").unwrap();
    assert_eq!(
        install(&b, &dir, "0.4.0", true, &no_limit, &quiet).unwrap(),
        Outcome::Installed
    );
    assert!(!dir.join("bin/extra").exists(), "a fresh copy");
    assert!(is_complete(&dir));
    assert_eq!(names(dir.parent().unwrap()), vec!["0.4.0".to_string()]);
}

#[test]
fn a_new_version_never_touches_a_running_versions_files() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let old = version_dir(&home, "0.3.1");
    install(
        &bundle(&tmp.path().join("a"), "old"),
        &old,
        "0.3.1",
        false,
        &no_limit,
        &quiet,
    )
    .unwrap();
    // A running helper holds its executable open.
    let open = std::fs::File::open(old.join("bin/nanosb-runtime")).unwrap();
    let before = std::fs::metadata(old.join("bin/nanosb-runtime"))
        .unwrap()
        .modified()
        .unwrap();
    let new = version_dir(&home, "0.4.0");
    install(
        &bundle(&tmp.path().join("b"), "new"),
        &new,
        "0.4.0",
        false,
        &no_limit,
        &quiet,
    )
    .unwrap();
    drop(open);
    assert_eq!(read(&old.join("bin/nanosb-runtime")), "helper-old");
    assert_eq!(read(&old.join("libs/libkrunfw.5.dylib")), "fw-old");
    assert_eq!(
        std::fs::metadata(old.join("bin/nanosb-runtime"))
            .unwrap()
            .modified()
            .unwrap(),
        before
    );
    assert_eq!(read(&new.join("bin/nanosb-runtime")), "helper-new");
    assert_eq!(
        names(&runtime_root(&home)),
        vec!["0.3.1".to_string(), "0.4.0".to_string()]
    );
}

#[test]
fn the_firmware_markers_are_copied_when_the_bundle_has_them() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), "new");
    write(
        &b.resources.join("libs/libkrunfw.docker-netfilter"),
        "6.12.76\n",
        0o644,
    );
    write(
        &b.resources.join("libs/libkrunfw.activity-ebpf"),
        "6.12.76\noverlay-revision=2\n",
        0o644,
    );
    let dir = version_dir(&tmp.path().join("home"), "0.4.0");
    install(&b, &dir, "0.4.0", false, &no_limit, &quiet).unwrap();
    assert_eq!(
        read(&dir.join("libs/libkrunfw.docker-netfilter")),
        "6.12.76\n"
    );
    assert_eq!(
        read(&dir.join("libs/libkrunfw.activity-ebpf")),
        "6.12.76\noverlay-revision=2\n"
    );
    // Without them, nothing stands in for them.
    let tmp2 = tempfile::tempdir().unwrap();
    let dir2 = version_dir(&tmp2.path().join("home"), "0.4.0");
    install(
        &bundle(tmp2.path(), "new"),
        &dir2,
        "0.4.0",
        false,
        &no_limit,
        &quiet,
    )
    .unwrap();
    assert!(!dir2.join("libs/libkrunfw.docker-netfilter").exists());
    assert!(!dir2.join("libs/libkrunfw.activity-ebpf").exists());
}

#[test]
fn an_install_needs_room_on_the_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), "new");
    let dir = version_dir(&tmp.path().join("home"), "0.4.0");
    let err = install(
        &b,
        &dir,
        "0.4.0",
        false,
        &|_| Some(10 * 1024 * 1024),
        &quiet,
    )
    .unwrap_err();
    assert!(err.to_string().contains("not enough disk space"), "{err}");
    assert!(!dir.exists());
    assert!(names(dir.parent().unwrap()).is_empty(), "no staging left");
}

#[test]
fn a_bundle_without_a_helper_installs_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let b = Bundle {
        helper: tmp.path().join("none/nanosb-runtime"),
        sidecar_dir: tmp.path().join("none"),
        resources: tmp.path().join("none/runtime"),
        layout: Layout::HOST,
    };
    assert!(b.files().is_empty());
    let dir = version_dir(&tmp.path().join("home"), "0.4.0");
    assert!(install(&b, &dir, "0.4.0", false, &no_limit, &quiet).is_err());
    assert!(!dir.exists());
}

#[test]
fn prune_keeps_the_given_versions_and_live_copies() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("desktop/runtime");
    for d in ["0.3.0", "0.3.1", "0.4.0"] {
        std::fs::create_dir_all(root.join(d).join("bin")).unwrap();
    }
    // A copy by a process that is gone, one by a live process (another app
    // instance: a child this test keeps running), one of this process.
    let mut live = if cfg!(windows) {
        std::process::Command::new("ping")
            .args(["-n", "60", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap()
    } else {
        std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap()
    };
    let parent = live.id();
    let me = std::process::id();
    std::fs::create_dir_all(root.join(".staging-0.4.0-999999999")).unwrap();
    std::fs::create_dir_all(root.join(format!(".staging-0.4.0-{parent}"))).unwrap();
    std::fs::create_dir_all(root.join(format!(".old-0.4.0-{me}"))).unwrap();
    std::fs::write(root.join("note.txt"), "a file, not a version").unwrap();
    let removed = prune(&root, &[OsStr::new("0.4.0")]).unwrap();
    assert_eq!(
        removed,
        vec![
            root.join(format!(".old-0.4.0-{me}")),
            root.join(".staging-0.4.0-999999999"),
            root.join("0.3.0"),
            root.join("0.3.1"),
        ]
    );
    assert_eq!(
        names(&root),
        vec![
            format!(".staging-0.4.0-{parent}"),
            "0.4.0".to_string(),
            "note.txt".to_string()
        ]
    );
    // No runtime folder yet: nothing to do.
    assert!(prune(&tmp.path().join("none"), &[]).unwrap().is_empty());
    let _ = live.kill();
    let _ = live.wait();
}

#[cfg(target_os = "macos")]
#[test]
fn copied_files_lose_the_quarantine_flag() {
    use std::os::unix::ffi::OsStrExt;
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), "new");
    let name = std::ffi::CString::new(QUARANTINE_XATTR).unwrap();
    let has = |p: &Path| {
        let c = std::ffi::CString::new(p.as_os_str().as_bytes()).unwrap();
        // SAFETY: valid strings; a size query (null buffer).
        unsafe { libc::getxattr(c.as_ptr(), name.as_ptr(), std::ptr::null_mut(), 0, 0, 0) >= 0 }
    };
    let value = b"0083;00000000;Safari;";
    let c = std::ffi::CString::new(b.helper.as_os_str().as_bytes()).unwrap();
    // SAFETY: valid strings and buffer.
    let rc = unsafe {
        libc::setxattr(
            c.as_ptr(),
            name.as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
            0,
        )
    };
    assert_eq!(rc, 0, "{}", io::Error::last_os_error());
    assert!(has(&b.helper));
    let dir = version_dir(&tmp.path().join("home"), "0.4.0");
    install(&b, &dir, "0.4.0", false, &no_limit, &quiet).unwrap();
    assert!(!has(&dir.join("bin/nanosb-runtime")), "quarantine cleared");
    assert!(has(&b.helper), "the bundle itself is untouched");
    // A file without the flag is fine too.
    clear_quarantine(&dir.join("bin/gvproxy")).unwrap();
}

#[test]
fn the_install_reports_bytes_copied_after_each_file() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), "new");
    let dir = version_dir(&tmp.path().join("home"), "0.4.0");
    let seen = std::cell::RefCell::new(Vec::new());
    install(&b, &dir, "0.4.0", false, &no_limit, &|d, t| {
        seen.borrow_mut().push((d, t))
    })
    .unwrap();
    let seen = seen.into_inner();
    let total = total_bytes(&b.files());
    assert!(total > 0);
    // Before the first file, then once per file, ending at the total.
    assert_eq!(seen.len(), b.files().len() + 1, "{seen:?}");
    assert_eq!(seen.first(), Some(&(0, total)));
    assert_eq!(seen.last(), Some(&(total, total)));
    assert!(seen.windows(2).all(|w| w[0].0 <= w[1].0), "{seen:?}");
    // A complete folder copies nothing and reports nothing.
    let again = std::cell::Cell::new(0);
    install(&b, &dir, "0.4.0", false, &no_limit, &|_, _| {
        again.set(again.get() + 1)
    })
    .unwrap();
    assert_eq!(again.get(), 0);
}

/// A read-only source (some packagers ship files that way) still installs.
#[test]
fn a_read_only_bundled_file_installs() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), "new");
    let src = b.resources.join("guest-bin/exec-agent");
    let mut perms = std::fs::metadata(&src).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&src, perms).unwrap();
    let dir = version_dir(&tmp.path().join("home"), "0.4.0");
    let out = install(&b, &dir, "0.4.0", false, &no_limit, &quiet);
    assert!(out.is_ok(), "{out:?}");
    assert_eq!(read(&dir.join("guest-bin/exec-agent")), "agent-new");
    // Writable again for the temp dir's clean-up.
    let mut perms = std::fs::metadata(&src).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    std::fs::set_permissions(&src, perms).unwrap();
}

/// One install at a time per `$NANOSB_HOME`: another process holding the
/// install lock makes this one give way (`WouldBlock`, tried again later)
/// without touching anything.
#[test]
fn a_second_install_into_the_same_home_gives_way() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), "new");
    let home = tmp.path().join("home");
    let dir = version_dir(&home, "0.4.0");
    std::fs::create_dir_all(runtime_root(&home)).unwrap();
    let held = nanosb_platform::sys::try_lock_exclusive(&home.join(INSTALL_LOCK))
        .unwrap()
        .expect("free");
    let err = install(&b, &dir, "0.4.0", false, &no_limit, &quiet).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::WouldBlock, "{err}");
    assert!(!dir.exists());
    drop(held);
    assert_eq!(
        install(&b, &dir, "0.4.0", false, &no_limit, &quiet).unwrap(),
        Outcome::Installed
    );
}

/// The completion record is the set stamp: whole after an install; a file
/// of the same size with other contents beside the recorded helper is a
/// mixed set; a helper replaced by hand makes the stamp moot.
#[test]
fn the_record_reports_a_mixed_set() {
    let tmp = tempfile::tempdir().unwrap();
    let b = windows_bundle(tmp.path());
    let dir = version_dir(&tmp.path().join("home"), "0.4.0");
    install(&b, &dir, "0.4.0", false, &no_limit, &quiet).unwrap();
    assert_eq!(set_problem(&dir), None);
    assert!(differing(&b, &dir).is_empty());
    let dll = dir.join("bin").join("krun.dll");
    let len = read(&dll).len();
    std::fs::write(&dll, "x".repeat(len)).unwrap();
    let p = set_problem(&dir).expect("mixed");
    assert!(
        p.contains("mix of two versions") && p.contains(&dll.display().to_string()),
        "the path as this platform writes it: {p}"
    );
    assert_eq!(differing(&b, &dir), vec![dll]);
    // The helper replaced too: not the app's set any more.
    let helper = dir.join("bin").join("nanosb-runtime.exe");
    let len = read(&helper).len();
    std::fs::write(&helper, "y".repeat(len)).unwrap();
    assert_eq!(set_problem(&dir), None);
    // A record of an older install, without checksums: nothing to compare.
    let tmp2 = tempfile::tempdir().unwrap();
    let dir2 = tmp2.path().join("0.4.0");
    write(&dir2.join("bin/nanosb-runtime"), "h", 0o755);
    std::fs::write(
        dir2.join(COMPLETE_FILE),
        r#"{"version":"0.4.0","files":[{"path":"bin/nanosb-runtime","size":1}]}"#,
    )
    .unwrap();
    assert!(is_complete(&dir2));
    assert_eq!(set_problem(&dir2), None);
}

fn windows_bundle(root: &Path) -> Bundle {
    let app = root.join("Program Files").join("Nanosandbox é");
    let res = app.join(RESOURCE_SUBDIR);
    write(&app.join("nanosb-runtime.exe"), "helper-new", 0o755);
    write(&app.join("gvproxy.exe"), "gvproxy-new", 0o755);
    for f in [
        "krun.dll",
        "libkrunfw.dll",
        "krun-init",
        "exec-agent",
        "libkrunfw.docker-netfilter",
    ] {
        write(&res.join("bin").join(f), &format!("{f}-new"), 0o644);
    }
    Bundle {
        helper: app.join("nanosb-runtime.exe"),
        sidecar_dir: app,
        resources: res,
        layout: Layout::Windows,
    }
}

#[test]
fn the_windows_layout_installs_everything_into_bin() {
    let tmp = tempfile::tempdir().unwrap();
    let b = windows_bundle(tmp.path());
    let rels: Vec<PathBuf> = b.files().into_iter().map(|(_, d)| d).collect();
    let bin = PathBuf::from("bin");
    assert_eq!(
        rels,
        vec![
            bin.join("gvproxy.exe"),
            bin.join("exec-agent"),
            bin.join("krun-init"),
            bin.join("krun.dll"),
            bin.join("libkrunfw.dll"),
            bin.join("libkrunfw.docker-netfilter"),
            bin.join("nanosb-runtime.exe"),
        ],
        "every file in bin, the helper last"
    );
    let home = tmp.path().join("Users").join("é x").join(".nanosandbox");
    let dir = version_dir(&home, "0.4.0");
    install(&b, &dir, "0.4.0", false, &no_limit, &quiet).unwrap();
    assert_eq!(read(&dir.join("bin/nanosb-runtime.exe")), "helper-new");
    assert_eq!(read(&dir.join("bin/libkrunfw.dll")), "libkrunfw.dll-new");
    assert!(is_complete(&dir));
    assert_eq!(
        swap_lock_path(&dir, Layout::Windows),
        Some(
            dir.join("bin")
                .join(nanosb_protocol::RUNTIME_SWAP_LOCK_FILE)
        )
    );
    assert_eq!(swap_lock_path(&dir, Layout::Unix), None);
}

/// Only the allow-listed support files are installed (a stray file in the
/// staged resources is not); a bundle that lacks a required one says so.
#[test]
fn the_windows_layout_installs_only_its_files_and_names_missing_ones() {
    let tmp = tempfile::tempdir().unwrap();
    let b = windows_bundle(tmp.path());
    write(&b.resources.join("bin/README.txt"), "stray", 0o644);
    write(&b.resources.join("bin/krun.dll~"), "backup", 0o644);
    let names: Vec<String> = b
        .files()
        .into_iter()
        .map(|(_, d)| d.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert!(
        !names.iter().any(|n| n == "README.txt" || n == "krun.dll~"),
        "{names:?}"
    );
    assert!(b.missing_sources().is_empty());
    std::fs::remove_file(b.resources.join("bin/libkrunfw.dll")).unwrap();
    std::fs::remove_file(b.sidecar_dir.join("gvproxy.exe")).unwrap();
    // The optional marker may be absent.
    std::fs::remove_file(b.resources.join("bin/libkrunfw.docker-netfilter")).unwrap();
    assert_eq!(
        b.missing_sources(),
        vec![
            b.sidecar_dir.join("gvproxy.exe"),
            b.resources.join("bin/libkrunfw.dll")
        ]
    );
}

/// Windows layout: an existing version folder (a repair, or one gone
/// incomplete) is refilled file by file under its runtime swap lock: a
/// sandbox start holding the lock shared makes the refill wait, and the
/// next start reads one whole set. Files the new set lacks go; the lock
/// file stays; nothing is left set aside.
#[test]
fn a_windows_refill_waits_for_a_start_and_hands_over_one_set() {
    let tmp = tempfile::tempdir().unwrap();
    let b = windows_bundle(tmp.path());
    let home = tmp.path().join("home");
    let dir = version_dir(&home, "0.4.0");
    install(&b, &dir, "0.4.0", false, &no_limit, &quiet).unwrap();
    // The folder gone incomplete, with a stray file.
    std::fs::remove_file(dir.join("bin/libkrunfw.dll")).unwrap();
    write(&dir.join("bin/krun.dll"), "krun-old", 0o644);
    write(&dir.join("bin/stray.dll"), "stray", 0o644);
    let lock = swap_lock_path(&dir, Layout::Windows).unwrap();
    let starting = nanosb_platform::sys::lock_shared(&lock).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let (b2, d2) = (b.clone(), dir.clone());
    let installer = std::thread::spawn(move || {
        let out = install(&b2, &d2, "0.4.0", false, &no_limit, &quiet);
        tx.send(()).unwrap();
        out
    });
    assert!(
        rx.recv_timeout(std::time::Duration::from_millis(400))
            .is_err(),
        "the refill waits for the start"
    );
    assert_eq!(
        read(&dir.join("bin/krun.dll")),
        "krun-old",
        "nothing moved yet"
    );
    drop(starting);
    rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(installer.join().unwrap().unwrap(), Outcome::Installed);
    let next = nanosb_platform::sys::lock_shared(&lock).unwrap();
    assert_eq!(read(&dir.join("bin/krun.dll")), "krun.dll-new");
    assert_eq!(read(&dir.join("bin/libkrunfw.dll")), "libkrunfw.dll-new");
    assert_eq!(read(&dir.join("bin/nanosb-runtime.exe")), "helper-new");
    assert!(is_complete(&dir));
    assert_eq!(set_problem(&dir), None);
    assert!(!dir.join("bin/stray.dll").exists(), "not part of the set");
    assert!(lock.exists(), "the swap lock stays");
    assert!(
        names(&dir.join("bin"))
            .iter()
            .all(|n| !n.contains(".aside-")),
        "{:?}",
        names(&dir.join("bin"))
    );
    assert_eq!(names(dir.parent().unwrap()), vec!["0.4.0".to_string()]);
    drop(next);
    // A repair of a complete folder takes the same path.
    write(&dir.join("bin/krun-init"), "damaged", 0o644);
    assert_eq!(
        install(&b, &dir, "0.4.0", true, &no_limit, &quiet).unwrap(),
        Outcome::Installed
    );
    assert_eq!(read(&dir.join("bin/krun-init")), "krun-init-new");
}

/// Windows: the running helper's image in the version folder is renamed
/// aside by a repair (never stopped to free it), the new one takes its
/// place, and the old image goes once the process has exited.
#[cfg(windows)]
#[test]
fn a_running_helper_image_is_renamed_aside_and_removed_later_on_windows() {
    let tmp = tempfile::tempdir().unwrap();
    let b = windows_bundle(tmp.path());
    let dir = version_dir(&tmp.path().join("home é"), "0.4.0");
    install(&b, &dir, "0.4.0", false, &no_limit, &quiet).unwrap();
    let helper = dir.join("bin").join("nanosb-runtime.exe");
    // A real program stands in for the running helper.
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    std::fs::copy(Path::new(&system).join(r"System32\PING.EXE"), &helper).unwrap();
    let mut running = std::process::Command::new(&helper)
        .args(["-n", "60", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    struct Kill<'a>(&'a mut std::process::Child);
    impl Drop for Kill<'_> {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let guard = Kill(&mut running);
    assert!(std::fs::remove_file(&helper).is_err(), "in use");
    assert_eq!(
        install(&b, &dir, "0.4.0", true, &no_limit, &quiet).unwrap(),
        Outcome::Installed
    );
    assert_eq!(read(&helper), "helper-new");
    let aside = |bin: &Path| {
        names(bin)
            .into_iter()
            .filter(|n| n.contains(".aside-"))
            .count()
    };
    assert_eq!(aside(&dir.join("bin")), 1, "set aside while in use");
    drop(guard);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        // The next prune cleans the kept folder.
        prune(dir.parent().unwrap(), &[OsStr::new("0.4.0")]).unwrap();
        if aside(&dir.join("bin")) == 0 {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// A refill waits for the swap lock only so long: a start that holds it
/// past the deadline makes the wait give way (`WouldBlock`, the install is
/// tried again at the next check) instead of blocking the monitor.
#[test]
fn a_swap_lock_held_too_long_gives_way() {
    let tmp = tempfile::tempdir().unwrap();
    let lock = tmp
        .path()
        .join("bin")
        .join(nanosb_protocol::RUNTIME_SWAP_LOCK_FILE);
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    let held = nanosb_platform::sys::lock_shared(&lock).unwrap();
    let t = std::time::Instant::now();
    let err = lock_within(&lock, std::time::Duration::from_millis(300)).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::WouldBlock, "{err}");
    assert!(t.elapsed() >= std::time::Duration::from_millis(300));
    assert!(t.elapsed() < std::time::Duration::from_secs(5));
    drop(held);
    assert!(lock_within(&lock, std::time::Duration::from_millis(300)).is_ok());
}
