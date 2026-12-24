//! Tests for `preflight` (fake host, temp dirs).

use super::*;
use std::cell::{Cell, RefCell};
#[cfg(unix)]
use std::ffi::OsStr;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

struct FakeHost {
    macos: bool,
    signed: Cell<Option<bool>>,
    resign_works: bool,
    resigned: RefCell<Vec<(PathBuf, PathBuf)>>,
    free: Option<u64>,
    kvm: Kvm,
}

impl Default for FakeHost {
    fn default() -> Self {
        Self {
            macos: true,
            signed: Cell::new(Some(true)),
            resign_works: true,
            resigned: RefCell::new(Vec::new()),
            free: Some(100 * 1024 * 1024 * 1024),
            kvm: Kvm::NotNeeded,
        }
    }
}

impl Host for FakeHost {
    fn kvm(&self) -> Kvm {
        self.kvm
    }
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
    #[cfg(unix)]
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    #[cfg(windows)]
    let _ = mode;
}

/// A complete, healthy runtime folder (the layout of `$NANOSB_HOME` and of
/// the app's version folder alike); returns the helper path.
fn healthy(home: &Path) -> PathBuf {
    let exe = home.join("bin/nanosb-runtime");
    write(&exe, b"#!/bin/sh\n", 0o755);
    write(&home.join("bin/gvproxy"), b"#!/bin/sh\n", 0o755);
    write(
        &home.join("libs").join(LIBKRUNFW),
        &[0xcf, 0xfa, 0xed, 0xfe, 0, 0],
        0o644,
    );
    write(&home.join("guest-bin/exec-agent"), b"\x7fELF....", 0o755);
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
        run(&exe, tmp.path(), Some(tmp.path()), &FakeHost::default()),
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
    let r = run(&exe, tmp.path(), Some(tmp.path()), &host);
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
    let r = run(&other, tmp.path(), Some(tmp.path()), &host);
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
    let r = run(&exe, tmp.path(), Some(tmp.path()), &host);
    assert_eq!(r.warnings.len(), 1, "{r:?}");
    assert_eq!(r.warnings[0].fix, FILES_FIX_REPAIR);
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
    assert_eq!(
        run(&exe, tmp.path(), Some(tmp.path()), &host),
        Report::default()
    );
}

#[cfg(unix)]
#[test]
fn gvproxy_gets_its_exec_bits_back() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = healthy(tmp.path());
    let gv = tmp.path().join("bin/gvproxy");
    std::fs::set_permissions(&gv, std::fs::Permissions::from_mode(0o644)).unwrap();
    let r = run(&exe, tmp.path(), Some(tmp.path()), &FakeHost::default());
    assert!(r.warnings.is_empty());
    assert_eq!(r.fixed, vec![format!("Made {} executable.", gv.display())]);
    assert_ne!(
        std::fs::metadata(&gv).unwrap().permissions().mode() & 0o111,
        0
    );
}

#[cfg(unix)]
#[test]
fn a_complete_home_has_every_runtime_file() {
    let tmp = tempfile::tempdir().unwrap();
    healthy(tmp.path());
    let files = runtime_files(tmp.path(), &none(), true);
    assert_eq!(files.problems, vec![]);
    assert_eq!(files.blocks(true), None);
    // The helper starts without them: they are never a start-up warning.
    std::fs::remove_dir_all(tmp.path().join("guest-bin")).unwrap();
    std::fs::remove_dir_all(tmp.path().join("libs")).unwrap();
    let exe = tmp.path().join("bin/nanosb-runtime");
    assert_eq!(
        run(&exe, tmp.path(), Some(tmp.path()), &FakeHost::default()),
        Report::default()
    );
}

