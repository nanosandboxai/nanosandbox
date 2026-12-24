//! Settings page: what the app runs on (runtime helper, protocol,
//! capabilities), where it keeps its files, and the About facts.
//!
//! Read-only: nothing here changes the runtime. Restart runtime, Repair
//! installation and Open helper log are `commands::runtime`'s
//! (`runtime_restart`, `runtime_repair`, `runtime_log_open`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;
use ts_rs::TS;

use super::sandboxes::{blocking, current_status};
use crate::error::{ApiError, ApiErrorCode};
use crate::persist::{desktop_dir, RECENT_FILE, WORKSPACE_FILE};
use crate::runtime_mgr::RuntimeStatus;

/// The licence the app ships under (root `LICENSE`).
pub const LICENSE: &str = "Apache-2.0";

/// The project's home page and source.
pub const REPOSITORY: &str = "https://github.com/nanosandboxai/nanosandbox";
/// The documentation site.
pub const DOCS: &str = "https://nanosandboxai.github.io";

/// A directory the Settings page can reveal in the file manager. The WebView
/// names one of these, never a path, so it cannot reveal anything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum SettingsPath {
    /// `$NANOSB_HOME`.
    NanosbHome,
    /// `$NANOSB_HOME/desktop` (`workspace.json`, `recent.json`, `settings.json`).
    DesktopData,
    /// `$NANOSB_HOME/sandboxes` (each sandbox's `logs/`).
    Logs,
}

/// Everything the Settings page shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SettingsSnapshot {
    /// The app's version (the workspace version, from `VERSION`).
    pub app_version: String,
    /// `macos` or `linux` (the keymap's modifier).
    pub platform: String,
    /// The connected helper, when there is one.
    pub runtime: Option<RuntimeStatus>,
    /// Why there is no helper, when there is none.
    pub runtime_error: Option<ApiError>,
    pub nanosb_home: String,
    pub desktop_dir: String,
    pub workspace_file: String,
    pub recent_file: String,
    /// `settings.json` (this page's choices; never a secret).
    pub settings_file: String,
    /// Where sandbox logs live (`<dir>/<sandbox>/logs/`).
    pub logs_dir: String,
    pub license: String,
    pub repository: String,
    pub docs: String,
}

/// One slice of the disk-usage bar (`/disk`'s directories).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct StorageCategory {
    /// `clones`, `sandboxes`, `sessions`, `bundles`, `images`.
    pub label: String,
    #[ts(type = "number")]
    pub bytes: u64,
}

/// Settings → Runtime & storage's disk usage: `/disk`'s sizes under
/// `$NANOSB_HOME` and the free space on its disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct StorageSummary {
    pub home: String,
    /// Largest first; directories that do not exist are left out.
    pub categories: Vec<StorageCategory>,
    #[ts(type = "number")]
    pub total_bytes: u64,
    #[ts(type = "number | null")]
    pub disk_free_bytes: Option<u64>,
}

/// The disk usage under `home` (the same scan as `/disk`).
pub fn storage(home: &Path, disk_free_bytes: Option<u64>) -> StorageSummary {
    let mut categories: Vec<StorageCategory> = nanosb_host::disk::usage(home)
        .into_iter()
        .map(|(label, bytes)| StorageCategory {
            label: label.to_string(),
            bytes,
        })
        .collect();
    categories.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.label.cmp(&b.label)));
    StorageSummary {
        home: show(home),
        total_bytes: categories.iter().map(|c| c.bytes).sum(),
        categories,
        disk_free_bytes,
    }
}

fn show(p: &Path) -> String {
    p.display().to_string()
}

/// The directory `which` names under `home`.
pub fn settings_dir(home: &Path, which: SettingsPath) -> PathBuf {
    match which {
        SettingsPath::NanosbHome => home.to_path_buf(),
        SettingsPath::DesktopData => desktop_dir(home),
        SettingsPath::Logs => home.join("sandboxes"),
    }
}

/// Build the snapshot from its parts (pure, for tests).
pub fn snapshot(home: &Path, runtime: Result<RuntimeStatus, ApiError>) -> SettingsSnapshot {
    let desktop = desktop_dir(home);
    let (runtime, runtime_error) = match runtime {
        Ok(s) => (Some(s), None),
        Err(e) => (None, Some(e)),
    };
    SettingsSnapshot {
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        platform: std::env::consts::OS.to_string(),
        runtime,
        runtime_error,
        nanosb_home: show(home),
        desktop_dir: show(&desktop),
        workspace_file: show(&desktop.join(WORKSPACE_FILE)),
        recent_file: show(&desktop.join(RECENT_FILE)),
        settings_file: show(&desktop.join(crate::settings_store::SETTINGS_FILE)),
        logs_dir: show(&settings_dir(home, SettingsPath::Logs)),
        license: LICENSE.to_string(),
        repository: REPOSITORY.to_string(),
        docs: DOCS.to_string(),
    }
}

/// The Settings page's data. Uses the helper the app is connected to (or
/// ensures one, like every other view); a failure is shown, not raised.
#[tauri::command]
pub async fn settings_snapshot(app: AppHandle) -> Result<SettingsSnapshot, ApiError> {
    blocking(move || {
        Ok(snapshot(
            &nanosb_host::supervisor::nanosb_home(),
            current_status(&app),
        ))
    })
    .await
}

