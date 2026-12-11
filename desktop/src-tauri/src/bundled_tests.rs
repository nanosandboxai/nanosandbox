//! Tests for `bundled` (install / update / repair of the bundled runtime).

use super::*;
use std::os::unix::fs::PermissionsExt;

fn write(path: &Path, body: &str, mode: u32) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// A bundle whose helper reports `version` (through [`version_file`]).
fn bundle(root: &Path, version: Option<&str>) -> Bundle {
    let sidecars = root.join("MacOS");
    let res = root.join("Resources").join(RESOURCE_SUBDIR);
    write(&sidecars.join("nanosb-runtime"), "helper-new", 0o755);
    write(&sidecars.join("gvproxy"), "gvproxy-new", 0o755);
    write(&res.join("libs/libkrunfw.5.dylib"), "fw-new", 0o644);
    write(&res.join("guest-bin/exec-agent"), "agent-new", 0o755);
    write(&res.join("entitlements.plist"), "plist", 0o644);
    if let Some(v) = version {
        std::fs::write(sidecars.join("nanosb-runtime.version"), v).unwrap();
    }
    Bundle {
        helper: sidecars.join("nanosb-runtime"),
        sidecar_dir: sidecars,
        resources: res,
    }
}

/// Test `version_of`: `<exe>.version`, if any.
fn version_file(exe: &Path) -> Option<String> {
    std::fs::read_to_string(exe.with_extension("version"))
        .ok()
        .map(|v| v.trim().to_string())
}

/// An installed runtime under `home` (old contents), its helper at `version`.
fn installed(home: &Path, version: Option<&str>) {
    write(&home.join("bin/nanosb-runtime"), "helper-old", 0o755);
    write(&home.join("bin/gvproxy"), "gvproxy-old", 0o755);
    write(&home.join("libs/libkrunfw.5.dylib"), "fw-old", 0o644);
    write(&home.join("guest-bin/exec-agent"), "agent-old", 0o755);
    write(&home.join("entitlements.plist"), "plist", 0o644);
    if let Some(v) = version {
        std::fs::write(home.join("bin/nanosb-runtime.version"), v).unwrap();
    }
}

fn env<'a>(
    running: &'a dyn Fn() -> usize,
    free: &'a dyn Fn(&Path) -> Option<u64>,
) -> InstallEnv<'a> {
    InstallEnv {
        version_of: version_file,
        running_sandboxes: running,
        free_bytes: free,
    }
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap()
}

#[test]
fn installs_the_whole_runtime_into_an_empty_home() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let home = tmp.path().join("home");
    let out = install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap();
    let Outcome::UpToDate { mut staged } = out else {
        panic!("nothing to replace in an empty home: {out:?}")
    };
    staged.sort();
    let mut want = vec![
        home.join("bin/gvproxy"),
        home.join("bin/nanosb-runtime"),
        home.join("entitlements.plist"),
        home.join("guest-bin/exec-agent"),
        home.join("libs/libkrunfw.5.dylib"),
    ];
    want.sort();
    assert_eq!(staged, want);
    assert_eq!(read(&home.join("bin/nanosb-runtime")), "helper-new");
    let mode = std::fs::metadata(home.join("guest-bin/exec-agent"))
        .unwrap()
        .permissions()
        .mode();
    assert_ne!(mode & 0o111, 0, "exec-agent stays executable");
    let leftovers: Vec<_> = std::fs::read_dir(home.join("bin"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains("staging"))
        .collect();
    assert!(leftovers.is_empty(), "no temp files left behind");
}

