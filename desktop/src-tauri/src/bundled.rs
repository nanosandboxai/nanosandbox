//! The runtime shipped inside the app bundle (spec §4.1): the app's own
//! runtime folder, one per version.
//!
//! `scripts/desktop/bundle-sidecars.sh` packs the runtime bundle layout into
//! the app: `nanosb-runtime` and `gvproxy` as Tauri `externalBin` sidecars
//! (next to the app executable), and `libs/libkrunfw*` (with the
//! `libkrunfw.docker-netfilter` and `libkrunfw.activity-ebpf` markers when the
//! firmware carries them),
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
//! (`.staging-<version>-<pid>`), each copy made owner-writable, cleared of
//! the quarantine flag and flushed to disk, writes the completion record
//! [`COMPLETE_FILE`] last (every file with its size and sha256), then
//! renames the staging folder to `<version>`. A complete `<version>` is left
//! alone (no copy on every launch); an incomplete one, or one a repair
//! replaces, is renamed aside first and then removed. Versions sit side by
//! side, so an install never touches the files a running helper or sandbox
//! of another version uses; [`prune`] removes the other versions once
//! nothing can use them. One install at a time per `$NANOSB_HOME`
//! ([`INSTALL_LOCK`]); another app instance (or `--self-check`) that finds
//! it held tries again later.
//!
//! The completion record is also the set stamp: while the helper in a
//! version folder is the one recorded, every other file must be too
//! ([`set_problem`] reports a mixed set, such as a file replaced by hand).
//!
//! **Windows** ([`Layout::Windows`]): the sidecars are `nanosb-runtime.exe`
//! and `gvproxy.exe`; the resources hold `runtime/bin/` (`krun.dll`,
//! `libkrunfw.dll`, `krun-init`, `exec-agent`, the netfilter marker; an
//! allow-list, [`WINDOWS_REQUIRED`] and [`WINDOWS_OPTIONAL`], nothing else
//! is installed), and everything goes into the version folder's `bin\`,
//! the WHP support files folder of the helper there. No entitlements, no
//! quarantine. The app always starts the helper in the version folder,
//! never the sidecar copy in its own folder (no DLLs beside it). A running
//! program's image or a loaded DLL can be renamed but not overwritten or
//! deleted, and a folder holding one cannot be renamed: an existing version
//! folder is therefore refilled file by file ([`refill`]) under the runtime
//! swap lock (`<version>\bin\runtime.swap.lock`,
//! [`nanosb_protocol::RUNTIME_SWAP_LOCK_FILE`], which every supervisor
//! holds shared from its start until its VM has read the support files)
//! and the app's `desktop/helper.spawn.lock`; a file still in use is
//! renamed aside and removed once nothing holds it. The app never stops a
//! helper to free files.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

/// The resources' root inside the app's resource directory.
pub const RESOURCE_SUBDIR: &str = "runtime";

/// The completion record inside a version folder, written last.
pub const COMPLETE_FILE: &str = "installed.json";

/// Held by one install at a time per `$NANOSB_HOME`, across processes (two
/// app instances, `--self-check`). Relative to `$NANOSB_HOME`.
pub const INSTALL_LOCK: &str = "desktop/runtime-install.lock";

/// How long an install tries for [`INSTALL_LOCK`] before it gives way to
/// another one. Not zero: a lock just released can stay held for a moment
/// by a child process another thread is forking (it shares the open file
/// until it executes its program).
pub const INSTALL_LOCK_TRY: std::time::Duration = std::time::Duration::from_secs(2);

/// Prefix of a version folder being copied (`.staging-<version>-<pid>`).
const STAGING_PREFIX: &str = ".staging-";
/// Prefix of a version folder being replaced (`.old-<version>-<pid>`).
const OLD_PREFIX: &str = ".old-";
/// Infix of a file set aside while in use (`.<name>.aside-<pid>-<n>`).
const ASIDE_INFIX: &str = ".aside-";

/// Room kept free on top of the files an install writes.
pub const INSTALL_MARGIN_BYTES: u64 = 64 * 1024 * 1024;

