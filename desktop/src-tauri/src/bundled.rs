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
//!   print a version): every file that differs is replaced; the file it
//!   replaces is kept as `<name>.prev` until the new helper answers
//!   ([`Installed::commit`]), or put back if it never does
//!   ([`Installed::rollback`]). Never while a sandbox runs (an update or a
//!   Restart runtime waits, [`Outcome::Deferred`], and the app says so).
//! * Same version: only **missing** files are copied ([`stage`]). An
//!   installed runtime **newer** than the bundle, one that does not report a
//!   version, or a bundle whose version cannot be read: nothing is copied
//!   (missing files from another version would make a mixed set); an
//!   installed runtime wins. With no helper installed the bundle's set is
//!   installed whatever its version.
//!
//! [`Repair`](Mode::Repair) restores every file that differs from the bundle,
//! whatever the versions (Settings / banner "Repair installation").
//!
//! **How files land.** One install at a time per `$NANOSB_HOME`
//! ([`INSTALL_LOCK`], also held by commit and rollback). Every bundled file
//! is first copied to a `.<name>.staging-<pid>` temp file beside its place
//! and flushed to disk (the slow part). Then, holding `helper.spawn.lock`
//! (no app instance spawns a helper meanwhile) and, on Windows, the runtime
//! swap lock ([`nanosb_protocol::RUNTIME_SWAP_LOCK_FILE`] in `bin\`, which
//! a sandbox start holds shared while it loads the support files), and
//! after counting the running sandboxes again, the files are swapped in one
//! short burst: each installed file is renamed to `.prev`, then the temp
//! file moves into place by [`nanosb_platform::fs::replace_file`], the helper
//! last. A start that comes during the burst waits for it and reads the new
//! set. A runtime from before the swap lock does not take it: the burst
//! keeps its window to a few renames, and the set stamp ([`SET_STAMP`],
//! [`set_problem`]) reports a mixed set on disk.
//!
//! **Windows** ([`Layout::Windows`]): the sidecars are `nanosb-runtime.exe`
//! and `gvproxy.exe`; the resources hold `runtime/bin/` (`krun.dll`,
//! `libkrunfw.dll`, `krun-init`, `exec-agent`, the netfilter marker; nothing
//! else is installed), and everything is installed into `$NANOSB_HOME\bin`,
//! the WHP support files directory of the installed helper. No entitlements,
//! no quarantine. A running program's image or a loaded DLL can be renamed
//! but not overwritten or deleted: the burst renames it, and a `.prev`
//! still in use at [`Installed::commit`] is moved aside under a staging name
//! and removed by a later install once nothing uses it. The app never stops
//! a helper to free files; the old helper keeps serving until it is
//! restarted (see `runtime_sup`). The app always starts the helper
//! installed in `$NANOSB_HOME\bin`, never the sidecar copy in its own folder
//! (no DLLs beside it).

use std::io;
use std::path::{Path, PathBuf};

/// The resources' root inside the app's resource directory.
pub const RESOURCE_SUBDIR: &str = "runtime";

/// Suffix of a replaced file kept until the new helper answers.
pub const PREV_SUFFIX: &str = ".prev";

/// Room kept free on top of the files an install writes.
pub const INSTALL_MARGIN_BYTES: u64 = 64 * 1024 * 1024;

/// The Windows support files under the resources' `bin/` that a bundle
/// must have (`nanosb_win_vmm::spec`: `KRUN_DLL`, `KRUNFW_DLL`, `KRUN_INIT`,
/// and the exec agent).
pub const WINDOWS_REQUIRED: [&str; 4] = ["krun.dll", "libkrunfw.dll", "krun-init", "exec-agent"];

/// The Windows files under the resources' `bin/` installed when present.
pub const WINDOWS_OPTIONAL: [&str; 1] = ["libkrunfw.docker-netfilter"];