/// Task 53: the dev app's `$NANOSB_HOME` held only `bin/nanosb-runtime`.
#[cfg(unix)]
#[test]
fn a_home_with_only_the_helper_names_each_missing_file() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    write(&home.join("bin/nanosb-runtime"), b"#!/bin/sh\n", 0o755);
    let files = runtime_files(home, &none(), false);
    let reasons: Vec<_> = files.problems.iter().map(|p| p.reason.clone()).collect();
    assert_eq!(
        reasons,
        vec![
            format!(
                "The runtime files are incomplete: exec-agent is missing from {}.",
                home.join("guest-bin").display()
            ),
            format!(
                "The runtime files are incomplete: libkrunfw ({LIBKRUNFW}) is missing from {}.",
                home.join("libs").display()
            ),
            format!(
                "gvproxy is missing from {} — sandboxes use simpler networking and may clash on ports.",
                home.join("bin").display()
            ),
        ]
    );
    // A missing gvproxy is a warning: the runtime falls back to simpler networking.
    assert_eq!(
        files.problems.iter().map(|p| p.warning).collect::<Vec<_>>(),
        [false, false, true]
    );
    assert_eq!(
        files
            .problems
            .iter()
            .map(|p| p.interactive_only)
            .collect::<Vec<_>>(),
        [true, false, false]
    );
    // A dev build has no bundle to repair from.
    assert_eq!(files.fix, FILES_FIX_COPY);
    assert!(!files.can_repair);
    assert_eq!(
        files.blocks(true).as_deref(),
        Some(format!("{} {FILES_FIX_COPY}", reasons[0]).as_str())
    );
    // A headless sandbox does not need the exec agent, but still libkrunfw.
    assert_eq!(
        files.blocks(false).as_deref(),
        Some(format!("{} {FILES_FIX_COPY}", reasons[1]).as_str())
    );
    // With a bundle: Repair installation.
    let files = runtime_files(home, &none(), true);
    assert_eq!(files.fix, FILES_FIX_REPAIR);
    assert!(files.can_repair);
}

#[cfg(unix)]
#[test]
fn only_the_exec_agent_missing_blocks_interactive_creates_only() {
    let tmp = tempfile::tempdir().unwrap();
    healthy(tmp.path());
    std::fs::remove_file(tmp.path().join("guest-bin/exec-agent")).unwrap();
    let files = runtime_files(tmp.path(), &none(), true);
    assert_eq!(files.problems.len(), 1);
    assert!(files.blocks(true).is_some());
    assert_eq!(files.blocks(false), None);
    // NANOSB_GUEST_BIN_DIR points the host elsewhere: looked for there.
    let other = tmp.path().join("other");
    write(&other.join("exec-agent"), b"\x7fELF....", 0o755);
    let search = Search {
        guest_bin: Some(other),
        ..none()
    };
    assert_eq!(runtime_files(tmp.path(), &search, true).problems, vec![]);
}

