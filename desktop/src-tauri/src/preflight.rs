//! Pre-flight checks before the app starts a `nanosb-runtime` helper, each
//! with a plain fix (and applied when it is safe to apply it here).
//!
//! * macOS: the helper must be signed with the hypervisor entitlement
//!   (`com.apple.security.hypervisor`), or every sandbox fails to boot. A
//!   helper under `$NANOSB_HOME/bin` (installed by the app, `install.sh` or an
//!   SDK) is re-signed ad hoc with `$NANOSB_HOME/entitlements.plist`, exactly
//!   like `scripts/sdk/ensure-runtime.sh`; any other helper is only reported.
//! * `libkrunfw` is present (where the runtime looks for it) and looks like a
//!   loadable library (a Mach-O / ELF header).
//! * `gvproxy` is executable (one under `$NANOSB_HOME/bin` gets its `x` bits
//!   back).
//! * There is free disk space on the disk holding `$NANOSB_HOME`.
//!
//! (The Unix-socket path length is checked first, by `runtime_mgr`.)
//!
//! Only a nearly full disk stops the start ([`Report::fatal`]): the helper
//! itself serves without the rest, and the CLI may use files from elsewhere,
//! so they are warnings the app shows once.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// One problem and how to fix it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// What is wrong and what it breaks ("libkrunfw is missing, so sandboxes cannot start.").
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

const REPAIR: &str = "Repair the installation (Settings → Runtime & storage).";
const HYPERVISOR_ENTITLEMENT: &str = "com.apple.security.hypervisor";

/// What the checks ask of the host (faked in tests).
pub trait Host {
    /// Whether the hypervisor entitlement applies (macOS).
    fn needs_entitlement(&self) -> bool;
    /// Whether `exe` is signed with the hypervisor entitlement (`None`: cannot tell).
    fn has_hypervisor_entitlement(&self, exe: &Path) -> Option<bool>;
    /// Re-sign `exe` ad hoc with `entitlements`.
    fn resign(&self, exe: &Path, entitlements: &Path) -> std::io::Result<()>;
    /// Free bytes on the filesystem holding `path` (`None`: unknown).
    fn free_bytes(&self, path: &Path) -> Option<u64>;
}

/// Where else (besides `$NANOSB_HOME`) the runtime finds its files.
#[derive(Debug, Clone, Default)]
pub struct Search {
    /// Directories that may hold `libkrunfw*` (after `$NANOSB_HOME/libs`).
    pub lib_dirs: Vec<PathBuf>,
    /// Directories that may hold `gvproxy` (after `$NANOSB_HOME/bin`).
    pub bin_dirs: Vec<PathBuf>,
}

impl Search {
    /// The runtime's own search order: `~/.nanosandbox`, `PATH`, the
    /// well-known system locations (runtime `preload_libkrunfw`,
    /// `GvproxyManager::find_binary`).
    pub fn real(path_env: Option<&OsStr>) -> Self {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from);
        let mut lib_dirs: Vec<PathBuf> = home.iter().map(|h| h.join(".nanosandbox/libs")).collect();
        lib_dirs.extend(
            [
                "/opt/homebrew/lib",
                "/usr/local/lib",
                "/usr/local/lib64",
                "/usr/lib",
                "/usr/lib64",
                "/usr/lib/x86_64-linux-gnu",
                "/usr/lib/aarch64-linux-gnu",
            ]
            .map(PathBuf::from),
        );
        let mut bin_dirs: Vec<PathBuf> = path_env
            .into_iter()
            .flat_map(std::env::split_paths)
            .filter(|d| !d.as_os_str().is_empty())
            .collect();
        bin_dirs.extend(home.iter().map(|h| h.join(".nanosandbox/bin")));
        bin_dirs.extend(
            [
                "/usr/local/bin",
                "/opt/homebrew/bin",
                "/usr/bin",
                "/usr/libexec/podman",
            ]
            .map(PathBuf::from),
        );
        Self { lib_dirs, bin_dirs }
    }
}

