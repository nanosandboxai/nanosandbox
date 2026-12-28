//! In-app updates in the app: the Tauri updater plugin behind
//! [`updater::Source`], the background check thread, `update_get` /
//! `update_check` / `update_restart`, and install on quit.

use std::path::Path;
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::error::ApiError;
use crate::runtime_sup::RuntimeMonitor;
use crate::settings_store::SettingsStore;
use crate::updater::{self, Found, Source, UpdateInfo, UpdateMonitor};

/// The app's update state.
pub type Updates = UpdateMonitor<Update>;

/// How often the background thread wakes to see whether a check is due.
const TICK: Duration = Duration::from_secs(10 * 60);
/// How long it waits between looks at the startup screen before the first check.
const STARTUP_POLL: Duration = Duration::from_secs(2);

/// The manifest URL: [`updater::MANIFEST_URL_ENV`], else the release one.
fn manifest_url() -> String {
    std::env::var(updater::MANIFEST_URL_ENV)
        .ok()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| updater::MANIFEST_URL.to_string())
}

/// The update state for this process, from where the app runs.
pub fn monitor() -> Updates {
    let os = std::env::consts::OS;
    let exe = std::env::current_exe().unwrap_or_default();
    let appimage = std::env::var_os("APPIMAGE").map(std::path::PathBuf::from);
    let install = updater::install_kind(os, &exe, appimage.as_deref(), &writable);
    UpdateMonitor::new(
        &app_version(),
        install,
        updater::off_reason(os, updater::PUBKEY, install),
        updater::notice_command(os, install),
    )
}

fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Whether the user can create files in `dir`.
fn writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".nanosb-update-probe-{}", std::process::id()));
    match std::fs::File::create(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// The plugin, as an [`updater::Source`].
struct PluginSource<'a>(&'a AppHandle);

impl Source for PluginSource<'_> {
    type Pending = Update;

    fn check(&self) -> Result<Option<Found<Update>>, String> {
        let url = manifest_url()
            .parse()
            .map_err(|e| format!("bad update URL: {e}"))?;
        let mut builder = self.0.updater_builder();
        if let Some(key) = updater::PUBKEY {
            builder = builder.pubkey(key);
        }
        let updater = builder
            .endpoints(vec![url])
            .and_then(|b| b.build())
            .map_err(|e| e.to_string())?;
        let found = tauri::async_runtime::block_on(updater.check()).map_err(|e| e.to_string())?;
        Ok(found.map(|u| Found {
            version: u.version.clone(),
            notes: u.body.clone(),
            pending: u,
        }))
    }

    fn download(
        &self,
        u: &Update,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<Vec<u8>, String> {
        let mut done = 0u64;
        tauri::async_runtime::block_on(u.download(
            |chunk, total| {
                done += chunk as u64;
                progress(done, total);
            },
            || {},
        ))
        .map_err(|e| e.to_string())
    }

    fn install(&self, u: &Update, bytes: &[u8]) -> Result<(), String> {
        u.install(bytes).map_err(|e| e.to_string())
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

/// The state now, with the update settings.
pub fn info(app: &AppHandle) -> UpdateInfo {
    let settings = app.state::<SettingsStore>().get().updates;
    app.state::<Updates>().info(&settings)
}

fn emit(app: &AppHandle) {
    if let Err(e) = app.emit(updater::UPDATE_EVENT, info(app)) {
        eprintln!(
            "nanosb-desktop: failed to emit {}: {e}",
            updater::UPDATE_EVENT
        );
    }
}

fn check_now(app: &AppHandle) {
    let updates = app.state::<Updates>();
    updates.check(&PluginSource(app), now_ms(), &|| emit(app));
}

/// The background thread: once the startup screen is through, check, then
/// every [`updater::CHECK_INTERVAL`] while `updates.auto_check` is on.
pub fn spawn_checker(app: &AppHandle) -> std::io::Result<()> {
    if app.state::<Updates>().is_off() {
        return Ok(());
    }
    let app = app.clone();
    std::thread::Builder::new()
        .name("update-checker".into())
        .spawn(move || {
            while app.state::<RuntimeMonitor>().startup().phase != crate::launch::LaunchPhase::Ready
            {
                std::thread::sleep(STARTUP_POLL);
            }
            loop {
                let auto = app.state::<SettingsStore>().get().updates.auto_check;
                let last = app.state::<Updates>().last_checked_ms();
                if updater::due(auto, last, now_ms()) {
                    check_now(&app);
                }
                std::thread::sleep(TICK);
            }
        })
        .map(|_| ())
}

#[tauri::command]
pub fn update_get(app: AppHandle) -> UpdateInfo {
    info(&app)
}

/// Check now (Settings → About); the result arrives as `app://update`.
#[tauri::command]
pub async fn update_check(app: AppHandle) -> Result<(), ApiError> {
    if app.state::<Updates>().is_off() {
        return Ok(());
    }
    tauri::async_runtime::spawn_blocking(move || check_now(&app))
        .await
        .map_err(|e| ApiError::internal(format!("update check: {e}")))
}

/// Restart to update: install the downloaded version, run the quit policy
/// for the runtime helper (sandboxes keep running), then start the new app.
#[tauri::command]
pub async fn update_restart(app: AppHandle) -> Result<(), ApiError> {
    let a = app.clone();
    let installed = tauri::async_runtime::spawn_blocking(move || {
        a.state::<Updates>()
            .install(&PluginSource(&a), &|| emit(&a))
    })
    .await
    .map_err(|e| ApiError::internal(format!("update install: {e}")))?
    .map_err(ApiError::internal)?;
    if !installed {
        return Err(ApiError::internal("No update is ready to install."));
    }
    if let Some(p) = app.try_state::<crate::persist::Persister>() {
        p.flush();
    }
    // `restart` exits without `RunEvent::Exit` (see lib.rs).
    let a = app.clone();
    let _ = tauri::async_runtime::spawn_blocking(move || super::workflow::discards_end(&a)).await;
    super::runtime::on_exit(&app);
    app.restart();
}

/// On quit: install a downloaded update when `updates.install_on_quit` is on.
pub fn on_exit(app: &AppHandle) {
    let Some(updates) = app.try_state::<Updates>() else {
        return;
    };
    if !app.state::<SettingsStore>().get().updates.install_on_quit {
        return;
    }
    match updates.install(&PluginSource(app), &|| {}) {
        Ok(true) => {
            eprintln!("nanosb-desktop: installed the downloaded update; it runs at the next start")
        }
        Ok(false) => {}
        Err(e) => eprintln!("nanosb-desktop: {e}"),
    }
}