/// The Windows support files under the resources' `bin/` that a bundle
/// must have (`nanosb_win_vmm::spec`: `KRUN_DLL`, `KRUNFW_DLL`, `KRUN_INIT`,
/// and the exec agent).
pub const WINDOWS_REQUIRED: [&str; 4] = ["krun.dll", "libkrunfw.dll", "krun-init", "exec-agent"];

/// The Windows files under the resources' `bin/` installed when present.
pub const WINDOWS_OPTIONAL: [&str; 1] = ["libkrunfw.docker-netfilter"];

/// Which file layout a bundle has (and installs into its version folder).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// macOS / Linux: `bin/{nanosb-runtime,gvproxy}`, `libs/libkrunfw*`,
    /// `guest-bin/exec-agent`, `entitlements.plist`.
    Unix,
    /// Windows: every file in `bin\` (see the module docs).
    Windows,
}

impl Layout {
    /// This platform's layout.
    #[cfg(windows)]
    pub const HOST: Layout = Layout::Windows;
    /// This platform's layout.
    #[cfg(not(windows))]
    pub const HOST: Layout = Layout::Unix;

    /// The helper's file name in `bin/`.
    pub fn helper_name(self) -> &'static str {
        match self {
            Layout::Unix => "nanosb-runtime",
            Layout::Windows => "nanosb-runtime.exe",
        }
    }

    /// `gvproxy`'s file name (beside the app and in `bin/`).
    fn gvproxy_name(self) -> &'static str {
        match self {
            Layout::Unix => "gvproxy",
            Layout::Windows => "gvproxy.exe",
        }
    }
}

/// `$NANOSB_HOME/desktop/runtime`.
pub fn runtime_root(nanosb_home: &Path) -> PathBuf {
    // Part by part, so a Windows path shown to the user has no `/` in it.
    nanosb_home.join("desktop").join("runtime")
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
    /// `<resource dir>/runtime` (`libs/`, `guest-bin/`, `entitlements.plist`;
    /// on Windows `bin/`).
    pub resources: PathBuf,
    /// The file layout ([`Layout::HOST`] outside the tests).
    pub layout: Layout,
}

impl Bundle {
    /// `(bundled source, path inside the version folder)` for every file of
    /// the runtime bundle layout that the bundle has (a dev build may lack
    /// some). The helper comes last: a folder refilled file by file never
    /// holds a new helper beside the old files it needs.
    pub fn files(&self) -> Vec<(PathBuf, PathBuf)> {
        let mut plan = match self.layout {
            Layout::Unix => self.unix_files(),
            Layout::Windows => self.windows_files(),
        };
        plan.push((
            self.helper.clone(),
            PathBuf::from("bin").join(self.layout.helper_name()),
        ));
        plan.retain(|(src, _)| src.is_file());
        plan
    }

    fn unix_files(&self) -> Vec<(PathBuf, PathBuf)> {
        let mut plan: Vec<(PathBuf, PathBuf)> = vec![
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
        // `libkrunfw.docker-netfilter` / `libkrunfw.activity-ebpf` markers.
        if let Ok(entries) = std::fs::read_dir(self.resources.join("libs")) {
            let mut libs: Vec<_> = entries
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("libkrunfw"))
                .map(|e| (e.path(), PathBuf::from("libs").join(e.file_name())))
                .collect();
            libs.sort();
            plan.extend(libs);
        }
        plan
    }

    /// Windows: `gvproxy.exe` beside the app, then the support files of the
    /// resources' `bin/` (an allow-list: [`WINDOWS_REQUIRED`] and
    /// [`WINDOWS_OPTIONAL`], nothing else), all into `bin\`.
    fn windows_files(&self) -> Vec<(PathBuf, PathBuf)> {
        let bin = PathBuf::from("bin");
        let mut plan = vec![(
            self.sidecar_dir.join("gvproxy.exe"),
            bin.join("gvproxy.exe"),
        )];
        let mut names: Vec<&str> = WINDOWS_REQUIRED
            .iter()
            .chain(WINDOWS_OPTIONAL.iter())
            .copied()
            .collect();
        names.sort_unstable();
        plan.extend(
            names
                .into_iter()
                .map(|n| (self.resources.join("bin").join(n), bin.join(n))),
        );
        plan
    }

