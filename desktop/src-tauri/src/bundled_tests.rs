//! Tests for `bundled` (the app's own runtime folder, one per version).

use super::*;
use std::os::unix::fs::PermissionsExt;

fn write(path: &Path, body: &str, mode: u32) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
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
    let mode = std::fs::metadata(dir.join("guest-bin/exec-agent"))
        .unwrap()
        .permissions()
        .mode();
    assert_ne!(mode & 0o111, 0, "exec-agent stays executable");
    let record: Record = serde_json::from_str(&read(&dir.join(COMPLETE_FILE))).unwrap();
    assert_eq!(record.version, "0.4.0");
    assert_eq!(record.files.len(), 5);
    assert!(record
        .files
        .iter()
        .any(|f| f.path == "bin/gvproxy" && f.size == "gvproxy-new".len() as u64));
    assert!(is_complete(&dir));
    // Only the version folder is left: no staging, nothing in the CLI's places.
    assert_eq!(names(&runtime_root(&home)), vec!["0.4.0".to_string()]);
    assert_eq!(names(&home), vec!["desktop".to_string()]);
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
fn the_netfilter_marker_is_copied_when_the_bundle_has_it() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), "new");
    write(
        &b.resources.join("libs/libkrunfw.docker-netfilter"),
        "6.12.76\n",
        0o644,
    );
    let dir = version_dir(&tmp.path().join("home"), "0.4.0");
    install(&b, &dir, "0.4.0", false, &no_limit, &quiet).unwrap();
    assert_eq!(
        read(&dir.join("libs/libkrunfw.docker-netfilter")),
        "6.12.76\n"
    );
    // Without it, nothing stands in for it.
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
    // instance: this test's parent), one of this process.
    let parent = std::os::unix::process::parent_id();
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
