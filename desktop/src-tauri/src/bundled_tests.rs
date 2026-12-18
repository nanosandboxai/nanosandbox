//! Tests for `bundled` (install / update / repair of the bundled runtime).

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
        layout: Layout::Unix,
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
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(home.join("guest-bin/exec-agent"))
            .unwrap()
            .permissions()
            .mode();
        assert_ne!(mode & 0o111, 0, "exec-agent stays executable");
    }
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
    assert!(staged.is_empty(), "no file of another version beside it");
    assert!(!home.join("guest-bin/exec-agent").exists());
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

/// Windows: the installed helper replaced by a link (a junction here, no
/// privilege needed; a file symlink too where this user may create one) is
/// left alone, even by Repair, which restores the other files.
#[cfg(windows)]
#[test]
fn a_linked_helper_is_left_alone_even_by_repair_on_windows() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let home = tmp.path().join("home");
    let helper = home.join("bin/nanosb-runtime");
    let mine = tmp.path().join("dev build é");
    std::fs::create_dir_all(&mine).unwrap();
    std::fs::write(mine.join("nanosb-runtime"), "my-build").unwrap();
    for use_file_link in [false, true] {
        let _ = std::fs::remove_dir_all(&home);
        installed(&home, Some("0.1.0"));
        std::fs::remove_file(&helper).unwrap();
        // A file symlink where this user may create one, else a junction.
        if !(use_file_link && crate::test_links::file_link(&mine.join("nanosb-runtime"), &helper)) {
            crate::test_links::junction(&mine, &helper);
        }
        let Outcome::Kept { reason, .. } =
            install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap()
        else {
            panic!("kept")
        };
        assert!(reason.contains("is a symbolic link"), "{reason}");
        assert_eq!(read(&home.join("libs/libkrunfw.5.dylib")), "fw-old");
        let Outcome::Installed(done) =
            install(&b, &home, Mode::Repair, &env(&|| 0, &|_| None)).unwrap()
        else {
            panic!("repair")
        };
        assert!(!done.replaced.contains(&helper));
        assert!(std::fs::symlink_metadata(&helper)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(!prev_of(&helper).exists());
        assert_eq!(read(&mine.join("nanosb-runtime")), "my-build");
        assert_eq!(read(&home.join("libs/libkrunfw.5.dylib")), "fw-new");
        // Remove the link itself, never what it points to.
        if std::fs::remove_dir(&helper).is_err() {
            std::fs::remove_file(&helper).unwrap();
        }
    }
}

#[cfg(unix)]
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
        let want = if v == "0.4.0" {
            // The same version: the missing file completes the same set.
            vec![home.join("guest-bin/exec-agent")]
        } else {
            // Another version: nothing of the bundle goes beside it.
            vec![]
        };
        assert_eq!(out, Outcome::UpToDate { staged: want }, "installed {v}");
        assert_eq!(read(&home.join("bin/nanosb-runtime")), "helper-old");
        assert_eq!(read(&home.join("libs/libkrunfw.5.dylib")), "fw-old");
    }
}