#[cfg(unix)]
#[test]
fn damaged_runtime_files_are_reported() {
    let tmp = tempfile::tempdir().unwrap();
    healthy(tmp.path());
    let lib = tmp.path().join("libs").join(LIBKRUNFW);
    let agent = tmp.path().join("guest-bin/exec-agent");
    let gv = tmp.path().join("bin/gvproxy");
    std::fs::write(&lib, b"oops").unwrap();
    std::fs::write(&agent, b"#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&gv, std::fs::Permissions::from_mode(0o644)).unwrap();
    let reasons: Vec<_> = runtime_files(tmp.path(), &none(), true)
        .problems
        .into_iter()
        .map(|p| p.reason)
        .collect();
    assert_eq!(
        reasons,
        vec![
            format!(
                "The runtime files are damaged: {} is not a Linux executable.",
                agent.display()
            ),
            format!(
                "The runtime files are damaged: {} is not a loadable library.",
                // The runtime's firmware folder is canonical.
                tmp.path()
                    .canonicalize()
                    .unwrap()
                    .join("libs")
                    .join(LIBKRUNFW)
                    .display()
            ),
            format!(
                "The runtime files are damaged: {} is not executable.",
                gv.display()
            ),
        ]
    );
}

#[cfg(unix)]
#[test]
fn runtime_files_found_where_the_runtime_also_looks_count() {
    let tmp = tempfile::tempdir().unwrap();
    healthy(tmp.path());
    std::fs::remove_dir_all(tmp.path().join("libs")).unwrap();
    std::fs::remove_file(tmp.path().join("bin/gvproxy")).unwrap();
    assert_eq!(runtime_files(tmp.path(), &none(), true).problems.len(), 2);
    // Only the exact name the runtime loads counts.
    let sys = tmp.path().join("sys");
    write(
        &sys.join("libkrunfw.dylib"),
        &[0xcf, 0xfa, 0xed, 0xfe],
        0o644,
    );
    let path = tmp.path().join("path");
    write(&path.join("gvproxy"), b"#!/bin/sh\n", 0o755);
    let search = Search {
        lib_dirs: vec![sys.clone()],
        ..Search::real(Some(path.as_os_str()), None)
    };
    assert_eq!(search.path_dirs, vec![path.clone()]);
    let files = runtime_files(tmp.path(), &search, true);
    assert_eq!(
        files
            .problems
            .iter()
            .map(|p| p.file.as_str())
            .collect::<Vec<_>>(),
        ["libkrunfw"]
    );
    write(&sys.join(LIBKRUNFW), b"\x7fELF....", 0o644);
    assert_eq!(runtime_files(tmp.path(), &search, true).problems, vec![]);
}

#[test]
fn a_full_disk_stops_the_start_a_low_one_warns() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = healthy(tmp.path());
    let host = FakeHost {
        free: Some(10 * 1024 * 1024),
        ..FakeHost::default()
    };
    let r = run(&exe, tmp.path(), Some(tmp.path()), &host);
    let fatal = r.fatal.expect("fatal");
    assert!(fatal.problem.contains("is full (10 MB free)"), "{fatal:?}");
    assert_eq!(fatal.fix, "Free up disk space, then restart the runtime.");

    let host = FakeHost {
        free: Some(500 * 1024 * 1024),
        ..FakeHost::default()
    };
    let r = run(&exe, tmp.path(), Some(tmp.path()), &host);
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

/// The runtime's firmware-folder cases (`runtime_config::firmware_dir_for`),
/// run against this mirror so the two can never drift.
#[cfg(unix)]
#[test]
fn the_firmware_folder_matches_the_runtime() {
    let cases: serde_json::Value = serde_json::from_str(include_str!(
        "../../../runtime/crates/runtime-config/tests/firmware-dir-cases.json"
    ))
    .unwrap();
    for case in cases.as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (nsb, home) = (root.join("nsb"), root.join("home"));
        for dir in case["dirs"].as_array().unwrap() {
            std::fs::create_dir_all(root.join(dir.as_str().unwrap())).unwrap();
        }
        for who in case["libs"].as_array().unwrap() {
            let libs = match who.as_str().unwrap() {
                "nsb" => nsb.join("libs"),
                _ => home.join(".nanosandbox/libs"),
            };
            write(&libs.join(LIBKRUNFW), b"lib", 0o644);
        }
        let nanosb_home: Option<std::ffi::OsString> = match case["nanosb_home"].as_str() {
            None => None,
            Some("relative") => Some("nsb".into()),
            Some("empty") => Some("".into()),
            Some(rel) => Some(root.join(rel).into_os_string()),
        };
        let home_env = case["home"].as_str().map(|_| home.clone().into_os_string());
        let want = match case["expect"].as_str() {
            None => None,
            Some("nanosb_home") => Some(nsb.join("libs")),
            Some("home") => Some(home.join(".nanosandbox/libs")),
            Some(other) => panic!("{name}: unknown expect {other}"),
        };
        assert_eq!(
            firmware_dir_for(nanosb_home.as_deref(), home_env.as_deref()),
            want,
            "{name}"
        );
        let want_root = case["install_root"].as_bool().unwrap().then(|| nsb.clone());
        assert_eq!(install_root(nanosb_home.as_deref()), want_root, "{name}");
    }
}