/// Disk usage under `$NANOSB_HOME` (walks the directories: off the main
/// thread).
#[tauri::command]
pub async fn storage_summary() -> Result<StorageSummary, ApiError> {
    blocking(|| {
        Ok(storage(
            &nanosb_host::supervisor::nanosb_home(),
            nanosb_host::capacity::HostCapacity::detect().disk_free_bytes,
        ))
    })
    .await
}

/// Reveal one of the Settings page's directories in the file manager.
#[tauri::command]
pub async fn settings_reveal(app: AppHandle, which: SettingsPath) -> Result<(), ApiError> {
    blocking(move || {
        let dir = settings_dir(&nanosb_host::supervisor::nanosb_home(), which);
        if !dir.is_dir() {
            return Err(ApiError::new(
                ApiErrorCode::NotFound,
                format!("{} does not exist yet", dir.display()),
            ));
        }
        app.opener()
            .reveal_item_in_dir(&dir)
            .map_err(|e| ApiError::internal(format!("reveal {}: {e}", dir.display())))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime_mgr::RuntimeSource;

    fn status() -> RuntimeStatus {
        RuntimeStatus {
            helper_socket: "/h/.nanosandbox/desktop/helper.sock".into(),
            runtime_version: "0.3.0".into(),
            protocol_version: "1.0.0".into(),
            capabilities: vec!["lifecycle".into(), "secrets".into()],
            source: RuntimeSource::SpawnedInstalled,
            compatible: true,
            runtime_exe: Some("/h/.nanosandbox/bin/nanosb-runtime".into()),
            app_version: env!("CARGO_PKG_VERSION").into(),
            outdated: false,
        }
    }

    #[test]
    fn settings_snapshot_reports_runtime_and_paths() {
        let home = Path::new("/h/.nanosandbox");
        let s = snapshot(home, Ok(status()));
        assert_eq!(s.app_version, env!("CARGO_PKG_VERSION"));
        let version =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../VERSION")).unwrap();
        assert_eq!(s.app_version, version.trim(), "the app version is VERSION");
        assert_eq!(s.runtime, Some(status()));
        assert_eq!(s.runtime_error, None);
        // Joined with the platform's separator (`/` on Unix).
        let show = |p: std::path::PathBuf| p.display().to_string();
        assert_eq!(s.nanosb_home, "/h/.nanosandbox");
        assert_eq!(s.desktop_dir, show(home.join("desktop")));
        assert_eq!(
            s.workspace_file,
            show(home.join("desktop").join("workspace.json"))
        );
        assert_eq!(
            s.recent_file,
            show(home.join("desktop").join("recent.json"))
        );
        assert_eq!(
            s.settings_file,
            show(home.join("desktop").join("settings.json"))
        );
        assert_eq!(s.logs_dir, show(home.join("sandboxes")));
        assert_eq!(s.license, "Apache-2.0");
        assert!(
            ["macos", "linux", "windows"].contains(&s.platform.as_str()),
            "{}",
            s.platform
        );
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(json["runtime"]["source"], "SpawnedInstalled");
    }

    #[test]
    fn settings_snapshot_shows_why_there_is_no_runtime() {
        let s = snapshot(
            Path::new("/h"),
            Err(ApiError::runtime_unavailable("no helper")),
        );
        assert_eq!(s.runtime, None);
        assert_eq!(
            s.runtime_error.map(|e| (e.code, e.message)),
            Some((ApiErrorCode::RuntimeUnavailable, "no helper".to_string()))
        );
    }

    #[test]
    fn storage_sums_the_disk_categories_largest_first() {
        let home = tempfile::tempdir().unwrap();
        let put = |dir: &str, bytes: usize| {
            let d = home.path().join(dir);
            std::fs::create_dir_all(&d).unwrap();
            // Whole 4 KiB blocks of data: sizes count allocated bytes.
            std::fs::write(d.join("f"), vec![1u8; bytes]).unwrap();
        };
        put("images", 12288);
        put("sandboxes", 4096);
        put("clones", 8192);
        std::fs::create_dir_all(home.path().join("desktop")).unwrap();
        let s = storage(home.path(), Some(42));
        let cats: Vec<(&str, u64)> = s
            .categories
            .iter()
            .map(|c| (c.label.as_str(), c.bytes))
            .collect();
        assert_eq!(
            cats,
            vec![("images", 12288), ("clones", 8192), ("sandboxes", 4096)]
        );
        assert_eq!(s.total_bytes, 24576);
        assert_eq!(s.disk_free_bytes, Some(42));
        let empty = storage(&home.path().join("nope"), None);
        assert!(empty.categories.is_empty());
        assert_eq!(empty.total_bytes, 0);
    }

    #[test]
    fn only_the_named_directories_can_be_revealed() {
        let home = Path::new("/h");
        assert_eq!(
            settings_dir(home, SettingsPath::NanosbHome),
            Path::new("/h")
        );
        assert_eq!(
            settings_dir(home, SettingsPath::DesktopData),
            Path::new("/h/desktop")
        );
        assert_eq!(
            settings_dir(home, SettingsPath::Logs),
            Path::new("/h/sandboxes")
        );
        // The WebView sends a name, not a path.
        assert!(serde_json::from_str::<SettingsPath>(r#""/etc""#).is_err());
        assert_eq!(
            serde_json::from_str::<SettingsPath>(r#""Logs""#).unwrap(),
            SettingsPath::Logs
        );
    }
}