/// A bundle whose helper reports no version still fills an empty home.
#[test]
fn an_unversioned_bundle_installs_into_an_empty_home() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), None);
    let home = tmp.path().join("home");
    let Outcome::UpToDate { staged } =
        install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap()
    else {
        panic!("staged")
    };
    assert_eq!(staged.len(), 5);
    assert_eq!(read(&home.join("bin/nanosb-runtime")), "helper-new");
    assert_eq!(set_problem(&home), None);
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
            staged: vec![],
        }
    );
    assert!(
        !home.join("entitlements.plist").exists(),
        "no file of the newer version beside the older ones"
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
        layout: Layout::HOST,
    };
    let out = install(&none, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap();
    assert_eq!(out, Outcome::UpToDate { staged: vec![] });
    for d in ["bin", "libs", "guest-bin"] {
        assert!(!home.join(d).exists(), "{d}");
    }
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

#[cfg(unix)]
#[test]
fn a_deferred_update_does_not_read_the_installed_files() {
    use std::os::unix::fs::PermissionsExt;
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

/// An explicit Restart runtime waits for sandboxes too (never an update
/// while one runs); with none running it installs.
#[test]
fn an_explicit_restart_waits_while_sandboxes_run_too() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let home = tmp.path().join("home");
    installed(&home, Some("0.3.1"));
    assert!(matches!(
        install(&b, &home, Mode::Restart, &env(&|| 3, &|_| None)).unwrap(),
        Outcome::Deferred { running: 3, .. }
    ));
    assert_eq!(read(&home.join("libs/libkrunfw.5.dylib")), "fw-old");
    assert!(matches!(
        install(&b, &home, Mode::Restart, &env(&|| 0, &|_| None)).unwrap(),
        Outcome::Installed(_)
    ));
    assert_eq!(read(&home.join("libs/libkrunfw.5.dylib")), "fw-new");
}

/// A Windows bundle: `.exe` sidecars, the support files under the
/// resources' `bin/`, in a folder with spaces and non-ASCII characters.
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
    std::fs::write(app.join("nanosb-runtime.version"), "0.4.0").unwrap();
    Bundle {
        helper: app.join("nanosb-runtime.exe"),
        sidecar_dir: app,
        resources: res,
        layout: Layout::Windows,
    }
}

#[test]
fn the_windows_layout_installs_everything_beside_the_helper() {
    let tmp = tempfile::tempdir().unwrap();
    let b = windows_bundle(tmp.path());
    let home = tmp.path().join("Users").join("é x").join(".nanosandbox");
    let bin = home.join("bin");
    let files: Vec<PathBuf> = b.files(&home).into_iter().map(|(_, d)| d).collect();
    assert_eq!(
        files,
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
    let Outcome::UpToDate { staged } =
        install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap()
    else {
        panic!("staged into an empty home")
    };
    assert_eq!(staged, files);
    assert_eq!(read(&bin.join("nanosb-runtime.exe")), "helper-new");
    assert_eq!(read(&bin.join("libkrunfw.dll")), "libkrunfw.dll-new");
    assert_eq!(b.installed_helper(&home), bin.join("nanosb-runtime.exe"));
}

#[test]
fn the_windows_layout_updates_and_keeps_prev_until_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let b = windows_bundle(tmp.path());
    let home = tmp.path().join("home");
    let bin = home.join("bin");
    write(&bin.join("nanosb-runtime.exe"), "helper-old", 0o755);
    write(&bin.join("krun.dll"), "krun-old", 0o644);
    std::fs::write(bin.join("nanosb-runtime.version"), "0.3.0").unwrap();
    let Outcome::Installed(done) =
        install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap()
    else {
        panic!("installed")
    };
    assert_eq!(read(&prev_of(&bin.join("krun.dll"))), "krun-old");
    assert_eq!(read(&bin.join("krun.dll")), "krun.dll-new");
    done.commit().unwrap();
    assert!(!prev_of(&bin.join("krun.dll")).exists());
    assert!(!prev_of(&bin.join("nanosb-runtime.exe")).exists());
}

