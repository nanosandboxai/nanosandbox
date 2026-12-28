//! Tests for `doctor` (a fake host, temp dirs; no real HOME).

use super::*;
use std::os::unix::fs::PermissionsExt;

struct Fake {
    os: &'static str,
    arch: &'static str,
    version: Option<&'static str>,
    hv: Option<bool>,
    kvm: Kvm,
    signed: Option<bool>,
}

impl Default for Fake {
    fn default() -> Self {
        Self {
            os: "macos",
            arch: "aarch64",
            version: Some("15.2"),
            hv: Some(true),
            kvm: Kvm::NotNeeded,
            signed: Some(true),
        }
    }
}

impl Probe for Fake {
    fn os(&self) -> String {
        self.os.into()
    }
    fn arch(&self) -> String {
        self.arch.into()
    }
    fn os_version(&self) -> Option<String> {
        self.version.map(String::from)
    }
    fn hv_support(&self) -> Option<bool> {
        self.hv
    }
    fn kvm(&self) -> Kvm {
        self.kvm
    }
    fn hypervisor_entitlement(&self, _exe: &Path) -> Option<bool> {
        self.signed
    }
}

fn linux(kvm: Kvm) -> Fake {
    Fake {
        os: "linux",
        arch: "x86_64",
        version: Some("6.8.0"),
        hv: None,
        kvm,
        ..Fake::default()
    }
}

fn write(path: &Path, bytes: &[u8], mode: u32) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// A complete runtime folder (bin/, libs/, guest-bin/).
fn healthy(dir: &Path) {
    write(&dir.join("bin/gvproxy"), b"#!/bin/sh\n", 0o755);
    write(
        &dir.join("libs").join(LIBKRUNFW),
        &[0xcf, 0xfa, 0xed, 0xfe, 0, 0],
        0o644,
    );
    write(&dir.join("guest-bin/exec-agent"), b"\x7fELF....", 0o755);
}

fn ids(checks: &[Check]) -> Vec<(&str, Status)> {
    checks.iter().map(|c| (c.id.as_str(), c.status)).collect()
}

#[test]
fn a_mac_with_apple_silicon_and_the_hypervisor_passes() {
    let checks = host_checks(&Fake::default());
    assert_eq!(
        ids(&checks),
        [("platform", Status::Ok), ("hypervisor", Status::Ok)]
    );
    assert_eq!(checks[0].name, "Architecture");
    assert_eq!(checks[1].name, "Hypervisor.framework");
    assert!(passed(&checks));
    assert_eq!(platform_label(&Fake::default()), "macOS 15.2 · arm64");
}

#[test]
fn an_intel_mac_or_no_hypervisor_fails_with_a_fix() {
    let intel = Fake {
        arch: "x86_64",
        ..Fake::default()
    };
    let c = platform(&intel);
    assert_eq!(c.status, Status::Fail);
    assert!(c.message.contains("Only Apple Silicon"), "{c:?}");
    for hv in [Some(false), None] {
        let c = hypervisor(&Fake {
            hv,
            ..Fake::default()
        });
        assert_eq!(c.status, Status::Fail);
        assert_eq!(
            c.message,
            "Hypervisor.framework is not available, so sandboxes cannot start."
        );
        assert!(c.fix.is_some());
    }
}

#[test]
fn linux_checks_kvm_presence_and_access_with_the_exact_command() {
    let ok = host_checks(&linux(Kvm::Usable));
    assert_eq!(ids(&ok), [("platform", Status::Ok), ("kvm", Status::Ok)]);
    assert_eq!(ok[0].message, "Linux x86_64");
    assert_eq!(platform_label(&linux(Kvm::Usable)), "Linux 6.8.0 · x86_64");

    let missing = host_checks(&linux(Kvm::Missing));
    assert_eq!(missing[1].status, Status::Fail);
    assert_eq!(
        missing[1].message,
        "This computer has no /dev/kvm, so sandboxes cannot start."
    );
    assert_eq!(missing[1].command, None);

    let no_access = host_checks(&linux(Kvm::NoAccess));
    let c = &no_access[1];
    assert_eq!(c.status, Status::Fail);
    assert_eq!(
        c.message,
        "You cannot read and write /dev/kvm, so sandboxes cannot start."
    );
    assert_eq!(c.command.as_deref(), Some("sudo usermod -aG kvm $USER"));
    assert_eq!(
        c.hint().unwrap(),
        "Add yourself to the kvm group with this command, then log out and back in. Command: sudo usermod -aG kvm $USER"
    );
    assert!(!passed(&no_access));
}

