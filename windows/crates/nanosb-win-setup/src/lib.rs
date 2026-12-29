//! Windows prerequisite checks for nanosandbox: used by `nanosb doctor`
//! (WIN-50) and the installer (WIN-63).
//!
//! Every check returns a [`Check`] with a stable `id`, a status, what was
//! found, and — when it does not pass — the exact fix. Nothing here needs
//! admin rights; enabling `HypervisorPlatform` does, and is only *named* as
//! the fix (the installer runs it behind an elevation prompt).
//!
//! The WHP checks never link `WinHvPlatform.dll`: it is loaded at run time
//! from System32, so the checks (and the binaries that embed them) still run
//! on a machine where the feature is off — which is exactly when they matter.

use std::path::{Path, PathBuf};

use serde::Serialize;

pub mod install;
#[cfg(windows)]
pub mod install_win;

/// Minimum Windows 11 build (21H2).
pub const MIN_BUILD: u32 = 22000;
/// Free space below this fails the disk check.
pub const DISK_FAIL_BYTES: u64 = 2 << 30;
/// Free space below this warns.
pub const DISK_WARN_BYTES: u64 = 10 << 30;
/// Files the Windows backend loads at run time (from `deps-windows-amd64.zip`).
pub const REQUIRED_DEPS: &[&str] = &["krun.dll", "libkrunfw.dll", "gvproxy.exe"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pass,
    Warn,
    Fail,
}

/// Result of one check.
#[derive(Debug, Clone, Serialize)]
pub struct Check {
    /// Stable identifier (`windows_build`, `arch`, `firmware_virtualization`,
    /// `hypervisor_platform`, `whp_partition`, `deps`, `disk`).
    pub id: &'static str,
    pub title: &'static str,
    pub status: Status,
    /// What was found.
    pub detail: String,
    /// How to fix it, when the status is not `pass`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

impl Check {
    fn pass(id: &'static str, title: &'static str, detail: impl Into<String>) -> Self {
        Self {
            id,
            title,
            status: Status::Pass,
            detail: detail.into(),
            fix: None,
        }
    }
    fn not(
        status: Status,
        id: &'static str,
        title: &'static str,
        detail: impl Into<String>,
        fix: impl Into<String>,
    ) -> Self {
        Self {
            id,
            title,
            status,
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }
}

/// What to check besides the machine itself.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Directory with the runtime dependencies (`krun.dll`, ...). Skipped if `None`.
    pub deps_dir: Option<PathBuf>,
    /// nanosandbox home (disk space is measured there). Skipped if `None`.
    pub home: Option<PathBuf>,
}

/// All checks, in dependency order.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub checks: Vec<Check>,
}

impl Report {
    /// `true` if no check failed (warnings allowed).
    pub fn ok(&self) -> bool {
        self.checks.iter().all(|c| c.status != Status::Fail)
    }
}

/// Run every check.
pub fn run(opts: &Options) -> Report {
    let mut checks = sys::machine_checks();
    if let Some(d) = &opts.deps_dir {
        checks.push(check_deps(d));
    }
    if let Some(h) = &opts.home {
        checks.push(check_disk(h, sys::free_bytes(h)));
    }
    Report { checks }
}

/// Required dependency files present (and matching `SHA256SUMS` when the
/// directory has one is out of scope here: the installer verifies the zip).
pub fn check_deps(dir: &Path) -> Check {
    const ID: &str = "deps";
    const T: &str = "Runtime dependencies";
    let missing: Vec<&str> = REQUIRED_DEPS
        .iter()
        .copied()
        .filter(|f| !dir.join(f).is_file())
        .collect();
    if missing.is_empty() {
        Check::pass(
            ID,
            T,
            format!("{} present in {}", REQUIRED_DEPS.join(", "), dir.display()),
        )
    } else {
        Check::not(
            Status::Fail,
            ID,
            T,
            format!("missing in {}: {}", dir.display(), missing.join(", ")),
            "Reinstall nanosandbox (install.ps1), or unpack deps-windows-amd64.zip from the \
             matching release into this directory.",
        )
    }
}

/// Free space at the nanosandbox home.
pub fn check_disk(home: &Path, free: std::io::Result<u64>) -> Check {
    const ID: &str = "disk";
    const T: &str = "Free disk space";
    let gib = |b: u64| b as f64 / (1u64 << 30) as f64;
    match free {
        Err(e) => Check::not(
            Status::Fail,
            ID,
            T,
            format!("cannot read free space of {}: {e}", home.display()),
            "Check that the nanosandbox home directory exists and is readable \
             (set NANOSB_HOME to move it).",
        ),
        Ok(b) if b < DISK_FAIL_BYTES => Check::not(
            Status::Fail,
            ID,
            T,
            format!("{:.1} GiB free at {}", gib(b), home.display()),
            "Free at least 10 GiB on that drive, or set NANOSB_HOME to a drive with more space.",
        ),
        Ok(b) if b < DISK_WARN_BYTES => Check::not(
            Status::Warn,
            ID,
            T,
            format!("{:.1} GiB free at {}", gib(b), home.display()),
            "Images and sandbox disks need space: free at least 10 GiB, or set NANOSB_HOME \
             to a drive with more space.",
        ),
        Ok(b) => Check::pass(
            ID,
            T,
            format!("{:.1} GiB free at {}", gib(b), home.display()),
        ),
    }
}

