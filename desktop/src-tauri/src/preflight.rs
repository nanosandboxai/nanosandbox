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
//!
//! **Windows**: no `/dev/kvm`, no entitlement and no exec bits. The runtime
//! files are the WHP support files beside the helper that runs
//! (`NANOSB_DEPS_DIR` when set; else the folder of the helper that runs;
//! else the app's `<runtime_dir>\bin`; else `$NANOSB_HOME\bin`):
//! `krun.dll`, `libkrunfw.dll`, `krun-init` and `gvproxy.exe` (every
//! networked sandbox needs it, so a missing one blocks), plus the exec agent
//! there or in the guest-bin folder ([`windows_file_checks`]). The machine
//! checks `nanosb doctor` runs (Windows 11, x64, firmware virtualization,
//! Windows Hypervisor Platform, a WHP partition as this user) are the
//! startup screen's host checks there ([`machine_checks`]) and are run once
//! per app run with the runtime files: a failed one is a problem that stops
//! New sandbox, with its own fix ([`add_machine_problems`]).

use serde::Serialize;
use std::path::{Path, PathBuf};
use ts_rs::TS;

use nanosb_host::doctor::{self, Status};
/// `/dev/kvm` as the current user sees it ([`Host::kvm`]), the device
/// path, the firmware library name, the runtime's search order and the
/// folder rules: shared with `nanosb doctor` ([`nanosb_host::doctor`]).
pub use nanosb_host::doctor::{
    firmware_dir_for, firmware_dir_in, install_root, looks_loadable, Kvm, Search, KVM_DEVICE,
    LIBKRUNFW,
};
use nanosb_platform::shell::word_or;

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
    /// Machine prerequisites that fail (Windows: the `nanosb doctor`
    /// machine checks); none elsewhere.
    fn machine_problems(&self) -> Vec<Problem> {
        Vec::new()
    }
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

/// The fix line for this build.
fn files_fix(can_repair: bool) -> String {
    if can_repair {
        FILES_FIX_REPAIR
    } else {
        FILES_FIX_COPY
    }
    .to_string()
}

/// The doctor's file checks in the banner's order: the exec agent, the
/// firmware, `gvproxy` ([`nanosb_host::doctor`]); on Windows the WHP
/// support files ([`windows_file_checks`]).
#[cfg(unix)]
pub fn file_checks(nanosb_home: &Path, search: &Search) -> Vec<doctor::Check> {
    vec![
        doctor::exec_agent(nanosb_home, search),
        doctor::firmware(nanosb_home, search),
        doctor::gvproxy(nanosb_home, search),
    ]
}

/// The WHP support files and the exec agent ([`windows_file_checks`]).
#[cfg(windows)]
pub fn file_checks(nanosb_home: &Path, search: &Search) -> Vec<doctor::Check> {
    windows_file_checks(nanosb_home, search)
}

/// Check the runtime files sandboxes need, for `nanosb_home` and the places
/// the runtime also looks (`search`); `can_repair`: the app has a bundled
/// runtime to restore them from.
pub fn runtime_files(nanosb_home: &Path, search: &Search, can_repair: bool) -> RuntimeFiles {
    files_of(file_checks(nanosb_home, search), can_repair)
}

/// [`RuntimeFiles`] from file checks: every check that is not ok is a
/// problem (the exec agent only for interactive sandboxes, a warning never
/// blocks).
fn files_of(checks: Vec<doctor::Check>, can_repair: bool) -> RuntimeFiles {
    let problems = checks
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
        fix: files_fix(can_repair),
        can_repair,
    }
}

/// The WHP support files the Windows runtime loads from its folder
/// (`nanosb_win_vmm::spec`: `KRUN_DLL`, `KRUNFW_DLL`, `KRUN_INIT`).
pub const WINDOWS_SUPPORT_FILES: [&str; 3] = ["krun.dll", "libkrunfw.dll", "krun-init"];

/// The folder the Windows runtime loads its support files from:
/// `search.deps_dir` (`NANOSB_DEPS_DIR`), else the folder of the helper that
/// runs (`search.helper_dir`), else the app's runtime folder's `bin\`
/// (`search.runtime_dir`), else `$NANOSB_HOME\bin`.
pub fn windows_support_dir(nanosb_home: &Path, search: &Search) -> PathBuf {
    search
        .deps_dir
        .clone()
        .or_else(|| search.helper_dir.clone())
        .or_else(|| search.runtime_dir.as_ref().map(|d| d.join("bin")))
        .unwrap_or_else(|| nanosb_home.join("bin"))
}

fn file_check(id: &str, name: &str, status: Status, message: String) -> doctor::Check {
    doctor::Check {
        id: id.into(),
        name: name.into(),
        status,
        message,
        fix: None,
        command: None,
    }
}

