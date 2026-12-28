//! The host and runtime-file checks behind `nanosb doctor` and the desktop
//! app's startup screen (and its pre-flight): one implementation, so both
//! front doors say the same thing about the same computer.
//!
//! * [`host_checks`]: the platform (OS, architecture) and its virtualization
//!   — Hypervisor.framework on macOS (`kern.hv_support`), `/dev/kvm` present
//!   and readable/writable on Linux.
//! * [`file_checks`]: the runtime files a sandbox needs, where the runtime
//!   looks for them ([`Search`]: `NANOSB_RUNTIME_DIR` when set, else
//!   `$NANOSB_HOME`, `HOME`, `PATH` and the system folders): the VM firmware
//!   `libkrunfw`, the network helper `gvproxy` and the guest exec agent.
//! * [`entitlement`]: whether a runtime program carries the hypervisor
//!   entitlement (macOS).
//!
//! Each check is a [`Check`] (id, name, [`Status`], message, fix, and the
//! exact command when there is one). Nothing here fixes anything: callers
//! decide (the desktop re-signs its own helper; the CLI prints the fix).
//! The host is reached only through [`Probe`], so the checks are pure over a
//! fake host in tests. No FFI.

use std::path::{Path, PathBuf};

use nanosb_platform::shell::word_or;
use serde::Serialize;

pub use runtime_config::{firmware_dir_for, firmware_dir_in, install_root, LIBKRUNFW};

/// The device a Linux host boots sandboxes through.
pub const KVM_DEVICE: &str = "/dev/kvm";

/// The entitlement macOS requires for Hypervisor.framework.
pub const HYPERVISOR_ENTITLEMENT: &str = "com.apple.security.hypervisor";

/// How a check came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Ok,
    /// Sandboxes still start (e.g. no `gvproxy`: simpler networking).
    Warn,
    /// Sandboxes cannot start until it is fixed.
    Fail,
}

/// One check's outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    /// Stable id: `platform`, `hypervisor`, `kvm`, `libkrunfw`, `gvproxy`,
    /// `exec_agent`, `entitlement`.
    pub id: String,
    /// The name `nanosb doctor` prints ("Hypervisor.framework").
    pub name: String,
    pub status: Status,
    /// What was found, in one plain sentence (or a short "found (…)" when ok).
    pub message: String,
    /// What to do, in plain words (`None` when ok, or when the caller adds
    /// its own fix, such as the desktop's Repair installation).
    pub fix: Option<String>,
    /// The exact command that fixes it, when there is one.
    pub command: Option<String>,
}

impl Check {
    fn new(id: &str, name: &str, status: Status, message: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            status,
            message: message.into(),
            fix: None,
            command: None,
        }
    }

    fn fix(mut self, fix: impl Into<String>) -> Self {
        self.fix = Some(fix.into());
        self
    }

    fn command(mut self, command: impl Into<String>) -> Self {
        self.command = Some(command.into());
        self
    }

    /// The fix and its command on one line (`nanosb doctor`'s `fix_hint`).
    pub fn hint(&self) -> Option<String> {
        match (&self.fix, &self.command) {
            (Some(f), Some(c)) => Some(format!("{f} Command: {c}")),
            (Some(f), None) => Some(f.clone()),
            (None, Some(c)) => Some(format!("Run: {c}")),
            (None, None) => None,
        }
    }

    pub fn is_fail(&self) -> bool {
        self.status == Status::Fail
    }
}

/// No check failed (warnings are fine).
pub fn passed(checks: &[Check]) -> bool {
    !checks.iter().any(Check::is_fail)
}

/// `/dev/kvm` as the current user sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kvm {
    /// Not a Linux host: nothing to check.
    NotNeeded,
    /// `/dev/kvm` is there and the user can read and write it.
    Usable,
    /// There is no `/dev/kvm`.
    Missing,
    /// `/dev/kvm` is there but the user cannot read and write it.
    NoAccess,
}

