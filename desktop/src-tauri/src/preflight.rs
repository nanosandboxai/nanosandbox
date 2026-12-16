//! Pre-flight checks: before the app starts a `nanosb-runtime` helper, and
//! of the runtime files sandboxes need, each with a plain fix.
//!
//! The checks themselves (`/dev/kvm`, the runtime files and where the
//! runtime looks for them, the hypervisor entitlement) are the ones
//! `nanosb doctor` runs: [`nanosb_host::doctor`]. This module adds what only
//! the app does: it fixes its own files when that is safe, checks the disk,
//! and words the fix for this build (Repair installation).
//!
//! The app's runtime folder (`runtime_dir`: `$NANOSB_HOME/desktop/runtime/<version>`
//! or `NANOSB_RUNTIME_DIR`, see `runtime_mgr::RuntimeDir`) is where the
//! runtime then finds every file; without one (a dev build) the runtime's
//! usual lookups apply. The app only ever fixes files in its own folder.
//!
//! Before a start ([`run`], fixed here when it is safe):
//!
//! * Linux: `/dev/kvm` must exist and be readable and writable, or no
//!   sandbox can boot; the fix names the exact command.
//! * macOS: the helper must be signed with the hypervisor entitlement
//!   (`com.apple.security.hypervisor`), or every sandbox fails to boot. A
//!   helper in `<runtime_dir>/bin` that lacks it is signed ad hoc with
//!   `<runtime_dir>/entitlements.plist`; a helper that already carries it is
//!   never re-signed, and any other helper is only reported.
//! * `<runtime_dir>/bin/gvproxy` gets its `x` bits back.
//! * There is free disk space on the disk holding `$NANOSB_HOME`.
//!
//! (The Unix-socket path length is checked first, by `runtime_mgr`.)
//!
//! A nearly full disk and a missing or unusable `/dev/kvm` stop the start
//! ([`Report::fatal`]); the helper itself serves without the rest, so the
//! others are warnings the app shows once.
//!
//! The runtime files ([`runtime_files`], checked at any time, whether the
//! app started the helper or reuses one): the files a sandbox needs where
//! the runtime and the host look for them — the guest exec agent
//! (`<runtime_dir>/guest-bin/exec-agent`, `$NANOSB_HOME/guest-bin`, or
//! `NANOSB_GUEST_BIN_DIR`; only an interactive sandbox needs it),
//! `libkrunfw` ([`LIBKRUNFW`]) and `gvproxy`. A missing or unusable one
//! does not stop the helper (it serves without them); the app shows it as a
//! banner and New sandbox refuses to create until it is fixed.

use serde::Serialize;
use std::path::Path;
use ts_rs::TS;

use nanosb_host::doctor::{self, Status};
/// `/dev/kvm` as the current user sees it ([`Host::kvm`]), the device
/// path, the firmware library name, the runtime's search order and the
/// folder rules: shared with `nanosb doctor` ([`nanosb_host::doctor`]).
pub use nanosb_host::doctor::{
    firmware_dir_for, firmware_dir_in, install_root, looks_loadable, Kvm, Search, KVM_DEVICE,
    LIBKRUNFW,
};

/// One problem and how to fix it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// What is wrong and what it breaks ("The disk that holds … is full …").
    pub problem: String,
    /// What to do ("Repair the installation (Settings → Runtime & storage).").
    pub fix: String,
}

impl Problem {
    fn new(problem: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            problem: problem.into(),
            fix: fix.into(),
        }
    }

    /// `problem fix` on one line.
    pub fn sentence(&self) -> String {
        format!("{} {}", self.problem, self.fix)
    }
}

/// The checks' outcome.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Report {
    /// A problem that stops the start.
    pub fatal: Option<Problem>,
    /// Problems the helper can start with (shown once).
    pub warnings: Vec<Problem>,
    /// Problems fixed here ("Re-signed … with the hypervisor entitlement").
    pub fixed: Vec<String>,
}