/// Which file layout a bundle has (and installs into `$NANOSB_HOME`).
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
    /// `$NANOSB_HOME/bin/<helper>`: where the bundled helper is installed.
    pub fn installed_helper(&self, nanosb_home: &Path) -> PathBuf {
        nanosb_home.join("bin").join(self.layout.helper_name())
    }

    /// `(bundled source, destination under nanosb_home)` for every file of the
    /// runtime bundle layout. Sources may be absent (a dev build).
    pub fn files(&self, nanosb_home: &Path) -> Vec<(PathBuf, PathBuf)> {
        let mut plan = match self.layout {
            Layout::Unix => self.unix_files(nanosb_home),
            Layout::Windows => self.windows_files(nanosb_home),
        };
        // The helper goes last: an install cut short never leaves a new
        // helper beside the old files it needs.
        plan.push((self.helper.clone(), self.installed_helper(nanosb_home)));
        plan.retain(|(src, _)| src.is_file());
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

    /// Windows: `gvproxy.exe` beside the app, then the support files of the
    /// resources' `bin/` (an allow-list: [`WINDOWS_REQUIRED`] and
    /// [`WINDOWS_OPTIONAL`], nothing else), all into `$NANOSB_HOME\bin`.
    fn windows_files(&self, nanosb_home: &Path) -> Vec<(PathBuf, PathBuf)> {
        let bin = nanosb_home.join("bin");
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

    fn unix_files(&self, nanosb_home: &Path) -> Vec<(PathBuf, PathBuf)> {
        let mut plan: Vec<(PathBuf, PathBuf)> = vec![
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
        plan
    }

    /// The swap lock of this layout's support files folder (Windows only:
    /// the runtime there loads its support files from `bin\`).
    fn swap_lock(&self, nanosb_home: &Path) -> Option<PathBuf> {
        (self.layout == Layout::Windows).then(|| {
            nanosb_home
                .join("bin")
                .join(nanosb_protocol::RUNTIME_SWAP_LOCK_FILE)
        })
    }
}

/// What [`install`] should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Launch: install or update when the bundle is newer, else stage what is missing.
    Update,
    /// "Repair installation": restore every file that differs from the bundle.
    Repair,
    /// An explicit "Restart runtime": like [`Mode::Update`] (it also waits
    /// while a sandbox runs), so the restarted helper starts from
    /// `$NANOSB_HOME/bin` with matching files.
    Restart,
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
    /// The runtime swap lock a rollback holds while it renames (Windows).
    pub swap_lock: Option<PathBuf>,
}

impl Installed {
    /// The new helper answers: mark the install committed (a crash from
    /// here on finishes it, never rolls it back), then drop the `.prev`
    /// copies, the marker and any temp file an interrupted copy left.
    pub fn commit(&self) -> io::Result<()> {
        let _lock = self.lock_install()?;
        if !self.nanosb_home.as_os_str().is_empty() {
            write_marker(
                &self.nanosb_home,
                self.version.clone(),
                &self.replaced,
                true,
            )?;
        }
        drop_prevs(&self.replaced)?;
        if !self.nanosb_home.as_os_str().is_empty() {
            remove_if_exists(&prev_of(&self.nanosb_home.join(SET_STAMP)))?;
            clear_marker(&self.nanosb_home)?;
            clean_staging(&self.nanosb_home)?;
        }
        Ok(())
    }

    /// The new helper never answered: put the `.prev` copies back (they are
    /// no longer files the app staged).
    pub fn rollback(&self) -> io::Result<()> {
        let _lock = self.lock_install()?;
        self.rollback_locked()
    }

    fn lock_install(&self) -> io::Result<Option<std::fs::File>> {
        if self.nanosb_home.as_os_str().is_empty() {
            return Ok(None);
        }
        lock_install(&self.nanosb_home, true).map(Some)
    }

    /// [`Installed::rollback`] with the install lock already held.
    fn rollback_locked(&self) -> io::Result<()> {
        let _swap = match &self.swap_lock {
            Some(p) => Some(nanosb_host::lock::lock_exclusive(p)?),
            None => None,
        };
        for dst in &self.replaced {
            let prev = prev_of(dst);
            if prev.symlink_metadata().is_ok() {
                put_back(&prev, dst)?;
            }
        }
        if !self.nanosb_home.as_os_str().is_empty() {
            // The stamp of the set that is back.
            let stamp = self.nanosb_home.join(SET_STAMP);
            if prev_of(&stamp).is_file() {
                nanosb_platform::fs::replace_file(&prev_of(&stamp), &stamp)?;
            } else {
                remove_if_exists(&stamp)?;
            }
            forget(&self.nanosb_home, &self.replaced)?;
            clear_marker(&self.nanosb_home)?;
        }
        Ok(())
    }
}

/// Delete `<dst>.prev` for each file; one still in use (Windows) is moved
/// aside under a staging name and removed by a later install.
fn drop_prevs(replaced: &[PathBuf]) -> io::Result<()> {
    for dst in replaced {
        match std::fs::remove_file(prev_of(dst)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) if cfg!(windows) && e.kind() == io::ErrorKind::PermissionDenied => {
                set_aside_in_use(&prev_of(dst), dst)?
            }
            Err(e) => return Err(e),
            Ok(()) => {}
        }
    }
    Ok(())
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Held by one install (and by a commit or rollback) at a time per
/// `$NANOSB_HOME`, across processes (two app instances, `--self-check`).
pub const INSTALL_LOCK: &str = "desktop/runtime-install.lock";

/// How long an install tries for [`INSTALL_LOCK`] before it gives way to
/// another one. Not zero: a lock just released can stay held for a moment
/// by a child process another thread is forking (it shares the open file
/// until it executes its program).
pub const INSTALL_LOCK_TRY: std::time::Duration = std::time::Duration::from_secs(2);

/// Take [`INSTALL_LOCK`]; `wait: false` gives up after [`INSTALL_LOCK_TRY`]
/// with `ErrorKind::WouldBlock` ("another install … is in progress") when
/// another process holds it.
fn lock_install(nanosb_home: &Path, wait: bool) -> io::Result<std::fs::File> {
    let path = nanosb_home.join(INSTALL_LOCK);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if wait {
        return nanosb_host::lock::lock_exclusive(&path);
    }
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
            nanosb_home.display()
        ),
    ))
}