/// What the checks ask of the host (faked in tests).
pub trait Probe {
    /// `std::env::consts::OS` (`macos`, `linux`).
    fn os(&self) -> String;
    /// `std::env::consts::ARCH` (`aarch64`, `x86_64`).
    fn arch(&self) -> String;
    /// The OS release ("15.2"; Linux: the kernel release), if known.
    fn os_version(&self) -> Option<String>;
    /// Whether Hypervisor.framework is available (macOS `kern.hv_support`);
    /// `None`: cannot tell.
    fn hv_support(&self) -> Option<bool>;
    /// `/dev/kvm` (Linux).
    fn kvm(&self) -> Kvm;
    /// Whether `exe` is signed with [`HYPERVISOR_ENTITLEMENT`] (macOS);
    /// `None`: cannot tell, or not macOS.
    fn hypervisor_entitlement(&self, exe: &Path) -> Option<bool>;
    /// How many files the runtime can have open at once; `None`: no limit, or
    /// not known.
    fn open_files(&self) -> Option<u64> {
        None
    }
}

/// The OS as people name it.
pub fn os_label(os: &str) -> &str {
    match os {
        "macos" => "macOS",
        "linux" => "Linux",
        "windows" => "Windows",
        other => other,
    }
}

/// "macOS 15.2 · arm64" for a probe (the startup screen's subtitle).
pub fn platform_label(p: &dyn Probe) -> String {
    let os = p.os();
    let arch = match p.arch().as_str() {
        "aarch64" if os == "macos" => "arm64".to_string(),
        a => a.to_string(),
    };
    match p.os_version() {
        Some(v) => format!("{} {v} · {arch}", os_label(&os)),
        None => format!("{} · {arch}", os_label(&os)),
    }
}

/// The platform: macOS on Apple silicon, or Linux.
pub fn platform(p: &dyn Probe) -> Check {
    let (os, arch) = (p.os(), p.arch());
    match os.as_str() {
        "macos" if arch == "aarch64" => Check::new(
            "platform",
            "Architecture",
            Status::Ok,
            "Apple Silicon (aarch64)",
        ),
        "macos" => Check::new(
            "platform",
            "Architecture",
            Status::Fail,
            format!("Unsupported architecture: {arch}. Only Apple Silicon (aarch64) is supported."),
        )
        .fix("Use a Mac with Apple silicon."),
        "linux" => Check::new("platform", "Platform", Status::Ok, format!("Linux {arch}")),
        // Windows' own machine checks (Windows Hypervisor Platform and the
        // rest) come from `nanosb-win-setup`, outside this crate.
        "windows" if arch == "x86_64" => Check::new(
            "platform",
            "Platform",
            Status::Ok,
            format!("Windows {arch}"),
        ),
        "windows" => Check::new(
            "platform",
            "Platform",
            Status::Fail,
            format!("Unsupported architecture: {arch}. Only x64 Windows is supported."),
        )
        .fix("Use a 64-bit x86 (x64) Windows computer."),
        other => Check::new(
            "platform",
            "Platform",
            Status::Fail,
            format!("Unsupported platform: {other}"),
        )
        .fix("Use macOS on Apple silicon, or Linux with KVM."),
    }
}

/// Hypervisor.framework (macOS).
pub fn hypervisor(p: &dyn Probe) -> Check {
    match p.hv_support() {
        Some(true) => Check::new(
            "hypervisor",
            "Hypervisor.framework",
            Status::Ok,
            "available",
        ),
        _ => Check::new(
            "hypervisor",
            "Hypervisor.framework",
            Status::Fail,
            "Hypervisor.framework is not available, so sandboxes cannot start.",
        )
        .fix("Use macOS 11 or later on Apple silicon, not inside a virtual machine."),
    }
}