/// Windows: the old helper is still running when the update commits (a
/// program's image can be renamed but not deleted). Its `.prev` is moved
/// aside under a staging name, left while in use, and removed by a later
/// clean-up once the program has exited.
#[cfg(windows)]
#[test]
fn a_prev_still_in_use_is_set_aside_and_removed_later_on_windows() {
    let tmp = tempfile::tempdir().unwrap();
    let b = windows_bundle(tmp.path());
    let home = tmp.path().join("home é");
    let bin = home.join("bin");
    let helper = bin.join("nanosb-runtime.exe");
    std::fs::create_dir_all(&bin).unwrap();
    // A real program stands in for the running old helper.
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    std::fs::copy(
        std::path::Path::new(&system).join(r"System32\PING.EXE"),
        &helper,
    )
    .unwrap();
    std::fs::write(bin.join("nanosb-runtime.version"), "0.3.0").unwrap();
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
    let Outcome::Installed(done) =
        install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap()
    else {
        panic!("installed")
    };
    assert_eq!(read(&helper), "helper-new");
    assert!(prev_of(&helper).exists(), "the running image was renamed");
    let staged = |bin: &Path| -> Vec<String> {
        std::fs::read_dir(bin)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".nanosb-runtime.exe.staging-"))
            .collect()
    };
    done.commit().unwrap();
    assert!(!prev_of(&helper).exists(), "moved out of the way");
    assert_eq!(staged(&bin).len(), 1, "set aside while in use");
    // Still in use: left for later, not an error.
    clean_staging(&home).unwrap();
    assert_eq!(staged(&bin).len(), 1);
    drop(guard);
    // Once the program has exited, a later clean-up removes it.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        clean_staging(&home).unwrap();
        if staged(&bin).is_empty() {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{:?}", staged(&bin));
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Every file lands through `replace_file`: no temp file is left, and the
/// replaced file's old contents are only in `.prev`.
#[test]
fn an_update_leaves_no_temp_files() {
    let tmp = tempfile::tempdir().unwrap();
    let b = windows_bundle(tmp.path());
    let home = tmp.path().join("home");
    let bin = home.join("bin");
    write(&bin.join("nanosb-runtime.exe"), "helper-old", 0o755);
    std::fs::write(bin.join("nanosb-runtime.version"), "0.3.0").unwrap();
    let Outcome::Installed(done) =
        install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap()
    else {
        panic!("installed")
    };
    done.commit().unwrap();
    let names: Vec<String> = std::fs::read_dir(&bin)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("staging") || n.ends_with(".tmp") || n.ends_with(PREV_SUFFIX))
        .collect();
    assert!(names.is_empty(), "{names:?}");
    assert!(!home.join(INSTALL_MARKER).exists());
    assert!(staged_by_app(&home, &bin.join("krun.dll")));
}

/// Windows: the new helper started but never answered and still runs when
/// the update is rolled back. It cannot be overwritten, so it is renamed
/// aside and the previous helper is put back; a later clean-up removes it.
#[cfg(windows)]
#[test]
fn a_rollback_puts_the_previous_helper_back_over_a_running_new_one_on_windows() {
    let tmp = tempfile::tempdir().unwrap();
    let b = windows_bundle(tmp.path());
    // The bundled helper is a real program (it runs once installed).
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    std::fs::copy(
        std::path::Path::new(&system).join(r"System32\PING.EXE"),
        &b.helper,
    )
    .unwrap();
    let home = tmp.path().join("home é");
    let bin = home.join("bin");
    let helper = bin.join("nanosb-runtime.exe");
    write(&helper, "helper-old", 0o755);
    std::fs::write(bin.join("nanosb-runtime.version"), "0.3.0").unwrap();
    let Outcome::Installed(done) =
        install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap()
    else {
        panic!("installed")
    };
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
    done.rollback().unwrap();
    assert_eq!(read(&helper), "helper-old", "the previous helper is back");
    assert!(!prev_of(&helper).exists());
    assert!(!home.join(INSTALL_MARKER).exists());
    let aside = |bin: &Path| -> usize {
        std::fs::read_dir(bin)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".nanosb-runtime.exe.staging-")
            })
            .count()
    };
    assert_eq!(aside(&bin), 1, "the running new helper, set aside");
    drop(guard);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        clean_staging(&home).unwrap();
        if aside(&bin) == 0 {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// A commit cut short after its first `.prev` went, followed by a start
/// that fails: the next launch finishes the commit (the new set stays
/// whole), it never puts back the `.prev` files that remain.
#[test]
fn a_commit_cut_short_is_finished_never_rolled_back() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let home = tmp.path().join("home");
    installed(&home, Some("0.3.1"));
    let Outcome::Installed(done) =
        install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap()
    else {
        panic!("installed")
    };
    // What `commit` does up to the crash: the committed marker, then the
    // first `.prev` deleted.
    write_marker(&home, done.version.clone(), &done.replaced, true).unwrap();
    std::fs::remove_file(prev_of(&done.replaced[0])).unwrap();
    // A launch without a bundle (or a failed start) would roll back.
    assert!(
        !roll_back_interrupted(&home).unwrap(),
        "finished, not undone"
    );
    for f in &done.replaced {
        assert!(!prev_of(f).exists(), "{}", f.display());
    }
    assert_eq!(read(&home.join("bin/nanosb-runtime")), "helper-new");
    assert_eq!(read(&home.join("libs/libkrunfw.5.dylib")), "fw-new");
    assert!(!home.join(INSTALL_MARKER).exists());
    // And an install finishes it the same way.
    installed(&home, Some("0.3.1"));
    let Outcome::Installed(done) =
        install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap()
    else {
        panic!("installed")
    };
    write_marker(&home, done.version.clone(), &done.replaced, true).unwrap();
    std::fs::remove_file(prev_of(&done.replaced[0])).unwrap();
    install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap();
    assert_eq!(read(&home.join("libs/libkrunfw.5.dylib")), "fw-new");
    assert!(done.replaced.iter().all(|f| !prev_of(f).exists()));
}