    /// The bundled files a complete bundle has and this one lacks (a
    /// broken package). Empty for a complete bundle.
    pub fn missing_sources(&self) -> Vec<PathBuf> {
        let mut need = vec![
            self.helper.clone(),
            self.sidecar_dir.join(self.layout.gvproxy_name()),
        ];
        match self.layout {
            Layout::Windows => need.extend(
                WINDOWS_REQUIRED
                    .iter()
                    .map(|f| self.resources.join("bin").join(f)),
            ),
            Layout::Unix => {
                need.push(self.resources.join("guest-bin/exec-agent"));
                let libs = self.resources.join("libs");
                let has_fw = std::fs::read_dir(&libs).is_ok_and(|d| {
                    d.flatten()
                        .any(|e| e.file_name().to_string_lossy().starts_with("libkrunfw"))
                });
                if !has_fw {
                    need.push(libs.join("libkrunfw*"));
                }
            }
        }
        need.retain(|p| !p.is_file());
        need
    }
}

/// The runtime swap lock of a version folder (Windows: the runtime there
/// loads its support files from `bin\`, and every supervisor holds this
/// lock shared while it does).
pub fn swap_lock_path(dir: &Path, layout: Layout) -> Option<PathBuf> {
    (layout == Layout::Windows).then(|| {
        dir.join("bin")
            .join(nanosb_protocol::RUNTIME_SWAP_LOCK_FILE)
    })
}

/// One file of [`Record`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RecordFile {
    /// Relative to the version folder (`bin/gvproxy`).
    pub path: String,
    pub size: u64,
    /// The file's sha256 (hex); absent in records of older installs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

/// [`COMPLETE_FILE`]: what an install copied.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Record {
    pub version: String,
    pub files: Vec<RecordFile>,
}

fn read_record(dir: &Path) -> Option<Record> {
    let text = std::fs::read_to_string(dir.join(COMPLETE_FILE)).ok()?;
    serde_json::from_str(&text).ok()
}

/// A path of the record (`/`-separated) inside `dir`, joined per component.
fn record_path(dir: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(dir.to_path_buf(), |p, c| p.join(c))
}

/// Whether `dir` holds a whole install: its [`COMPLETE_FILE`] reads, and
/// every file it lists is there with its size.
pub fn is_complete(dir: &Path) -> bool {
    let Some(record) = read_record(dir) else {
        return false;
    };
    !record.files.is_empty()
        && record.files.iter().all(|f| {
            std::fs::metadata(record_path(dir, &f.path))
                .is_ok_and(|m| m.is_file() && m.len() == f.size)
        })
}

/// A mixed set in a version folder: the helper is the one recorded in its
/// [`COMPLETE_FILE`] but another recorded file has other contents (the same
/// size, another sha256). `None` when the set is whole, a file is missing
/// or of another size (an incomplete folder, installed again at the next
/// start), or the record carries no checksums.
pub fn set_problem(dir: &Path) -> Option<String> {
    let record = read_record(dir)?;
    let matches = |f: &RecordFile| -> Option<bool> {
        let sha = f.sha256.as_ref()?;
        let path = record_path(dir, &f.path);
        let meta = std::fs::metadata(&path).ok()?;
        Some(meta.len() == f.size && sha256_of(&path).ok().as_ref() == Some(sha))
    };
    let helper = record
        .files
        .iter()
        .find(|f| f.path.starts_with("bin/nanosb-runtime"))?;
    if matches(helper) != Some(true) {
        return None;
    }
    let odd = record.files.iter().find(|f| matches(f) == Some(false))?;
    Some(format!(
        "The runtime files are a mix of two versions: {} is not the one installed with the runtime helper {}.",
        record_path(dir, &odd.path).display(),
        record.version
    ))
}

