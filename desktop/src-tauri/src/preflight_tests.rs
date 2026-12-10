//! Tests for `preflight` (fake host, temp dirs).

use super::*;
use std::cell::{Cell, RefCell};
use std::os::unix::fs::PermissionsExt;

struct FakeHost {
    macos: bool,
    signed: Cell<Option<bool>>,
    resign_works: bool,
    resigned: RefCell<Vec<(PathBuf, PathBuf)>>,
    free: Option<u64>,
}

impl Default for FakeHost {
    fn default() -> Self {
        Self {
            macos: true,
            signed: Cell::new(Some(true)),
            resign_works: true,
            resigned: RefCell::new(Vec::new()),
            free: Some(100 * 1024 * 1024 * 1024),
        }
    }
}

impl Host for FakeHost {
    fn needs_entitlement(&self) -> bool {
        self.macos
    }
    fn has_hypervisor_entitlement(&self, _exe: &Path) -> Option<bool> {
        self.signed.get()
    }
    fn resign(&self, exe: &Path, entitlements: &Path) -> std::io::Result<()> {
        self.resigned
            .borrow_mut()
            .push((exe.to_path_buf(), entitlements.to_path_buf()));
        if self.resign_works {
            self.signed.set(Some(true));
            Ok(())
        } else {
            Err(std::io::Error::other("codesign exit status: 1"))
        }
    }
    fn free_bytes(&self, _path: &Path) -> Option<u64> {
        self.free
    }
}

fn write(path: &Path, bytes: &[u8], mode: u32) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// A complete, healthy `$NANOSB_HOME`; returns the helper path.
fn healthy(home: &Path) -> PathBuf {
    let exe = home.join("bin/nanosb-runtime");
    write(&exe, b"#!/bin/sh\n", 0o755);
    write(&home.join("bin/gvproxy"), b"#!/bin/sh\n", 0o755);
    write(
        &home.join("libs/libkrunfw.5.dylib"),
        &[0xcf, 0xfa, 0xed, 0xfe, 0, 0],
        0o644,
    );
    write(&home.join("entitlements.plist"), b"<plist/>", 0o644);
    exe
}

fn none() -> Search {
    Search::default()
}

#[test]
fn a_healthy_home_passes() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = healthy(tmp.path());
    assert_eq!(
        run(&exe, tmp.path(), &none(), &FakeHost::default()),
        Report::default()
    );
}

#[test]
fn an_unsigned_installed_helper_is_resigned_with_the_entitlements() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = healthy(tmp.path());
    let host = FakeHost {
        signed: Cell::new(Some(false)),
        ..FakeHost::default()
    };
    let r = run(&exe, tmp.path(), &none(), &host);
    assert!(r.warnings.is_empty(), "{r:?}");
    assert_eq!(
        host.resigned.borrow().as_slice(),
        &[(exe.clone(), tmp.path().join("entitlements.plist"))]
    );
    assert_eq!(r.fixed.len(), 1);
    assert!(r.fixed[0].starts_with("Re-signed "), "{:?}", r.fixed);
}

#[test]
fn a_helper_outside_nanosb_home_is_reported_never_resigned() {
    let tmp = tempfile::tempdir().unwrap();
    healthy(tmp.path());
    let other = tmp.path().join("elsewhere/nanosb-runtime");
    write(&other, b"#!/bin/sh\n", 0o755);
    let host = FakeHost {
        signed: Cell::new(Some(false)),
        ..FakeHost::default()
    };
    let r = run(&other, tmp.path(), &none(), &host);
    assert!(host.resigned.borrow().is_empty());
    assert_eq!(r.warnings.len(), 1);
    assert!(r.warnings[0].problem.contains("hypervisor entitlement"));
    assert!(r.warnings[0]
        .fix
        .starts_with("Re-sign it: codesign --force --sign - --entitlements"));
}

#[test]
fn a_failed_resign_is_a_warning_with_repair() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = healthy(tmp.path());
    let host = FakeHost {
        signed: Cell::new(Some(false)),
        resign_works: false,
        ..FakeHost::default()
    };
    let r = run(&exe, tmp.path(), &none(), &host);
    assert_eq!(r.warnings.len(), 1, "{r:?}");
    assert_eq!(r.warnings[0].fix, REPAIR);
}

