//! The two installations that can share one `$NANOSB_HOME`: the CLI/TUI's
//! (`scripts/install.sh`: `bin/`, `libs/`, `guest-bin/`) and the desktop
//! app's (its runtime in `desktop/runtime/<version>/`). Each writes only its
//! own files; both use the shared data (`sandboxes/`, `images/`, volumes).
//!
//! Sharing the data is safe only when both runtimes take the image-cache
//! locks (`runtime/crates/runtime/src/image.rs`: `flock` on the cache lock
//! and each rootfs entry's `.publish.lock`), which first ship in
//! [`SHARED_DATA_MIN_VERSION`]. [`sharing_warnings`] says when one side is
//! older (`nanosb doctor`, the desktop's Runtime & storage).

use std::path::{Path, PathBuf};

/// The first release whose runtime takes the image-cache locks, so a CLI
/// and a desktop installation can share `$NANOSB_HOME`'s data. Set to the
/// release that ships them (update it if that release is numbered
/// differently).
pub const SHARED_DATA_MIN_VERSION: &str = "0.4.0";

/// Where the desktop app keeps its runtime versions, relative to `$NANOSB_HOME`.
pub const DESKTOP_RUNTIME_DIR: &str = "desktop/runtime";

/// The desktop runtime versions installed under `nanosb_home` (its version
/// folders; staging folders and files are ignored), newest first.
pub fn desktop_runtime_versions(nanosb_home: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(nanosb_home.join(DESKTOP_RUNTIME_DIR)) else {
        return Vec::new();
    };
    let mut versions: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.') && n.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .collect();
    versions.sort_by(|a, b| nanosb_protocol::cmp_version(b, a));
    versions
}

/// The desktop runtime folder of `version` under `nanosb_home`.
pub fn desktop_runtime_dir(nanosb_home: &Path, version: &str) -> PathBuf {
    nanosb_home.join(DESKTOP_RUNTIME_DIR).join(version)
}

/// The CLI installation's `nanosb` under `nanosb_home`, if there is one.
pub fn cli_program(nanosb_home: &Path) -> Option<PathBuf> {
    let p = nanosb_home.join("bin").join(if cfg!(windows) {
        "nanosb.exe"
    } else {
        "nanosb"
    });
    p.is_file().then_some(p)
}

/// `x.y.z` of a version string (`0.4.0-rc1` → `0.4.0`).
fn core(v: &str) -> &str {
    v.split(['-', '+']).next().unwrap_or(v).trim()
}

/// Whether a runtime of `version` takes the image-cache locks.
pub fn shares_data_safely(version: &str) -> bool {
    nanosb_protocol::cmp_version(core(version), SHARED_DATA_MIN_VERSION) != std::cmp::Ordering::Less
}

/// What to tell the user about sharing data between the installations:
/// `cli` is the CLI installation's version (`None`: no CLI installation, or
/// its version is unknown), `desktop` the desktop runtime's newest version
/// (`None`: no desktop installation). Nothing when only one is installed.
pub fn sharing_warnings(cli: Option<&str>, desktop: Option<&str>) -> Vec<String> {
    let (Some(cli), Some(desktop)) = (cli, desktop) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if !shares_data_safely(cli) {
        out.push(format!(
            "The nanosb command ({cli}) is older than {SHARED_DATA_MIN_VERSION}: it can corrupt the image cache it shares with the desktop app. Update it: run the install script again."
        ));
    }
    if !shares_data_safely(desktop) {
        out.push(format!(
            "The desktop app's runtime ({desktop}) is older than {SHARED_DATA_MIN_VERSION}: it can corrupt the image cache it shares with the nanosb command. Update the desktop app."
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_desktop_versions_newest_first_and_ignores_staging() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join(DESKTOP_RUNTIME_DIR);
        for d in ["0.4.0", "0.10.1", "0.9.0", ".staging-0.11.0-42"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("installed.json"), "{}").unwrap();
        assert_eq!(
            desktop_runtime_versions(home.path()),
            vec!["0.10.1", "0.9.0", "0.4.0"]
        );
        assert!(desktop_runtime_versions(&home.path().join("none")).is_empty());
    }

    #[test]
    fn warns_only_when_both_are_installed_and_one_is_too_old() {
        assert!(sharing_warnings(None, Some("0.3.0")).is_empty());
        assert!(sharing_warnings(Some("0.3.0"), None).is_empty());
        assert!(sharing_warnings(Some("0.4.0"), Some("0.5.1-rc1")).is_empty());
        let w = sharing_warnings(Some("0.3.0"), Some("0.4.0"));
        assert_eq!(w.len(), 1);
        assert!(
            w[0].starts_with("The nanosb command (0.3.0) is older than 0.4.0"),
            "{w:?}"
        );
        let w = sharing_warnings(Some("0.4.0"), Some("0.3.2"));
        assert!(
            w[0].starts_with("The desktop app's runtime (0.3.2)"),
            "{w:?}"
        );
        assert_eq!(sharing_warnings(Some("0.2.0"), Some("0.3.0")).len(), 2);
    }
}
