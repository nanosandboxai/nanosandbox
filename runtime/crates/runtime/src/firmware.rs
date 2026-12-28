//! Detection of the Docker-netfilter libkrunfw build.
//!
//! Docker bridge networking (Tier 2) needs a guest kernel built with the
//! netfilter/bridge/NAT overlay (`runtime/scripts/ci/enable-docker-netfilter.py`).
//! The build writes [`NETFILTER_MARKER`] next to the built libkrunfw; the
//! installer copies it alongside the firmware. Bridge mode is supported only
//! when the marker sits in the same directory as the firmware that will
//! actually be loaded.

use std::path::{Path, PathBuf};

/// Marker file written next to libkrunfw by builds that applied the Docker
/// netfilter overlay. Its content is the kernel version.
pub const NETFILTER_MARKER: &str = "libkrunfw.docker-netfilter";

/// Written next to a libkrunfw built with the eBPF kernel-sensor overlay
/// (`runtime/scripts/ci/enable-activity-ebpf.py`: BPF LSM, BTF, tracepoints
/// on; audit and attack surface off), after `check-activity-ebpf-config.py
/// --built` passed. Gates the guest kernel sensor (the `proc` layer; eBPF
/// sensor design §4.5). The marker of the replaced audit overlay
/// (`libkrunfw.activity-audit`) enables nothing.
///
/// Content: the kernel version, then `overlay-revision=<N>`
/// (`write-netfilter-marker.sh`), the revision of the overlay the kernel was
/// built with. The sensor runs only on [`EBPF_OVERLAY_REVISION`] or later.
pub const EBPF_MARKER: &str = "libkrunfw.activity-ebpf";

/// The eBPF overlay revision this runtime needs (`OVERLAY_REVISION` in
/// `runtime/scripts/ci/enable-activity-ebpf.py`; raise both together).
/// Revision 2 keeps `RT_GROUP_SCHED` off: with it, the guest init cannot
/// enable the cpu controller next to the relay's realtime tick thread and
/// stops every monitored VM at boot. Markers written before revision 2 have
/// no revision line and count as revision 1.
pub const EBPF_OVERLAY_REVISION: u32 = 2;

/// The key of the revision line in [`EBPF_MARKER`].
const OVERLAY_REVISION_KEY: &str = "overlay-revision=";

/// What the installed firmware offers the guest kernel sensor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KernelSensorFirmware {
    /// The marker is there at the revision this runtime needs, or a later one.
    Supported,
    /// No [`EBPF_MARKER`] next to the firmware: it has no eBPF overlay.
    Missing,
    /// The firmware was built from an earlier overlay (`found`; 1 for a
    /// marker without a revision line): it must be rebuilt or updated.
    Outdated { found: u32 },
}

impl KernelSensorFirmware {
    /// Why the `proc` layer cannot run on this firmware (`None`: it can).
    pub fn unavailable_reason(self) -> Option<String> {
        match self {
            Self::Supported => None,
            Self::Missing => Some(format!(
                "the guest firmware has no eBPF sensor ({EBPF_MARKER} missing); update the runtime"
            )),
            Self::Outdated { found } => Some(format!(
                "the guest firmware's eBPF sensor overlay is too old ({EBPF_MARKER}: overlay \
                 revision {found}, this runtime needs {EBPF_OVERLAY_REVISION}); rebuild the \
                 firmware with the current overlay or update the runtime dependencies"
            )),
        }
    }
}

/// The overlay revision a marker's content states (1 without a revision
/// line; 0 for a line that is not a number, which no runtime accepts).
fn overlay_revision(marker: &str) -> u32 {
    marker
        .lines()
        .find_map(|l| l.trim().strip_prefix(OVERLAY_REVISION_KEY))
        .map_or(1, |n| n.trim().parse().unwrap_or(0))
}

/// True for a libkrunfw library file (`libkrunfw.5.dylib`, `libkrunfw.so.5`,
/// `libkrunfw.dll`, ...). Only library names count: no marker (current or
/// stale, e.g. the old `libkrunfw.activity-audit`) shares a library suffix.
fn is_firmware_file(name: &str) -> bool {
    name.starts_with("libkrunfw")
        && (name.ends_with(".dylib")
            || name.ends_with(".dll")
            || name.ends_with(".so")
            || name.contains(".so."))
}