/// Below this, the start stops: the helper could not even write its log.
pub const DISK_FATAL_BYTES: u64 = 50 * 1024 * 1024;
/// Below this, a warning: images and sandbox disks need room.
pub const DISK_LOW_BYTES: u64 = 1024 * 1024 * 1024;

/// What the checks ask of the host (faked in tests).
pub trait Host {
    /// `/dev/kvm` (Linux).
    fn kvm(&self) -> Kvm;
    /// Whether the hypervisor entitlement applies (macOS).
    fn needs_entitlement(&self) -> bool;
    /// Whether `exe` is signed with the hypervisor entitlement (`None`: cannot tell).
    fn has_hypervisor_entitlement(&self, exe: &Path) -> Option<bool>;
    /// Re-sign `exe` ad hoc with `entitlements`.
    fn resign(&self, exe: &Path, entitlements: &Path) -> std::io::Result<()>;
    /// Free bytes on the filesystem holding `path` (`None`: unknown).
    fn free_bytes(&self, path: &Path) -> Option<u64>;
}

/// A runtime file sandboxes need that is missing or unusable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct RuntimeFileProblem {
    /// `exec-agent`, `libkrunfw`, `gvproxy` or `nanosb-runtime`.
    pub file: String,
    /// One plain sentence naming the file and where it should be ("The
    /// runtime files are incomplete: exec-agent is missing from
    /// /Users/me/.nanosandbox/guest-bin.").
    pub reason: String,
    /// Only interactive sandboxes need it (the exec agent); a headless one
    /// starts without it.
    pub interactive_only: bool,
    /// Sandboxes still start without it (a missing `gvproxy`: the runtime
    /// falls back to simpler networking): shown as a warning, never blocks
    /// a create.
    pub warning: bool,
}

/// What [`runtime_files`] found, with the fix for this build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct RuntimeFiles {
    /// Empty when every file is in place.
    pub problems: Vec<RuntimeFileProblem>,
    /// What to do: Repair installation when the app has a bundled runtime,
    /// else copy the files from an installed runtime or run `scripts/install.sh`.
    pub fix: String,
    /// This build carries a bundled runtime (Repair installation works).
    pub can_repair: bool,
}

impl RuntimeFiles {
    /// The problem that stops a create (`interactive`: the sandbox has an
    /// exec PTY), as one line with its fix; `None` when it can start.
    pub fn blocks(&self, interactive: bool) -> Option<String> {
        self.problems
            .iter()
            .find(|p| !p.warning && (interactive || !p.interactive_only))
            .map(|p| format!("{} {}", p.reason, self.fix))
    }
}

/// The fix for a missing runtime file in a build with a bundle.
pub const FILES_FIX_REPAIR: &str = "Repair the installation (Settings → Runtime & storage).";
/// The fix for a missing runtime file in a build without one (a dev build).
pub const FILES_FIX_COPY: &str =
    "Copy it from an installed runtime (~/.nanosandbox) or run scripts/install.sh.";

/// The doctor's file checks in the banner's order: the exec agent, the
/// firmware, `gvproxy` ([`nanosb_host::doctor`]).
pub fn file_checks(nanosb_home: &Path, search: &Search) -> Vec<doctor::Check> {
    vec![
        doctor::exec_agent(nanosb_home, search),
        doctor::firmware(nanosb_home, search),
        doctor::gvproxy(nanosb_home, search),
    ]
}

/// Check the runtime files sandboxes need, for `nanosb_home` and the places
/// the runtime also looks (`search`); `can_repair`: the app has a bundled
/// runtime to restore them from.
pub fn runtime_files(nanosb_home: &Path, search: &Search, can_repair: bool) -> RuntimeFiles {
    let problems = file_checks(nanosb_home, search)
        .into_iter()
        .filter(|c| c.status != Status::Ok)
        .map(|c| RuntimeFileProblem {
            file: match c.id.as_str() {
                "exec_agent" => "exec-agent".to_string(),
                other => other.to_string(),
            },
            interactive_only: c.id == "exec_agent",
            warning: c.status == Status::Warn,
            reason: c.message,
        })
        .collect();
    RuntimeFiles {
        problems,
        fix: if can_repair {
            FILES_FIX_REPAIR
        } else {
            FILES_FIX_COPY
        }
        .to_string(),
        can_repair,
    }
}