#[cfg(unix)]
#[test]
fn the_library_and_exec_agent_come_from_where_the_runtime_takes_them() {
    let tmp = tempfile::tempdir().unwrap();
    let nanosb_home = tmp.path().join("nsb");
    healthy(&nanosb_home);
    std::fs::remove_dir_all(nanosb_home.join("libs")).unwrap();
    let home = tmp.path().join("home");
    let search = Search {
        home: Some(home.clone()),
        ..none()
    };
    // Nowhere: reported missing from $NANOSB_HOME/libs.
    let files = runtime_files(&nanosb_home, &search, true);
    assert_eq!(files.problems.len(), 1, "{:?}", files.problems);
    assert_eq!(files.problems[0].file, "libkrunfw");
    let libs = nanosb_home.join("libs");
    assert!(
        files.problems[0]
            .reason
            .contains(&libs.display().to_string()),
        "{}",
        files.problems[0].reason
    );
    // In ~/.nanosandbox/libs while NANOSB_HOME is set: the runtime loads it.
    write(
        &home.join(".nanosandbox/libs").join(LIBKRUNFW),
        &[0xcf, 0xfa, 0xed, 0xfe, 0, 0],
        0o644,
    );
    assert_eq!(runtime_files(&nanosb_home, &search, true).problems, vec![]);
    // A NANOSB_HOME that is no install root: ~/.nanosandbox/guest-bin.
    let gone = tmp.path().join("gone");
    let reasons: Vec<_> = runtime_files(&gone, &search, true)
        .problems
        .into_iter()
        .filter(|p| p.file == "exec-agent")
        .map(|p| p.reason)
        .collect();
    assert_eq!(reasons.len(), 1);
    assert!(
        reasons[0].contains(&home.join(".nanosandbox/guest-bin").display().to_string()),
        "{}",
        reasons[0]
    );
}

#[cfg(unix)]
#[test]
fn a_missing_gvproxy_warns_but_never_blocks_a_create() {
    let tmp = tempfile::tempdir().unwrap();
    healthy(tmp.path());
    std::fs::remove_file(tmp.path().join("bin/gvproxy")).unwrap();
    let files = runtime_files(tmp.path(), &none(), true);
    assert_eq!(files.problems.len(), 1);
    assert!(files.problems[0].warning);
    assert_eq!(files.blocks(true), None);
    assert_eq!(files.blocks(false), None);
}

/// The runtime's order (`GvproxyManager::find_binary`): `PATH` first, then
/// `$NANOSB_HOME/bin`, then the other folders (the first that exists).
#[cfg(unix)]
#[test]
fn gvproxy_is_resolved_in_the_runtimes_order() {
    let tmp = tempfile::tempdir().unwrap();
    healthy(tmp.path());
    let ours = tmp.path().join("bin/gvproxy");
    std::fs::set_permissions(&ours, std::fs::Permissions::from_mode(0o644)).unwrap();
    // The damaged copy in $NANOSB_HOME/bin is the one the runtime would use: it blocks.
    let files = runtime_files(tmp.path(), &none(), true);
    assert_eq!(files.problems.len(), 1);
    assert!(!files.problems[0].warning);
    assert!(files.blocks(false).is_some());
    // A good one on PATH comes first: the damaged copy is never used.
    let path = tmp.path().join("path");
    write(&path.join("gvproxy"), b"#!/bin/sh\n", 0o755);
    let search = Search {
        path_dirs: vec![path],
        ..none()
    };
    assert_eq!(runtime_files(tmp.path(), &search, true).problems, vec![]);
    // Not on PATH, none in $NANOSB_HOME/bin: the first existing one after it.
    std::fs::remove_file(&ours).unwrap();
    let late = tmp.path().join("late");
    write(&late.join("gvproxy"), b"#!/bin/sh\n", 0o755);
    let search = Search {
        bin_dirs: vec![late],
        ..none()
    };
    assert_eq!(runtime_files(tmp.path(), &search, true).problems, vec![]);
}