fn dir_has_firmware(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .any(|e| is_firmware_file(&e.file_name().to_string_lossy()))
        })
        .unwrap_or(false)
}

/// Directories searched for libkrunfw, in priority order. Mirrors
/// `preload_libkrunfw()` (macOS), plus the system library dirs on Linux.
/// With `NANOSB_RUNTIME_DIR` set (an installation with its own files,
/// `runtime_config::RUNTIME_DIR_ENV`), only its `libs/`: the firmware and the
/// netfilter marker never come from another installation.
#[cfg(unix)]
pub fn search_dirs() -> Vec<PathBuf> {
    // The state root (`NANOSB_HOME`, else `~/.nanosandbox`) comes from the
    // platform crate, like every other state path.
    search_dirs_in(
        crate::config::runtime_dir().as_deref(),
        Some(&nanosb_platform::sys::nanosb_home().to_string_lossy()),
        std::env::var("HOME").ok().as_deref(),
    )
}

/// Windows: libkrun loads `libkrunfw.dll` from the WHP support files
/// directory only (`NANOSB_DEPS_DIR`, else `<NANOSB_RUNTIME_DIR>\bin`, else
/// the executable's directory; the release zip and the desktop app's runtime
/// folder ship the marker there, next to the DLL).
#[cfg(windows)]
pub fn search_dirs() -> Vec<PathBuf> {
    vec![crate::runtime::support_dir()]
}

/// [`search_dirs`] for explicit values: only `<runtime_dir>/libs` when given,
/// else [`search_dirs_from`].
pub fn search_dirs_in(
    runtime_dir: Option<&Path>,
    nanosb_home: Option<&str>,
    home: Option<&str>,
) -> Vec<PathBuf> {
    match runtime_dir {
        Some(dir) => vec![dir.join("libs")],
        None => search_dirs_from(nanosb_home, home),
    }
}
/// [`search_dirs`] with the `NANOSB_HOME` and `HOME` values passed in.
pub fn search_dirs_from(nanosb_home: Option<&str>, home: Option<&str>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let base = nanosb_home
        .map(str::to_string)
        .or_else(|| home.map(|h| format!("{h}/.nanosandbox")));
    if let Some(base) = base {
        dirs.push(PathBuf::from(format!("{base}/libs")));
    }
    if let Some(home) = home {
        dirs.push(PathBuf::from(format!("{home}/.nanosandbox/libs")));
    }
    dirs.push(PathBuf::from("/opt/homebrew/lib"));
    dirs.push(PathBuf::from("/usr/local/lib"));
    #[cfg(target_os = "linux")]
    {
        dirs.push(PathBuf::from("/usr/lib64"));
        dirs.push(PathBuf::from("/usr/lib"));
    }
    dirs
}

/// The macOS libkrunfw library libkrun `dlopen`s by bare name.
pub const MACOS_FIRMWARE: &str = "libkrunfw.5.dylib";

/// The first directory of `dirs` that holds `file`.
pub fn first_dir_with(dirs: &[PathBuf], file: &str) -> Option<PathBuf> {
    dirs.iter().find(|d| d.join(file).exists()).cloned()
}

/// The directory the macOS firmware is loaded from: the first of
/// [`search_dirs`] holding [`MACOS_FIRMWARE`]. `preload_libkrunfw` chdirs here
/// and the VM's seatbelt profile allows reading it, so both always agree.
pub fn macos_firmware_dir() -> Option<PathBuf> {
    macos_firmware_dir_in(&search_dirs())
}

/// [`macos_firmware_dir`] over an explicit directory list.
pub fn macos_firmware_dir_in(dirs: &[PathBuf]) -> Option<PathBuf> {
    first_dir_with(dirs, MACOS_FIRMWARE)
}

