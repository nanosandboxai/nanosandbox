//! The runtime shipped inside the app bundle (spec §4.1): install and update.
//!
//! `scripts/desktop/bundle-sidecars.sh` packs the runtime bundle layout into
//! the app: `nanosb-runtime` and `gvproxy` as Tauri `externalBin` sidecars
//! (next to the app executable), and `libs/libkrunfw*`, `guest-bin/exec-agent`
//! and `entitlements.plist` as resources under `<resource dir>/runtime/`.
//!
//! The helper and the supervisors it starts find `gvproxy`, `libkrunfw` and
//! the exec agent under `$NANOSB_HOME` (`bin/`, `libs/`, `guest-bin/`), exactly
//! where `scripts/install.sh` and the SDK provisioner put them, and the CLI,
//! TUI and SDKs use `$NANOSB_HOME/bin/nanosb-runtime`. So on every launch
//! [`install`] makes `$NANOSB_HOME` hold the bundled runtime:
//!
//! * The versions compared are the helpers' (`nanosb-runtime --version`): the
//!   bundled one against `$NANOSB_HOME/bin/nanosb-runtime`. The other files
//!   (gvproxy, libkrunfw, exec agent, entitlements) ship with their helper and
//!   take its version.
//! * Bundle **newer** (or nothing installed, or an installed helper too old to
//!   print a version): every file that differs is replaced atomically (temp
//!   file + rename); the file it replaces is kept as `<name>.prev` until the
//!   new helper answers ([`Installed::commit`]), or put back if it never does
//!   ([`Installed::rollback`]). Never while a sandbox runs: those files are in
//!   use, so the update waits ([`Outcome::Deferred`]) and the app says so.
//! * Same version, or an installed runtime **newer** than the bundle (or a
//!   bundle whose version cannot be read): only **missing** files are copied
//!   ([`stage`]); an installed runtime wins.
//!
//! [`Repair`](Mode::Repair) restores every file that differs from the bundle,
//! whatever the versions (Settings / banner "Repair installation").

use std::io;
use std::path::{Path, PathBuf};

/// The resources' root inside the app's resource directory.
pub const RESOURCE_SUBDIR: &str = "runtime";

/// Suffix of a replaced file kept until the new helper answers.
pub const PREV_SUFFIX: &str = ".prev";

/// Room kept free on top of the files an install writes.
pub const INSTALL_MARGIN_BYTES: u64 = 64 * 1024 * 1024;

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
    /// `(bundled source, destination under nanosb_home)` for every file of the
    /// runtime bundle layout. Sources may be absent (a dev build).
    pub fn files(&self, nanosb_home: &Path) -> Vec<(PathBuf, PathBuf)> {
        let mut plan: Vec<(PathBuf, PathBuf)> = vec![
            (
                self.helper.clone(),
                nanosb_home
                    .join("bin")
                    .join(crate::runtime_mgr::RUNTIME_BIN_NAME),
            ),
            (
                self.sidecar_dir.join("gvproxy"),
                nanosb_home.join("bin/gvproxy"),
            ),
            (
                self.resources.join("guest-bin/exec-agent"),
                nanosb_home.join("guest-bin/exec-agent"),
            ),
            (
                self.resources.join("entitlements.plist"),
                nanosb_home.join("entitlements.plist"),
            ),
        ];
        if let Ok(entries) = std::fs::read_dir(self.resources.join("libs")) {
            let mut libs: Vec<_> = entries
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("libkrunfw"))
                .map(|e| (e.path(), nanosb_home.join("libs").join(e.file_name())))
                .collect();
            libs.sort();
            plan.extend(libs);
        }
        plan.retain(|(src, _)| src.is_file());
        plan
    }
}

/// What [`install`] should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Launch: install or update when the bundle is newer, else stage what is missing.
    Update,
    /// "Repair installation": restore every file that differs from the bundle.
    Repair,
}

/// The seams [`install`] needs (faked in tests).
pub struct InstallEnv<'a> {
    /// `<exe> --version` (see `runtime_mgr::helper_version_of`).
    pub version_of: fn(&Path) -> Option<String>,
    /// Sandboxes running on this `$NANOSB_HOME` right now.
    pub running_sandboxes: &'a dyn Fn() -> usize,
    /// Free bytes on the filesystem holding a path (`None`: unknown).
    pub free_bytes: &'a dyn Fn(&Path) -> Option<u64>,
}

