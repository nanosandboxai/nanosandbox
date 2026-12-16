//! The runtime shipped inside the app bundle (spec §4.1): the app's own
//! runtime folder, one per version.
//!
//! `scripts/desktop/bundle-sidecars.sh` packs the runtime bundle layout into
//! the app: `nanosb-runtime` and `gvproxy` as Tauri `externalBin` sidecars
//! (next to the app executable), and `libs/libkrunfw*` (with the
//! `libkrunfw.docker-netfilter` marker when the firmware carries it),
//! `guest-bin/exec-agent` and `entitlements.plist` as resources under
//! `<resource dir>/runtime/`.
//!
//! The app runs its runtime from a copy of those files in
//! `$NANOSB_HOME/desktop/runtime/<version>/` ([`version_dir`]): `bin/`,
//! `libs/`, `guest-bin/`, `entitlements.plist`. `<version>` is the app's own
//! (`runtime_mgr::APP_VERSION`: the app and its runtime are built from the
//! same `VERSION`). The app never writes the CLI's runtime files
//! (`$NANOSB_HOME/{bin,libs,guest-bin}`, `$NANOSB_HOME/entitlements.plist`);
//! the process sets `NANOSB_RUNTIME_DIR` to the version folder at launch, so
//! the helper and every supervisor use only these files. Data
//! (`$NANOSB_HOME/sandboxes`, `images`, …) stays shared.
//!
//! [`install`] copies every bundled file into a staging folder
//! (`.staging-<version>-<pid>`), clears the quarantine flag, writes the
//! completion record [`COMPLETE_FILE`] last, then renames the staging folder
//! to `<version>`. A complete `<version>` is left alone (no copy on every
//! launch); an incomplete one, or one a repair replaces, is renamed aside
//! first and then removed. Versions sit side by side, so an install never
//! touches the files a running helper or sandbox of another version uses;
//! [`prune`] removes the other versions once nothing can use them.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

/// The resources' root inside the app's resource directory.
pub const RESOURCE_SUBDIR: &str = "runtime";

/// The app's runtime folders, relative to `$NANOSB_HOME`.
pub const RUNTIME_ROOT: &str = "desktop/runtime";

/// The completion record inside a version folder, written last.
pub const COMPLETE_FILE: &str = "installed.json";

/// Prefix of a version folder being copied (`.staging-<version>-<pid>`).
const STAGING_PREFIX: &str = ".staging-";
/// Prefix of a version folder being replaced (`.old-<version>-<pid>`).
const OLD_PREFIX: &str = ".old-";

/// Room kept free on top of the files an install writes.
pub const INSTALL_MARGIN_BYTES: u64 = 64 * 1024 * 1024;

/// `$NANOSB_HOME/desktop/runtime`.
pub fn runtime_root(nanosb_home: &Path) -> PathBuf {
    nanosb_home.join(RUNTIME_ROOT)
}

/// `$NANOSB_HOME/desktop/runtime/<version>`.
pub fn version_dir(nanosb_home: &Path, version: &str) -> PathBuf {
    runtime_root(nanosb_home).join(version)
}

/// Where the bundled runtime lives inside the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundle {
    /// The bundled helper (`<sidecar dir>/nanosb-runtime`).
    pub helper: PathBuf,
    /// The sidecars' directory (the app executable's dir; holds `gvproxy`).
    pub sidecar_dir: PathBuf,
    /// `<resource dir>/runtime` (`libs/`, `guest-bin/`, `entitlements.plist`).
    pub resources: PathBuf,
}

impl Bundle {
    /// `(bundled source, path inside the version folder)` for every file of
    /// the runtime bundle layout that the bundle has (a dev build may lack
    /// some).
    pub fn files(&self) -> Vec<(PathBuf, PathBuf)> {
        let mut plan: Vec<(PathBuf, PathBuf)> = vec![
            (
                self.helper.clone(),
                PathBuf::from("bin").join(crate::runtime_mgr::RUNTIME_BIN_NAME),
            ),
            (
                self.sidecar_dir.join("gvproxy"),
                PathBuf::from("bin/gvproxy"),
            ),
            (
                self.resources.join("guest-bin/exec-agent"),
                PathBuf::from("guest-bin/exec-agent"),
            ),
            (
                self.resources.join("entitlements.plist"),
                PathBuf::from("entitlements.plist"),
            ),
        ];
        // `libkrunfw.5.dylib` / `libkrunfw.so.5` and the
        // `libkrunfw.docker-netfilter` marker.
        if let Ok(entries) = std::fs::read_dir(self.resources.join("libs")) {
            let mut libs: Vec<_> = entries
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("libkrunfw"))
                .map(|e| (e.path(), PathBuf::from("libs").join(e.file_name())))
                .collect();
            libs.sort();
            plan.extend(libs);
        }
        plan.retain(|(src, _)| src.is_file());
        plan
    }
}

