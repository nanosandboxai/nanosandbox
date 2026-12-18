//! Pre-flight checks: before the app starts a `nanosb-runtime` helper, and
//! of the runtime files sandboxes need, each with a plain fix.
//!
//! Before a start ([`run`], fixed here when it is safe):
//!
//! * macOS: the helper must be signed with the hypervisor entitlement
//!   (`com.apple.security.hypervisor`), or every sandbox fails to boot. A
//!   helper under `$NANOSB_HOME/bin` (installed by the app, `install.sh` or an
//!   SDK) is re-signed ad hoc with `$NANOSB_HOME/entitlements.plist`, exactly
//!   like `scripts/sdk/ensure-runtime.sh`; any other helper is only reported.
//! * `gvproxy` under `$NANOSB_HOME/bin` gets its `x` bits back.
//! * There is free disk space on the disk holding `$NANOSB_HOME`.
//!
//! (The Unix-socket path length is checked first, by `runtime_mgr`.)
//!
//! Only a nearly full disk stops the start ([`Report::fatal`]): the helper
//! itself serves without the rest, so the others are warnings the app shows
//! once.
//!
//! The runtime files ([`runtime_files`], checked at any time, whether the
//! app started the helper or reuses one): the files a sandbox needs where
//! the runtime and the host look for them — the guest exec agent
//! (`$NANOSB_HOME/guest-bin/exec-agent`, or `NANOSB_GUEST_BIN_DIR`; only an
//! interactive sandbox needs it), `libkrunfw` ([`LIBKRUNFW`]) and `gvproxy`.
//! A missing or unusable one does not stop the helper (it serves without
//! them); the app shows it as a banner and New sandbox refuses to create
//! until it is fixed.
//!
//! **Windows**: no entitlement and no exec bits. The runtime files are the
//! WHP support files beside the helper that runs (`NANOSB_DEPS_DIR` when
//! set; the installed helper's folder `$NANOSB_HOME\bin` when no helper is
//! known yet): `krun.dll`, `libkrunfw.dll`, `krun-init` and
//! `gvproxy.exe` (every networked sandbox needs it, so a missing one
//! blocks), plus the exec agent there or in the guest-bin folder. Before a
//! The machine checks `nanosb doctor` runs (Windows 11, x64, firmware
//! virtualization, Windows Hypervisor Platform, a WHP partition as this
//! user) are run once per app run with the runtime files: a failed one is a
//! problem that stops New sandbox, with its own fix
//! ([`add_machine_problems`]).

use serde::Serialize;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use ts_rs::TS;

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
    /// Machine prerequisites that fail (Windows: the `nanosb doctor`
    /// machine checks); none elsewhere.
    fn machine_problems(&self) -> Vec<Problem> {
        Vec::new()
    }
}

/// Where else (besides `$NANOSB_HOME`) the runtime finds its files.
#[derive(Debug, Clone, Default)]
pub struct Search {
    /// `HOME`: the runtime's firmware folder is `~/.nanosandbox/libs` when
    /// `$NANOSB_HOME` is not an existing absolute folder ([`firmware_dir_for`]).
    pub home: Option<PathBuf>,
    /// System directories that may hold [`LIBKRUNFW`] (after the firmware
    /// folder).
    pub lib_dirs: Vec<PathBuf>,
    /// `PATH`'s directories: the runtime takes an executable `gvproxy`
    /// there first (`which gvproxy`), before `$NANOSB_HOME/bin`.
    pub path_dirs: Vec<PathBuf>,
    /// Directories that may hold `gvproxy` after `$NANOSB_HOME/bin`
    /// (`~/.nanosandbox/bin`, `~/.local/bin`, the system folders): the
    /// runtime takes the first that exists.
    pub bin_dirs: Vec<PathBuf>,
    /// `NANOSB_GUEST_BIN_DIR`: the exec agent's folder instead of
    /// `$NANOSB_HOME/guest-bin` (`nanosb_host::deploy::guest_bin_dir`).
    pub guest_bin: Option<PathBuf>,
    /// Windows: `NANOSB_DEPS_DIR`, the WHP support files' folder instead of
    /// the helper's own.
    pub deps_dir: Option<PathBuf>,
    /// Windows: the folder of the helper that runs (or will run), where the
    /// runtime loads its support files when `NANOSB_DEPS_DIR` is not set;
    /// `$NANOSB_HOME\bin` when it is not known.
    pub helper_dir: Option<PathBuf>,
}

/// The firmware library the runtime loads by this exact name (runtime
/// `preload_libkrunfw` on macOS; `dlopen` of the soname on Linux).
#[cfg(target_os = "macos")]
pub const LIBKRUNFW: &str = "libkrunfw.5.dylib";
/// The firmware library the runtime loads by this exact name (runtime
/// `preload_libkrunfw` on macOS; `dlopen` of the soname on Linux).
#[cfg(not(target_os = "macos"))]
pub const LIBKRUNFW: &str = "libkrunfw.so.5";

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