/// Files replaced by an install, each kept as `<name>.prev` until
/// [`Installed::commit`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Installed {
    /// The bundled version (`None` for a repair from an unversioned bundle).
    pub version: Option<String>,
    /// Files that existed and were replaced (a `.prev` sits next to each).
    pub replaced: Vec<PathBuf>,
    /// Files that were missing and were copied.
    pub added: Vec<PathBuf>,
    /// The `$NANOSB_HOME` installed into (its [`MANIFEST`] is kept current).
    pub nanosb_home: PathBuf,
}

impl Installed {
    /// The new helper answers: drop the `.prev` copies.
    pub fn commit(&self) -> io::Result<()> {
        for dst in &self.replaced {
            match std::fs::remove_file(prev_of(dst)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        Ok(())
    }

    /// The new helper never answered: put the `.prev` copies back (they are
    /// no longer files the app staged).
    pub fn rollback(&self) -> io::Result<()> {
        for dst in &self.replaced {
            let prev = prev_of(dst);
            if prev.symlink_metadata().is_ok() {
                std::fs::rename(&prev, dst)?;
            }
        }
        if !self.nanosb_home.as_os_str().is_empty() {
            forget(&self.nanosb_home, &self.replaced)?;
        }
        Ok(())
    }
}

/// What [`install`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing to replace; the missing files (if any) were copied.
    UpToDate { staged: Vec<PathBuf> },
    /// Files were replaced (and missing ones copied).
    Installed(Installed),
    /// The bundle is newer but sandboxes are running: nothing was replaced
    /// (missing files were copied). Try again once none runs.
    Deferred {
        version: Option<String>,
        running: usize,
        staged: Vec<PathBuf>,
    },
    /// The installed runtime is left alone and needs the user's attention
    /// (`reason`): its helper is a symbolic link, or it does not report a
    /// version and the app did not install it. Missing files were copied.
    Kept {
        reason: String,
        staged: Vec<PathBuf>,
    },
}

/// The files the app itself wrote under `$NANOSB_HOME` (relative paths), so
/// an installed helper that cannot report its version is replaced only when
/// the app put it there.
pub const MANIFEST: &str = "desktop/runtime-files.json";

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct Manifest {
    files: Vec<String>,
}

fn manifest_path(nanosb_home: &Path) -> PathBuf {
    nanosb_home.join(MANIFEST)
}

fn read_manifest(nanosb_home: &Path) -> Manifest {
    match std::fs::read_to_string(manifest_path(nanosb_home)) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
            eprintln!("nanosb-desktop: ignoring an unreadable {MANIFEST}: {e}");
            Manifest::default()
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Manifest::default(),
        Err(e) => {
            eprintln!("nanosb-desktop: cannot read {MANIFEST}: {e}");
            Manifest::default()
        }
    }
}

fn relative(nanosb_home: &Path, p: &Path) -> Option<String> {
    p.strip_prefix(nanosb_home)
        .ok()
        .map(|r| r.to_string_lossy().into_owned())
}

/// Whether the app staged `path` (per [`MANIFEST`]).
pub fn staged_by_app(nanosb_home: &Path, path: &Path) -> bool {
    relative(nanosb_home, path).is_some_and(|r| read_manifest(nanosb_home).files.contains(&r))
}

fn write_manifest(nanosb_home: &Path, m: &Manifest) -> io::Result<()> {
    let path = manifest_path(nanosb_home);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_string_pretty(m).map_err(io::Error::other)?;
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, &path)
}

/// Record `paths` as written by the app.
fn remember(nanosb_home: &Path, paths: &[PathBuf]) -> io::Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut m = read_manifest(nanosb_home);
    for p in paths {
        if let Some(r) = relative(nanosb_home, p) {
            if !m.files.contains(&r) {
                m.files.push(r);
            }
        }
    }
    m.files.sort();
    write_manifest(nanosb_home, &m)
}

fn forget(nanosb_home: &Path, paths: &[PathBuf]) -> io::Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut m = read_manifest(nanosb_home);
    let gone: Vec<String> = paths
        .iter()
        .filter_map(|p| relative(nanosb_home, p))
        .collect();
    m.files.retain(|f| !gone.contains(f));
    write_manifest(nanosb_home, &m)
}

/// `dst.prev`.
pub fn prev_of(dst: &Path) -> PathBuf {
    let mut s = dst.as_os_str().to_os_string();
    s.push(PREV_SUFFIX);
    PathBuf::from(s)
}

/// What [`install`] may do with the files already installed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Plan {
    /// Replace every differing file.
    Replace,
    /// Copy only missing files.
    MissingOnly,
    /// Copy only missing files and tell the user why (Outcome::Kept).
    Kept(String),
}