#[test]
fn a_newer_bundle_updates_and_keeps_prev_until_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let home = tmp.path().join("home");
    installed(&home, Some("0.3.1"));
    let Outcome::Installed(done) =
        install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap()
    else {
        panic!("a newer bundle replaces the older runtime")
    };
    assert_eq!(done.version.as_deref(), Some("0.4.0"));
    // entitlements.plist is identical: not replaced.
    assert_eq!(done.replaced.len(), 4, "{done:?}");
    assert!(done.added.is_empty());
    assert_eq!(read(&home.join("libs/libkrunfw.5.dylib")), "fw-new");
    assert_eq!(
        read(&prev_of(&home.join("libs/libkrunfw.5.dylib"))),
        "fw-old"
    );
    assert!(!prev_of(&home.join("entitlements.plist")).exists());

    done.commit().unwrap();
    for f in &done.replaced {
        assert!(!prev_of(f).exists(), "{} kept after commit", f.display());
    }
}

#[test]
fn rollback_puts_the_previous_runtime_back() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let home = tmp.path().join("home");
    installed(&home, Some("0.3.1"));
    let Outcome::Installed(done) =
        install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap()
    else {
        panic!("installed")
    };
    done.rollback().unwrap();
    assert_eq!(read(&home.join("bin/nanosb-runtime")), "helper-old");
    assert_eq!(read(&home.join("bin/gvproxy")), "gvproxy-old");
    assert!(!prev_of(&home.join("bin/gvproxy")).exists());
}

#[test]
fn an_unversioned_helper_the_app_did_not_stage_is_kept_and_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let home = tmp.path().join("home");
    installed(&home, None);
    std::fs::remove_file(home.join("guest-bin/exec-agent")).unwrap();
    assert!(!bundle_is_newer(&b, &home, version_file));
    let Outcome::Kept { reason, staged } =
        install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap()
    else {
        panic!("kept")
    };
    assert!(
        reason.contains("does not report its version and was not installed by this app"),
        "{reason}"
    );
    assert!(reason.contains("Repair installation"), "{reason}");
    assert_eq!(staged, vec![home.join("guest-bin/exec-agent")]);
    assert_eq!(read(&home.join("bin/nanosb-runtime")), "helper-old");
    // Repair replaces it on request.
    assert!(matches!(
        install(&b, &home, Mode::Repair, &env(&|| 0, &|_| None)).unwrap(),
        Outcome::Installed(_)
    ));
}

#[test]
fn an_unversioned_helper_the_app_staged_is_updated() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    // An earlier app staged an unversioned bundle into an empty home.
    let old = bundle(&tmp.path().join("old"), None);
    stage(&old, &home).unwrap();
    assert!(staged_by_app(&home, &home.join("bin/nanosb-runtime")));
    assert!(home.join(MANIFEST).is_file());
    let b = bundle(tmp.path(), Some("0.4.0"));
    std::fs::write(b.helper.clone(), "helper-newer").unwrap();
    assert!(bundle_is_newer(&b, &home, version_file));
    let Outcome::Installed(done) =
        install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap()
    else {
        panic!("installed")
    };
    assert!(done.replaced.contains(&home.join("bin/nanosb-runtime")));
    // A rollback hands the files back: they are no longer the app's.
    done.rollback().unwrap();
    assert!(!staged_by_app(&home, &home.join("bin/nanosb-runtime")));
}