#[cfg(unix)]
#[test]
fn a_missing_runtime_program_blocks_creates() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("target/release/nanosb-runtime");
    let p = runtime_program_problem(&exe).expect("missing");
    assert_eq!(
        p.reason,
        format!("The runtime program is missing ({}).", exe.display())
    );
    assert!(!p.warning);
    write(&exe, b"#!/bin/sh\n", 0o644);
    assert!(runtime_program_problem(&exe).is_some(), "not executable");
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(runtime_program_problem(&exe), None);
    // A bare name is found on PATH by the OS: not checked.
    assert_eq!(runtime_program_problem(Path::new("nanosb-runtime")), None);
}

/// A complete Windows support folder (`$NANOSB_HOME\\bin`).
fn healthy_windows(home: &Path) {
    let bin = home.join("bin");
    write(&bin.join("nanosb-runtime.exe"), b"MZ..", 0o755);
    write(&bin.join("krun.dll"), b"MZ\x90\x00", 0o644);
    write(&bin.join("libkrunfw.dll"), b"MZ\x90\x00", 0o644);
    write(&bin.join("krun-init"), b"\x7fELF....", 0o755);
    write(&bin.join("exec-agent"), b"\x7fELF....", 0o755);
    write(&bin.join("gvproxy.exe"), b"MZ..", 0o755);
}

/// A home with spaces and non-ASCII characters.
fn windows_home(tmp: &Path) -> PathBuf {
    let home = tmp.join("Users").join("é x").join(".nanosandbox");
    std::fs::create_dir_all(&home).unwrap();
    home
}

#[test]
fn a_complete_windows_bin_has_every_runtime_file() {
    let tmp = tempfile::tempdir().unwrap();
    let home = windows_home(tmp.path());
    healthy_windows(&home);
    let search = Search {
        home: Some(tmp.path().join("Users").join("é x")),
        ..none()
    };
    let files = runtime_files_windows(&home, &search, true);
    assert_eq!(files.problems, vec![]);
    assert_eq!(files.blocks(true), None);
}

#[test]
fn each_missing_windows_support_file_is_named_and_blocks() {
    let tmp = tempfile::tempdir().unwrap();
    let home = windows_home(tmp.path());
    healthy_windows(&home);
    let bin = home.join("bin");
    for f in ["krun.dll", "libkrunfw.dll", "krun-init", "gvproxy.exe"] {
        std::fs::remove_file(bin.join(f)).unwrap();
    }
    let files = runtime_files_windows(&home, &none(), false);
    let names: Vec<&str> = files.problems.iter().map(|p| p.file.as_str()).collect();
    assert_eq!(names, ["krun.dll", "libkrunfw.dll", "krun-init", "gvproxy"]);
    assert!(files
        .problems
        .iter()
        .all(|p| !p.warning && !p.interactive_only));
    assert_eq!(
        files.problems[0].reason,
        format!(
            "The runtime files are incomplete: krun.dll is missing from {}.",
            bin.display()
        )
    );
    assert_eq!(files.fix, FILES_FIX_COPY);
    assert!(files.blocks(false).is_some());
}

#[test]
fn the_windows_exec_agent_and_damaged_dlls() {
    let tmp = tempfile::tempdir().unwrap();
    let home = windows_home(tmp.path());
    healthy_windows(&home);
    let bin = home.join("bin");
    // The agent may sit in the guest-bin folder instead.
    std::fs::remove_file(bin.join("exec-agent")).unwrap();
    let files = runtime_files_windows(&home, &none(), true);
    assert_eq!(files.problems.len(), 1);
    assert!(files.problems[0].interactive_only);
    assert_eq!(files.blocks(false), None, "a headless sandbox starts");
    let other = tmp.path().join("agent dir");
    write(&other.join("exec-agent"), b"\x7fELF....", 0o755);
    let search = Search {
        guest_bin: Some(other),
        ..none()
    };
    assert_eq!(runtime_files_windows(&home, &search, true).problems, vec![]);
    // A DLL that is not a PE image.
    write(&bin.join("exec-agent"), b"\x7fELF....", 0o755);
    write(&bin.join("krun.dll"), b"text", 0o644);
    let files = runtime_files_windows(&home, &none(), true);
    assert_eq!(files.problems.len(), 1);
    assert!(files.problems[0].reason.contains("not a loadable library"));
}