/// Windows build check from a version triple (pure, for tests).
pub fn check_build(major: u32, minor: u32, build: u32) -> Check {
    const ID: &str = "windows_build";
    const T: &str = "Windows 11";
    let detail = format!("Windows {major}.{minor} build {build}");
    if major > 10 || (major == 10 && build >= MIN_BUILD) {
        Check::pass(ID, T, detail)
    } else {
        Check::not(
            Status::Fail,
            ID,
            T,
            detail,
            format!("nanosandbox needs Windows 11 (build {MIN_BUILD} or later). Upgrade Windows."),
        )
    }
}

/// Architecture check from the native machine (pure, for tests).
pub fn check_arch(native: &str) -> Check {
    const ID: &str = "arch";
    const T: &str = "x64 processor";
    if native == "x64" {
        Check::pass(ID, T, "native x64")
    } else {
        Check::not(
            Status::Fail,
            ID,
            T,
            format!("native architecture {native}"),
            "nanosandbox on Windows supports x64 (AMD64) machines only; Arm64 is not supported.",
        )
    }
}

/// Fix text for a disabled `HypervisorPlatform` feature.
pub const ENABLE_WHP_FIX: &str =
    "Enable the Windows Hypervisor Platform feature (admin), then restart: \
     `Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform -All` \
     (or Settings > System > Optional features > More Windows features > \
     Windows Hypervisor Platform). install.ps1 offers to do this.";

#[cfg(windows)]
mod sys;

#[cfg(not(windows))]
mod sys {
    //! Non-Windows hosts: the machine checks report that they only apply on
    //! Windows (the crate is used by nanosandbox only under `cfg(windows)`).
    use super::*;

    pub fn machine_checks() -> Vec<Check> {
        vec![Check::not(
            Status::Fail,
            "windows_build",
            "Windows 11",
            "not running on Windows",
            "These checks apply to Windows hosts only.",
        )]
    }

    pub fn free_bytes(_p: &Path) -> std::io::Result<u64> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "free space is only measured on Windows",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_threshold() {
        assert_eq!(check_build(10, 0, 22000).status, Status::Pass);
        assert_eq!(check_build(10, 0, 26100).status, Status::Pass);
        let c = check_build(10, 0, 19045);
        assert_eq!(c.status, Status::Fail);
        assert!(c.fix.unwrap().contains("Windows 11"));
    }

    #[test]
    fn arch_only_x64() {
        assert_eq!(check_arch("x64").status, Status::Pass);
        assert_eq!(check_arch("arm64").status, Status::Fail);
    }

    #[test]
    fn disk_thresholds() {
        let h = Path::new("C:/x");
        assert_eq!(check_disk(h, Ok(50 << 30)).status, Status::Pass);
        assert_eq!(check_disk(h, Ok(5 << 30)).status, Status::Warn);
        assert_eq!(check_disk(h, Ok(1 << 30)).status, Status::Fail);
        let e = check_disk(h, Err(std::io::Error::other("x")));
        assert_eq!(e.status, Status::Fail);
        assert!(e.fix.is_some());
    }

    #[test]
    fn deps_lists_what_is_missing() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("krun.dll"), b"").unwrap();
        let c = check_deps(d.path());
        assert_eq!(c.status, Status::Fail);
        assert!(c.detail.contains("libkrunfw.dll") && c.detail.contains("gvproxy.exe"));
        assert!(!c.detail.contains("krun.dll,"));
        for f in REQUIRED_DEPS {
            std::fs::write(d.path().join(f), b"").unwrap();
        }
        assert_eq!(check_deps(d.path()).status, Status::Pass);
    }

    #[test]
    fn report_ok_ignores_warnings() {
        let r = Report {
            checks: vec![check_disk(Path::new("x"), Ok(5 << 30)), check_arch("x64")],
        };
        assert!(r.ok());
        let r = Report {
            checks: vec![check_arch("arm64")],
        };
        assert!(!r.ok());
    }

    #[test]
    fn json_shape() {
        let v = serde_json::to_value(check_arch("arm64")).unwrap();
        assert_eq!(v["id"], "arch");
        assert_eq!(v["status"], "fail");
        assert!(v["fix"].is_string());
        let v = serde_json::to_value(check_arch("x64")).unwrap();
        assert!(v.get("fix").is_none());
    }
}