/// The WHP support files the Windows runtime loads from its folder
/// (`nanosb_win_vmm::spec`: `KRUN_DLL`, `KRUNFW_DLL`, `KRUN_INIT`).
pub const WINDOWS_SUPPORT_FILES: [&str; 3] = ["krun.dll", "libkrunfw.dll", "krun-init"];

/// Windows: check the WHP support files and `gvproxy.exe` in the support
/// folder (`search.deps_dir`, else the helper's own folder
/// `search.helper_dir`, else `$NANOSB_HOME\bin`) and the exec agent (the
/// guest-bin folder, else beside the helper). Pure path logic: runs on every
/// platform in the tests.
pub fn runtime_files_windows(
    nanosb_home: &Path,
    search: &Search,
    can_repair: bool,
) -> RuntimeFiles {
    let deps = search
        .deps_dir
        .clone()
        .or_else(|| search.helper_dir.clone())
        .unwrap_or_else(|| nanosb_home.join("bin"));
    let mut problems = Vec::new();
    let blocking = |file: &str, reason: String| RuntimeFileProblem {
        file: file.into(),
        reason,
        interactive_only: false,
        warning: false,
    };
    for name in WINDOWS_SUPPORT_FILES {
        let path = deps.join(name);
        if !path.is_file() {
            problems.push(blocking(
                name,
                format!(
                    "The runtime files are incomplete: {name} is missing from {}.",
                    deps.display()
                ),
            ));
        } else if name.ends_with(".dll") && !looks_loadable(&path) {
            problems.push(blocking(
                name,
                format!(
                    "The runtime files are damaged: {} is not a loadable library.",
                    path.display()
                ),
            ));
        }
    }
    let guest_bin = guest_bin_dir(nanosb_home, search);
    let agent = [guest_bin.join("exec-agent"), deps.join("exec-agent")]
        .into_iter()
        .find(|p| p.is_file());
    let agent_problem = match agent {
        None => Some(format!(
            "The runtime files are incomplete: exec-agent is missing from {}.",
            deps.display()
        )),
        Some(a) if !is_elf(&a) => Some(format!(
            "The runtime files are damaged: {} is not a Linux executable.",
            a.display()
        )),
        Some(_) => None,
    };
    if let Some(reason) = agent_problem {
        problems.push(RuntimeFileProblem {
            file: "exec-agent".into(),
            reason,
            interactive_only: true,
            warning: false,
        });
    }
    if !deps.join("gvproxy.exe").is_file() {
        problems.push(blocking(
            "gvproxy",
            format!(
                "The runtime files are incomplete: gvproxy.exe is missing from {}, so networked sandboxes cannot start.",
                deps.display()
            ),
        ));
    }
    RuntimeFiles {
        problems,
        fix: files_fix(can_repair),
        can_repair,
    }
}

/// Check the runtime files sandboxes need, for `nanosb_home` and the places
/// the runtime also looks (`search`); `can_repair`: the app has a bundled
/// runtime to restore them from.
#[cfg(windows)]
pub fn runtime_files(nanosb_home: &Path, search: &Search, can_repair: bool) -> RuntimeFiles {
    runtime_files_windows(nanosb_home, search, can_repair)
}