/// One install at a time per `$NANOSB_HOME`: a second one fails at once
/// with `WouldBlock`; commit and rollback wait for the lock.
#[test]
fn a_second_install_into_the_same_home_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let home = tmp.path().join("home");
    installed(&home, Some("0.3.1"));
    let held = lock_install(&home, true).unwrap();
    let e = install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::WouldBlock);
    assert!(e.to_string().contains("another install"), "{e}");
    assert_eq!(read(&home.join("bin/nanosb-runtime")), "helper-old");
    drop(held);
    let Outcome::Installed(done) =
        install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap()
    else {
        panic!("installed")
    };
    let held = lock_install(&home, true).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let d2 = done.clone();
    let t = std::thread::spawn(move || {
        d2.commit().unwrap();
        tx.send(()).unwrap();
    });
    assert!(rx
        .recv_timeout(std::time::Duration::from_millis(300))
        .is_err());
    drop(held);
    rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    t.join().unwrap();
}

/// A sandbox that starts between the first count and the swap: the count
/// under the locks defers the update, nothing changed, no temp file left.
#[test]
fn the_sandbox_count_is_taken_again_under_the_locks() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let home = tmp.path().join("home");
    installed(&home, Some("0.3.1"));
    let calls = std::cell::Cell::new(0);
    let running = || {
        calls.set(calls.get() + 1);
        usize::from(calls.get() > 1)
    };
    let out = install(&b, &home, Mode::Update, &env(&running, &|_| None)).unwrap();
    assert!(
        matches!(out, Outcome::Deferred { running: 1, .. }),
        "{out:?}"
    );
    assert_eq!(calls.get(), 2);
    assert_eq!(read(&home.join("bin/nanosb-runtime")), "helper-old");
    assert_eq!(read(&home.join("libs/libkrunfw.5.dylib")), "fw-old");
    for d in ["bin", "libs", "guest-bin"] {
        let left: Vec<_> = std::fs::read_dir(home.join(d))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains("staging") || n.ends_with(PREV_SUFFIX))
            .collect();
        assert!(left.is_empty(), "{d}: {left:?}");
    }
    assert!(!home.join(INSTALL_MARKER).exists());
}