#[test]
fn an_unknown_platform_fails() {
    let c = host_checks(&Fake {
        os: "windows",
        ..Fake::default()
    });
    assert_eq!(ids(&c), [("platform", Status::Fail)]);
}

#[test]
fn a_complete_runtime_folder_passes_every_file_check() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = tmp.path().join("rt");
    healthy(&rt);
    let search = Search {
        runtime_dir: Some(rt),
        ..Search::default()
    };
    let checks = file_checks(&tmp.path().join("home"), &search);
    assert_eq!(
        ids(&checks),
        [
            ("libkrunfw", Status::Ok),
            ("gvproxy", Status::Ok),
            ("exec_agent", Status::Ok)
        ]
    );
}

#[test]
fn with_a_runtime_folder_only_its_files_count_and_each_is_named() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    // The CLI's complete install, a system library and gvproxy on PATH.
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
        ..Search::default()
    };
    let checks = file_checks(&home, &search);
    assert_eq!(
        ids(&checks),
        [
            ("libkrunfw", Status::Fail),
            ("gvproxy", Status::Warn),
            ("exec_agent", Status::Fail)
        ]
    );
    assert!(checks[2]
        .message
        .contains(&rt.join("guest-bin").display().to_string()));
    assert!(!passed(&checks));
}

#[test]
fn damaged_files_fail_and_gvproxy_without_x_bits_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = tmp.path().join("rt");
    healthy(&rt);
    write(&rt.join("libs").join(LIBKRUNFW), b"text", 0o644);
    write(&rt.join("guest-bin/exec-agent"), b"#!/bin/sh", 0o755);
    write(&rt.join("bin/gvproxy"), b"x", 0o644);
    let search = Search {
        runtime_dir: Some(rt),
        ..Search::default()
    };
    let checks = file_checks(tmp.path(), &search);
    assert!(checks.iter().all(Check::is_fail), "{checks:?}");
    assert!(checks[0].message.contains("not a loadable library"));
    assert!(checks[1].message.contains("is not executable"));
    assert!(checks[2].message.contains("not a Linux executable"));
}

#[test]
fn the_entitlement_is_checked_on_macos_only() {
    let exe = Path::new("/rt/bin/nanosb-runtime");
    let plist = Path::new("/rt/entitlements.plist");
    assert_eq!(
        entitlement(exe, plist, &Fake::default()).unwrap().status,
        Status::Ok
    );
    let unsigned = entitlement(
        exe,
        plist,
        &Fake {
            signed: Some(false),
            ..Fake::default()
        },
    )
    .unwrap();
    assert_eq!(unsigned.status, Status::Fail);
    assert_eq!(
        unsigned.command.as_deref(),
        Some("codesign --force --sign - --entitlements /rt/entitlements.plist /rt/bin/nanosb-runtime")
    );
    assert_eq!(
        entitlement(
            exe,
            plist,
            &Fake {
                signed: None,
                ..Fake::default()
            }
        ),
        None,
        "cannot tell: no row"
    );
    assert_eq!(entitlement(exe, plist, &linux(Kvm::Usable)), None);
}

#[test]
fn checks_serialize_with_lowercase_status() {
    let c = kvm(Kvm::NoAccess).unwrap();
    let v = serde_json::to_value(&c).unwrap();
    assert_eq!(v["status"], "fail");
    assert_eq!(v["id"], "kvm");
    assert_eq!(v["command"], "sudo usermod -aG kvm $USER");
}