/// `/dev/kvm` (Linux); `None` when not needed.
pub fn kvm(k: Kvm) -> Option<Check> {
    const NAME: &str = "KVM Device";
    match k {
        Kvm::NotNeeded => None,
        Kvm::Usable => Some(Check::new(
            "kvm",
            NAME,
            Status::Ok,
            format!("{KVM_DEVICE} accessible"),
        )),
        Kvm::Missing => Some(
            Check::new(
                "kvm",
                NAME,
                Status::Fail,
                format!("This computer has no {KVM_DEVICE}, so sandboxes cannot start."),
            )
            .fix("Turn on hardware virtualization (KVM) in the firmware settings, or nested virtualization for a virtual machine, then restart the runtime."),
        ),
        Kvm::NoAccess => Some(
            Check::new(
                "kvm",
                NAME,
                Status::Fail,
                format!("You cannot read and write {KVM_DEVICE}, so sandboxes cannot start."),
            )
            .fix("Add yourself to the kvm group with this command, then log out and back in.")
            .command("sudo usermod -aG kvm $USER"),
        ),
    }
}

/// A warning when the runtime can open too few files at once for a big
/// project (`nanosb_platform::open_files`).
pub fn open_files(p: &dyn Probe) -> Option<Check> {
    let text = nanosb_platform::open_files::too_few(p.open_files()?)?;
    let check = Check::new("open_files", "Open files", Status::Warn, text);
    Some(check.fix(
        "Raise the hard limit of open files (`ulimit -Hn`): in /etc/security/limits.conf, \
         for a service with LimitNOFILE, for a container with --ulimit nofile.",
    ))
}

/// The platform and its virtualization: [`platform`], then
/// [`hypervisor`] (macOS) or [`kvm`] (Linux).
pub fn host_checks(p: &dyn Probe) -> Vec<Check> {
    let mut out = vec![platform(p)];
    match p.os().as_str() {
        "macos" => out.push(hypervisor(p)),
        "linux" => out.extend(kvm(p.kvm())),
        _ => {}
    }
    out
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
    /// `$NANOSB_HOME/guest-bin` ([`crate::deploy::guest_bin_dir`]).
    pub guest_bin: Option<PathBuf>,
    /// The runtime's own folder (`NANOSB_RUNTIME_DIR`): when set, the only
    /// place the runtime finds `gvproxy` (`bin/`), `libkrunfw` (`libs/`)
    /// and, unless `guest_bin` is set, the exec agent (`guest-bin/`).
    /// On Windows its `bin\` holds every support file.
    pub runtime_dir: Option<PathBuf>,
    /// Windows: `NANOSB_DEPS_DIR`, the WHP support files' folder instead of
    /// the helper's own.
    pub deps_dir: Option<PathBuf>,
    /// Windows: the folder of the helper that runs (or will run), where the
    /// runtime loads its support files when `NANOSB_DEPS_DIR` is not set.
    pub helper_dir: Option<PathBuf>,
}

impl Search {
    /// The runtime's own search order: the runtime folder (`runtime_dir`),
    /// else `~/.nanosandbox` (`HOME`), `PATH`, the well-known system
    /// locations (runtime `preload_libkrunfw`, `GvproxyManager::find_binary`).
    #[cfg(unix)]
    pub fn real(path_env: Option<&std::ffi::OsStr>, runtime_dir: Option<&Path>) -> Self {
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
            runtime_dir: runtime_dir.map(Path::to_path_buf),
            deps_dir: None,
            helper_dir: None,
        }
    }

    /// Windows: the user's profile as home, the runtime folder,
    /// `NANOSB_DEPS_DIR` and `NANOSB_GUEST_BIN_DIR`; no system folders (the
    /// runtime loads its files from its own folder only).
    #[cfg(windows)]
    pub fn real(_path_env: Option<&std::ffi::OsStr>, runtime_dir: Option<&Path>) -> Self {
        let var = |name: &str| {
            std::env::var_os(name)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        Self {
            home: Some(nanosb_platform::sys::user_home()),
            guest_bin: var("NANOSB_GUEST_BIN_DIR"),
            runtime_dir: runtime_dir.map(Path::to_path_buf),
            deps_dir: var("NANOSB_DEPS_DIR"),
            ..Self::default()
        }
    }

    /// [`Search::real`] for this process: `PATH` and `NANOSB_RUNTIME_DIR`
    /// ([`runtime_config::runtime_dir`]).
    pub fn from_env() -> Self {
        Self::real(
            std::env::var_os("PATH").as_deref(),
            runtime_config::runtime_dir().as_deref(),
        )
    }
}