/// Directories the VM sandbox must allow reading so `file` in `dir` can be
/// loaded: `dir` itself plus, when `dir/file` is a symlink (Homebrew links
/// `/opt/homebrew/lib/libkrunfw.5.dylib` into `Cellar/`), the directory of
/// its resolved target. Seatbelt checks the resolved path, so allowing only
/// `dir` denies the load.
pub fn firmware_read_dirs(dir: &Path, file: &str) -> Vec<PathBuf> {
    let mut dirs = vec![dir.to_path_buf()];
    if let Some(real_dir) = std::fs::canonicalize(dir.join(file))
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        if !dirs.contains(&real_dir) {
            dirs.push(real_dir);
        }
    }
    dirs
}

/// Whether the marker sits in the first directory of `dirs` that contains a
/// libkrunfw library. A stale marker in a lower-priority directory is ignored.
pub fn marker_in(dirs: &[PathBuf]) -> bool {
    named_marker_in(dirs, NETFILTER_MARKER)
}

/// As [`marker_in`], for any marker file name.
pub fn named_marker_in(dirs: &[PathBuf], marker: &str) -> bool {
    dirs.iter()
        .find(|d| dir_has_firmware(d))
        .is_some_and(|d| d.join(marker).is_file())
}

/// Whether the installed libkrunfw carries the eBPF kernel-sensor overlay
/// at the revision this runtime needs.
pub fn kernel_sensor_supported() -> bool {
    kernel_sensor_supported_in(&search_dirs())
}

/// [`kernel_sensor_supported`] over an explicit directory list.
pub fn kernel_sensor_supported_in(dirs: &[PathBuf]) -> bool {
    kernel_sensor_firmware_in(dirs) == KernelSensorFirmware::Supported
}

/// What the installed libkrunfw offers the kernel sensor, with the cause
/// when it cannot run ([`KernelSensorFirmware::unavailable_reason`]).
pub fn kernel_sensor_firmware() -> KernelSensorFirmware {
    kernel_sensor_firmware_in(&search_dirs())
}

/// [`kernel_sensor_firmware`] over an explicit directory list: the marker
/// next to the first libkrunfw library counts, as for [`marker_in`].
pub fn kernel_sensor_firmware_in(dirs: &[PathBuf]) -> KernelSensorFirmware {
    let Some(marker) = dirs
        .iter()
        .find(|d| dir_has_firmware(d))
        .map(|d| d.join(EBPF_MARKER))
        .filter(|m| m.is_file())
    else {
        return KernelSensorFirmware::Missing;
    };
    // An unreadable marker states nothing: treated as the first revision.
    let found = overlay_revision(&std::fs::read_to_string(marker).unwrap_or_default());
    if found >= EBPF_OVERLAY_REVISION {
        KernelSensorFirmware::Supported
    } else {
        KernelSensorFirmware::Outdated { found }
    }
}

/// Whether the installed libkrunfw was built with the Docker netfilter overlay.
pub fn docker_netfilter_supported() -> bool {
    docker_netfilter_supported_in(&search_dirs())
}