/// The runtime program (`nanosb-runtime`, which the host also runs as each
/// sandbox's supervisor) at `exe`: missing or not executable (e.g. a dev
/// build's `target/` was cleaned under a running helper), no sandbox can
/// be created or started. A bare name (found on `PATH`) is not checked.
pub fn runtime_program_problem(exe: &Path) -> Option<RuntimeFileProblem> {
    (exe.is_absolute() && !is_executable(exe)).then(|| RuntimeFileProblem {
        file: "nanosb-runtime".into(),
        reason: format!("The runtime program is missing ({}).", exe.display()),
        interactive_only: false,
        warning: false,
    })
}

/// Run every check for starting `exe` on `nanosb_home`, with the app's
/// runtime folder `runtime_dir` (`None`: a dev build without one).
pub fn run(exe: &Path, nanosb_home: &Path, runtime_dir: Option<&Path>, host: &dyn Host) -> Report {
    let mut report = Report::default();
    if let Some(fatal) = kvm_problem(host.kvm()) {
        report.fatal = Some(fatal);
        return report;
    }
    if let Some(free) = host.free_bytes(nanosb_home) {
        if free < DISK_FATAL_BYTES {
            report.fatal = Some(Problem::new(
                format!(
                    "The disk that holds {} is full ({} MB free), so the runtime cannot start.",
                    nanosb_home.display(),
                    free / (1024 * 1024)
                ),
                "Free up disk space, then restart the runtime.",
            ));
            return report;
        }
        if free < DISK_LOW_BYTES {
            report.warnings.push(Problem::new(
                format!(
                    "Only {} MB free on the disk that holds {}; images and sandbox disks need room.",
                    free / (1024 * 1024),
                    nanosb_home.display()
                ),
                "Free up disk space.",
            ));
        }
    }
    if host.needs_entitlement() {
        check_entitlement(exe, nanosb_home, runtime_dir, host, &mut report);
    }
    if let Some(dir) = runtime_dir {
        fix_gvproxy_bits(dir, &mut report);
    }
    report
}

/// `/dev/kvm` missing or out of the user's reach: no sandbox can boot
/// ([`nanosb_host::doctor::kvm`]).
pub fn kvm_problem(kvm: Kvm) -> Option<Problem> {
    doctor::kvm(kvm)
        .filter(doctor::Check::is_fail)
        .map(|c| Problem::new(c.message.clone(), c.hint().unwrap_or_default()))
}

/// The signature check for the startup screen: a helper of the app's own
/// runtime folder without the entitlement is re-signed first (as [`run`]
/// does); then the doctor's [`nanosb_host::doctor::entitlement`] row, with
/// Repair as the fix for the app's own helper. `None` off macOS, or when
/// the signature cannot be read.
pub fn signature_check(
    exe: &Path,
    nanosb_home: &Path,
    runtime_dir: Option<&Path>,
    host: &dyn Host,
    probe: &dyn doctor::Probe,
) -> Option<doctor::Check> {
    if !host.needs_entitlement() {
        return None;
    }
    let mut report = Report::default();
    check_entitlement(exe, nanosb_home, runtime_dir, host, &mut report);
    let plist = runtime_dir
        .unwrap_or(nanosb_home)
        .join("entitlements.plist");
    let mut check = doctor::entitlement(exe, &plist, probe)?;
    if let Some(fixed) = report.fixed.first() {
        check.message = fixed.clone();
    }
    let ours = runtime_dir.is_some_and(|d| exe.parent() == Some(d.join("bin").as_path()));
    if check.is_fail() && ours {
        check.fix = Some(FILES_FIX_REPAIR.to_string());
        check.command = None;
    }
    Some(check)
}