fn incomplete(file: &str, dir: &Path) -> String {
    format!(
        "The runtime files are incomplete: {file} is missing from {}.",
        dir.display()
    )
}

/// The exec agent's folder: `NANOSB_GUEST_BIN_DIR`, else
/// `<runtime_dir>/guest-bin`, else `$NANOSB_HOME/guest-bin` for an install
/// root, else `~/.nanosandbox/guest-bin` (as [`crate::deploy::guest_bin_dir`]).
pub fn guest_bin_dir(nanosb_home: &Path, search: &Search) -> PathBuf {
    if let Some(dir) = &search.guest_bin {
        return dir.clone();
    }
    if let Some(dir) = &search.runtime_dir {
        return dir.join("guest-bin");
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

/// The guest exec agent (interactive sandboxes need it): present and a
/// Linux executable.
pub fn exec_agent(nanosb_home: &Path, search: &Search) -> Check {
    const NAME: &str = "Guest agent";
    let dir = guest_bin_dir(nanosb_home, search);
    let agent = dir.join("exec-agent");
    if !agent.is_file() {
        Check::new(
            "exec_agent",
            NAME,
            Status::Fail,
            incomplete("exec-agent", &dir),
        )
    } else if !is_elf(&agent) {
        Check::new(
            "exec_agent",
            NAME,
            Status::Fail,
            format!(
                "The runtime files are damaged: {} is not a Linux executable.",
                agent.display()
            ),
        )
    } else {
        Check::new(
            "exec_agent",
            NAME,
            Status::Ok,
            format!("found ({})", agent.display()),
        )
    }
}

/// The folder the runtime loads [`LIBKRUNFW`] from for `nanosb_home`.
pub fn firmware_folder(nanosb_home: &Path, search: &Search) -> PathBuf {
    firmware_dir_in(
        search.runtime_dir.as_deref(),
        Some(nanosb_home.as_os_str()),
        search.home.as_deref().map(Path::as_os_str),
    )
    .unwrap_or_else(|| nanosb_home.join("libs"))
}

/// The VM firmware [`LIBKRUNFW`]: the firmware folder ([`firmware_dir_in`]),
/// then (without a runtime folder) the system `search.lib_dirs`.
pub fn firmware(nanosb_home: &Path, search: &Search) -> Check {
    const NAME: &str = "libkrunfw Kernel Firmware";
    let libs = firmware_folder(nanosb_home, search);
    let system = if search.runtime_dir.is_some() {
        &[][..]
    } else {
        &search.lib_dirs[..]
    };
    let found = std::iter::once(libs.clone())
        .chain(system.iter().cloned())
        .map(|dir| dir.join(LIBKRUNFW))
        .find(|p| p.is_file());
    match found {
        None => Check::new(
            "libkrunfw",
            NAME,
            Status::Fail,
            incomplete(&format!("libkrunfw ({LIBKRUNFW})"), &libs),
        ),
        Some(lib) if !looks_loadable(&lib) => Check::new(
            "libkrunfw",
            NAME,
            Status::Fail,
            format!(
                "The runtime files are damaged: {} is not a loadable library.",
                lib.display()
            ),
        ),
        Some(_) => Check::new(
            "libkrunfw",
            NAME,
            Status::Ok,
            format!("found ({LIBKRUNFW})"),
        ),
    }
}

/// `gvproxy` as the runtime resolves it (`GvproxyManager::find_binary`):
/// with a runtime folder only `<runtime_dir>/bin/gvproxy`; else an
/// executable one on `PATH`, else the first that exists in
/// `$NANOSB_HOME/bin`, then `search.bin_dirs`. Missing: a warning (the
/// runtime starts sandboxes with simpler networking). Found but not
/// executable: the runtime would use it and fail every start.
pub fn gvproxy(nanosb_home: &Path, search: &Search) -> Check {
    const NAME: &str = "gvproxy";
    let ok = || {
        Check::new(
            "gvproxy",
            NAME,
            Status::Ok,
            "available (full outbound networking)",
        )
    };
    let own_bin = search.runtime_dir.as_ref().map(|d| d.join("bin"));
    let bin = own_bin.clone().unwrap_or_else(|| nanosb_home.join("bin"));
    let found = if own_bin.is_some() {
        Some(bin.join("gvproxy")).filter(|p| p.exists())
    } else if search
        .path_dirs
        .iter()
        .any(|d| is_executable(&d.join("gvproxy")))
    {
        return ok();
    } else {
        std::iter::once(bin.clone())
            .chain(search.bin_dirs.iter().cloned())
            .map(|d| d.join("gvproxy"))
            .find(|p| p.exists())
    };
    match found {
        Some(gv) if is_executable(&gv) => ok(),
        Some(gv) => Check::new(
            "gvproxy",
            NAME,
            Status::Fail,
            format!(
                "The runtime files are damaged: {} is not executable.",
                gv.display()
            ),
        ),
        None => Check::new(
            "gvproxy",
            NAME,
            Status::Warn,
            format!(
                "gvproxy is missing from {} — sandboxes use simpler networking and may clash on ports.",
                bin.display()
            ),
        ),
    }
}

/// The runtime files: [`firmware`], [`gvproxy`], [`exec_agent`].
pub fn file_checks(nanosb_home: &Path, search: &Search) -> Vec<Check> {
    vec![
        firmware(nanosb_home, search),
        gvproxy(nanosb_home, search),
        exec_agent(nanosb_home, search),
    ]
}

/// The command a failed check without its own fix points at: the CLI install.
pub const CLI_INSTALL_COMMAND: &str = "bash <(curl -fsSL https://github.com/nanosandboxai/nanosandbox/releases/latest/download/install.sh)";

/// The checks of the `nanosb` command (`nanosb doctor` and the TUI's
/// pre-launch check): [`host_checks`], [`firmware`], [`gvproxy`], the
/// [`exec_agent`] as a warning (only interactive sandboxes need it), and,
/// when `exe` is given (the program that runs each sandbox's VM), its
/// [`entitlement`] as a warning (an unsigned dev build still reports). A
/// failed check with no fix of its own points at [`CLI_INSTALL_COMMAND`].
pub fn cli_checks(
    nanosb_home: &Path,
    search: &Search,
    p: &dyn Probe,
    exe: Option<&Path>,
) -> Vec<Check> {
    let mut checks = host_checks(p);
    checks.extend(open_files(p));
    checks.push(firmware(nanosb_home, search));
    checks.push(gvproxy(nanosb_home, search));
    let mut agent = exec_agent(nanosb_home, search);
    if agent.status == Status::Fail {
        agent.status = Status::Warn;
        agent.message = format!("{} Interactive sandboxes need it.", agent.message);
    }
    checks.push(agent);
    if let Some(exe) = exe {
        let plist = search
            .runtime_dir
            .clone()
            .unwrap_or_else(|| nanosb_home.to_path_buf())
            .join("entitlements.plist");
        if let Some(mut c) = entitlement(exe, &plist, p) {
            if c.status == Status::Fail {
                c.status = Status::Warn;
            }
            checks.push(c);
        }
    }
    for c in &mut checks {
        if c.status == Status::Fail && c.fix.is_none() && c.command.is_none() {
            c.command = Some(CLI_INSTALL_COMMAND.into());
        }
    }
    checks
}

/// Whether `exe` carries the hypervisor entitlement (macOS only; `None`
/// elsewhere, and when the signature cannot be read). `plist`: the
/// entitlements file the fix command signs with.
pub fn entitlement(exe: &Path, plist: &Path, p: &dyn Probe) -> Option<Check> {
    const NAME: &str = "Hypervisor entitlement";
    if p.os() != "macos" {
        return None;
    }
    match p.hypervisor_entitlement(exe)? {
        true => Some(Check::new(
            "entitlement",
            NAME,
            Status::Ok,
            format!("{} is signed with it", exe.display()),
        )),
        false => Some(
            Check::new(
                "entitlement",
                NAME,
                Status::Fail,
                format!(
                    "{} is not signed with the hypervisor entitlement, so sandboxes cannot start.",
                    exe.display()
                ),
            )
            .fix("Sign it again with the entitlement.")
            .command(format!(
                "codesign --force --sign - --entitlements {} {}",
                word_or(&plist.to_string_lossy(), "entitlements"),
                word_or(&exe.to_string_lossy(), "program")
            )),
        ),
    }
}

/// Whether `path` starts like a shared library (Mach-O, fat Mach-O, ELF
/// or, for a `.dll`, a PE image: `MZ`).
pub fn looks_loadable(path: &Path) -> bool {
    match magic(path) {
        Some(
            [0xcf, 0xfa, 0xed, 0xfe]
            | [0xfe, 0xed, 0xfa, 0xcf]
            | [0xce, 0xfa, 0xed, 0xfe]
            | [0xca, 0xfe, 0xba, 0xbe]
            | [0x7f, b'E', b'L', b'F'],
        ) => true,
        Some([b'M', b'Z', _, _]) => path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("dll")),
        _ => false,
    }
}

/// Whether `path` starts like an ELF executable (the guest is Linux).
fn is_elf(path: &Path) -> bool {
    magic(path) == Some([0x7f, b'E', b'L', b'F'])
}

fn magic(path: &Path) -> Option<[u8; 4]> {
    use std::io::Read;
    let mut m = [0u8; 4];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut m))
        .ok()
        .map(|_| m)
}