/// The bundled files missing from the version folder `dir` or differing
/// from the bundle (empty once the bundled runtime is fully installed).
pub fn differing(bundle: &Bundle, dir: &Path) -> Vec<PathBuf> {
    bundle
        .files()
        .into_iter()
        .map(|(src, rel)| (src, dir.join(rel)))
        .filter(|(src, dst)| !same_contents(src, dst).unwrap_or(false))
        .map(|(_, dst)| dst)
        .collect()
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
/// Errors: another process installs into the same `$NANOSB_HOME` right now
/// (`ErrorKind::WouldBlock`, try again later), the bundle has no helper,
/// the disk lacks room for the files plus [`INSTALL_MARGIN_BYTES`], or a
/// copy or rename failed (the staging folder is removed; an existing
/// `<version>` is only moved aside once the new one is complete).
pub fn install(
    bundle: &Bundle,
    dir: &Path,
    version: &str,
    repair: bool,
    free_bytes: &dyn Fn(&Path) -> Option<u64>,
    progress: &dyn Fn(u64, u64),
) -> io::Result<Outcome> {
    let root = dir
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no parent dir"))?;
    std::fs::create_dir_all(root)?;
    let _lock = lock_install(root)?;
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
    check_room(&files, root, free_bytes)?;

    let pid = std::process::id();
    let staging = root.join(format!("{STAGING_PREFIX}{version}-{pid}"));
    remove_dir(&staging)?;
    let staged = stage(&files, &staging, version, progress).and_then(|record| {
        if bundle.layout == Layout::Windows && has_entries(dir) {
            refill(bundle, root, &staging, dir, &record)
        } else {
            swap_dir(root, &staging, dir, version)
        }
    });
    if let Err(e) = staged {
        if let Err(undo) = remove_dir(&staging) {
            eprintln!(
                "nanosb-desktop: cannot remove {}: {undo}",
                staging.display()
            );
        }
        return Err(e);
    }
    Ok(Outcome::Installed)
}

/// Put the complete `staging` folder in place of `dir`: an empty `dir`
/// (made at launch) is replaced by the rename; any other is moved aside
/// first and removed once the new one is in place.
fn swap_dir(root: &Path, staging: &Path, dir: &Path, version: &str) -> io::Result<()> {
    // Removes `dir` only when it is empty (Windows renames no folder onto
    // an existing one, even an empty one).
    let _ = std::fs::remove_dir(dir);
    if std::fs::rename(staging, dir).is_ok() {
        return Ok(());
    }
    let old = root.join(format!("{OLD_PREFIX}{version}-{}", std::process::id()));
    remove_dir(&old)?;
    std::fs::rename(dir, &old)?;
    if let Err(e) = std::fs::rename(staging, dir) {
        // Put the previous folder back rather than leave none.
        if let Err(undo) = std::fs::rename(&old, dir) {
            eprintln!("nanosb-desktop: cannot restore {}: {undo}", dir.display());
        }
        return Err(e);
    }
    // Files a running process opened stay readable after this.
    remove_dir(&old)
}

/// Windows: move the files of the complete `staging` folder into the
/// existing version folder `dir` one by one, holding the app's
/// `helper.spawn.lock` (no helper starts meanwhile) and `dir`'s runtime
/// swap lock (no supervisor reads the support files meanwhile; a start
/// waits and then reads the new set). Each file in place is renamed aside
/// first (a running helper's image or a loaded DLL can be renamed, never
/// overwritten); a file the new set does not have is set aside as well.
/// Files set aside are removed now, or by a later install once nothing
/// holds them ([`clean_aside`]). The record goes last, the helper just
/// before it. Removes `staging`.
fn refill(
    bundle: &Bundle,
    root: &Path,
    staging: &Path,
    dir: &Path,
    record: &Record,
) -> io::Result<()> {
    let desktop = root.parent().unwrap_or(root);
    let _spawn = lock_within(&desktop.join("helper.spawn.lock"), REFILL_LOCK_WAIT)?;
    let _swap = match swap_lock_path(dir, bundle.layout) {
        Some(p) => {
            if let Some(d) = p.parent() {
                std::fs::create_dir_all(d)?;
            }
            Some(lock_within(&p, REFILL_LOCK_WAIT)?)
        }
        None => None,
    };
    let keep: Vec<PathBuf> = record
        .files
        .iter()
        .map(|f| record_path(dir, &f.path))
        .chain(swap_lock_path(dir, bundle.layout))
        .chain(std::iter::once(dir.join(COMPLETE_FILE)))
        .collect();
    // Files of the old set the new one lacks.
    for old in files_under(dir) {
        if !keep.contains(&old) && !is_aside(&old) {
            set_aside(&old)?;
        }
    }
    for f in &record.files {
        let src = record_path(staging, &f.path);
        let dst = record_path(dir, &f.path);
        if let Some(d) = dst.parent() {
            std::fs::create_dir_all(d)?;
        }
        if dst.symlink_metadata().is_ok() {
            set_aside(&dst)?;
        }
        nanosb_platform::fs::replace_file(&src, &dst)?;
    }
    let complete = dir.join(COMPLETE_FILE);
    if complete.symlink_metadata().is_ok() {
        set_aside(&complete)?;
    }
    nanosb_platform::fs::replace_file(&staging.join(COMPLETE_FILE), &complete)?;
    remove_dir(staging)?;
    clean_aside(dir);
    Ok(())
}

/// Whether `dir` exists and holds anything.
fn has_entries(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some())
}