#[test]
fn nanosb_deps_dir_moves_the_windows_support_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let home = windows_home(tmp.path());
    healthy_windows(&home);
    let deps = tmp.path().join("deps");
    std::fs::create_dir_all(&deps).unwrap();
    let search = Search {
        deps_dir: Some(deps.clone()),
        ..none()
    };
    let files = runtime_files_windows(&home, &search, true);
    assert_eq!(files.problems.len(), 5, "{files:?}");
    assert!(files.problems[0]
        .reason
        .contains(&deps.display().to_string()));
}

/// The support files are checked beside the helper that runs: a helper
/// outside `$NANOSB_HOME\bin` (`NANOSB_RUNTIME_BIN`, `PATH`) needs them in
/// its own folder; `NANOSB_DEPS_DIR` still wins.
#[test]
fn the_windows_support_files_are_checked_beside_the_helper_that_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let home = windows_home(tmp.path());
    healthy_windows(&home);
    let helper_dir = tmp.path().join("Program Files").join("my runtime é");
    std::fs::create_dir_all(&helper_dir).unwrap();
    let search = Search {
        helper_dir: Some(helper_dir.clone()),
        ..none()
    };
    // Complete in $NANOSB_HOME\bin, but not where this helper loads them.
    let files = runtime_files_windows(&home, &search, true);
    let names: Vec<&str> = files.problems.iter().map(|p| p.file.as_str()).collect();
    assert_eq!(
        names,
        [
            "krun.dll",
            "libkrunfw.dll",
            "krun-init",
            "exec-agent",
            "gvproxy"
        ]
    );
    assert!(files.problems[0]
        .reason
        .contains(&helper_dir.display().to_string()));
    // Beside the helper: complete.
    for f in [
        "krun.dll",
        "libkrunfw.dll",
        "krun-init",
        "gvproxy.exe",
        "exec-agent",
    ] {
        std::fs::copy(home.join("bin").join(f), helper_dir.join(f)).unwrap();
    }
    let files = runtime_files_windows(&home, &search, true);
    assert_eq!(files.problems, vec![], "{files:?}");
    // NANOSB_DEPS_DIR wins over the helper's folder.
    let deps = tmp.path().join("deps");
    std::fs::create_dir_all(&deps).unwrap();
    let search = Search {
        deps_dir: Some(deps.clone()),
        helper_dir: Some(helper_dir),
        ..none()
    };
    assert!(runtime_files_windows(&home, &search, true).problems[0]
        .reason
        .contains(&deps.display().to_string()));
}

/// A failed machine check (Windows Hypervisor Platform) stops every create,
/// first, with its own fix; beside missing files it carries its fix in its
/// reason and the fix line stays the files' one.
#[test]
fn a_failed_machine_check_stops_creates_with_its_own_fix() {
    let whp = Problem::new(
        "Windows Hypervisor Platform: not enabled.",
        "Turn on Windows Hypervisor Platform, then restart Windows.",
    );
    let mut files = RuntimeFiles {
        problems: Vec::new(),
        fix: files_fix(true),
        can_repair: true,
    };
    add_machine_problems(&mut files, std::slice::from_ref(&whp));
    assert_eq!(files.problems.len(), 1);
    assert_eq!(files.problems[0].file, MACHINE_FILE);
    assert_eq!(
        files.blocks(false).as_deref(),
        Some(
            "Windows Hypervisor Platform: not enabled. Turn on Windows Hypervisor Platform, then restart Windows."
        )
    );

    let tmp = tempfile::tempdir().unwrap();
    let home = windows_home(tmp.path());
    let mut files = runtime_files_windows(&home, &none(), true);
    let missing = files.problems.len();
    add_machine_problems(&mut files, std::slice::from_ref(&whp));
    assert_eq!(files.problems.len(), missing + 1);
    assert_eq!(files.problems[0].reason, whp.sentence());
    assert_eq!(files.fix, FILES_FIX_REPAIR);

    // Nothing failed: nothing added.
    let mut files = runtime_files_windows(&home, &none(), true);
    let before = files.clone();
    add_machine_problems(&mut files, &[]);
    assert_eq!(files, before);
}