/// Windows: no exec bit; a regular file is one.
#[cfg(windows)]
pub fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file())
}

/// A regular file with an `x` bit.
#[cfg(unix)]
pub fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// The real host.
pub struct RealProbe;

impl Probe for RealProbe {
    fn os(&self) -> String {
        std::env::consts::OS.to_string()
    }

    fn arch(&self) -> String {
        std::env::consts::ARCH.to_string()
    }

    fn os_version(&self) -> Option<String> {
        if cfg!(target_os = "macos") {
            command_line("/usr/bin/sw_vers", &["-productVersion"])
        } else {
            std::fs::read_to_string("/proc/sys/kernel/osrelease")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        }
    }

    fn hv_support(&self) -> Option<bool> {
        if !cfg!(target_os = "macos") {
            return None;
        }
        command_line("/usr/sbin/sysctl", &["-n", "kern.hv_support"]).map(|v| v == "1")
    }

    fn open_files(&self) -> Option<u64> {
        nanosb_platform::open_files::most()
    }

    fn kvm(&self) -> Kvm {
        real_kvm()
    }

    fn hypervisor_entitlement(&self, exe: &Path) -> Option<bool> {
        if !cfg!(target_os = "macos") {
            return None;
        }
        codesign_entitlement(exe)
    }
}