/// Written before an install changes anything and removed by
/// [`Installed::commit`] / [`Installed::rollback`]: a leftover one means
/// the last install was cut short (a crash, a forced quit), so the next
/// launch finishes it — or puts the `.prev` files back when it cannot. A
/// marker with `committed` set was cut short in its commit: it is finished
/// (the `.prev` files dropped), never rolled back.
pub const INSTALL_MARKER: &str = "desktop/runtime-install.json";

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct Marker {
    version: Option<String>,
    files: Vec<String>,
    #[serde(default)]
    committed: bool,
}

fn marker_path(nanosb_home: &Path) -> PathBuf {
    nanosb_home.join(INSTALL_MARKER)
}

fn read_marker(nanosb_home: &Path) -> Option<Marker> {
    let text = match std::fs::read_to_string(marker_path(nanosb_home)) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => {
            eprintln!("nanosb-desktop: cannot read {INSTALL_MARKER}: {e}");
            return Some(Marker::default());
        }
    };
    Some(serde_json::from_str(&text).unwrap_or_else(|e| {
        eprintln!("nanosb-desktop: unreadable {INSTALL_MARKER} (treated as interrupted): {e}");
        Marker::default()
    }))
}

fn write_marker(
    nanosb_home: &Path,
    version: Option<String>,
    files: &[PathBuf],
    committed: bool,
) -> io::Result<()> {
    let m = Marker {
        version,
        files: files
            .iter()
            .filter_map(|p| relative(nanosb_home, p))
            .collect(),
        committed,
    };
    let path = marker_path(nanosb_home);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    write_synced(
        &tmp,
        serde_json::to_string_pretty(&m)
            .map_err(io::Error::other)?
            .as_bytes(),
    )?;
    nanosb_platform::fs::replace_file(&tmp, &path)
}

fn clear_marker(nanosb_home: &Path) -> io::Result<()> {
    remove_if_exists(&marker_path(nanosb_home))
}

/// A marker left by a commit cut short: drop the `.prev` files it lists
/// that remain, then the marker.
fn finish_commit(nanosb_home: &Path, marker: &Marker) -> io::Result<()> {
    let replaced: Vec<PathBuf> = marker.files.iter().map(|r| nanosb_home.join(r)).collect();
    drop_prevs(&replaced)?;
    remove_if_exists(&prev_of(&nanosb_home.join(SET_STAMP)))?;
    clear_marker(nanosb_home)
}

/// Without a bundle to finish it, an interrupted install is undone: every
/// `.prev` it recorded goes back (a commit cut short is finished instead).
/// Returns whether there was one.
pub fn roll_back_interrupted(nanosb_home: &Path) -> io::Result<bool> {
    let _lock = lock_install(nanosb_home, true)?;
    roll_back_interrupted_locked(nanosb_home, swap_lock_of(nanosb_home))
}

