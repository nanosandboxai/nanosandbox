//! Where the VM firmware library (`libkrunfw`) is loaded from.
//!
//! One answer for every reader: the macOS boot child's Seatbelt read
//! allowance, its `preload_libkrunfw` chdir, and the Linux boot child's
//! `LD_LIBRARY_PATH` all name this directory (the desktop pre-flight mirrors
//! it, pinned by `tests/firmware-dir-cases.json`).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The directory the runtime loads `libkrunfw` from, from this process's
/// `NANOSB_HOME` and `HOME`. See [`firmware_dir_for`].
pub fn firmware_dir() -> Option<PathBuf> {
    firmware_dir_for(
        std::env::var_os("NANOSB_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// `$NANOSB_HOME/libs` when `NANOSB_HOME` is an absolute path to an existing
/// directory (it is the install root, authoritative even without a `libs`
/// folder), else `$HOME/.nanosandbox/libs`; `None` with neither. The result
/// is canonical when it exists, because Seatbelt matches resolved paths.
pub fn firmware_dir_for(nanosb_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    let base = match nanosb_home
        .filter(|h| !h.is_empty())
        .map(Path::new)
        .filter(|h| h.is_absolute() && h.is_dir())
    {
        Some(nanosb_home) => nanosb_home.to_path_buf(),
        None => Path::new(home.filter(|h| !h.is_empty())?).join(".nanosandbox"),
    };
    let libs = base.join("libs");
    // A missing folder has no canonical form: keep the literal path.
    Some(libs.canonicalize().unwrap_or(libs))
}

#[cfg(test)]
mod tests {
    use super::*;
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
            std::fs::remove_dir_all(&root).unwrap();
        }
    }
}