#[test]
fn a_helper_that_carries_the_entitlement_is_never_resigned() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = healthy(tmp.path());
    // Signed (by the release job) with the entitlement: left as is.
    let host = FakeHost::default();
    assert_eq!(
        run(&exe, tmp.path(), Some(tmp.path()), &host),
        Report::default()
    );
    // A signature that cannot be read is not "missing" either.
    let host = FakeHost {
        signed: Cell::new(None),
        ..FakeHost::default()
    };
    assert_eq!(
        run(&exe, tmp.path(), Some(tmp.path()), &host),
        Report::default()
    );
    assert!(host.resigned.borrow().is_empty());
}

#[cfg(unix)]
#[test]
fn without_the_apps_runtime_folder_nothing_is_resigned_or_fixed() {
    // A dev build: the helper in $NANOSB_HOME/bin is the CLI's; the app
    // only reports it and leaves its files alone.
    let tmp = tempfile::tempdir().unwrap();
    let exe = healthy(tmp.path());
    let gv = tmp.path().join("bin/gvproxy");
    std::fs::set_permissions(&gv, std::fs::Permissions::from_mode(0o644)).unwrap();
    let host = FakeHost {
        signed: Cell::new(Some(false)),
        ..FakeHost::default()
    };
    let r = run(&exe, tmp.path(), None, &host);
    assert!(host.resigned.borrow().is_empty());
    assert!(r.fixed.is_empty(), "{r:?}");
    assert_eq!(r.warnings.len(), 1);
    assert!(r.warnings[0].fix.contains(&format!(
        "--entitlements {}",
        tmp.path().join("entitlements.plist").display()
    )));
    assert_eq!(
        std::fs::metadata(&gv).unwrap().permissions().mode() & 0o111,
        0,
        "the CLI's gvproxy is not touched"
    );
    // The app's own folder: the helper there is signed with its plist.
    let rt = tmp.path().join("desktop/runtime/0.4.0");
    let own = healthy(&rt);
    let host = FakeHost {
        signed: Cell::new(Some(false)),
        ..FakeHost::default()
    };
    run(&own, tmp.path(), Some(&rt), &host);
    assert_eq!(
        host.resigned.borrow().as_slice(),
        &[(own.clone(), rt.join("entitlements.plist"))]
    );
}

#[test]
fn kvm_missing_or_out_of_reach_stops_the_start_with_the_fix() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = healthy(tmp.path());
    let on = |kvm| FakeHost {
        macos: false,
        kvm,
        ..FakeHost::default()
    };
    let r = run(&exe, tmp.path(), Some(tmp.path()), &on(Kvm::Missing));
    let fatal = r.fatal.expect("no /dev/kvm is fatal");
    assert_eq!(
        fatal.problem,
        "This computer has no /dev/kvm, so sandboxes cannot start."
    );
    let r = run(&exe, tmp.path(), Some(tmp.path()), &on(Kvm::NoAccess));
    let fatal = r.fatal.expect("no access is fatal");
    assert_eq!(
        fatal.problem,
        "You cannot read and write /dev/kvm, so sandboxes cannot start."
    );
    assert_eq!(
        fatal.fix,
        "Add yourself to the kvm group with this command, then log out and back in. Command: sudo usermod -aG kvm $USER"
    );
    for fine in [Kvm::Usable, Kvm::NotNeeded] {
        assert_eq!(
            run(&exe, tmp.path(), Some(tmp.path()), &on(fine)),
            Report::default()
        );
    }
}

