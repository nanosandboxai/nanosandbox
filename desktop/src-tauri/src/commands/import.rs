//! Import sandbox.yml IPC (the Sandboxes page): preview a manifest, then
//! apply it like `nanosb apply` (see [`crate::import`]).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use tauri::ipc::Channel;
use tauri::{AppHandle, Manager};

use crate::commands::sandboxes::{blocking, current_status};
use crate::commands::workspace::{emit, Workspace};
use crate::error::{ApiError, ApiErrorCode};
use crate::import::{
    load_for_apply, manifest_path, preview, run_import, ImportEnv, ImportEvent, ImportPreview,
    ImportResult,
};
use crate::persist::{desktop_dir, RECENT_FILE};
use crate::settings_store::SettingsStore;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or_default()
}

/// The registry `nanosb apply` resolves agents from (and the built-in skill
/// catalog sources).
fn registry() -> sandbox::AgentsRegistryClient {
    sandbox::AgentsRegistryClient::load_default()
}

/// Preview the manifest at `path` (a file, or a directory holding one):
/// its entries, their validation errors, and what Apply would do to each
/// (`force` = recreate even when unchanged). Env values never cross IPC.
#[tauri::command]
pub async fn import_preview(path: String, force: bool) -> Result<ImportPreview, ApiError> {
    blocking(move || {
        let file = manifest_path(Path::new(&path))?;
        preview(
            &file,
            force,
            Some(&registry()),
            &nanosb_host::supervisor::sandboxes_root(),
        )
    })
    .await
}

/// Apply the `selected` entries of the manifest at `path` like
/// `nanosb apply` (`force` = `--force`), one by one, with progress on
/// `on_event`; each started sandbox gets a Workspace pane. Returns a result
/// row per entry. Refuses (applying nothing) when the file has an invalid
/// entry or the runtime is incompatible. Each entry's `skills:` names map
/// to the Skills store (fetched from a catalog source when missing); a
/// name that maps to none is listed in its row, never refusing the import.
#[tauri::command]
pub async fn import_apply(
    app: AppHandle,
    path: String,
    force: bool,
    selected: Vec<String>,
    on_event: Channel<ImportEvent>,
) -> Result<Vec<ImportResult>, ApiError> {
    blocking(move || {
        let status = current_status(&app)?;
        if !status.compatible {
            return Err(ApiError::new(
                ApiErrorCode::RuntimeIncompatible,
                "the runtime is incompatible with this app",
            ));
        }
        let backend = nanosb_host::apply::SupervisorBackend {
            exe: Some(crate::runtime_mgr::supervisor_exe(&status)),
            flush: Some(crate::home_volume::flush),
        };
        let file = manifest_path(Path::new(&path))?;
        let configs = load_for_apply(&file, Some(&registry()))?;
        let manifest = file.display().to_string();
        let ws = app.state::<Workspace>();
        let notify = || emit(&app);
        let home = nanosb_host::supervisor::nanosb_home();
        let settings = app.state::<SettingsStore>();
        let catalog = registry();
        let skills_added = AtomicBool::new(false);
        let now = now_ms();
        let map_skills = |names: &[String]| {
            let mapped = crate::commands::skills::map_names(&settings, &home, &catalog, names, now);
            if mapped.added {
                skills_added.store(true, Ordering::Relaxed);
            }
            mapped
        };
        let signins = app.state::<super::mcp_auth::McpBroker>();
        let env = ImportEnv {
            ws: &ws,
            sandboxes_root: nanosb_host::supervisor::sandboxes_root(),
            recent_file: recent_file(),
            notify: &notify,
            now_ms: now,
            home: home.clone(),
            map_skills: &map_skills,
            broker: signins.get(),
        };
        let apply = |p: &nanosb_host::apply::ApplyPlan| {
            nanosb_host::apply::apply_planned(p, &manifest, &backend, true)
        };
        let send = |ev: ImportEvent| {
            // A closed channel only means the sheet stopped listening.
            if let Err(e) = on_event.send(ev) {
                eprintln!("nanosb-desktop: import progress not delivered: {e}");
            }
        };
        let results = run_import(&env, &file, configs, force, &selected, &apply, &send);
        if skills_added.load(Ordering::Relaxed) {
            // The Skills page lists the skills the import fetched.
            crate::commands::prefs::emit_settings(&app);
        }
        app.state::<crate::watchers::Watchers>().nudge();
        results
    })
    .await
}

fn recent_file() -> PathBuf {
    desktop_dir(&nanosb_host::supervisor::nanosb_home()).join(RECENT_FILE)
}