fn plan(
    bundle: &Bundle,
    nanosb_home: &Path,
    mode: Mode,
    version_of: fn(&Path) -> Option<String>,
) -> Plan {
    let installed = nanosb_home
        .join("bin")
        .join(crate::runtime_mgr::RUNTIME_BIN_NAME);
    let meta = installed.symlink_metadata();
    if meta.as_ref().is_ok_and(|m| m.file_type().is_symlink()) {
        return Plan::Kept(format!(
            "{} is a symbolic link, so the app leaves the runtime there alone (it is not updated).",
            installed.display()
        ));
    }
    if mode == Mode::Repair {
        return Plan::Replace;
    }
    let Some(bundled) = version_of(&bundle.helper) else {
        return Plan::MissingOnly;
    };
    if meta.is_err() {
        return Plan::Replace;
    }
    match version_of(&installed) {
        Some(i) if crate::runtime_mgr::is_outdated(&i, &bundled) => Plan::Replace,
        Some(_) => Plan::MissingOnly,
        None if staged_by_app(nanosb_home, &installed) => Plan::Replace,
        None => Plan::Kept(format!(
            "The runtime helper {} does not report its version and was not installed by this app, so the app leaves it alone. Repair installation replaces it with the bundled runtime {bundled}.",
            installed.display()
        )),
    }
}

/// Whether [`install`] would replace the installed runtime with the bundle
/// (it is newer, absent, or an unversioned helper the app staged).
pub fn bundle_is_newer(
    bundle: &Bundle,
    nanosb_home: &Path,
    version_of: fn(&Path) -> Option<String>,
) -> bool {
    plan(bundle, nanosb_home, Mode::Update, version_of) == Plan::Replace
}

/// Install, update or repair the bundled runtime under `nanosb_home`.
///
/// Errors: a copy failed (nothing half-written is left behind; files already
/// replaced in this call are put back), or the disk lacks room for the files
/// plus [`INSTALL_MARGIN_BYTES`].
pub fn install(
    bundle: &Bundle,
    nanosb_home: &Path,
    mode: Mode,
    env: &InstallEnv<'_>,
) -> io::Result<Outcome> {
    let files = bundle.files(nanosb_home);
    let plan = plan(bundle, nanosb_home, mode, env.version_of);
    let replace = plan == Plan::Replace || (mode == Mode::Repair && matches!(plan, Plan::Kept(_)));
    let mut missing = Vec::new();
    let mut differing = Vec::new();
    for (src, dst) in files {
        match dst.symlink_metadata() {
            Err(_) => missing.push((src, dst)),
            // A symbolic link is the user's: never renamed or replaced.
            Ok(m) if m.file_type().is_symlink() => {
                eprintln!(
                    "nanosb-desktop: {} is a symbolic link; left alone",
                    dst.display()
                );
            }
            Ok(_) if replace && !same_contents(&src, &dst)? => differing.push((src, dst)),
            Ok(_) => {}
        }
    }
    let version = (env.version_of)(&bundle.helper);
    if let Plan::Kept(reason) = plan {
        if mode == Mode::Update {
            return Ok(Outcome::Kept {
                reason,
                staged: copy_missing(&missing, nanosb_home, env)?,
            });
        }
    }
    if differing.is_empty() {
        return Ok(Outcome::UpToDate {
            staged: copy_missing(&missing, nanosb_home, env)?,
        });
    }
    let running = (env.running_sandboxes)();
    if mode == Mode::Update && running > 0 {
        return Ok(Outcome::Deferred {
            version,
            running,
            staged: copy_missing(&missing, nanosb_home, env)?,
        });
    }
    let all: Vec<_> = missing.iter().chain(&differing).cloned().collect();
    check_room(&all, nanosb_home, env)?;
    let mut done = Installed {
        version,
        nanosb_home: nanosb_home.to_path_buf(),
        ..Installed::default()
    };
    for (src, dst) in &differing {
        if let Err(e) = replace_keeping_prev(src, dst) {
            // Leave the previous runtime whole: undo what this call replaced.
            if let Err(undo) = done.rollback() {
                eprintln!("nanosb-desktop: cannot restore the previous runtime: {undo}");
            }
            return Err(e);
        }
        done.replaced.push(dst.clone());
    }
    for (src, dst) in &missing {
        copy_atomic(src, dst)?;
        done.added.push(dst.clone());
    }
    let written: Vec<PathBuf> = done.replaced.iter().chain(&done.added).cloned().collect();
    remember(nanosb_home, &written)?;
    Ok(Outcome::Installed(done))
}