/// [`docker_netfilter_supported`] over an explicit directory list.
pub fn docker_netfilter_supported_in(dirs: &[PathBuf]) -> bool {
    marker_in(dirs)
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_runtime_dir_is_the_only_firmware_folder() {
        use super::*;
        let dirs = search_dirs_in(Some(Path::new("/app/rt/0.4.0")), Some("/n"), Some("/h"));
        assert_eq!(dirs, vec![PathBuf::from("/app/rt/0.4.0/libs")]);
        assert_eq!(
            search_dirs_in(None, Some("/n"), Some("/h")),
            search_dirs_from(Some("/n"), Some("/h"))
        );
    }
    use super::*;

    fn touch(dir: &Path, name: &str) {
        // The eBPF marker as the current build writes it; any other file
        // only has to exist.
        let content = if name == EBPF_MARKER {
            format!("6.12.76\n{OVERLAY_REVISION_KEY}{EBPF_OVERLAY_REVISION}\n")
        } else {
            "x".to_string()
        };
        std::fs::write(dir.join(name), content).unwrap();
    }

    #[test]
    fn kernel_sensor_needs_the_current_overlay_revision() {
        let a = tempfile::tempdir().unwrap();
        touch(a.path(), "libkrunfw.so.5");
        let dirs = vec![a.path().to_path_buf()];
        let marker = a.path().join(EBPF_MARKER);
        let state = || kernel_sensor_firmware_in(&dirs);

        // No marker: no overlay at all.
        assert_eq!(state(), KernelSensorFirmware::Missing);
        assert!(!kernel_sensor_supported_in(&dirs));
        let why = state().unavailable_reason().unwrap();
        assert!(why.contains("libkrunfw.activity-ebpf missing"), "{why}");

        // A marker from before the revision line (kernel version only), an
        // explicit older revision, and a revision that is not a number.
        for (content, found) in [
            ("6.12.76\n", 1),
            ("6.12.76\noverlay-revision=1\n", 1),
            ("6.12.76\noverlay-revision=two\n", 0),
            ("", 1),
        ] {
            std::fs::write(&marker, content).unwrap();
            assert_eq!(
                state(),
                KernelSensorFirmware::Outdated { found },
                "{content:?}"
            );
            assert!(!kernel_sensor_supported_in(&dirs), "{content:?}");
            let why = state().unavailable_reason().unwrap();
            assert!(
                why.contains("too old")
                    && why.contains(&format!("revision {found}"))
                    && why.contains(&format!("needs {EBPF_OVERLAY_REVISION}"))
                    && why.contains("rebuild the firmware"),
                "{why}"
            );
        }

        // The current revision, and a later one (a newer firmware).
        for rev in [EBPF_OVERLAY_REVISION, EBPF_OVERLAY_REVISION + 1] {
            std::fs::write(&marker, format!("6.12.76\noverlay-revision={rev}\n")).unwrap();
            assert_eq!(state(), KernelSensorFirmware::Supported, "{rev}");
            assert!(kernel_sensor_supported_in(&dirs));
            assert_eq!(state().unavailable_reason(), None);
        }
        // Windows line ends and spaces around the number.
        std::fs::write(
            &marker,
            format!("7.3.0\r\noverlay-revision= {EBPF_OVERLAY_REVISION} \r\n"),
        )
        .unwrap();
        assert_eq!(state(), KernelSensorFirmware::Supported);
        // Reads the real search path; only must not panic.
        let _ = kernel_sensor_firmware();
    }

    #[test]
    fn the_overlay_script_and_the_runtime_agree_on_the_revision() {
        // enable-activity-ebpf.py is the build's source of the revision.
        let script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/ci/enable-activity-ebpf.py");
        let text = std::fs::read_to_string(&script).unwrap();
        let rev: u32 = text
            .lines()
            .find_map(|l| l.strip_prefix("OVERLAY_REVISION = "))
            .expect("OVERLAY_REVISION in enable-activity-ebpf.py")
            .trim()
            .parse()
            .unwrap();
        assert_eq!(rev, EBPF_OVERLAY_REVISION);
    }

    #[test]
    fn firmware_dir_is_the_first_dir_holding_it() {
        let home = tempfile::tempdir().unwrap();
        let system = tempfile::tempdir().unwrap();
        touch(system.path(), MACOS_FIRMWARE);
        let dirs = vec![home.path().to_path_buf(), system.path().to_path_buf()];
        // Only the lower-priority dir has it: that is the one loaded.
        assert_eq!(
            first_dir_with(&dirs, MACOS_FIRMWARE),
            Some(system.path().to_path_buf())
        );
        // A NANOSB_HOME/libs copy takes precedence.
        touch(home.path(), MACOS_FIRMWARE);
        assert_eq!(
            first_dir_with(&dirs, MACOS_FIRMWARE),
            Some(home.path().to_path_buf())
        );
        assert_eq!(first_dir_with(&dirs, "missing.dylib"), None);
    }

    #[cfg(unix)]
    #[test]
    fn firmware_read_dirs_include_a_symlink_target_dir() {
        let lib = tempfile::tempdir().unwrap();
        let cellar = tempfile::tempdir().unwrap();
        touch(cellar.path(), MACOS_FIRMWARE);
        std::os::unix::fs::symlink(
            cellar.path().join(MACOS_FIRMWARE),
            lib.path().join(MACOS_FIRMWARE),
        )
        .unwrap();
        let dirs = firmware_read_dirs(lib.path(), MACOS_FIRMWARE);
        assert_eq!(dirs[0], lib.path());
        assert_eq!(dirs.len(), 2);
        assert_eq!(dirs[1], std::fs::canonicalize(cellar.path()).unwrap());

        // A plain file adds nothing but its own (canonical) dir when that
        // differs only by symlinked parents (e.g. /var -> /private/var).
        let plain = tempfile::tempdir().unwrap();
        touch(plain.path(), MACOS_FIRMWARE);
        let dirs = firmware_read_dirs(plain.path(), MACOS_FIRMWARE);
        assert_eq!(dirs[0], plain.path());
        assert_eq!(
            dirs.last().unwrap(),
            &std::fs::canonicalize(plain.path()).unwrap()
        );
    }

    #[test]
    fn marker_next_to_first_firmware_wins() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        touch(a.path(), "libkrunfw.5.dylib");
        touch(b.path(), "libkrunfw.5.dylib");
        touch(b.path(), NETFILTER_MARKER);
        let dirs = vec![a.path().to_path_buf(), b.path().to_path_buf()];
        assert!(!marker_in(&dirs));
    }

    #[test]
    fn marker_with_firmware_is_supported() {
        let a = tempfile::tempdir().unwrap();
        touch(a.path(), "libkrunfw.so.5");
        touch(a.path(), NETFILTER_MARKER);
        assert!(marker_in(&[a.path().to_path_buf()]));
    }

    #[test]
    fn no_firmware_is_unsupported() {
        let a = tempfile::tempdir().unwrap();
        touch(a.path(), NETFILTER_MARKER);
        assert!(!marker_in(&[a.path().to_path_buf()]));
        assert!(!marker_in(&[]));
    }

    #[test]
    fn search_dirs_puts_nanosb_home_first() {
        let dirs = search_dirs_from(Some("/n"), Some("/h"));
        assert_eq!(dirs[0], PathBuf::from("/n/libs"));
        assert_eq!(dirs[1], PathBuf::from("/h/.nanosandbox/libs"));
        assert_eq!(dirs[2], PathBuf::from("/opt/homebrew/lib"));
        assert_eq!(dirs[3], PathBuf::from("/usr/local/lib"));
        #[cfg(target_os = "linux")]
        assert_eq!(
            &dirs[4..],
            &[PathBuf::from("/usr/lib64"), PathBuf::from("/usr/lib")]
        );
        #[cfg(not(target_os = "linux"))]
        assert_eq!(dirs.len(), 4);
    }

    #[test]
    fn search_dirs_without_nanosb_home_falls_back_to_home() {
        let dirs = search_dirs_from(None, Some("/h"));
        assert_eq!(dirs[0], PathBuf::from("/h/.nanosandbox/libs"));
        assert_eq!(dirs[1], PathBuf::from("/h/.nanosandbox/libs"));
        // Neither set: only the system dirs remain.
        let dirs = search_dirs_from(None, None);
        assert_eq!(dirs[0], PathBuf::from("/opt/homebrew/lib"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_searches_the_whp_support_dir() {
        // Both read NANOSB_DEPS_DIR, which the driver tests change.
        let env = crate::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert_eq!(search_dirs(), vec![crate::runtime::support_dir()]);
        drop(env);
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "libkrunfw.dll");
        let dirs = vec![dir.path().to_path_buf()];
        assert!(!docker_netfilter_supported_in(&dirs));
        touch(dir.path(), NETFILTER_MARKER);
        assert!(docker_netfilter_supported_in(&dirs));
    }

    #[cfg(unix)]
    #[test]
    fn search_dirs_reads_the_environment() {
        // The wrapper must agree with the pure variant for the live env.
        let expected = search_dirs_from(
            std::env::var("NANOSB_HOME").ok().as_deref(),
            std::env::var("HOME").ok().as_deref(),
        );
        assert_eq!(search_dirs(), expected);
        // Live wrappers over the real dirs run without panicking and agree.
        assert_eq!(macos_firmware_dir(), macos_firmware_dir_in(&expected));
        assert_eq!(
            docker_netfilter_supported(),
            docker_netfilter_supported_in(&expected)
        );
    }

    #[test]
    fn macos_firmware_dir_in_finds_the_first_holder() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        touch(b.path(), MACOS_FIRMWARE);
        let dirs = vec![a.path().to_path_buf(), b.path().to_path_buf()];
        assert_eq!(macos_firmware_dir_in(&dirs), Some(b.path().to_path_buf()));
        assert_eq!(macos_firmware_dir_in(&[a.path().to_path_buf()]), None);
    }

    #[test]
    fn docker_netfilter_supported_in_requires_marker_beside_firmware() {
        let a = tempfile::tempdir().unwrap();
        touch(a.path(), "libkrunfw.so.5");
        let dirs = vec![a.path().to_path_buf()];
        assert!(!docker_netfilter_supported_in(&dirs));
        touch(a.path(), NETFILTER_MARKER);
        assert!(docker_netfilter_supported_in(&dirs));
    }

    #[test]
    fn ebpf_marker_detected() {
        let a = tempfile::tempdir().unwrap();
        touch(a.path(), "libkrunfw.so.5");
        touch(a.path(), NETFILTER_MARKER);
        let dirs = vec![a.path().to_path_buf()];
        assert!(!kernel_sensor_supported_in(&dirs));
        touch(a.path(), EBPF_MARKER);
        assert!(kernel_sensor_supported_in(&dirs));
        assert_eq!(EBPF_MARKER, "libkrunfw.activity-ebpf");
        // Reads the real search path; only must not panic.
        let _ = kernel_sensor_supported();
    }

    #[test]
    fn audit_marker_alone_is_not_supported() {
        // The replaced audit overlay's marker enables nothing any more.
        let a = tempfile::tempdir().unwrap();
        touch(a.path(), "libkrunfw.so.5");
        touch(a.path(), "libkrunfw.activity-audit");
        assert!(!kernel_sensor_supported_in(&[a.path().to_path_buf()]));
    }

    #[test]
    fn only_library_names_are_firmware() {
        for lib in [
            "libkrunfw.5.dylib",
            "libkrunfw.dylib",
            "libkrunfw.so",
            "libkrunfw.so.5",
            "libkrunfw.so.5.1.0",
            "libkrunfw.dll",
        ] {
            assert!(is_firmware_file(lib), "{lib}");
        }
        for marker in [
            NETFILTER_MARKER,
            EBPF_MARKER,
            "libkrunfw.activity-audit",
            "libkrunfw.some-future-marker",
            "other.so",
        ] {
            assert!(!is_firmware_file(marker), "{marker}");
        }
    }

    #[test]
    fn a_dir_holding_only_stale_markers_is_not_the_firmware_dir() {
        let stale = tempfile::tempdir().unwrap();
        touch(stale.path(), "libkrunfw.activity-audit");
        touch(stale.path(), NETFILTER_MARKER);
        touch(stale.path(), EBPF_MARKER);
        let fw = tempfile::tempdir().unwrap();
        touch(fw.path(), "libkrunfw.so.5");
        let dirs = vec![stale.path().to_path_buf(), fw.path().to_path_buf()];
        // The firmware dir is `fw`, which has no markers.
        assert!(!kernel_sensor_supported_in(&dirs));
        assert!(!docker_netfilter_supported_in(&dirs));
        touch(fw.path(), EBPF_MARKER);
        assert!(kernel_sensor_supported_in(&dirs));
    }

    #[test]
    fn a_marker_alone_is_not_firmware() {
        // A stale marker without the library must not make its directory
        // the firmware directory.
        let markers_only = tempfile::tempdir().unwrap();
        touch(markers_only.path(), EBPF_MARKER);
        let fw = tempfile::tempdir().unwrap();
        touch(fw.path(), "libkrunfw.so.5");
        let dirs = vec![markers_only.path().to_path_buf(), fw.path().to_path_buf()];
        assert!(!kernel_sensor_supported_in(&dirs));
        touch(fw.path(), EBPF_MARKER);
        assert!(kernel_sensor_supported_in(&dirs));
    }

    #[test]
    fn firmware_read_dirs_for_a_missing_file_is_just_the_dir() {
        let empty = tempfile::tempdir().unwrap();
        let dirs = firmware_read_dirs(empty.path(), MACOS_FIRMWARE);
        assert_eq!(dirs, vec![empty.path().to_path_buf()]);
    }
}