/// The swap lock of a `$NANOSB_HOME` on this platform ([`Layout::HOST`]).
fn swap_lock_of(nanosb_home: &Path) -> Option<PathBuf> {
    (Layout::HOST == Layout::Windows).then(|| {
        nanosb_home
            .join("bin")
            .join(nanosb_protocol::RUNTIME_SWAP_LOCK_FILE)
    })
}

fn roll_back_interrupted_locked(
    nanosb_home: &Path,
    swap_lock: Option<PathBuf>,
) -> io::Result<bool> {
    let Some(marker) = read_marker(nanosb_home) else {
        return Ok(false);
    };
    if marker.committed {
        finish_commit(nanosb_home, &marker)?;
        return Ok(false);
    }
    let replaced: Vec<PathBuf> = marker.files.iter().map(|r| nanosb_home.join(r)).collect();
    Installed {
        version: marker.version,
        replaced,
        added: Vec::new(),
        nanosb_home: nanosb_home.to_path_buf(),
        swap_lock,
    }
    .rollback_locked()?;
    Ok(true)
}

/// Move `prev` (a file in use) to `.<dst name>.staging-<this pid>-<n>` in its
/// folder, which [`clean_staging`] removes once nothing holds it.
fn set_aside_in_use(prev: &Path, dst: &Path) -> io::Result<()> {
    let dir = prev.parent().unwrap_or_else(|| Path::new("."));
    let name = dst.file_name().unwrap_or_default().to_string_lossy();
    for n in 0..100 {
        let to = dir.join(format!(".{name}.staging-{}-{n}", std::process::id()));
        if to.symlink_metadata().is_ok() {
            continue;
        }
        return std::fs::rename(prev, &to);
    }
    Err(io::Error::other(format!(
        "cannot move {} out of the way",
        prev.display()
    )))
}

/// Remove `.<name>.staging-<pid>` temp files left by a copy that was cut
/// short (this process's, or a process that is gone), and files set aside
/// because they were in use. On Windows a file still in use (an old DLL a
/// running supervisor loaded, the image of an old helper) is left for later.
fn clean_staging(nanosb_home: &Path) -> io::Result<()> {
    for dir in [
        nanosb_home.to_path_buf(),
        nanosb_home.join("bin"),
        nanosb_home.join("libs"),
        nanosb_home.join("guest-bin"),
    ] {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(rest) = name
                .strip_prefix('.')
                .and_then(|n| n.rsplit_once(".staging-"))
                .map(|(_, rest)| rest)
            else {
                continue;
            };
            let Some(pid) = rest.split('-').next().and_then(|p| p.parse::<i32>().ok()) else {
                continue;
            };
            // Set aside while in use (`<pid>-<n>`): removable once nothing
            // uses it, whoever set it aside. A plain temp file (`<pid>`):
            // only when its writer is this process or gone.
            let set_aside = rest.contains('-');
            if set_aside || pid == std::process::id() as i32 || !pid_alive(pid) {
                match std::fs::remove_file(e.path()) {
                    Err(e) if cfg!(windows) && e.kind() == io::ErrorKind::PermissionDenied => {
                        eprintln!("nanosb-desktop: {name} is still in use; removed later");
                    }
                    other => other?,
                }
            }
        }
    }
    Ok(())
}

fn pid_alive(pid: i32) -> bool {
    nanosb_platform::process::is_alive(pid)
}

/// What [`install`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing to replace; the missing files (if any) were copied.
    UpToDate { staged: Vec<PathBuf> },
    /// Files were replaced (and missing ones copied).
    Installed(Installed),
    /// The bundle is newer but sandboxes are running: nothing was copied.
    /// Try again once none runs.
    Deferred {
        version: Option<String>,
        running: usize,
        staged: Vec<PathBuf>,
    },
    /// The installed runtime is left alone and needs the user's attention
    /// (`reason`): its helper is a symbolic link, or it does not report a
    /// version and the app did not install it. Nothing was copied.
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