/// Copy the bundled runtime files that `nanosb_home` lacks (never replaces).
pub fn stage(bundle: &Bundle, nanosb_home: &Path) -> io::Result<Vec<PathBuf>> {
    let mut staged = Vec::new();
    for (src, dst) in bundle.files(nanosb_home) {
        if dst.symlink_metadata().is_ok() {
            continue;
        }
        copy_atomic(&src, &dst)?;
        staged.push(dst);
    }
    remember(nanosb_home, &staged)?;
    Ok(staged)
}

fn copy_missing(
    missing: &[(PathBuf, PathBuf)],
    nanosb_home: &Path,
    env: &InstallEnv<'_>,
) -> io::Result<Vec<PathBuf>> {
    check_room(missing, nanosb_home, env)?;
    let mut staged = Vec::new();
    for (src, dst) in missing {
        copy_atomic(src, dst)?;
        staged.push(dst.clone());
    }
    remember(nanosb_home, &staged)?;
    Ok(staged)
}

fn check_room(
    files: &[(PathBuf, PathBuf)],
    nanosb_home: &Path,
    env: &InstallEnv<'_>,
) -> io::Result<()> {
    if files.is_empty() {
        return Ok(());
    }
    let need: u64 = files
        .iter()
        .filter_map(|(src, _)| std::fs::metadata(src).ok())
        .map(|m| m.len())
        .sum::<u64>()
        + INSTALL_MARGIN_BYTES;
    match (env.free_bytes)(nanosb_home) {
        Some(free) if free < need => Err(io::Error::other(format!(
            "not enough disk space to install the runtime ({} MB needed, {} MB free)",
            need.div_ceil(1024 * 1024),
            free / (1024 * 1024)
        ))),
        _ => Ok(()),
    }
}

/// Whether two files hold the same bytes (size first, then contents).
fn same_contents(a: &Path, b: &Path) -> io::Result<bool> {
    use std::io::Read;
    let (ma, mb) = (std::fs::metadata(a)?, std::fs::metadata(b)?);
    if ma.len() != mb.len() || !mb.is_file() {
        return Ok(false);
    }
    let (mut fa, mut fb) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
    let (mut ba, mut bb) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let n = fa.read(&mut ba)?;
        if n == 0 {
            return Ok(true);
        }
        fb.read_exact(&mut bb[..n])?;
        if ba[..n] != bb[..n] {
            return Ok(false);
        }
    }
}

/// Replace `dst` with a copy of `src`, keeping the old file as `dst.prev`.
/// A running process keeps the inode it opened, so renames never disturb it.
fn replace_keeping_prev(src: &Path, dst: &Path) -> io::Result<()> {
    let tmp = write_temp(src, dst)?;
    let prev = prev_of(dst);
    let result = std::fs::rename(dst, &prev).and_then(|_| {
        std::fs::rename(&tmp, dst).inspect_err(|_| {
            if let Err(e) = std::fs::rename(&prev, dst) {
                eprintln!("nanosb-desktop: cannot restore {}: {e}", dst.display());
            }
        })
    });
    if result.is_err() {
        remove_temp(&tmp);
    }
    result
}

/// Copy `src` to `dst` via a temp file + rename, so a reader never sees a
/// half-written binary. Permissions (the executable bit) are copied too.
fn copy_atomic(src: &Path, dst: &Path) -> io::Result<()> {
    let tmp = write_temp(src, dst)?;
    let result = std::fs::rename(&tmp, dst);
    if result.is_err() {
        remove_temp(&tmp);
    }
    result
}

/// `src` copied next to `dst` under a temp name.
fn write_temp(src: &Path, dst: &Path) -> io::Result<PathBuf> {
    let dir = dst
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no parent dir"))?;
    std::fs::create_dir_all(dir)?;
    let name = dst
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?
        .to_string_lossy();
    let tmp = dir.join(format!(".{name}.staging-{}", std::process::id()));
    // `std::fs::copy` keeps extended attributes: a runtime copied out of a
    // downloaded app would keep its quarantine flag, and Gatekeeper could
    // then refuse to run the helper (or load libkrunfw) from $NANOSB_HOME.
    if let Err(e) = std::fs::copy(src, &tmp).and_then(|_| clear_quarantine(&tmp)) {
        remove_temp(&tmp);
        return Err(e);
    }
    Ok(tmp)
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

fn remove_temp(tmp: &Path) {
    match std::fs::remove_file(tmp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            eprintln!("nanosb-desktop: cannot remove {}: {e}", tmp.display())
        }
        _ => {}
    }
}

#[cfg(test)]
#[path = "bundled_tests.rs"]
mod tests;