/// Windows layout: a sandbox start holds the swap lock shared while it
/// loads the support files. The install copies its temp files meanwhile
/// but swaps nothing until the start lets go; a start that comes during
/// the swap waits for it and then reads the new set.
#[test]
fn a_start_during_a_swap_waits_and_gets_the_new_set() {
    let tmp = tempfile::tempdir().unwrap();
    let b = windows_bundle(tmp.path());
    let home = tmp.path().join("home");
    let bin = home.join("bin");
    write(&bin.join("nanosb-runtime.exe"), "helper-old", 0o755);
    write(&bin.join("krun.dll"), "krun-old", 0o644);
    std::fs::write(bin.join("nanosb-runtime.version"), "0.3.0").unwrap();
    let lock = bin.join(nanosb_protocol::RUNTIME_SWAP_LOCK_FILE);
    let starting = nanosb_platform::sys::lock_shared(&lock).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let (b2, h2) = (b.clone(), home.clone());
    let installer = std::thread::spawn(move || {
        let out = install(&b2, &h2, Mode::Update, &env(&|| 0, &|_| None)).unwrap();
        tx.send(()).unwrap();
        out
    });
    assert!(
        rx.recv_timeout(std::time::Duration::from_millis(400))
            .is_err(),
        "the swap waits for the start"
    );
    assert_eq!(
        read(&bin.join("krun.dll")),
        "krun-old",
        "nothing swapped yet"
    );
    assert_eq!(read(&bin.join("nanosb-runtime.exe")), "helper-old");
    // The start is done loading: the swap goes ahead.
    drop(starting);
    rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    let Outcome::Installed(done) = installer.join().unwrap() else {
        panic!("installed")
    };
    // The next start (shared lock, as the runtime takes it) reads one set.
    let _next = nanosb_platform::sys::lock_shared(&lock).unwrap();
    assert_eq!(read(&bin.join("krun.dll")), "krun.dll-new");
    assert_eq!(read(&bin.join("nanosb-runtime.exe")), "helper-new");
    assert_eq!(read(&bin.join("libkrunfw.dll")), "libkrunfw.dll-new");
    drop(_next);
    done.commit().unwrap();
}

/// The set stamp: whole after an install; a support file from elsewhere
/// beside the installed helper is a mixed set; a helper replaced by
/// another installer makes the stamp moot; a rollback brings back the old
/// set's stamp.
#[test]
fn the_set_stamp_reports_a_mixed_set() {
    let tmp = tempfile::tempdir().unwrap();
    let b = windows_bundle(tmp.path());
    let home = tmp.path().join("home");
    let bin = home.join("bin");
    install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap();
    assert!(home.join(SET_STAMP).is_file());
    assert_eq!(set_problem(&home), None);
    std::fs::write(bin.join("krun.dll"), "krun-other-version").unwrap();
    let p = set_problem(&home).expect("mixed");
    assert!(
        p.contains("mix of two versions")
            && p.contains(&bin.join("krun.dll").display().to_string()),
        "the path as this platform writes it: {p}"
    );
    // Another installer replaced the helper too: not the app's set now.
    std::fs::write(bin.join("nanosb-runtime.exe"), "helper-from-install-script").unwrap();
    assert_eq!(set_problem(&home), None);

    // Rollback: the stamp of the set that is back.
    let home2 = tmp.path().join("home2");
    install(&b, &home2, Mode::Update, &env(&|| 0, &|_| None)).unwrap();
    let before = std::fs::read_to_string(home2.join(SET_STAMP)).unwrap();
    let b2 = {
        let root = tmp.path().join("v5");
        let b2 = windows_bundle(&root);
        std::fs::write(b2.resources.join("bin/krun.dll"), "krun-v5").unwrap();
        std::fs::write(b2.helper.with_extension("version"), "0.5.0").unwrap();
        std::fs::write(&b2.helper, "helper-v5").unwrap();
        b2
    };
    let Outcome::Installed(done) =
        install(&b2, &home2, Mode::Update, &env(&|| 0, &|_| None)).unwrap()
    else {
        panic!("installed")
    };
    assert_ne!(
        std::fs::read_to_string(home2.join(SET_STAMP)).unwrap(),
        before
    );
    done.rollback().unwrap();
    assert_eq!(
        std::fs::read_to_string(home2.join(SET_STAMP)).unwrap(),
        before
    );
    assert_eq!(set_problem(&home2), None);
}