#[test]
fn a_symlinked_helper_is_left_alone_even_by_repair() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let home = tmp.path().join("home");
    installed(&home, Some("0.1.0"));
    let mine = tmp.path().join("dev/nanosb-runtime");
    write(&mine, "my-build", 0o755);
    std::fs::remove_file(home.join("bin/nanosb-runtime")).unwrap();
    std::os::unix::fs::symlink(&mine, home.join("bin/nanosb-runtime")).unwrap();
    let Outcome::Kept { reason, .. } =
        install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap()
    else {
        panic!("kept")
    };
    assert!(reason.contains("is a symbolic link"), "{reason}");
    assert_eq!(read(&home.join("libs/libkrunfw.5.dylib")), "fw-old");
    // Repair restores the other files, never the link.
    let Outcome::Installed(done) =
        install(&b, &home, Mode::Repair, &env(&|| 0, &|_| None)).unwrap()
    else {
        panic!("repair")
    };
    assert!(!done.replaced.contains(&home.join("bin/nanosb-runtime")));
    assert!(std::fs::symlink_metadata(home.join("bin/nanosb-runtime"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(!prev_of(&home.join("bin/nanosb-runtime")).exists());
    assert_eq!(read(&mine), "my-build");
    assert_eq!(read(&home.join("libs/libkrunfw.5.dylib")), "fw-new");
}

#[cfg(target_os = "macos")]
#[test]
fn staged_files_lose_the_quarantine_flag() {
    use std::os::unix::ffi::OsStrExt;
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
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
    let home = tmp.path().join("home");
    install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap();
    assert!(!has(&home.join("bin/nanosb-runtime")), "quarantine cleared");
    assert!(has(&b.helper), "the bundle itself is untouched");
    // A file without the flag is fine too.
    clear_quarantine(&home.join("bin/gvproxy")).unwrap();
}

#[test]
fn an_installed_runtime_as_new_or_newer_wins() {
    for v in ["0.4.0", "0.5.0"] {
        let tmp = tempfile::tempdir().unwrap();
        let b = bundle(tmp.path(), Some("0.4.0"));
        let home = tmp.path().join("home");
        installed(&home, Some(v));
        std::fs::remove_file(home.join("guest-bin/exec-agent")).unwrap();
        let out = install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap();
        assert_eq!(
            out,
            Outcome::UpToDate {
                staged: vec![home.join("guest-bin/exec-agent")]
            },
            "installed {v}: only the missing file is copied"
        );
        assert_eq!(read(&home.join("bin/nanosb-runtime")), "helper-old");
        assert_eq!(read(&home.join("libs/libkrunfw.5.dylib")), "fw-old");
    }
}

#[test]
fn an_unversioned_bundle_never_replaces_anything() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), None);
    let home = tmp.path().join("home");
    installed(&home, None);
    let out = install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap();
    assert_eq!(out, Outcome::UpToDate { staged: vec![] });
    assert_eq!(read(&home.join("bin/gvproxy")), "gvproxy-old");
}

#[test]
fn an_update_waits_while_sandboxes_run() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let home = tmp.path().join("home");
    installed(&home, Some("0.3.1"));
    std::fs::remove_file(home.join("entitlements.plist")).unwrap();
    let out = install(&b, &home, Mode::Update, &env(&|| 2, &|_| None)).unwrap();
    assert_eq!(
        out,
        Outcome::Deferred {
            version: Some("0.4.0".into()),
            running: 2,
            staged: vec![home.join("entitlements.plist")],
        }
    );
    // Nothing in use was touched.
    assert_eq!(read(&home.join("bin/nanosb-runtime")), "helper-old");
    assert_eq!(read(&home.join("libs/libkrunfw.5.dylib")), "fw-old");
    assert!(!prev_of(&home.join("bin/gvproxy")).exists());
    // Once none runs, it installs.
    assert!(matches!(
        install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap(),
        Outcome::Installed(_)
    ));
}

#[test]
fn repair_restores_differing_files_whatever_the_versions() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let home = tmp.path().join("home");
    installed(&home, Some("0.9.0"));
    // An update leaves a newer install alone; a repair restores the bundle.
    assert!(matches!(
        install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap(),
        Outcome::UpToDate { .. }
    ));
    let Outcome::Installed(done) =
        install(&b, &home, Mode::Repair, &env(&|| 1, &|_| None)).unwrap()
    else {
        panic!("repair replaces")
    };
    assert_eq!(done.replaced.len(), 4);
    assert_eq!(read(&home.join("libs/libkrunfw.5.dylib")), "fw-new");
}

