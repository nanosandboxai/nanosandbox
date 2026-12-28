//! In-app updates (plan `docs/plans/2026-12-16-desktop-and-runtime-updates.md`,
//! step U2; decisions D1–D4).
//!
//! The app looks for a new version in the update manifest
//! ([`MANIFEST_URL`], `latest.json` on the fixed `desktop-stable` release)
//! at launch, once the startup screen is through, and then every
//! [`CHECK_INTERVAL`] while `settings.json` `updates.auto_check` is on
//! (default on); Settings → About's Check now checks at once.
//!
//! What happens with a new version depends on how this copy was installed
//! ([`InstallKind`]):
//!
//! * [`InstallKind::InApp`] (the macOS `.app` in a folder the user can write,
//!   the Linux AppImage): the update is downloaded in the background and
//!   checked against the public key built into the app ([`PUBKEY`]), then
//!   waits as [`UpdatePhase::Ready`] for "Restart to update" (or for the app
//!   to quit, when `updates.install_on_quit` is on). Nothing restarts on its
//!   own. Running sandboxes keep running: their supervisors are separate
//!   processes, and the new app installs its own runtime next to the old one.
//! * [`InstallKind::Notice`] (the Linux `.deb`, or an `.app` the user cannot
//!   replace): the app only says a new version exists
//!   ([`UpdatePhase::Available`]) and gives the command that installs it.
//! * [`InstallKind::Unsupported`] (a development build, not an installed
//!   app): updates are off ([`UpdatePhase::Off`]), as they are for a build
//!   made without the update key.
//!
//! The manifest, the download and the install are reached only through
//! [`Source`] (the Tauri updater plugin in the app, a fake in tests), so the
//! state machine here is tested without a network. Its state goes to the
//! WebView as `app://update` ([`UPDATE_EVENT`]).

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use ts_rs::TS;

use crate::settings_store::UpdateSettings;

/// Event name carrying an [`UpdateInfo`] whenever it changes.
pub const UPDATE_EVENT: &str = "app://update";

/// Where installed apps look for a new version (decision D2).
pub const MANIFEST_URL: &str =
    "https://github.com/nanosandboxai/nanosandbox/releases/download/desktop-stable/latest.json";

/// Replaces [`MANIFEST_URL`] (a test manifest; release builds take `https://`
/// only). The download is still checked against [`PUBKEY`].
pub const MANIFEST_URL_ENV: &str = "NANOSB_UPDATE_URL";

/// How often an open app looks again.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(12 * 60 * 60);

/// The updater's public key (`desktop/src-tauri/updater.pub`, embedded by
/// `build.rs`); `None` when the build had none: updates are off.
pub const PUBKEY: Option<&str> = option_env!("NSB_UPDATER_PUBKEY");

/// The command that installs the newest release over this one, for an
/// install the app cannot replace itself.
pub const DEB_COMMAND: &str = "curl -fsSL https://github.com/nanosandboxai/nanosandbox/releases/latest/download/install-desktop.sh | NANOSB_DESKTOP_FORMAT=deb bash";
/// The same for macOS.
pub const MACOS_COMMAND: &str =
    "curl -fsSL https://github.com/nanosandboxai/nanosandbox/releases/latest/download/install-desktop.sh | bash";

/// How this copy of the app can be updated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum InstallKind {
    /// The app replaces itself (macOS `.app` it can write, Linux AppImage).
    InApp,
    /// The app says a new version exists and gives the command.
    Notice,
    /// Not an installed app (a development build): no updates.
    Unsupported,
}

/// Where an update is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum UpdatePhase {
    /// This build cannot update itself; `reason` says why.
    Off {
        reason: String,
    },
    /// Not checked yet this launch.
    Idle,
    Checking,
    /// The newest version is installed.
    UpToDate,
    /// A newer version exists; this install cannot take it in the app
    /// ([`InstallKind::Notice`]): [`UpdateInfo::command`] installs it.
    Available {
        version: String,
        notes: Option<String>,
    },
    /// Downloading `version`.
    Downloading {
        version: String,
        #[ts(type = "number")]
        done_bytes: u64,
        #[ts(type = "number | null")]
        total_bytes: Option<u64>,
    },
    /// `version` is downloaded and its signature checked: it is installed on
    /// "Restart to update" (or on quit with `install_on_quit`).
    Ready {
        version: String,
        notes: Option<String>,
    },
    /// The last check, download or install failed (tried again at the next
    /// check).
    Failed {
        message: String,
    },
}