/// Windows: the WHP support files and `gvproxy.exe` in the support folder
/// ([`windows_support_dir`]) and the exec agent (the guest-bin folder, else
/// beside the support files), as checks. A missing `gvproxy.exe` fails:
/// every networked sandbox needs it. Pure path logic: runs on every platform
/// in the tests.
pub fn windows_file_checks(nanosb_home: &Path, search: &Search) -> Vec<doctor::Check> {
    let deps = windows_support_dir(nanosb_home, search);
    let mut checks = Vec::new();
    for name in WINDOWS_SUPPORT_FILES {
        let path = deps.join(name);
        let (status, message) = if !path.is_file() {
            (
                Status::Fail,
                format!(
                    "The runtime files are incomplete: {name} is missing from {}.",
                    deps.display()
                ),
            )
        } else if name.ends_with(".dll") && !looks_loadable(&path) {
            (
                Status::Fail,
                format!(
                    "The runtime files are damaged: {} is not a loadable library.",
                    path.display()
                ),
            )
        } else {
            (Status::Ok, format!("found ({})", path.display()))
        };
        checks.push(file_check(name, name, status, message));
    }
    let guest_bin = doctor::guest_bin_dir(nanosb_home, search);
    let agent = [guest_bin.join("exec-agent"), deps.join("exec-agent")]
        .into_iter()
        .find(|p| p.is_file());
    let (status, message) = match agent {
        None => (
            Status::Fail,
            format!(
                "The runtime files are incomplete: exec-agent is missing from {}.",
                deps.display()
            ),
        ),
        Some(a) if !is_elf(&a) => (
            Status::Fail,
            format!(
                "The runtime files are damaged: {} is not a Linux executable.",
                a.display()
            ),
        ),
        Some(a) => (Status::Ok, format!("found ({})", a.display())),
    };
    checks.push(file_check("exec_agent", "Guest agent", status, message));
    let gv = deps.join("gvproxy.exe");
    checks.push(if gv.is_file() {
        file_check(
            "gvproxy",
            "gvproxy",
            Status::Ok,
            "available (full outbound networking)".into(),
        )
    } else {
        file_check(
            "gvproxy",
            "gvproxy",
            Status::Fail,
            format!(
                "The runtime files are incomplete: gvproxy.exe is missing from {}, so networked sandboxes cannot start.",
                deps.display()
            ),
        )
    });
    checks
}

/// [`windows_file_checks`] as [`RuntimeFiles`] (Windows' [`runtime_files`];
/// callable on every platform in the tests).
#[cfg(test)]
pub fn runtime_files_windows(
    nanosb_home: &Path,
    search: &Search,
    can_repair: bool,
) -> RuntimeFiles {
    files_of(windows_file_checks(nanosb_home, search), can_repair)
}

/// Whether `path` starts like an ELF executable (the guest is Linux).
fn is_elf(path: &Path) -> bool {
    use std::io::Read;
    let mut magic = [0u8; 4];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut magic))
        .is_ok()
        && magic == [0x7f, b'E', b'L', b'F']
}

/// [`RuntimeFiles::problems`]' `file` for a machine prerequisite that fails
/// ([`Host::machine_problems`]: Windows Hypervisor Platform and the other
/// `nanosb doctor` machine checks).
pub const MACHINE_FILE: &str = "machine";