/// `p` relative to `nanosb_home`, with `/` between its parts on every
/// platform (the manifest and marker are the same files everywhere).
fn relative(nanosb_home: &Path, p: &Path) -> Option<String> {
    p.strip_prefix(nanosb_home).ok().map(|r| {
        r.components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/")
    })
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
    write_synced(&tmp, body.as_bytes())?;
    nanosb_platform::fs::replace_file(&tmp, &path)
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

/// The set the app last installed: every file of the bundle with its size
/// and sha256, written after the swap. While the installed helper is the
/// one recorded here, every other file must be too ([`set_problem`]);
/// another installer (install script, SDK provisioner) that replaced the
/// helper makes the stamp moot.
pub const SET_STAMP: &str = "desktop/runtime-set.json";

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct Stamp {
    version: Option<String>,
    /// Relative path → `(size, sha256 hex)`.
    files: std::collections::BTreeMap<String, (u64, String)>,
    /// The helper's relative path.
    helper: String,
}

fn write_stamp(bundle: &Bundle, nanosb_home: &Path, version: Option<String>) -> io::Result<()> {
    let mut files = std::collections::BTreeMap::new();
    for (src, dst) in bundle.files(nanosb_home) {
        if let Some(rel) = relative(nanosb_home, &dst) {
            let size = std::fs::metadata(&src)?.len();
            files.insert(rel, (size, sha256_of(&src)?));
        }
    }
    let stamp = Stamp {
        version,
        files,
        helper: relative(nanosb_home, &bundle.installed_helper(nanosb_home)).unwrap_or_default(),
    };
    let path = nanosb_home.join(SET_STAMP);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_string_pretty(&stamp).map_err(io::Error::other)?;
    write_synced(&tmp, body.as_bytes())?;
    nanosb_platform::fs::replace_file(&tmp, &path)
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

/// A mixed set on disk: the installed helper is the one the app last
/// installed ([`SET_STAMP`]) but another file of that set differs. `None`
/// when the set is whole, a file is just missing (reported elsewhere), there
/// is no stamp, or another installer replaced the helper since.
pub fn set_problem(nanosb_home: &Path) -> Option<String> {
    let text = std::fs::read_to_string(nanosb_home.join(SET_STAMP)).ok()?;
    let stamp: Stamp = serde_json::from_str(&text).ok()?;
    let matches = |rel: &str| -> Option<bool> {
        let (size, sha) = stamp.files.get(rel)?;
        let path = nanosb_home.join(rel);
        let meta = std::fs::metadata(&path).ok()?;
        Some(meta.len() == *size && sha256_of(&path).ok().as_ref() == Some(sha))
    };
    if matches(&stamp.helper) != Some(true) {
        return None;
    }
    let odd = stamp.files.keys().find(|rel| matches(rel) == Some(false))?;
    Some(format!(
        "The runtime files are a mix of two versions: {} is not the one installed with the runtime helper{}.",
        odd.split('/')
            .fold(nanosb_home.to_path_buf(), |p, c| p.join(c))
            .display(),
        stamp
            .version
            .as_deref()
            .map(|v| format!(" {v}"))
            .unwrap_or_default()
    ))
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
    /// Copy only missing files (the installed runtime is the bundle's version).
    MissingOnly,
    /// Copy nothing: the installed runtime is another version (newer) or
    /// either version is unknown.
    Nothing,
    /// Copy nothing and tell the user why (Outcome::Kept).
    Kept(String),
}

fn plan(
    bundle: &Bundle,
    nanosb_home: &Path,
    mode: Mode,
    version_of: fn(&Path) -> Option<String>,
) -> Plan {
    let installed = bundle.installed_helper(nanosb_home);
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
    if meta.is_err() {
        // No helper installed: the bundle's set, whatever its version.
        return Plan::Replace;
    }
    let Some(bundled) = version_of(&bundle.helper) else {
        return Plan::Nothing;
    };
    match version_of(&installed) {
        Some(i) if crate::runtime_mgr::is_outdated(&i, &bundled) => Plan::Replace,
        Some(i) if !crate::runtime_mgr::is_outdated(&bundled, &i) => Plan::MissingOnly,
        Some(_) => Plan::Nothing,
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
/// Errors: another process installs into `nanosb_home` right now
/// (`ErrorKind::WouldBlock`, try again later), a copy failed (nothing
/// half-written is left behind; files already replaced in this call are put
/// back), or the disk lacks room for the files plus [`INSTALL_MARGIN_BYTES`].
pub fn install(
    bundle: &Bundle,
    nanosb_home: &Path,
    mode: Mode,
    env: &InstallEnv<'_>,
) -> io::Result<Outcome> {
    let _lock = lock_install(nanosb_home, false)?;
    // Files set aside while in use by an earlier install.
    clean_staging(nanosb_home)?;
    let files = bundle.files(nanosb_home);
    let version = (env.version_of)(&bundle.helper);
    let swap_lock = bundle.swap_lock(nanosb_home);
    if let Some(marker) = read_marker(nanosb_home) {
        if marker.committed {
            // A commit cut short: its new set is in place, finish it.
            finish_commit(nanosb_home, &marker)?;
        } else if marker.version != version {
            // An install cut short for another version (an older app
            // launched after a newer one crashed mid-update, or the
            // reverse) is not this bundle's to finish: put its `.prev`
            // files back first, then plan as usual.
            eprintln!(
                "nanosb-desktop: undoing an interrupted install of runtime {} (this app bundles {})",
                marker.version.as_deref().unwrap_or("(unknown)"),
                version.as_deref().unwrap_or("(unversioned)")
            );
            roll_back_interrupted_locked(nanosb_home, swap_lock.clone())?;
            clean_staging(nanosb_home)?;
        }
    }
    // A marker or `.prev` files: the last install was cut short. Finish it
    // whatever the versions or running sandboxes (the set on disk is mixed
    // already; finishing is the way back to a whole set, and the swap lock
    // keeps new starts out meanwhile).
    let leftovers: Vec<PathBuf> = files
        .iter()
        .map(|(_, d)| d.clone())
        .filter(|d| prev_of(d).symlink_metadata().is_ok())
        .collect();
    let interrupted = read_marker(nanosb_home).is_some() || !leftovers.is_empty();
    let plan = if interrupted && mode != Mode::Repair {
        Plan::Replace
    } else {
        plan(bundle, nanosb_home, mode, env.version_of)
    };
    let missing: Vec<_> = files
        .iter()
        .filter(|(_, d)| d.symlink_metadata().is_err())
        .cloned()
        .collect();
    match &plan {
        Plan::Kept(reason) if mode != Mode::Repair => {
            return Ok(Outcome::Kept {
                reason: reason.clone(),
                staged: Vec::new(),
            });
        }
        Plan::Nothing => return Ok(Outcome::UpToDate { staged: Vec::new() }),
        Plan::MissingOnly => {
            let steps: Vec<_> = missing.into_iter().map(|(s, d)| (s, d, false)).collect();
            return Ok(Outcome::UpToDate {
                staged: land_missing(bundle, nanosb_home, &steps, env, version)?,
            });
        }
        _ => {}
    }
    let replace = plan == Plan::Replace || mode == Mode::Repair;
    let waits_for_sandboxes = mode != Mode::Repair && !interrupted;
    // Count before comparing contents: while an update waits for sandboxes,
    // every health check would otherwise re-read libkrunfw and the helper.
    if replace && waits_for_sandboxes {
        let running = (env.running_sandboxes)();
        if running > 0 && !missing_only_would_do(&files) {
            return Ok(Outcome::Deferred {
                version,
                running,
                staged: Vec::new(),
            });
        }
    }
    // In bundle order (the helper last): replace the differing, add the missing.
    let mut steps: Vec<(PathBuf, PathBuf, bool)> = Vec::new();
    for (src, dst) in files {
        match dst.symlink_metadata() {
            Err(_) => steps.push((src, dst, false)),
            // A symbolic link is the user's: never renamed or replaced.
            Ok(m) if m.file_type().is_symlink() => {
                eprintln!(
                    "nanosb-desktop: {} is a symbolic link; left alone",
                    dst.display()
                );
            }
            Ok(_) if replace && !same_contents(&src, &dst)? => steps.push((src, dst, true)),
            Ok(_) => {}
        }
    }
    if !interrupted && !steps.iter().any(|(_, _, replacing)| *replacing) {
        // Every installed file is the bundle's: the missing ones complete
        // the same set.
        return Ok(Outcome::UpToDate {
            staged: land_missing(bundle, nanosb_home, &steps, env, version)?,
        });
    }
    let mut done = Installed {
        version: version.clone(),
        replaced: leftovers,
        added: Vec::new(),
        nanosb_home: nanosb_home.to_path_buf(),
        swap_lock: swap_lock.clone(),
    };
    let recount = waits_for_sandboxes.then_some(env.running_sandboxes);
    match land(bundle, nanosb_home, &steps, env, recount, &mut done) {
        Ok(None) => Ok(Outcome::Installed(done)),
        Ok(Some(running)) => Ok(Outcome::Deferred {
            version,
            running,
            staged: Vec::new(),
        }),
        Err(e) => {
            // Leave the previous runtime whole: put back everything
            // replaced, in this call or the interrupted one.
            if let Err(undo) = done.rollback_locked() {
                eprintln!("nanosb-desktop: cannot restore the previous runtime: {undo}");
            }
            Err(e)
        }
    }
}

/// [`land`] for missing files only (nothing is replaced, nothing to roll
/// back): the paths written.
fn land_missing(
    bundle: &Bundle,
    nanosb_home: &Path,
    steps: &[(PathBuf, PathBuf, bool)],
    env: &InstallEnv<'_>,
    version: Option<String>,
) -> io::Result<Vec<PathBuf>> {
    if steps.is_empty() {
        return Ok(Vec::new());
    }
    let mut done = Installed {
        version,
        nanosb_home: nanosb_home.to_path_buf(),
        ..Installed::default()
    };
    land(bundle, nanosb_home, steps, env, None, &mut done)?;
    Ok(done.added)
}

/// Copy every step's file to a temp file beside its place (synced), then,
/// holding `helper.spawn.lock` and the swap lock (Windows) and with no
/// sandbox running (`recount`, else `Some(running)` and nothing changed),
/// swap them into place in one burst, the helper last. Updates `done`
/// (replaced / added), the manifest and the set stamp. On an error the
/// caller rolls `done` back; temp files are removed here.
fn land(
    bundle: &Bundle,
    nanosb_home: &Path,
    steps: &[(PathBuf, PathBuf, bool)],
    env: &InstallEnv<'_>,
    recount: Option<&dyn Fn() -> usize>,
    done: &mut Installed,
) -> io::Result<Option<usize>> {
    let all: Vec<_> = steps
        .iter()
        .map(|(s, d, _)| (s.clone(), d.clone()))
        .collect();
    check_room(&all, nanosb_home, env)?;
    // The slow part, before any lock: copy and flush every file.
    let mut temps: Vec<PathBuf> = Vec::with_capacity(steps.len());
    for (src, dst, _) in steps {
        match write_temp(src, dst) {
            Ok(t) => temps.push(t),
            Err(e) => {
                temps.iter().for_each(|t| remove_temp(t));
                return Err(e);
            }
        }
    }
    let result = swap(bundle, nanosb_home, steps, &temps, recount, done);
    temps.iter().for_each(|t| remove_temp(t));
    result
}

/// The burst of [`land`], under the locks.
fn swap(
    bundle: &Bundle,
    nanosb_home: &Path,
    steps: &[(PathBuf, PathBuf, bool)],
    temps: &[PathBuf],
    recount: Option<&dyn Fn() -> usize>,
    done: &mut Installed,
) -> io::Result<Option<usize>> {
    let _spawn =
        nanosb_host::lock::lock_exclusive(&nanosb_home.join(crate::runtime_mgr::SPAWN_LOCK_FILE))?;
    let _swap = match bundle.swap_lock(nanosb_home) {
        Some(p) => Some(nanosb_host::lock::lock_exclusive(&p)?),
        None => None,
    };
    if let Some(running) = recount.map(|count| count()).filter(|n| *n > 0) {
        return Ok(Some(running));
    }
    let touched: Vec<PathBuf> = done
        .replaced
        .iter()
        .chain(steps.iter().filter(|(_, _, r)| *r).map(|(_, d, _)| d))
        .cloned()
        .collect();
    if !touched.is_empty() {
        write_marker(nanosb_home, done.version.clone(), &touched, false)?;
        // The stamp of the set being replaced, kept for a rollback.
        let stamp = nanosb_home.join(SET_STAMP);
        if stamp.is_file() && !prev_of(&stamp).is_file() {
            std::fs::rename(&stamp, prev_of(&stamp))?;
        }
    }
    for ((_, dst, replacing), tmp) in steps.iter().zip(temps) {
        if *replacing && prev_of(dst).symlink_metadata().is_err() {
            rename_keeping_prev(tmp, dst)?;
            done.replaced.push(dst.clone());
        } else {
            // Missing, or its `.prev` (the original) is kept from the
            // interrupted install: just put the bundled file there.
            nanosb_platform::fs::replace_file(tmp, dst)?;
            if !*replacing && !done.replaced.contains(dst) {
                done.added.push(dst.clone());
            }
        }
    }
    let written: Vec<PathBuf> = done.replaced.iter().chain(&done.added).cloned().collect();
    remember(nanosb_home, &written)?;
    // The new set's stamp, once the set is whole (every bundled file is in
    // place, identical).
    if differing(bundle, nanosb_home).is_empty() {
        write_stamp(bundle, nanosb_home, done.version.clone())?;
    }
    Ok(None)
}

/// Whether nothing would be replaced anyway: every installed file already
/// has the bundle's size (a cheap check; contents are compared only when an
/// update can go ahead).
fn missing_only_would_do(files: &[(PathBuf, PathBuf)]) -> bool {
    files.iter().all(
        |(src, dst)| match (std::fs::metadata(src), dst.symlink_metadata()) {
            (_, Err(_)) => true,
            (Ok(a), Ok(b)) => b.file_type().is_symlink() || a.len() == b.len(),
            (Err(_), Ok(_)) => true,
        },
    )
}

/// The installed files that are missing from `nanosb_home` or differ from
/// the bundle (empty once the bundled runtime is fully installed).
pub fn differing(bundle: &Bundle, nanosb_home: &Path) -> Vec<PathBuf> {
    bundle
        .files(nanosb_home)
        .into_iter()
        .filter(|(src, dst)| !same_contents(src, dst).unwrap_or(false))
        .map(|(_, dst)| dst)
        .collect()
}

/// Copy the bundled runtime files that `nanosb_home` lacks (never replaces).
pub fn stage(bundle: &Bundle, nanosb_home: &Path) -> io::Result<Vec<PathBuf>> {
    let _lock = lock_install(nanosb_home, true)?;
    let steps: Vec<_> = bundle
        .files(nanosb_home)
        .into_iter()
        .filter(|(_, dst)| dst.symlink_metadata().is_err())
        .map(|(s, d)| (s, d, false))
        .collect();
    let env = InstallEnv {
        version_of: |_| None,
        running_sandboxes: &|| 0,
        free_bytes: &|_| None,
    };
    land_missing(bundle, nanosb_home, &steps, &env, None)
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

/// Put the synced temp file `tmp` at `dst`, keeping the old file as
/// `dst.prev`. `dst` is renamed (not overwritten) first: on Windows a
/// running program's image or a loaded DLL can be renamed but not replaced,
/// and on Unix a running process keeps the inode it opened.
fn rename_keeping_prev(tmp: &Path, dst: &Path) -> io::Result<()> {
    let prev = prev_of(dst);
    std::fs::rename(dst, &prev)?;
    nanosb_platform::fs::replace_file(tmp, dst).inspect_err(|_| {
        if let Err(e) = std::fs::rename(&prev, dst) {
            eprintln!("nanosb-desktop: cannot restore {}: {e}", dst.display());
        }
    })
}

/// `src` copied next to `dst` under a temp name, flushed to disk.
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
    if let Err(e) = std::fs::copy(src, &tmp)
        .and_then(|_| owner_writable(&tmp))
        .and_then(|_| clear_quarantine(&tmp))
        .and_then(|_| sync_file(&tmp))
    {
        remove_temp(&tmp);
        return Err(e);
    }
    Ok(tmp)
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

/// Put `prev` back as `dst` (a rollback). On Windows the new `dst` may still
/// be in use (a helper that started but never answered, a DLL it loaded):
/// it cannot be overwritten, so it is renamed aside under a staging name
/// first (removed by a later install, [`clean_staging`]).
fn put_back(prev: &Path, dst: &Path) -> io::Result<()> {
    match nanosb_platform::fs::replace_file(prev, dst) {
        Err(e)
            if cfg!(windows)
                && matches!(
                    e.kind(),
                    io::ErrorKind::ResourceBusy | io::ErrorKind::PermissionDenied
                )
                && dst.is_file() =>
        {
            set_aside_in_use(dst, dst)?;
            nanosb_platform::fs::replace_file(prev, dst)
        }
        other => other,
    }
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