/// One file of [`Record`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RecordFile {
    /// Relative to the version folder (`bin/gvproxy`).
    pub path: String,
    pub size: u64,
}

/// [`COMPLETE_FILE`]: what an install copied.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Record {
    pub version: String,
    pub files: Vec<RecordFile>,
}

/// Whether `dir` holds a whole install: its [`COMPLETE_FILE`] reads, and
/// every file it lists is there with its size.
pub fn is_complete(dir: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(dir.join(COMPLETE_FILE)) else {
        return false;
    };
    let Ok(record) = serde_json::from_str::<Record>(&text) else {
        return false;
    };
    !record.files.is_empty()
        && record.files.iter().all(|f| {
            std::fs::metadata(dir.join(&f.path)).is_ok_and(|m| m.is_file() && m.len() == f.size)
        })
}

/// What [`install`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The version folder was already complete: nothing was copied.
    Present,
    /// The bundle was copied into the version folder.
    Installed,
}

/// Make `dir` (a [`version_dir`]) hold the bundled runtime `version`.
/// `repair`: copy it again even when it is complete. `free_bytes`: free
/// bytes on the filesystem holding a path (`None`: unknown). `progress` is
/// told `(bytes copied, bytes in all)` before the first file and after each
/// one (the startup screen's bar); nothing when the folder was complete.
///
/// Errors: the bundle has no helper, the disk lacks room for the files plus
/// [`INSTALL_MARGIN_BYTES`], or a copy or rename failed (the staging folder
/// is removed; an existing `<version>` is only moved aside once the new one
/// is complete).
pub fn install(
    bundle: &Bundle,
    dir: &Path,
    version: &str,
    repair: bool,
    free_bytes: &dyn Fn(&Path) -> Option<u64>,
    progress: &dyn Fn(u64, u64),
) -> io::Result<Outcome> {
    if !repair && is_complete(dir) {
        return Ok(Outcome::Present);
    }
    let files = bundle.files();
    if !bundle.helper.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "the app has no bundled runtime ({} is missing)",
                bundle.helper.display()
            ),
        ));
    }
    let root = dir
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no parent dir"))?;
    std::fs::create_dir_all(root)?;
    check_room(&files, root, free_bytes)?;

    let pid = std::process::id();
    let staging = root.join(format!("{STAGING_PREFIX}{version}-{pid}"));
    remove_dir(&staging)?;
    if let Err(e) = stage(&files, &staging, version, progress) {
        if let Err(undo) = remove_dir(&staging) {
            eprintln!(
                "nanosb-desktop: cannot remove {}: {undo}",
                staging.display()
            );
        }
        return Err(e);
    }
    // An empty `<version>` (made at launch) is replaced by the rename; any
    // other is moved aside first and removed once the new one is in place.
    if std::fs::rename(&staging, dir).is_err() {
        let old = root.join(format!("{OLD_PREFIX}{version}-{pid}"));
        remove_dir(&old)?;
        std::fs::rename(dir, &old)?;
        if let Err(e) = std::fs::rename(&staging, dir) {
            // Put the previous folder back rather than leave none.
            if let Err(undo) = std::fs::rename(&old, dir) {
                eprintln!("nanosb-desktop: cannot restore {}: {undo}", dir.display());
            }
            if let Err(undo) = remove_dir(&staging) {
                eprintln!(
                    "nanosb-desktop: cannot remove {}: {undo}",
                    staging.display()
                );
            }
            return Err(e);
        }
        // Files a running process opened stay readable after this.
        remove_dir(&old)?;
    }
    Ok(Outcome::Installed)
}