#[test]
fn an_install_needs_room_on_the_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let home = tmp.path().join("home");
    installed(&home, Some("0.3.1"));
    let err = install(&b, &home, Mode::Update, &env(&|| 0, &|_| Some(1024))).unwrap_err();
    assert!(
        err.to_string()
            .starts_with("not enough disk space to install the runtime ("),
        "{err}"
    );
    assert_eq!(read(&home.join("bin/nanosb-runtime")), "helper-old");
}

#[test]
fn stage_copies_only_missing_files() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let home = tmp.path().join("home");
    write(&home.join("bin/gvproxy"), "installed", 0o755);
    let staged = stage(&b, &home).unwrap();
    assert!(!staged.contains(&home.join("bin/gvproxy")));
    assert_eq!(read(&home.join("bin/gvproxy")), "installed");
    assert!(staged.contains(&home.join("guest-bin/exec-agent")));
}

#[test]
fn a_dev_build_without_a_bundle_installs_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let none = Bundle {
        helper: tmp.path().join("none/nanosb-runtime"),
        sidecar_dir: tmp.path().join("none"),
        resources: tmp.path().join("none"),
    };
    let out = install(&none, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap();
    assert_eq!(out, Outcome::UpToDate { staged: vec![] });
    assert!(!home.exists());
}

/// The state a crash leaves mid-update: the marker written, libkrunfw
/// already replaced (its original kept as `.prev`), the rest still old.
fn crashed_mid_update(home: &Path) {
    installed(home, Some("0.3.1"));
    let lib = home.join("libs/libkrunfw.5.dylib");
    std::fs::rename(&lib, prev_of(&lib)).unwrap();
    std::fs::write(&lib, "fw-new").unwrap();
    std::fs::create_dir_all(home.join("desktop")).unwrap();
    std::fs::write(
        home.join(INSTALL_MARKER),
        r#"{"version":"0.4.0","files":["libs/libkrunfw.5.dylib"]}"#,
    )
    .unwrap();
    // A temp file the cut-short copy left behind (a pid that is gone).
    std::fs::write(home.join("bin/.gvproxy.staging-999999"), "partial").unwrap();
}

#[test]
fn the_helper_is_installed_last() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let files = b.files(&tmp.path().join("home"));
    assert_eq!(files.last().unwrap().0, b.helper);
}

#[test]
fn an_interrupted_update_is_finished_at_the_next_launch_even_with_sandboxes() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let home = tmp.path().join("home");
    crashed_mid_update(&home);
    let lib = home.join("libs/libkrunfw.5.dylib");
    let Outcome::Installed(done) =
        install(&b, &home, Mode::Update, &env(&|| 2, &|_| None)).unwrap()
    else {
        panic!("finished")
    };
    assert_eq!(read(&home.join("bin/nanosb-runtime")), "helper-new");
    assert_eq!(read(&lib), "fw-new");
    // The original survives as `.prev` (not the half-updated file).
    assert_eq!(read(&prev_of(&lib)), "fw-old");
    assert!(done.replaced.contains(&lib));
    assert!(
        home.join(INSTALL_MARKER).exists(),
        "kept until the helper answers"
    );
    done.commit().unwrap();
    assert!(!prev_of(&lib).exists());
    assert!(!home.join(INSTALL_MARKER).exists());
    assert!(
        !home.join("bin/.gvproxy.staging-999999").exists(),
        "leftover temp file cleaned"
    );
}

#[test]
fn an_interrupted_update_that_cannot_finish_is_rolled_back() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let home = tmp.path().join("home");
    crashed_mid_update(&home);
    let err = install(&b, &home, Mode::Update, &env(&|| 0, &|_| Some(1024))).unwrap_err();
    assert!(err.to_string().contains("not enough disk space"), "{err}");
    assert_eq!(read(&home.join("libs/libkrunfw.5.dylib")), "fw-old");
    assert!(!prev_of(&home.join("libs/libkrunfw.5.dylib")).exists());
    assert!(!home.join(INSTALL_MARKER).exists());
}