/// Check the runtime files sandboxes need, for `nanosb_home` and the places
/// the runtime also looks (`search`); `can_repair`: the app has a bundled
/// runtime to restore them from.
#[cfg(unix)]
pub fn runtime_files(nanosb_home: &Path, search: &Search, can_repair: bool) -> RuntimeFiles {
    let mut problems = Vec::new();
    let incomplete = |file: &str, dir: &Path| {
        format!(
            "The runtime files are incomplete: {file} is missing from {}.",
            dir.display()
        )
    };

    let guest_bin = guest_bin_dir(nanosb_home, search);
    let agent = guest_bin.join("exec-agent");
    let agent_problem = if !agent.is_file() {
        Some(incomplete("exec-agent", &guest_bin))
    } else if !is_elf(&agent) {
        Some(format!(
            "The runtime files are damaged: {} is not a Linux executable.",
            agent.display()
        ))
    } else {
        None
    };
    if let Some(reason) = agent_problem {
        problems.push(RuntimeFileProblem {
            file: "exec-agent".into(),
            reason,
            interactive_only: true,
            warning: false,
        });
    }

    let libs = firmware_dir_for(
        Some(nanosb_home.as_os_str()),
        search.home.as_deref().map(Path::as_os_str),
    )
    .unwrap_or_else(|| nanosb_home.join("libs"));
    let lib_problem = match find_libkrunfw(&libs, search) {
        None => Some(incomplete(&format!("libkrunfw ({LIBKRUNFW})"), &libs)),
        Some(lib) if !looks_loadable(&lib) => Some(format!(
            "The runtime files are damaged: {} is not a loadable library.",
            lib.display()
        )),
        Some(_) => None,
    };
    if let Some(reason) = lib_problem {
        problems.push(RuntimeFileProblem {
            file: "libkrunfw".into(),
            reason,
            interactive_only: false,
            warning: false,
        });
    }

    if let Some(p) = gvproxy_problem(nanosb_home, search) {
        problems.push(p);
    }

    RuntimeFiles {
        problems,
        fix: files_fix(can_repair),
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

/// `gvproxy` as the runtime resolves it (`GvproxyManager::find_binary`): an
/// executable one on `PATH`, else the first that exists in
/// `$NANOSB_HOME/bin`, then `search.bin_dirs`. Missing: a warning (the
/// runtime starts sandboxes with simpler networking). Found but not
/// executable: the runtime would use it and fail every start, so it blocks.
#[cfg(unix)]
fn gvproxy_problem(nanosb_home: &Path, search: &Search) -> Option<RuntimeFileProblem> {
    if search
        .path_dirs
        .iter()
        .any(|d| is_executable(&d.join("gvproxy")))
    {
        return None;
    }
    let found = std::iter::once(nanosb_home.join("bin"))
        .chain(search.bin_dirs.iter().cloned())
        .map(|d| d.join("gvproxy"))
        .find(|p| p.exists());
    match found {
        Some(gv) if is_executable(&gv) => None,
        Some(gv) => Some(RuntimeFileProblem {
            file: "gvproxy".into(),
            reason: format!(
                "The runtime files are damaged: {} is not executable.",
                gv.display()
            ),
            interactive_only: false,
            warning: false,
        }),
        None => Some(RuntimeFileProblem {
            file: "gvproxy".into(),
            reason: format!(
                "gvproxy is missing from {} — sandboxes use simpler networking and may clash on ports.",
                nanosb_home.join("bin").display()
            ),
            interactive_only: false,
            warning: true,
        }),
    }
}

/// `NANOSB_HOME` as the install root: a non-empty absolute path to an
/// existing folder, else `None` (the default `~/.nanosandbox` applies).
///
/// Mirrors `runtime_config::install_root` (see [`firmware_dir_for`]).
pub fn install_root(nanosb_home: Option<&OsStr>) -> Option<PathBuf> {
    nanosb_home
        .filter(|h| !h.is_empty())
        .map(Path::new)
        .filter(|h| h.is_absolute() && h.is_dir())
        .map(Path::to_path_buf)
}

/// The one folder the runtime loads [`LIBKRUNFW`] from (and the only one
/// its macOS Seatbelt profile lets the VM read): with no install root
/// ([`install_root`]) `$HOME/.nanosandbox/libs`; else `$NANOSB_HOME/libs` if
/// it holds the library, else `$HOME/.nanosandbox/libs` if that does, else
/// `$NANOSB_HOME/libs` (where a missing library is expected). Canonical when
/// it exists.
///
/// Mirrors `runtime_config::firmware_dir_for` (the desktop does not link the
/// runtime's crates); both run the cases in
/// `runtime/crates/runtime-config/tests/firmware-dir-cases.json`.
pub fn firmware_dir_for(nanosb_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    let home_libs = home
        .filter(|h| !h.is_empty())
        .map(|h| Path::new(h).join(".nanosandbox/libs"));
    let libs = match install_root(nanosb_home) {
        None => home_libs?,
        Some(root) => {
            let ours = root.join("libs");
            if ours.join(LIBKRUNFW).is_file() {
                ours
            } else {
                match home_libs.filter(|h| h.join(LIBKRUNFW).is_file()) {
                    Some(home_libs) => home_libs,
                    None => ours,
                }
            }
        }
    };
    // A missing folder has no canonical form: keep the literal path.
    Some(libs.canonicalize().unwrap_or(libs))
}

/// The exec agent's folder: `NANOSB_GUEST_BIN_DIR`, else
/// `$NANOSB_HOME/guest-bin` for an install root, else
/// `~/.nanosandbox/guest-bin` (mirrors `nanosb_host::deploy::guest_bin_dir`).
fn guest_bin_dir(nanosb_home: &Path, search: &Search) -> PathBuf {
    if let Some(dir) = &search.guest_bin {
        return dir.clone();
    }
    match (install_root(Some(nanosb_home.as_os_str())), &search.home) {
        (Some(root), _) => root.join("guest-bin"),
        (None, Some(home)) => home.join(".nanosandbox/guest-bin"),
        #[cfg(unix)]
        (None, None) => PathBuf::from("/tmp/.nanosandbox/guest-bin"),
        // Windows has no `/tmp`: the folder under `$NANOSB_HOME` as given.
        #[cfg(windows)]
        (None, None) => nanosb_home.join("guest-bin"),
    }
}

/// The first [`LIBKRUNFW`] the runtime would load: the firmware folder
/// `libs` ([`firmware_dir_for`]), then the system `search.lib_dirs`.
#[cfg(unix)]
fn find_libkrunfw(libs: &Path, search: &Search) -> Option<PathBuf> {
    std::iter::once(libs.to_path_buf())
        .chain(search.lib_dirs.iter().cloned())
        .map(|dir| dir.join(LIBKRUNFW))
        .find(|p| p.is_file())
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

impl Search {
    /// Windows: the user's profile as home, `NANOSB_DEPS_DIR` and
    /// `NANOSB_GUEST_BIN_DIR`; no system folders (the runtime loads its
    /// files from its own folder only).
    #[cfg(windows)]
    pub fn real(_path_env: Option<&OsStr>) -> Self {
        Self {
            home: Some(nanosb_platform::sys::user_home()),
            guest_bin: std::env::var_os("NANOSB_GUEST_BIN_DIR")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            deps_dir: std::env::var_os("NANOSB_DEPS_DIR")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            ..Self::default()
        }
    }

    /// The runtime's own search order: `~/.nanosandbox` (`HOME`), `PATH`, the
    /// well-known system locations (runtime `preload_libkrunfw`,
    /// `GvproxyManager::find_binary`).
    #[cfg(unix)]
    pub fn real(path_env: Option<&OsStr>) -> Self {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from);
        let lib_dirs = [
            "/opt/homebrew/lib",
            "/usr/local/lib",
            "/usr/local/lib64",
            "/usr/lib",
            "/usr/lib64",
            "/usr/lib/x86_64-linux-gnu",
            "/usr/lib/aarch64-linux-gnu",
        ]
        .map(PathBuf::from)
        .to_vec();
        let path_dirs: Vec<PathBuf> = path_env
            .into_iter()
            .flat_map(std::env::split_paths)
            .filter(|d| !d.as_os_str().is_empty())
            .collect();
        let mut bin_dirs: Vec<PathBuf> = Vec::new();
        bin_dirs.extend(home.iter().map(|h| h.join(".nanosandbox/bin")));
        bin_dirs.extend(home.iter().map(|h| h.join(".local/bin")));
        bin_dirs.extend(
            [
                "/usr/local/bin",
                "/opt/homebrew/bin",
                "/usr/bin",
                "/usr/libexec/podman",
            ]
            .map(PathBuf::from),
        );
        let guest_bin = std::env::var_os("NANOSB_GUEST_BIN_DIR").map(PathBuf::from);
        Self {
            home,
            lib_dirs,
            path_dirs,
            bin_dirs,
            guest_bin,
            deps_dir: None,
            helper_dir: None,
        }
    }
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

/// Run every check for starting `exe` on `nanosb_home`.
pub fn run(exe: &Path, nanosb_home: &Path, host: &dyn Host) -> Report {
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
    fix_gvproxy_bits(nanosb_home, &mut report);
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

/// Whether `path` starts like a shared library (Mach-O, fat Mach-O, ELF or,
/// for a `.dll`, a PE image: `MZ`).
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
        || (ok.is_ok()
            && magic[..2] == *b"MZ"
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("dll")))
}

/// Windows has no exec bits.
#[cfg(windows)]
fn fix_gvproxy_bits(_nanosb_home: &Path, _report: &mut Report) {}

/// `$NANOSB_HOME/bin/gvproxy` without its `x` bits gets them back (a
/// missing or still unusable one is a [`runtime_files`] problem).
#[cfg(unix)]
fn fix_gvproxy_bits(nanosb_home: &Path, report: &mut Report) {
    let ours = nanosb_home.join("bin/gvproxy");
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

/// Windows: no exec bit; a regular file is one.
#[cfg(windows)]
fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file())
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(unix)]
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
        let mut cmd = std::process::Command::new("/usr/bin/codesign");
        cmd.args(["-d", "--entitlements", "-", "--xml"])
            .arg(exe)
            .stdin(std::process::Stdio::null());
        nanosb_platform::process::no_inherited_fds(&mut cmd);
        let out = cmd.output().ok()?;
        if !out.status.success() {
            // "code object is not signed at all": no entitlement.
            let err = String::from_utf8_lossy(&out.stderr);
            return err.contains("not signed").then_some(false);
        }
        let xml = String::from_utf8_lossy(&out.stdout);
        Some(xml.contains(HYPERVISOR_ENTITLEMENT))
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
        let report = nanosb_win_setup::run(&nanosb_win_setup::Options::default());
        report
            .checks
            .into_iter()
            .filter(|c| c.status == nanosb_win_setup::Status::Fail)
            .map(|c| {
                Problem::new(
                    format!("{}: {}.", c.title, c.detail),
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