/// `/dev/kvm` for the current user (Linux; elsewhere [`Kvm::NotNeeded`]).
pub fn real_kvm() -> Kvm {
    if !cfg!(target_os = "linux") {
        return Kvm::NotNeeded;
    }
    let dev = Path::new(KVM_DEVICE);
    if !dev.exists() {
        return Kvm::Missing;
    }
    // Opening it read/write is what the runtime does (and honours ACLs and
    // groups the mode bits alone don't show).
    match std::fs::OpenOptions::new().read(true).write(true).open(dev) {
        Ok(_) => Kvm::Usable,
        Err(_) => Kvm::NoAccess,
    }
}

/// `codesign -d --entitlements`: whether `exe` carries
/// [`HYPERVISOR_ENTITLEMENT`] (`Some(false)` when it is not signed at all).
pub fn codesign_entitlement(exe: &Path) -> Option<bool> {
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

/// The trimmed first line `program args` prints, if it succeeds.
fn command_line(program: &str, args: &[&str]) -> Option<String> {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    nanosb_platform::process::command_no_window(&mut cmd);
    nanosb_platform::process::no_inherited_fds(&mut cmd);
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
}

// Unix: the checks' fixtures use file modes and Unix paths.
#[cfg(all(test, unix))]
#[path = "doctor_tests.rs"]
mod tests;