/// The bytes `files` hold (their sources' sizes).
pub fn total_bytes(files: &[(PathBuf, PathBuf)]) -> u64 {
    files
        .iter()
        .filter_map(|(src, _)| std::fs::metadata(src).ok())
        .map(|m| m.len())
        .sum()
}

/// Copy `files` into `staging`, clear quarantine, write the record last;
/// `progress` after each file.
fn stage(
    files: &[(PathBuf, PathBuf)],
    staging: &Path,
    version: &str,
    progress: &dyn Fn(u64, u64),
) -> io::Result<()> {
    let mut record = Record {
        version: version.to_string(),
        files: Vec::new(),
    };
    let total = total_bytes(files);
    let mut done = 0u64;
    progress(done, total);
    for (src, rel) in files {
        let dst = staging.join(rel);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // `std::fs::copy` keeps the mode (the executable bit) and extended
        // attributes: a runtime copied out of a downloaded app would keep
        // its quarantine flag, and Gatekeeper could then refuse to run the
        // helper (or load libkrunfw).
        let size = std::fs::copy(src, &dst)?;
        clear_quarantine(&dst)?;
        record.files.push(RecordFile {
            path: rel.to_string_lossy().into_owned(),
            size,
        });
        done += size;
        progress(done, total.max(done));
    }
    let body = serde_json::to_string_pretty(&record).map_err(io::Error::other)?;
    std::fs::write(staging.join(COMPLETE_FILE), body)
}

fn check_room(
    files: &[(PathBuf, PathBuf)],
    root: &Path,
    free_bytes: &dyn Fn(&Path) -> Option<u64>,
) -> io::Result<()> {
    let need: u64 = total_bytes(files) + INSTALL_MARGIN_BYTES;
    match free_bytes(root) {
        Some(free) if free < need => Err(io::Error::other(format!(
            "not enough disk space to install the runtime ({} MB needed, {} MB free)",
            need.div_ceil(1024 * 1024),
            free / (1024 * 1024)
        ))),
        _ => Ok(()),
    }
}

/// Remove every folder under `root` (`$NANOSB_HOME/desktop/runtime`) except
/// those named in `keep`: other versions, and `.staging-*` / `.old-*`
/// folders whose process is gone. Call it only when no sandbox runs and the
/// helper answering is one of `keep`'s versions. Returns what it removed.
pub fn prune(root: &Path, keep: &[&OsStr]) -> io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(root) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut removed = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name();
        if keep.contains(&name.as_os_str()) || !e.path().is_dir() {
            continue;
        }
        let name = name.to_string_lossy();
        let temp = name
            .strip_prefix(STAGING_PREFIX)
            .or_else(|| name.strip_prefix(OLD_PREFIX));
        if let Some(rest) = temp {
            let pid = rest
                .rsplit_once('-')
                .and_then(|(_, pid)| pid.parse::<i32>().ok());
            // Another app instance may be copying right now.
            if pid.is_some_and(|p| p != std::process::id() as i32 && pid_alive(p)) {
                continue;
            }
        }
        remove_dir(&e.path())?;
        removed.push(e.path());
    }
    removed.sort();
    Ok(removed)
}

fn remove_dir(dir: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn pid_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    // SAFETY: kill(pid, 0) sends no signal.
    let rc = unsafe { libc::kill(pid, 0) };
    rc == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// The extended attribute macOS sets on downloaded files.
pub const QUARANTINE_XATTR: &str = "com.apple.quarantine";

/// Remove [`QUARANTINE_XATTR`] from `path` (absent is fine).
#[cfg(target_os = "macos")]
pub fn clear_quarantine(path: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let c_name = std::ffi::CString::new(QUARANTINE_XATTR)?;
    // SAFETY: two valid NUL-terminated strings; removexattr(2) only reads them.
    let rc = unsafe { libc::removexattr(c_path.as_ptr(), c_name.as_ptr(), libc::XATTR_NOFOLLOW) };
    if rc == 0 {
        return Ok(());
    }
    let e = io::Error::last_os_error();
    if e.raw_os_error() == Some(libc::ENOATTR) {
        Ok(())
    } else {
        Err(e)
    }
}

/// Only macOS quarantines files.
#[cfg(not(target_os = "macos"))]
pub fn clear_quarantine(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
#[path = "bundled_tests.rs"]
mod tests;