/// Only the allow-listed support files are installed (a stray file in the
/// staged resources is not); a bundle that lacks a required one says so.
#[test]
fn the_windows_layout_installs_only_its_files_and_names_missing_ones() {
    let tmp = tempfile::tempdir().unwrap();
    let b = windows_bundle(tmp.path());
    write(&b.resources.join("bin/README.txt"), "stray", 0o644);
    write(&b.resources.join("bin/krun.dll~"), "backup", 0o644);
    let home = tmp.path().join("home");
    let names: Vec<String> = b
        .files(&home)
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

/// Another version installed: the bundle's netfilter marker is not put
/// beside that version's libkrunfw (it would claim a firmware feature).
#[test]
fn no_file_goes_beside_another_installed_version() {
    let tmp = tempfile::tempdir().unwrap();
    let b = windows_bundle(tmp.path());
    let home = tmp.path().join("home");
    let bin = home.join("bin");
    write(&bin.join("nanosb-runtime.exe"), "helper-newer", 0o755);
    write(&bin.join("libkrunfw.dll"), "fw-newer", 0o644);
    std::fs::write(bin.join("nanosb-runtime.version"), "0.5.0").unwrap();
    let out = install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap();
    assert_eq!(out, Outcome::UpToDate { staged: vec![] });
    assert!(!bin.join("libkrunfw.docker-netfilter").exists());
}

/// A read-only source (some packagers ship files that way) still installs.
#[test]
fn a_read_only_bundled_file_installs() {
    let tmp = tempfile::tempdir().unwrap();
    let b = bundle(tmp.path(), Some("0.4.0"));
    let src = b.resources.join("guest-bin/exec-agent");
    let mut perms = std::fs::metadata(&src).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&src, perms).unwrap();
    let home = tmp.path().join("home");
    let out = install(&b, &home, Mode::Update, &env(&|| 0, &|_| None));
    assert!(out.is_ok(), "{out:?}");
    assert_eq!(read(&home.join("guest-bin/exec-agent")), "agent-new");
    // Writable again for the temp dir's clean-up.
    let mut perms = std::fs::metadata(&src).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    std::fs::set_permissions(&src, perms).unwrap();
}

/// Windows: a support DLL loaded by a running process is renamed under it
/// by the update; at commit it cannot be deleted, so it is set aside and
/// removed by the next install once the process has exited.
#[cfg(windows)]
#[test]
fn a_loaded_dll_is_renamed_set_aside_and_removed_later_on_windows() {
    let tmp = tempfile::tempdir().unwrap();
    let b = windows_bundle(tmp.path());
    let home = tmp.path().join("home é");
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    // A real DLL, loaded by another process (a running supervisor's role).
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let dll = bin.join("krun.dll");
    std::fs::copy(Path::new(&system).join(r"System32\version.dll"), &dll).unwrap();
    write(&bin.join("nanosb-runtime.exe"), "helper-old", 0o755);
    std::fs::write(bin.join("nanosb-runtime.version"), "0.3.0").unwrap();
    let ready = tmp.path().join("loaded");
    let script = format!(
        "Add-Type -Namespace W -Name K -MemberDefinition '[DllImport(\"kernel32\", CharSet=CharSet.Unicode)] public static extern IntPtr LoadLibraryW(string p);'; \
         if ([W.K]::LoadLibraryW('{}') -eq [IntPtr]::Zero) {{ exit 3 }}; \
         Set-Content -Path '{}' -Value ok; Start-Sleep -Seconds 120",
        dll.display(),
        ready.display()
    );
    let mut holder = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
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
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !ready.exists() {
        assert!(std::time::Instant::now() < deadline, "the DLL never loaded");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let guard = Kill(&mut holder);
    assert!(
        std::fs::remove_file(&dll).is_err(),
        "a loaded DLL cannot be deleted"
    );
    let Outcome::Installed(done) =
        install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap()
    else {
        panic!("installed")
    };
    assert_eq!(read(&dll), "krun.dll-new", "renamed under the process");
    done.commit().unwrap();
    let aside = |bin: &Path| -> usize {
        std::fs::read_dir(bin)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".krun.dll.staging-")
            })
            .count()
    };
    assert!(!prev_of(&dll).exists());
    assert_eq!(aside(&bin), 1, "set aside while loaded");
    drop(guard);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        // The next install's clean-up.
        install(&b, &home, Mode::Update, &env(&|| 0, &|_| None)).unwrap();
        if aside(&bin) == 0 {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}