/// Run every check for starting `exe` on `nanosb_home`.
pub fn run(exe: &Path, nanosb_home: &Path, search: &Search, host: &dyn Host) -> Report {
    let mut report = Report::default();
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
        check_entitlement(exe, nanosb_home, host, &mut report);
    }
    check_libkrunfw(nanosb_home, search, &mut report);
    check_gvproxy(nanosb_home, search, &mut report);
    report
}

fn check_entitlement(exe: &Path, nanosb_home: &Path, host: &dyn Host, report: &mut Report) {
    if host.has_hypervisor_entitlement(exe) != Some(false) {
        return;
    }
    let ours = exe.parent() == Some(nanosb_home.join("bin").as_path());
    let plist = nanosb_home.join("entitlements.plist");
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
            REPAIR.to_string()
        } else {
            format!(
                "Re-sign it: codesign --force --sign - --entitlements {} {}",
                plist.display(),
                exe.display()
            )
        },
    ));
}

fn check_libkrunfw(nanosb_home: &Path, search: &Search, report: &mut Report) {
    let dirs = std::iter::once(nanosb_home.join("libs")).chain(search.lib_dirs.iter().cloned());
    let found = dirs.into_iter().find_map(|dir| {
        let mut libs: Vec<PathBuf> = std::fs::read_dir(&dir)
            .ok()?
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("libkrunfw"))
            .map(|e| e.path())
            .collect();
        libs.sort();
        libs.into_iter().find(|p| p.is_file())
    });
    match found {
        None => report.warnings.push(Problem::new(
            "libkrunfw is missing, so sandboxes cannot start.",
            REPAIR,
        )),
        Some(lib) if !looks_loadable(&lib) => report.warnings.push(Problem::new(
            format!(
                "libkrunfw at {} is damaged, so sandboxes cannot start.",
                lib.display()
            ),
            REPAIR,
        )),
        Some(_) => {}
    }
}

/// Whether `path` starts like a shared library (Mach-O, fat Mach-O or ELF).
pub fn looks_loadable(path: &Path) -> bool {
    use std::io::Read;
    let mut magic = [0u8; 4];
    let ok = std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut magic));
    ok.is_ok()
        && matches!(
            magic,
            [0xcf, 0xfa, 0xed, 0xfe]
                | [0xfe, 0xed, 0xfa, 0xcf]
                | [0xce, 0xfa, 0xed, 0xfe]
                | [0xca, 0xfe, 0xba, 0xbe]
                | [0x7f, b'E', b'L', b'F']
        )
}

fn check_gvproxy(nanosb_home: &Path, search: &Search, report: &mut Report) {
    let ours = nanosb_home.join("bin/gvproxy");
    if ours.is_file() {
        if is_executable(&ours) {
            return;
        }
        match make_executable(&ours) {
            Ok(()) => report
                .fixed
                .push(format!("Made {} executable.", ours.display())),
            Err(e) => report.warnings.push(Problem::new(
                format!(
                    "gvproxy at {} is not executable ({e}), so sandboxes have no network.",
                    ours.display()
                ),
                REPAIR,
            )),
        }
        return;
    }
    if !search
        .bin_dirs
        .iter()
        .any(|d| is_executable(&d.join("gvproxy")))
    {
        report.warnings.push(Problem::new(
            "gvproxy is missing, so sandboxes have no network.",
            REPAIR,
        ));
    }
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

fn make_executable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path)?.permissions().mode();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode | 0o755))
}

/// The real host: `codesign` on macOS, `statvfs` for free space.
pub struct RealHost;

impl Host for RealHost {
    fn needs_entitlement(&self) -> bool {
        cfg!(target_os = "macos")
    }

    fn has_hypervisor_entitlement(&self, exe: &Path) -> Option<bool> {
        let out = std::process::Command::new("/usr/bin/codesign")
            .args(["-d", "--entitlements", "-", "--xml"])
            .arg(exe)
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        if !out.status.success() {
            // "code object is not signed at all": no entitlement.
            let err = String::from_utf8_lossy(&out.stderr);
            return err.contains("not signed").then_some(false);
        }
        let xml = String::from_utf8_lossy(&out.stdout);
        Some(xml.contains(HYPERVISOR_ENTITLEMENT))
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