/// A helper without the hypervisor entitlement: signed ad hoc with it when
/// it is the app's own (`<runtime_dir>/bin`, with
/// `<runtime_dir>/entitlements.plist`), else reported. One that carries it
/// (or whose signature cannot be read) is left alone.
fn check_entitlement(
    exe: &Path,
    nanosb_home: &Path,
    runtime_dir: Option<&Path>,
    host: &dyn Host,
    report: &mut Report,
) {
    if host.has_hypervisor_entitlement(exe) != Some(false) {
        return;
    }
    let ours = runtime_dir.is_some_and(|d| exe.parent() == Some(d.join("bin").as_path()));
    let plist = runtime_dir
        .unwrap_or(nanosb_home)
        .join("entitlements.plist");
    if ours && plist.is_file() {
        match host.resign(exe, &plist) {
            Ok(()) if host.has_hypervisor_entitlement(exe) == Some(true) => {
                report.fixed.push(format!(
                    "Re-signed {} with the hypervisor entitlement.",
                    exe.display()
                ));
                return;
            }
            Ok(()) => {}
            Err(e) => eprintln!("nanosb-desktop: cannot re-sign {}: {e}", exe.display()),
        }
    }
    report.warnings.push(Problem::new(
        format!(
            "The runtime helper {} is not signed with the hypervisor entitlement, so sandboxes cannot start.",
            exe.display()
        ),
        if ours {
            FILES_FIX_REPAIR.to_string()
        } else {
            format!(
                "Re-sign it: codesign --force --sign - --entitlements {} {}",
                plist.display(),
                exe.display()
            )
        },
    ));
}

/// `<runtime_dir>/bin/gvproxy` without its `x` bits gets them back (a
/// missing or still unusable one is a [`runtime_files`] problem).
fn fix_gvproxy_bits(runtime_dir: &Path, report: &mut Report) {
    let ours = runtime_dir.join("bin/gvproxy");
    if !ours.is_file() || is_executable(&ours) {
        return;
    }
    match make_executable(&ours) {
        Ok(()) => report
            .fixed
            .push(format!("Made {} executable.", ours.display())),
        Err(e) => eprintln!(
            "nanosb-desktop: cannot make {} executable: {e}",
            ours.display()
        ),
    }
}

fn is_executable(path: &Path) -> bool {
    doctor::is_executable(path)
}

fn make_executable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path)?.permissions().mode();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode | 0o755))
}

/// The real host: `/dev/kvm` on Linux, `codesign` on macOS, `statvfs` for free space.
pub struct RealHost;

impl Host for RealHost {
    fn kvm(&self) -> Kvm {
        doctor::real_kvm()
    }

    fn needs_entitlement(&self) -> bool {
        cfg!(target_os = "macos")
    }

    fn has_hypervisor_entitlement(&self, exe: &Path) -> Option<bool> {
        doctor::codesign_entitlement(exe)
    }

    fn resign(&self, exe: &Path, entitlements: &Path) -> std::io::Result<()> {
        let status = std::process::Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-", "--entitlements"])
            .arg(entitlements)
            .arg(exe)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(std::io::Error::other(format!("codesign {status}")))
        }
    }

    fn free_bytes(&self, path: &Path) -> Option<u64> {
        free_bytes(path)
    }
}

/// Free bytes (for an unprivileged user) on the filesystem holding `path`,
/// or its nearest existing ancestor.
pub fn free_bytes(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let existing = path.ancestors().find(|p| p.exists())?;
    let c = std::ffi::CString::new(existing.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c` is a valid NUL-terminated path and `st` a writable statvfs.
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    #[allow(clippy::unnecessary_cast)] // the field types differ by platform
    Some(st.f_bavail as u64 * st.f_frsize as u64)
}

#[cfg(test)]
#[path = "preflight_tests.rs"]
mod tests;
