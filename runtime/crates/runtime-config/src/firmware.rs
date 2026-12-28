//! Where the VM firmware library (`libkrunfw`) is loaded from.
//!
//! One answer for every reader: the macOS boot child's Seatbelt read
//! allowance, its `preload_libkrunfw` chdir, and the Linux boot child's
//! `LD_LIBRARY_PATH` all name this directory (the desktop pre-flight mirrors
//! it, pinned by `tests/firmware-dir-cases.json`). [`install_root`] is the
//! same `NANOSB_HOME` rule for the other runtime files (`guest-bin`).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The firmware library file the runtime loads, by this exact name.
#[cfg(target_os = "macos")]
pub const LIBKRUNFW: &str = "libkrunfw.5.dylib";
/// The firmware library file the runtime loads, by this exact name.
#[cfg(not(target_os = "macos"))]
pub const LIBKRUNFW: &str = "libkrunfw.so.5";

/// The env var naming the folder of this runtime's own files: `bin/`
/// (`gvproxy`), `libs/` (`libkrunfw`, the netfilter marker) and
/// `guest-bin/` (`exec-agent`). Set, it is the only place those are looked
/// up, so two installations on one machine (the CLI's in `NANOSB_HOME`, the
/// desktop app's in a version folder of its own) never use each other's
/// files. Unset (the CLI, the cloud node agent, the shim), the lookups are
/// unchanged. Data (`sandboxes/`, `images/`, …) stays in `NANOSB_HOME`.
pub const RUNTIME_DIR_ENV: &str = "NANOSB_RUNTIME_DIR";

/// The runtime files' folder from [`RUNTIME_DIR_ENV`], when it names an
/// absolute, existing folder (else `None`: the usual lookups apply).
pub fn runtime_dir() -> Option<PathBuf> {
    runtime_dir_from(std::env::var_os(RUNTIME_DIR_ENV).as_deref())
}

/// [`runtime_dir`] for an explicit value (the [`install_root`] rule).
pub fn runtime_dir_from(value: Option<&OsStr>) -> Option<PathBuf> {
    install_root(value)
}

/// The directory the runtime loads `libkrunfw` from: `<runtime dir>/libs`
/// when [`RUNTIME_DIR_ENV`] is set, else from this process's `NANOSB_HOME`
/// and `HOME` ([`firmware_dir_for`]).
pub fn firmware_dir() -> Option<PathBuf> {
    firmware_dir_in(
        runtime_dir().as_deref(),
        std::env::var_os("NANOSB_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// [`firmware_dir`] for explicit values: `<runtime_dir>/libs` (canonical when
/// it exists) when given, else [`firmware_dir_for`].
pub fn firmware_dir_in(
    runtime_dir: Option<&Path>,
    nanosb_home: Option<&OsStr>,
    home: Option<&OsStr>,
) -> Option<PathBuf> {
    if let Some(dir) = runtime_dir {
        let libs = dir.join("libs");
        return Some(libs.canonicalize().unwrap_or(libs));
    }
    firmware_dir_for(nanosb_home, home)
}

/// `NANOSB_HOME` as the install root: a non-empty absolute path to an
/// existing folder, else `None` (the default `~/.nanosandbox` applies).
pub fn install_root(nanosb_home: Option<&OsStr>) -> Option<PathBuf> {
    nanosb_home
        .filter(|h| !h.is_empty())
        .map(Path::new)
        .filter(|h| h.is_absolute() && h.is_dir())
        .map(Path::to_path_buf)
}

/// The one folder `libkrunfw` ([`LIBKRUNFW`]) is loaded from:
/// - `NANOSB_HOME` not an install root ([`install_root`]):
///   `$HOME/.nanosandbox/libs`;
/// - else `$NANOSB_HOME/libs` if it holds the library, else
///   `$HOME/.nanosandbox/libs` if that holds it (installs that put the
///   library in the default place while `NANOSB_HOME` points elsewhere),
///   else `$NANOSB_HOME/libs`, so a missing library is reported where it is
///   expected.
///
/// `None` with neither variable. Canonical when it exists, because Seatbelt
/// matches resolved paths.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_installation_with_its_own_files_loads_only_its_firmware() {
        let dir = scratch();
        // Only an absolute, existing folder counts.
        assert_eq!(runtime_dir_from(Some(dir.as_os_str())), Some(dir.clone()));
        assert_eq!(runtime_dir_from(Some(OsStr::new("relative/dir"))), None);
        assert_eq!(runtime_dir_from(Some(OsStr::new(""))), None);
        assert_eq!(runtime_dir_from(None), None);
        // Its libs/, even when NANOSB_HOME holds the library.
        let home = scratch();
        std::fs::create_dir_all(home.join("libs")).unwrap();
        std::fs::write(home.join("libs").join(LIBKRUNFW), b"x").unwrap();
        assert_eq!(
            firmware_dir_in(Some(&dir), Some(home.as_os_str()), Some(OsStr::new("/h"))),
            Some(dir.join("libs"))
        );
        // Without it, the usual rule.
        assert_eq!(
            firmware_dir_in(None, Some(home.as_os_str()), Some(OsStr::new("/h"))),
            firmware_dir_for(Some(home.as_os_str()), Some(OsStr::new("/h")))
        );
    }
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A fresh, canonical scratch dir under the system temp dir.
    fn scratch() -> PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "nanosb-firmware-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    /// Every shared case (also run by the desktop pre-flight's mirror).
    #[test]
    fn firmware_dir_cases() {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../tests/firmware-dir-cases.json")).unwrap();
        for case in cases.as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let root = scratch();
            let nsb = root.join("nsb");
            let home = root.join("home");
            for dir in case["dirs"].as_array().unwrap() {
                std::fs::create_dir_all(root.join(dir.as_str().unwrap())).unwrap();
            }
            for who in case["libs"].as_array().unwrap() {
                let libs = match who.as_str().unwrap() {
                    "nsb" => nsb.join("libs"),
                    _ => home.join(".nanosandbox/libs"),
                };
                std::fs::create_dir_all(&libs).unwrap();
                std::fs::write(libs.join(LIBKRUNFW), b"lib").unwrap();
            }
            let nanosb_home = match case["nanosb_home"].as_str() {
                None => None,
                Some("relative") => Some("nsb".into()),
                Some("empty") => Some(String::new()),
                Some(rel) => Some(root.join(rel).to_string_lossy().into_owned()),
            };
            let home_env = case["home"].as_str().map(|_| home.as_os_str().to_owned());
            let got = firmware_dir_for(nanosb_home.as_deref().map(OsStr::new), home_env.as_deref());
            let want = match case["expect"].as_str() {
                None => None,
                Some("nanosb_home") => Some(nsb.join("libs")),
                Some("home") => Some(home.join(".nanosandbox/libs")),
                Some(other) => panic!("{name}: unknown expect {other}"),
            };
            assert_eq!(got, want, "{name}");
            let got_root = install_root(nanosb_home.as_deref().map(OsStr::new));
            let want_root = case["install_root"].as_bool().unwrap().then(|| nsb.clone());
            assert_eq!(got_root, want_root, "{name}: install root");
            std::fs::remove_dir_all(&root).unwrap();
        }
    }
}