#[test]
fn few_open_files_are_a_warning_with_the_number() {
    struct Few(Option<u64>);
    impl Probe for Few {
        fn os(&self) -> String {
            "linux".into()
        }
        fn arch(&self) -> String {
            "x86_64".into()
        }
        fn os_version(&self) -> Option<String> {
            None
        }
        fn hv_support(&self) -> Option<bool> {
            None
        }
        fn kvm(&self) -> Kvm {
            Kvm::Usable
        }
        fn hypervisor_entitlement(&self, _exe: &Path) -> Option<bool> {
            None
        }
        fn open_files(&self) -> Option<u64> {
            self.0
        }
    }
    let check = open_files(&Few(Some(4096))).unwrap();
    assert_eq!(
        (check.id.as_str(), check.status),
        ("open_files", Status::Warn)
    );
    assert!(check.message.contains(" 4096 files"));
    assert!(open_files(&Few(None)).is_none());
    assert!(open_files(&Few(Some(1 << 20))).is_none());
}

#[test]
fn cli_checks_list_the_host_the_files_and_the_entitlement() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = tmp.path().join("rt");
    healthy(&rt);
    let search = Search {
        runtime_dir: Some(rt.clone()),
        ..Search::default()
    };
    let exe = rt.join("bin/nanosb");
    let checks = cli_checks(
        &tmp.path().join("home"),
        &search,
        &Fake::default(),
        Some(&exe),
    );
    assert_eq!(
        ids(&checks),
        [
            ("platform", Status::Ok),
            ("hypervisor", Status::Ok),
            ("libkrunfw", Status::Ok),
            ("gvproxy", Status::Ok),
            ("exec_agent", Status::Ok),
            ("entitlement", Status::Ok)
        ]
    );
    assert!(passed(&checks));
    // No program given: no entitlement row.
    let checks = cli_checks(&tmp.path().join("home"), &search, &Fake::default(), None);
    assert!(!checks.iter().any(|c| c.id == "entitlement"));
}

#[test]
fn cli_checks_warn_for_the_exec_agent_and_the_entitlement_and_fail_for_the_firmware() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = tmp.path().join("rt");
    std::fs::create_dir_all(&rt).unwrap();
    let search = Search {
        runtime_dir: Some(rt.clone()),
        ..Search::default()
    };
    let unsigned = Fake {
        signed: Some(false),
        ..Fake::default()
    };
    let exe = rt.join("bin/nanosb");
    let checks = cli_checks(&tmp.path().join("home"), &search, &unsigned, Some(&exe));
    let get = |id: &str| checks.iter().find(|c| c.id == id).unwrap().clone();

    let agent = get("exec_agent");
    assert_eq!(agent.status, Status::Warn);
    assert!(agent.message.ends_with("Interactive sandboxes need it."));

    let ent = get("entitlement");
    assert_eq!(ent.status, Status::Warn);
    let word = |p: &Path| nanosb_platform::shell::word_or(&p.to_string_lossy(), "path");
    assert_eq!(
        ent.command.as_deref(),
        Some(
            format!(
                "codesign --force --sign - --entitlements {} {}",
                word(&rt.join("entitlements.plist")),
                word(&exe)
            )
            .as_str()
        ),
        "the entitlements file of the runtime folder"
    );

    let fw = get("libkrunfw");
    assert_eq!(fw.status, Status::Fail);
    assert!(fw.fix.is_some() || fw.command.is_some());
    assert!(!passed(&checks));
    // Every failed check says what to do.
    for c in checks.iter().filter(|c| c.status == Status::Fail) {
        assert!(
            c.fix.is_some() || c.command.is_some(),
            "{} has no fix",
            c.id
        );
    }
}

#[test]
fn cli_checks_point_a_failed_check_without_a_fix_at_the_cli_install() {
    let tmp = tempfile::tempdir().unwrap();
    let no_hv = Fake {
        hv: Some(false),
        ..Fake::default()
    };
    let checks = cli_checks(tmp.path(), &Search::default(), &no_hv, None);
    for c in checks.iter().filter(|c| c.status == Status::Fail) {
        if c.fix.is_none() {
            assert_eq!(c.command.as_deref(), Some(CLI_INSTALL_COMMAND), "{}", c.id);
        }
    }
}