/// Every regular file under `dir` (recursively).
fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(e.path()),
                Ok(t) if t.is_file() => out.push(e.path()),
                _ => {}
            }
        }
    }
    out
}

fn is_aside(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| n.to_string_lossy().contains(ASIDE_INFIX))
}

/// Rename `path` to `.<name>.aside-<pid>-<n>` in its folder, then try to
/// remove it (a file in use stays until [`clean_aside`] can).
fn set_aside(path: &Path) -> io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    for n in 0..100 {
        let to = dir.join(format!(".{name}{ASIDE_INFIX}{}-{n}", std::process::id()));
        if to.symlink_metadata().is_ok() {
            continue;
        }
        std::fs::rename(path, &to)?;
        let _ = std::fs::remove_file(&to);
        return Ok(());
    }
    Err(io::Error::other(format!(
        "cannot move {} out of the way",
        path.display()
    )))
}

/// Remove the files set aside in `dir` that nothing holds any more.
fn clean_aside(dir: &Path) {
    for f in files_under(dir).into_iter().filter(|f| is_aside(f)) {
        if let Err(e) = std::fs::remove_file(&f) {
            eprintln!(
                "nanosb-desktop: {} is still in use; removed later: {e}",
                f.display()
            );
        }
    }
}

/// How long a refill waits for the spawn lock and the swap lock: a helper
/// start holds the first up to its 20 s answer wait, a sandbox start holds
/// the second shared until its VM has read the support files. Past it the
/// install gives way (`WouldBlock`) and the next check tries again, so a
/// start that hangs never blocks the runtime monitor.
pub const REFILL_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Take `path` exclusive, trying until `wait` has passed; then
/// `ErrorKind::WouldBlock`.
pub fn lock_within(path: &Path, wait: std::time::Duration) -> io::Result<std::fs::File> {
    let deadline = std::time::Instant::now() + wait;
    loop {
        if let Some(f) = nanosb_platform::sys::try_lock_exclusive(path)? {
            return Ok(f);
        }
        if std::time::Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!("{} is held by another process", path.display()),
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Take [`INSTALL_LOCK`] (beside the version folders' `root`); gives up
/// after [`INSTALL_LOCK_TRY`] with `ErrorKind::WouldBlock` when another
/// process holds it.
fn lock_install(root: &Path) -> io::Result<std::fs::File> {
    let desktop = root.parent().unwrap_or(root);
    let path = desktop.join("runtime-install.lock");
    let deadline = std::time::Instant::now() + INSTALL_LOCK_TRY;
    loop {
        if let Some(f) = nanosb_platform::sys::try_lock_exclusive(&path)? {
            return Ok(f);
        }
        if std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Err(io::Error::new(
        io::ErrorKind::WouldBlock,
        format!(
            "another install of the runtime into {} is in progress",
            root.display()
        ),
    ))
}

/// The bytes `files` hold (their sources' sizes).
pub fn total_bytes(files: &[(PathBuf, PathBuf)]) -> u64 {
    files
        .iter()
        .filter_map(|(src, _)| std::fs::metadata(src).ok())
        .map(|m| m.len())
        .sum()
}

/// Copy `files` into `staging` (each made owner-writable, cleared of
/// quarantine and flushed), write the record last; `progress` after each
/// file. Returns the record.
fn stage(
    files: &[(PathBuf, PathBuf)],
    staging: &Path,
    version: &str,
    progress: &dyn Fn(u64, u64),
) -> io::Result<Record> {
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
        owner_writable(&dst)?;
        clear_quarantine(&dst)?;
        sync_file(&dst)?;
        record.files.push(RecordFile {
            path: rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/"),
            size,
            sha256: Some(sha256_of(&dst)?),
        });
        done += size;
        progress(done, total.max(done));
    }
    let body = serde_json::to_string_pretty(&record).map_err(io::Error::other)?;
    write_synced(&staging.join(COMPLETE_FILE), body.as_bytes())?;
    Ok(record)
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
/// folders whose process is gone; in the folders kept, the files set aside
/// while in use that nothing holds any more. Call it only when the helper
/// answering is one of `keep`'s versions and no running sandbox uses a
/// version not in `keep`. A folder that cannot be removed yet (Windows: a
/// file in it still in use) is left for the next prune. Returns what it
/// removed.
pub fn prune(root: &Path, keep: &[&OsStr]) -> io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(root) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut removed = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name();
        if !e.path().is_dir() {
            continue;
        }
        if keep.contains(&name.as_os_str()) {
            clean_aside(&e.path());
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
        match remove_dir(&e.path()) {
            Ok(()) => removed.push(e.path()),
            Err(err) if cfg!(windows) && in_use(&err) => eprintln!(
                "nanosb-desktop: {} is still in use; removed later: {err}",
                e.path().display()
            ),
            Err(err) => return Err(err),
        }
    }
    removed.sort();
    Ok(removed)
}

/// A file that cannot go because a process holds it (Windows).
fn in_use(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::ResourceBusy
    )
}

fn remove_dir(dir: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn pid_alive(pid: i32) -> bool {
    nanosb_platform::process::is_alive(pid)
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

/// The sha256 of a file, cached per (path, modified time, size).
fn sha256_of(path: &Path) -> io::Result<String> {
    use sha2::Digest;
    use std::collections::HashMap;
    use std::io::Read;
    use std::sync::Mutex;
    type Key = (PathBuf, Option<std::time::SystemTime>, u64);
    static CACHE: Mutex<Option<HashMap<Key, String>>> = Mutex::new(None);
    let meta = std::fs::metadata(path)?;
    let key = (path.to_path_buf(), meta.modified().ok(), meta.len());
    if let Some(hit) = CACHE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get_or_insert_with(HashMap::new)
        .get(&key)
    {
        return Ok(hit.clone());
    }
    let mut f = std::fs::File::open(path)?;
    let mut h = sha2::Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    CACHE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(key, hex.clone());
    Ok(hex)
}

/// A copy keeps its source's permissions; some packagers ship read-only
/// files. An installed file must stay replaceable and its copy writable
/// (macOS removes the quarantine flag only from a writable file; Windows
/// flushes only through a handle with write access): the owner's write
/// permission is added (Unix `u+w`, Windows clears the read-only
/// attribute), the rest (the executable bits) stays.
fn owner_writable(path: &Path) -> io::Result<()> {
    let mut perms = std::fs::metadata(path)?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if perms.mode() & 0o200 == 0 {
            perms.set_mode(perms.mode() | 0o200);
            std::fs::set_permissions(path, perms)?;
        }
    }
    #[cfg(windows)]
    if perms.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        std::fs::set_permissions(path, perms)?;
    }
    Ok(())
}

/// Flush `path`'s contents to disk ([`nanosb_platform::fs::replace_file`]
/// expects a synced file). Windows flushes only through a handle with
/// write access; [`owner_writable`] made the copy writable.
fn sync_file(path: &Path) -> io::Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)?
        .sync_all()
}

/// Write `body` to `path` and flush it to disk.
fn write_synced(path: &Path, body: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::File::create(path)?;
    f.write_all(body)?;
    f.sync_all()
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