#[cfg(unix)]
#[test]
fn with_a_runtime_folder_only_its_files_count() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    // The CLI's complete install, and a system library and gvproxy on PATH.
    healthy(&home);
    let sys = tmp.path().join("sys");
    write(&sys.join(LIBKRUNFW), &[0xcf, 0xfa, 0xed, 0xfe], 0o644);
    let path = tmp.path().join("path");
    write(&path.join("gvproxy"), b"#!/bin/sh\n", 0o755);
    let rt = home.join("desktop/runtime/0.4.0");
    std::fs::create_dir_all(&rt).unwrap();
    let search = Search {
        lib_dirs: vec![sys],
        path_dirs: vec![path],
        runtime_dir: Some(rt.clone()),
        ..none()
    };
    let files = runtime_files(&home, &search, true);
    let named: Vec<_> = files.problems.iter().map(|p| p.file.as_str()).collect();
    assert_eq!(named, ["exec-agent", "libkrunfw", "gvproxy"], "{files:?}");
    assert!(files.problems[0]
        .reason
        .contains(&rt.join("guest-bin").display().to_string()));
    assert!(files.problems[2]
        .reason
        .contains(&rt.join("bin").display().to_string()));
    // Filled: no problem left.
    healthy(&rt);
    assert_eq!(runtime_files(&home, &search, true).problems, vec![]);
    // NANOSB_GUEST_BIN_DIR still wins for the exec agent.
    let search = Search {
        guest_bin: Some(tmp.path().join("g")),
        ..search
    };
    let named: Vec<_> = runtime_files(&home, &search, true)
        .problems
        .into_iter()
        .map(|p| p.file)
        .collect();
    assert_eq!(named, ["exec-agent"]);
}

#[cfg(unix)]
#[test]
fn the_firmware_folder_of_a_runtime_folder_is_its_libs() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = tmp.path().join("rt");
    // Missing: the literal path; existing: canonical.
    assert_eq!(
        firmware_dir_in(Some(&rt), None, Some(OsStr::new("/h"))),
        Some(rt.join("libs"))
    );
    std::fs::create_dir_all(rt.join("libs")).unwrap();
    assert_eq!(
        firmware_dir_in(Some(&rt), Some(tmp.path().as_os_str()), None),
        Some(rt.join("libs").canonicalize().unwrap())
    );
    // Without one: the usual rule.
    assert_eq!(
        firmware_dir_in(None, None, Some(OsStr::new("/h"))),
        firmware_dir_for(None, Some(OsStr::new("/h")))
    );
}

#[cfg(target_os = "macos")]
#[test]
fn the_firmware_load_check_asks_the_apps_own_helper() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let rt = dir.path().join("rt");
    std::fs::create_dir_all(rt.join("bin")).unwrap();
    let exe = rt.join("bin/nanosb-runtime");
    let script = |body: &str| {
        std::fs::write(&exe, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    let check = || firmware_load_check(&exe, dir.path(), Some(&rt)).unwrap();

    script(&format!(
        "[ \"$1\" = internal-check-firmware ] && [ \"$NANOSB_RUNTIME_DIR\" = \"{}\" ]",
        rt.display()
    ));
    assert_eq!(check().status, Status::Ok);

    script("echo 'relative path not allowed in hardened program' >&2; exit 1");
    let failed = check();
    assert!(failed.is_fail());
    assert!(failed.message.contains("no sandbox can start"));
    assert!(failed.message.contains("not allowed in hardened program"));
    assert_eq!(failed.fix.as_deref(), Some(FILES_FIX_REPAIR));

    // Not the app's own helper: not asked.
    assert!(firmware_load_check(Path::new("/opt/nanosb-runtime"), dir.path(), Some(&rt)).is_none());
    assert!(firmware_load_check(&exe, dir.path(), None).is_none());
}