#[test]
fn linux_skips_the_entitlement_check() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = healthy(tmp.path());
    let host = FakeHost {
        macos: false,
        signed: Cell::new(Some(false)),
        ..FakeHost::default()
    };
    assert_eq!(run(&exe, tmp.path(), &none(), &host), Report::default());
}

#[test]
fn missing_or_damaged_libkrunfw_is_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = healthy(tmp.path());
    let lib = tmp.path().join("libs/libkrunfw.5.dylib");
    std::fs::write(&lib, b"oops").unwrap();
    let r = run(&exe, tmp.path(), &none(), &FakeHost::default());
    assert_eq!(r.warnings.len(), 1);
    assert!(r.warnings[0].problem.contains("is damaged"), "{r:?}");

    std::fs::remove_file(&lib).unwrap();
    let r = run(&exe, tmp.path(), &none(), &FakeHost::default());
    assert_eq!(
        r.warnings,
        vec![Problem::new(
            "libkrunfw is missing, so sandboxes cannot start.",
            REPAIR
        )]
    );
    // Found in another place the runtime searches: fine.
    let sys = tmp.path().join("sys");
    write(&sys.join("libkrunfw.so.5"), b"\x7fELF....", 0o644);
    let search = Search {
        lib_dirs: vec![sys],
        bin_dirs: vec![],
    };
    assert!(run(&exe, tmp.path(), &search, &FakeHost::default())
        .warnings
        .is_empty());
}

#[test]
fn gvproxy_gets_its_exec_bits_back_or_is_reported_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = healthy(tmp.path());
    let gv = tmp.path().join("bin/gvproxy");
    std::fs::set_permissions(&gv, std::fs::Permissions::from_mode(0o644)).unwrap();
    let r = run(&exe, tmp.path(), &none(), &FakeHost::default());
    assert!(r.warnings.is_empty());
    assert_eq!(r.fixed, vec![format!("Made {} executable.", gv.display())]);
    assert_ne!(
        std::fs::metadata(&gv).unwrap().permissions().mode() & 0o111,
        0
    );

    std::fs::remove_file(&gv).unwrap();
    let r = run(&exe, tmp.path(), &none(), &FakeHost::default());
    assert_eq!(r.warnings.len(), 1);
    assert!(r.warnings[0].problem.starts_with("gvproxy is missing"));
    let path = tmp.path().join("path");
    write(&path.join("gvproxy"), b"#!/bin/sh\n", 0o755);
    let search = Search::real(Some(path.as_os_str()));
    assert!(search.bin_dirs[0] == path);
    let r = run(
        &exe,
        tmp.path(),
        &Search {
            lib_dirs: vec![],
            bin_dirs: vec![path],
        },
        &FakeHost::default(),
    );
    assert!(r.warnings.is_empty());
}

#[test]
fn a_full_disk_stops_the_start_a_low_one_warns() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = healthy(tmp.path());
    let host = FakeHost {
        free: Some(10 * 1024 * 1024),
        ..FakeHost::default()
    };
    let r = run(&exe, tmp.path(), &none(), &host);
    let fatal = r.fatal.expect("fatal");
    assert!(fatal.problem.contains("is full (10 MB free)"), "{fatal:?}");
    assert_eq!(fatal.fix, "Free up disk space, then restart the runtime.");

    let host = FakeHost {
        free: Some(500 * 1024 * 1024),
        ..FakeHost::default()
    };
    let r = run(&exe, tmp.path(), &none(), &host);
    assert!(r.fatal.is_none());
    assert!(r.warnings[0].problem.starts_with("Only 500 MB free"));
}

#[test]
fn real_free_bytes_reads_the_nearest_existing_dir() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(free_bytes(&tmp.path().join("not/yet/created")).is_some_and(|b| b > 0));
}

#[test]
fn loadable_magic() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("x");
    for (bytes, ok) in [
        (&[0xcfu8, 0xfa, 0xed, 0xfe][..], true),
        (&[0xca, 0xfe, 0xba, 0xbe][..], true),
        (&[0x7f, b'E', b'L', b'F'][..], true),
        (&b"#!/b"[..], false),
        (&[0u8][..], false),
    ] {
        std::fs::write(&p, bytes).unwrap();
        assert_eq!(looks_loadable(&p), ok, "{bytes:?}");
    }
}