#[test]
fn an_older_app_rolls_back_a_newer_apps_interrupted_update() {
    // A 0.4.0 app crashed mid-update (marker for 0.4.0); a 0.3.1 app
    // launches next, sandboxes running: it does not finish 0.4.0's install
    // with its own files, it puts the originals back.
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.3.1"));
    let home = tmp.path().join("home");
    crashed_mid_update(&home);
    let lib = home.join("libs/libkrunfw.5.dylib");
    let out = install(&b, &home, Mode::Update, &env(&|| 2, &|_| None)).unwrap();
    assert_eq!(out, Outcome::UpToDate { staged: vec![] });
    assert_eq!(read(&lib), "fw-old");
    assert!(!prev_of(&lib).exists());
    assert!(!home.join(INSTALL_MARKER).exists());
    assert_eq!(read(&home.join("bin/nanosb-runtime")), "helper-old");
    assert!(
        !home.join("bin/.gvproxy.staging-999999").exists(),
        "leftover temp file cleaned"
    );
}

#[test]
fn a_newer_app_rolls_back_an_older_apps_interrupted_update_then_installs() {
    // The marker names 0.3.5; this app bundles 0.4.0: undo, then update.
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let home = tmp.path().join("home");
    crashed_mid_update(&home);
    std::fs::write(
        home.join(INSTALL_MARKER),
        r#"{"version":"0.3.5","files":["libs/libkrunfw.5.dylib"]}"#,
    )
    .unwrap();
    let lib = home.join("libs/libkrunfw.5.dylib");
    let Outcome::Installed(done) =
        install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap()
    else {
        panic!("updated")
    };
    assert_eq!(read(&lib), "fw-new");
    // `.prev` is the true original, from before either install.
    assert_eq!(read(&prev_of(&lib)), "fw-old");
    done.rollback().unwrap();
    assert_eq!(read(&lib), "fw-old");
}

#[test]
fn a_crash_between_the_two_renames_is_healed() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let home = tmp.path().join("home");
    installed(&home, Some("0.3.1"));
    let gv = home.join("bin/gvproxy");
    std::fs::rename(&gv, prev_of(&gv)).unwrap();
    let Outcome::Installed(done) =
        install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap()
    else {
        panic!("finished")
    };
    assert_eq!(read(&gv), "gvproxy-new");
    done.rollback().unwrap();
    assert_eq!(read(&gv), "gvproxy-old");
}

#[test]
fn without_a_bundle_an_interrupted_update_is_undone() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    assert!(!roll_back_interrupted(&home).unwrap());
    crashed_mid_update(&home);
    assert!(roll_back_interrupted(&home).unwrap());
    assert_eq!(read(&home.join("libs/libkrunfw.5.dylib")), "fw-old");
    assert!(!home.join(INSTALL_MARKER).exists());
}

#[test]
fn a_deferred_update_does_not_read_the_installed_files() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let home = tmp.path().join("home");
    installed(&home, Some("0.3.1"));
    // A different size, and unreadable: comparing contents would fail.
    let lib = home.join("libs/libkrunfw.5.dylib");
    std::fs::write(&lib, "fw-older").unwrap();
    std::fs::set_permissions(&lib, std::fs::Permissions::from_mode(0o000)).unwrap();
    let out = install(&b, &home, Mode::Update, &env(&|| 1, &|_| None));
    std::fs::set_permissions(&lib, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(out.unwrap(), Outcome::Deferred { running: 1, .. }));
}

#[test]
fn an_explicit_restart_installs_while_sandboxes_run() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let home = tmp.path().join("home");
    installed(&home, Some("0.3.1"));
    assert!(matches!(
        install(&b, &home, Mode::Restart, &env(&|| 3, &|_| None)).unwrap(),
        Outcome::Installed(_)
    ));
    assert_eq!(read(&home.join("libs/libkrunfw.5.dylib")), "fw-new");
}