/// What Settings → About and the shell show about updates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct UpdateInfo {
    pub phase: UpdatePhase,
    /// The running app's version.
    pub current_version: String,
    pub install: InstallKind,
    /// When the last check finished (ms since the epoch).
    #[ts(type = "number | null")]
    pub last_checked_ms: Option<u64>,
    /// `settings.json` `updates.auto_check`.
    pub auto_check: bool,
    /// `settings.json` `updates.install_on_quit`.
    pub install_on_quit: bool,
    /// For [`InstallKind::Notice`]: the command that installs the new version.
    pub command: Option<String>,
}

/// An update the manifest offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found<P> {
    pub version: String,
    pub notes: Option<String>,
    /// What [`Source::download`] needs (the plugin's `Update`).
    pub pending: P,
}

/// The manifest, the download and the install (the Tauri updater plugin in
/// the app, a fake in tests).
pub trait Source {
    type Pending: Send;
    /// Ask the manifest; `None` when nothing newer than this app is offered.
    fn check(&self) -> Result<Option<Found<Self::Pending>>, String>;
    /// Download and verify; `progress(done, total)` after each chunk.
    fn download(
        &self,
        pending: &Self::Pending,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<Vec<u8>, String>;
    /// Replace the installed app with the downloaded one (the app must then
    /// restart, or quit, to run it).
    fn install(&self, pending: &Self::Pending, bytes: &[u8]) -> Result<(), String>;
}

/// How this copy was installed, from where it runs. `exe`: the running
/// program; `appimage`: `$APPIMAGE` (set by the AppImage runtime);
/// `writable(dir)`: whether the user can replace files in `dir`.
pub fn install_kind(
    os: &str,
    exe: &Path,
    appimage: Option<&Path>,
    writable: &dyn Fn(&Path) -> bool,
) -> InstallKind {
    match os {
        "macos" => {
            // …/Name.app/Contents/MacOS/<exe>
            let bundle = exe
                .parent()
                .and_then(Path::parent)
                .and_then(Path::parent)
                .filter(|b| b.extension().is_some_and(|e| e == "app"));
            match bundle.and_then(Path::parent) {
                Some(folder) if writable(folder) => InstallKind::InApp,
                Some(_) => InstallKind::Notice,
                None => InstallKind::Unsupported,
            }
        }
        "linux" => match appimage {
            Some(file) if file.parent().is_some_and(writable) => InstallKind::InApp,
            Some(_) => InstallKind::Notice,
            None if exe.starts_with("/usr") => InstallKind::Notice,
            None => InstallKind::Unsupported,
        },
        _ => InstallKind::Unsupported,
    }
}

/// The reason a Windows install gives: no update bundle for the NSIS
/// installer yet, so the app cannot update itself there.
pub const WINDOWS_OFF: &str =
    "Updates for Windows aren't available yet; install the new setup.exe over this one.";

/// Why updates are off on `os`, if they are.
pub fn off_reason(os: &str, pubkey: Option<&str>, install: InstallKind) -> Option<String> {
    if os == "windows" {
        return Some(WINDOWS_OFF.into());
    }
    if pubkey.is_none_or(|k| k.trim().is_empty()) {
        return Some(
            "This build was made without the update key, so it cannot update itself.".into(),
        );
    }
    (install == InstallKind::Unsupported).then(|| {
        "This copy of Nanosandbox was not installed from a release, so it cannot update itself."
            .into()
    })
}

/// The command for a [`InstallKind::Notice`] install on `os`.
pub fn notice_command(os: &str, install: InstallKind) -> Option<String> {
    match (install, os) {
        (InstallKind::Notice, "macos") => Some(MACOS_COMMAND.into()),
        (InstallKind::Notice, _) => Some(DEB_COMMAND.into()),
        _ => None,
    }
}

/// Whether an automatic check is due at `now_ms`.
pub fn due(auto_check: bool, last_checked_ms: Option<u64>, now_ms: u64) -> bool {
    auto_check
        && last_checked_ms
            .is_none_or(|t| now_ms.saturating_sub(t) >= CHECK_INTERVAL.as_millis() as u64)
}

/// The smallest change in downloaded bytes that is reported (besides the
/// first and the last chunk).
const PROGRESS_STEP: u64 = 1024 * 1024;

struct Inner<P> {
    phase: UpdatePhase,
    last_checked_ms: Option<u64>,
    /// The downloaded update ([`UpdatePhase::Ready`]).
    ready: Option<(P, Vec<u8>)>,
}

/// The update state for one app process.
pub struct UpdateMonitor<P> {
    current_version: String,
    install: InstallKind,
    command: Option<String>,
    inner: Mutex<Inner<P>>,
    /// A check, download or install is under way.
    busy: AtomicBool,
}

impl<P: Send> UpdateMonitor<P> {
    /// `off`: from [`off_reason`].
    pub fn new(
        current_version: &str,
        install: InstallKind,
        off: Option<String>,
        command: Option<String>,
    ) -> Self {
        Self {
            current_version: current_version.into(),
            install,
            command,
            inner: Mutex::new(Inner {
                phase: off.map_or(UpdatePhase::Idle, |reason| UpdatePhase::Off { reason }),
                last_checked_ms: None,
                ready: None,
            }),
            busy: AtomicBool::new(false),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner<P>> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn is_off(&self) -> bool {
        matches!(self.lock().phase, UpdatePhase::Off { .. })
    }

    pub fn last_checked_ms(&self) -> Option<u64> {
        self.lock().last_checked_ms
    }

    pub fn info(&self, settings: &UpdateSettings) -> UpdateInfo {
        let inner = self.lock();
        UpdateInfo {
            phase: inner.phase.clone(),
            current_version: self.current_version.clone(),
            install: self.install,
            last_checked_ms: inner.last_checked_ms,
            auto_check: settings.auto_check,
            install_on_quit: settings.install_on_quit,
            command: self.command.clone(),
        }
    }

    fn set(&self, phase: UpdatePhase, emit: &dyn Fn()) {
        self.lock().phase = phase;
        emit();
    }

    /// Check now, and for an in-app install download what is found. Returns
    /// at once (false) when updates are off or another check runs. `emit`
    /// is called after every change.
    pub fn check<S: Source<Pending = P>>(&self, src: &S, now_ms: u64, emit: &dyn Fn()) -> bool {
        if self.is_off() || self.busy.swap(true, Ordering::SeqCst) {
            return false;
        }
        let ready = match &self.lock().phase {
            p @ UpdatePhase::Ready { .. } => Some(p.clone()),
            _ => None,
        };
        let ready_version = match &ready {
            Some(UpdatePhase::Ready { version, .. }) => Some(version.clone()),
            _ => None,
        };
        self.set(UpdatePhase::Checking, emit);
        let found = src.check();
        self.lock().last_checked_ms = Some(now_ms);
        let phase = match found {
            // A downloaded update stays ready whatever a later check says.
            Err(_) | Ok(None) if ready.is_some() => ready.unwrap_or(UpdatePhase::Idle),
            Err(message) => UpdatePhase::Failed { message },
            Ok(None) => UpdatePhase::UpToDate,
            Ok(Some(f)) if ready_version.as_deref() == Some(f.version.as_str()) => {
                // Already downloaded: keep it.
                UpdatePhase::Ready {
                    version: f.version,
                    notes: f.notes,
                }
            }
            Ok(Some(f)) if self.install != InstallKind::InApp => UpdatePhase::Available {
                version: f.version,
                notes: f.notes,
            },
            Ok(Some(f)) => self.download(src, f, emit),
        };
        self.set(phase, emit);
        self.busy.store(false, Ordering::SeqCst);
        true
    }

    fn download<S: Source<Pending = P>>(
        &self,
        src: &S,
        f: Found<P>,
        emit: &dyn Fn(),
    ) -> UpdatePhase {
        let version = f.version.clone();
        self.set(
            UpdatePhase::Downloading {
                version: version.clone(),
                done_bytes: 0,
                total_bytes: None,
            },
            emit,
        );
        let mut reported = 0u64;
        let mut progress = |done: u64, total: Option<u64>| {
            if done.saturating_sub(reported) >= PROGRESS_STEP || total == Some(done) {
                reported = done;
                self.set(
                    UpdatePhase::Downloading {
                        version: version.clone(),
                        done_bytes: done,
                        total_bytes: total,
                    },
                    emit,
                );
            }
        };
        match src.download(&f.pending, &mut progress) {
            Ok(bytes) => {
                self.lock().ready = Some((f.pending, bytes));
                UpdatePhase::Ready {
                    version: f.version,
                    notes: f.notes,
                }
            }
            Err(e) => UpdatePhase::Failed {
                message: format!("Could not download {version}: {e}"),
            },
        }
    }

    /// Install the downloaded update. `Ok(false)`: nothing is ready.
    pub fn install<S: Source<Pending = P>>(
        &self,
        src: &S,
        emit: &dyn Fn(),
    ) -> Result<bool, String> {
        if self.busy.swap(true, Ordering::SeqCst) {
            return Err("An update check is under way; try again in a moment.".into());
        }
        let ready = self.lock().ready.take();
        let out = match ready {
            None => Ok(false),
            Some((pending, bytes)) => match src.install(&pending, &bytes) {
                Ok(()) => Ok(true),
                Err(e) => {
                    let message = format!("Could not install the update: {e}");
                    self.set(
                        UpdatePhase::Failed {
                            message: message.clone(),
                        },
                        emit,
                    );
                    Err(message)
                }
            },
        };
        self.busy.store(false, Ordering::SeqCst);
        out
    }
}

#[cfg(test)]
#[path = "updater_tests.rs"]
mod tests;