/// Add the failed machine checks to `files` as problems that stop every
/// create (a sandbox cannot start without them), first. Each has its own
/// fix: when nothing else is missing it is the fix line; otherwise it ends
/// its own reason and the fix line stays the runtime files' one.
pub fn add_machine_problems(files: &mut RuntimeFiles, machine: &[Problem]) {
    if machine.is_empty() {
        return;
    }
    let alone = files.problems.is_empty();
    let added = machine.iter().map(|m| RuntimeFileProblem {
        file: MACHINE_FILE.into(),
        reason: if alone {
            m.problem.clone()
        } else {
            m.sentence()
        },
        interactive_only: false,
        warning: false,
    });
    files.problems.splice(0..0, added);
    if alone {
        files.fix = machine
            .iter()
            .map(|m| m.fix.as_str())
            .filter(|f| !f.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
    }
}

/// The machine checks of `nanosb doctor` as the startup screen's host
/// checks (Windows: `nanosb-win-setup`, every check with its status and
/// fix); none elsewhere (the doctor's [`nanosb_host::doctor::host_checks`]
/// cover macOS and Linux).
#[cfg(windows)]
pub fn machine_checks() -> Vec<doctor::Check> {
    let report = nanosb_win_setup::run(&nanosb_win_setup::Options::default());
    report
        .checks
        .into_iter()
        .map(|c| doctor::Check {
            id: c.id.to_string(),
            name: c.title.to_string(),
            status: match c.status {
                nanosb_win_setup::Status::Pass => Status::Ok,
                nanosb_win_setup::Status::Warn => Status::Warn,
                nanosb_win_setup::Status::Fail => Status::Fail,
            },
            message: c.detail,
            fix: c.fix,
            command: None,
        })
        .collect()
}

/// The machine checks of `nanosb doctor` (Windows only).
#[cfg(not(windows))]
pub fn machine_checks() -> Vec<doctor::Check> {
    Vec::new()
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

/// Whether the app's own helper, signed as it is, can load the VM firmware
/// (`nanosb-runtime internal-check-firmware`): every file can be in place
/// and macOS still refuse the load, and then no sandbox starts. `None` off
/// macOS, and for a helper outside the app's runtime folder (it may be older
/// and not know the command).
pub fn firmware_load_check(
    exe: &Path,
    nanosb_home: &Path,
    runtime_dir: Option<&Path>,
) -> Option<doctor::Check> {
    let dir = runtime_dir?;
    if !cfg!(target_os = "macos") || exe.parent() != Some(dir.join("bin").as_path()) {
        return None;
    }
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("internal-check-firmware")
        .env("NANOSB_HOME", nanosb_home)
        .env("NANOSB_RUNTIME_DIR", dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    // (It may have been installed a moment ago.)
    let out = nanosb_platform::process::spawn_within(&mut cmd, crate::runtime_mgr::VERSION_TIMEOUT)
        .and_then(|child| child.wait_with_output());
    let problem = match out {
        Ok(o) if o.status.success() => None,
        Ok(o) => Some(String::from_utf8_lossy(&o.stderr).trim().to_string()),
        Err(e) => Some(format!("{}: {e}", exe.display())),
    };
    Some(doctor::Check {
        id: "firmware_load".into(),
        name: "VM firmware loads".into(),
        status: if problem.is_none() {
            Status::Ok
        } else {
            Status::Fail
        },
        fix: problem.is_some().then(|| FILES_FIX_REPAIR.to_string()),
        message: match problem {
            None => "the runtime can load it".into(),
            Some(why) => {
                format!("The runtime cannot load the VM firmware, so no sandbox can start. {why}")
            }
        },
        command: None,
    })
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
                word_or(&plist.to_string_lossy(), "entitlements"),
                word_or(&exe.to_string_lossy(), "program")
            )
        },
    ));
}

/// Windows has no exec bits.
#[cfg(windows)]
fn fix_gvproxy_bits(_runtime_dir: &Path, _report: &mut Report) {}

/// `<runtime_dir>/bin/gvproxy` without its `x` bits gets them back (a
/// missing or still unusable one is a [`runtime_files`] problem).
#[cfg(unix)]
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

#[cfg(unix)]
fn make_executable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path)?.permissions().mode();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode | 0o755))
}

/// The real host: `/dev/kvm` on Linux, `codesign` on macOS, `statvfs` for
/// free space (Windows: `GetDiskFreeSpaceExW`, and the machine checks).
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
        let mut cmd = std::process::Command::new("/usr/bin/codesign");
        cmd.args(["--force", "--sign", "-", "--entitlements"])
            .arg(entitlements)
            .arg(exe)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        nanosb_platform::process::no_inherited_fds(&mut cmd);
        let status = cmd.status()?;
        if status.success() {
            Ok(())
        } else {
            Err(std::io::Error::other(format!("codesign {status}")))
        }
    }

    fn free_bytes(&self, path: &Path) -> Option<u64> {
        free_bytes(path)
    }

    /// Windows: the machine checks of `nanosb doctor` (`nanosb-win-setup`);
    /// each failed one stops creates ([`add_machine_problems`]), with its fix.
    #[cfg(windows)]
    fn machine_problems(&self) -> Vec<Problem> {
        machine_checks()
            .into_iter()
            .filter(doctor::Check::is_fail)
            .map(|c| {
                Problem::new(
                    format!("{}: {}.", c.name, c.message),
                    c.fix.unwrap_or_default(),
                )
            })
            .collect()
    }
}

/// Free bytes (for this user) on the volume holding `path`, or its nearest
/// existing ancestor (`nanosb_platform::sys::disk_free_bytes`).
#[cfg(windows)]
pub fn free_bytes(path: &Path) -> Option<u64> {
    let existing = path.ancestors().find(|p| p.exists())?;
    nanosb_platform::sys::disk_free_bytes(existing)
}

/// Free bytes (for an unprivileged user) on the filesystem holding `path`,
/// or its nearest existing ancestor.
#[cfg(unix)]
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
