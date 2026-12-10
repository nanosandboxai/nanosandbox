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

/// True for a libkrunfw library file (`libkrunfw.5.dylib`, `libkrunfw.so.5`,
/// ...) but not for the marker, which shares the `libkrunfw.` prefix.
fn is_firmware_file(name: &str) -> bool {
    name.starts_with("libkrunfw") && name != NETFILTER_MARKER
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
pub fn search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let nanosb_home = std::env::var("NANOSB_HOME").ok().or_else(|| {
        std::env::var("HOME")
            .ok()
            .map(|h| format!("{h}/.nanosandbox"))
    });
    if let Some(base) = nanosb_home {
        dirs.push(PathBuf::from(format!("{base}/libs")));
    }
    if let Ok(home) = std::env::var("HOME") {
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
    first_dir_with(&search_dirs(), MACOS_FIRMWARE)
}

/// Whether the marker sits in the first directory of `dirs` that contains a
/// libkrunfw library. A stale marker in a lower-priority directory is ignored.
pub fn marker_in(dirs: &[PathBuf]) -> bool {
    dirs.iter()
        .find(|d| dir_has_firmware(d))
        .is_some_and(|d| d.join(NETFILTER_MARKER).is_file())
}

/// Whether the installed libkrunfw was built with the Docker netfilter overlay.
pub fn docker_netfilter_supported() -> bool {
    marker_in(&search_dirs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(dir: &Path, name: &str) {
        std::fs::write(dir.join(name), b"x").unwrap();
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
}
