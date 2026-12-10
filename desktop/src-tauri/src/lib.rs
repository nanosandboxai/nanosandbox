//! Nanosandbox Desktop — the Tauri app's Rust core.
//!
//! Talks to the runtime only through the NDJSON protocol (`nanosb-client`);
//! never links libkrun (`scripts/check-no-ffi.sh nanosb-desktop`).

pub mod agents;
pub mod backoff;
pub mod bundled;
pub mod commands;
pub mod dto;
pub mod env_vars;
pub mod error;
pub mod helper_diag;
pub mod import;
pub mod keys;
pub mod new_agent;
pub mod persist;
pub mod preflight;
pub mod pty_bridge;
pub mod recent;
pub mod reconcile;
pub mod runtime_mgr;
pub mod settings_store;
pub mod startup;
pub mod store;
pub mod timing;
pub mod validation;
pub mod watchers;
pub mod window_menu;

use std::time::Duration;

use tauri::Emitter;

use crate::dto::RUNTIME_EVENT;
use crate::runtime_mgr::{RuntimeCfg, RuntimeMonitor};

/// How often the background monitor re-probes the helper.
const MONITOR_INTERVAL: Duration = Duration::from_secs(5);

/// Build and run the app.
pub fn run() {
    let monitor = RuntimeMonitor::new(RuntimeCfg::from_env(runtime_mgr::bundled_runtime_path()));
    // Closing the app never kills sandboxes: rebuild the grid from the last
    // run's workspace.json (panes wait for the runtime, then reattach).
    let home = nanosb_host::supervisor::nanosb_home();
    let settings = settings_store::SettingsStore::open(settings_store::settings_file(&home));
    let mut loaded = persist::load_workspace(&home);
    settings_store::apply_default_layout(
        &mut loaded.workspace,
        settings.get().appearance.default_layout,
    );
    let workspace = commands::workspace::Workspace::from_persisted(loaded.workspace);
    let key_resolver = commands::keys::Keys::new(keys::KeyResolver::new(
        Box::new(keys::process_env),
        Box::new(keys::KeyringStore::new()),
    ));
    key_resolver.set_custom(settings.get().keys.custom);
    workspace.seed_created_on_load(&home.join("sandboxes"));
    let load_warning = loaded.warning;
    let builder = tauri::Builder::default();
    #[cfg(target_os = "macos")]
    let builder = builder
        .menu(macos_menu)
        .on_menu_event(|app, event| window_menu::on_menu_event(app, event.id().as_ref()));
    builder
        .manage(monitor)
        .manage(watchers::Watchers::default())
        .manage(commands::pty::PtyPanes::default())
        .manage(workspace)
        .manage(settings)
        .manage(key_resolver)
        .manage(env_vars::SandboxEnvStore::for_home(&home))
        .manage(commands::env::Recreating::default())
        .manage(commands::app::Notices::default())
        .manage(commands::logs::LogStreams::default())
        .manage(commands::images::ImagePulls::default())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            #[cfg(target_os = "macos")]
            if let Some(main) = tauri::Manager::get_webview_window(app, "main") {
                window_menu::hide_native_buttons(&main.as_ref().window());
            }
            stage_bundled_runtime(app.handle(), &home);
            // settings.json values that fell back to built-ins.
            let notices = tauri::Manager::state::<settings_store::SettingsStore>(app)
                .view()
                .notices;
            for notice in notices {
                commands::app::notify(app.handle(), notice);
            }
            // Opt-in: provider keys from the login shell (Dock-launched apps
            // do not inherit the shell's environment).
            if tauri::Manager::state::<settings_store::SettingsStore>(app)
                .get()
                .keys
                .import_login_shell
            {
                commands::keys::spawn_login_shell_import(app.handle());
            }
            let handle = app.handle().clone();
            std::thread::Builder::new()
                .name("runtime-monitor".into())
                .spawn(move || loop {
                    std::thread::sleep(MONITOR_INTERVAL);
                    commands::app::refresh_runtime(&handle).ok();
                })?;
            watchers::Watchers::spawn(app.handle().clone())?;
            // `/sync`'s global default is the TUI's `[gitsync]` setting.
            tauri::Manager::state::<commands::workspace::Workspace>(app)
                .set_gitsync(sandbox::settings::UserSettings::load().gitsync);
            commands::workflow::spawn_commit_poller(app.handle().clone())?;
            persist::start(app.handle(), home, load_warning)?;
            Ok(())
        })
        .on_window_event(|_window, _event| {
            // AppKit re-shows its standard buttons after full-screen
            // transitions (which resize the window).
            #[cfg(target_os = "macos")]
            if let tauri::WindowEvent::Resized(_) = _event {
                window_menu::hide_native_buttons(_window);
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::app::app_bootstrap,
            commands::app::startup_notices,
            commands::sandboxes::sandboxes_list,
            commands::sandboxes::sandbox_action,
            commands::sandboxes::sandboxes_prune_stopped,
            commands::sandboxes::metrics_subscribe,
            commands::sandboxes::view_visibility,
            commands::pty::pty_open,
            commands::pty::pty_input,
            commands::pty::pty_resize,
            commands::pty::pty_ack,
            commands::pty::pty_close,
            commands::workspace::workspace_snapshot,
            commands::workspace::pane_attach,
            commands::workspace::pane_focus,
            commands::workspace::pane_zoom,
            commands::workspace::pane_hide,
            commands::workspace::pane_show,
            commands::workspace::layout_set,
            commands::workspace::drawer_width_get,
            commands::workspace::drawer_width_set,
            commands::workspace::pane_kill,
            commands::workspace::command_run,
            commands::workflow::command_confirm,
            commands::workspace::pane_changed_files,
            commands::workspace::pane_diff,
            commands::workspace::pane_file_diff,
            commands::workspace::project_branches,
            commands::workspace::pane_env_list,
            commands::workspace::pane_env_set,
            commands::workspace::pane_mcp,
            commands::workspace::pane_skills,
            commands::agents::agents_catalog,
            commands::agents::agent_create,
            commands::agents::agent_add_command,
            commands::agents::env_keys,
            commands::agents::recent_projects,
            commands::agents::project_status,
            commands::palette::palette_complete,
            commands::logs::logs_follow,
            commands::logs::logs_stop,
            commands::logs::logs_recent,
            commands::logs::pane_boot_log,
            commands::fs::fs_list,
            commands::fs::fs_read,
            commands::fs::fs_upload,
            commands::ws_upload::fs_upload_workspace,
            commands::snapshots::snapshot_list,
            commands::snapshots::snapshot_create,
            commands::snapshots::snapshot_restore,
            commands::snapshots::snapshot_fork,
            commands::snapshots::snapshot_remove,
            commands::snapshots::sandbox_fork,
            commands::secrets::secrets_overview,
            commands::secrets::secret_list,
            commands::secrets::secret_set,
            commands::secrets::secret_remove,
            commands::volumes::volume_list,
            commands::volumes::volume_create,
            commands::volumes::volume_remove,
            commands::volumes::volume_browse,
            commands::images::image_list,
            commands::images::image_pull,
            commands::import::import_preview,
            commands::import::import_apply,
            commands::images::image_pull_cancel,
            commands::images::image_remove,
            commands::images::image_prune,
            commands::settings::settings_snapshot,
            commands::settings::settings_reveal,
            commands::settings::storage_summary,
            commands::prefs::settings_get,
            commands::prefs::settings_set,
            commands::keys::provider_keys,
            commands::keys::provider_key_set,
            commands::keys::provider_key_save,
            commands::keys::provider_key_remove,
            commands::keys::key_add,
            commands::keys::key_delete,
            commands::env::env_vars_get,
            commands::env::env_var_set,
            commands::env::env_var_delete,
            commands::env::env_import_preview,
            commands::env::env_import_apply,
            commands::env::sandbox_env_get,
            commands::env::sandbox_env_set,
            commands::env::sandbox_env_delete,
            commands::env::sandbox_env_file_set,
            commands::env::sandbox_env_import_apply,
            commands::env::sandbox_recreate,
            commands::project::project_current,
            commands::project::project_select,
            commands::project::project_pills,
        ])
        .build(tauri::generate_context!())
        .unwrap_or_else(|e| {
            eprintln!("nanosb-desktop: failed to build: {e}");
            std::process::exit(1);
        })
        .run(|app, event| {
            // Save the last state before the process goes (the debounce
            // window may still be open).
            if matches!(
                event,
                tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
            ) {
                if let Some(persister) = tauri::Manager::try_state::<persist::Persister>(app) {
                    persister.flush();
                }
            }
        });
}

/// Tauri's default macOS menu without "Close Window": ⌘W belongs to the
/// Workspace (hide the focused pane, like the TUI's `/close`); the window's
/// close control and ⌘Q still close/quit. Minimize (⌘M), Zoom and Toggle
/// Full Screen (⌃⌘F) are our own items ([`window_menu`]): the window has no
/// title bar, so AppKit's stock ones would do nothing.
#[cfg(target_os = "macos")]
fn macos_menu(app: &tauri::AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem as Item, Submenu};
    let item =
        |id: &str, label: &str, accel: Option<&str>| MenuItem::with_id(app, id, label, true, accel);
    let name = app.package_info().name.clone();
    Menu::with_items(
        app,
        &[
            &Submenu::with_items(
                app,
                name,
                true,
                &[
                    &Item::about(app, None, None)?,
                    &Item::separator(app)?,
                    &Item::services(app, None)?,
                    &Item::separator(app)?,
                    &Item::hide(app, None)?,
                    &Item::hide_others(app, None)?,
                    &Item::separator(app)?,
                    &Item::quit(app, None)?,
                ],
            )?,
            &Submenu::with_items(
                app,
                "Edit",
                true,
                &[
                    &Item::undo(app, None)?,
                    &Item::redo(app, None)?,
                    &Item::separator(app)?,
                    &Item::cut(app, None)?,
                    &Item::copy(app, None)?,
                    &Item::paste(app, None)?,
                    &Item::select_all(app, None)?,
                ],
            )?,
            &Submenu::with_items(
                app,
                "View",
                true,
                &[&item(
                    window_menu::MENU_FULLSCREEN,
                    "Toggle Full Screen",
                    Some("Ctrl+Cmd+F"),
                )?],
            )?,
            &Submenu::with_items(
                app,
                "Window",
                true,
                &[
                    &item(window_menu::MENU_MINIMIZE, "Minimize", Some("Cmd+M"))?,
                    &item(window_menu::MENU_ZOOM, "Zoom", None)?,
                ],
            )?,
        ],
    )
}

/// In a packaged app, install or update the bundled runtime in `$NANOSB_HOME`
/// before the helper is first spawned; see [`bundled`]. A dev build has no
/// bundled helper: nothing to do.
fn stage_bundled_runtime(app: &tauri::AppHandle, home: &std::path::Path) {
    use tauri::Manager;
    let Some(helper) = runtime_mgr::bundled_runtime_path() else {
        return;
    };
    let (Some(sidecars), Ok(resources)) = (helper.parent(), app.path().resource_dir()) else {
        return;
    };
    let bundle = bundled::Bundle {
        sidecar_dir: sidecars.to_path_buf(),
        helper: helper.clone(),
        resources: resources.join(bundled::RESOURCE_SUBDIR),
    };
    let running = || runtime_mgr_running(home);
    let env = bundled::InstallEnv {
        version_of: runtime_mgr::helper_version_of,
        running_sandboxes: &running,
        free_bytes: &preflight::free_bytes,
    };
    match bundled::install(&bundle, home, bundled::Mode::Update, &env) {
        Ok(bundled::Outcome::Installed(done)) => {
            if let Err(e) = done.commit() {
                eprintln!("nanosb-desktop: cannot remove the previous runtime: {e}");
            }
        }
        Ok(bundled::Outcome::Deferred { running, .. }) => eprintln!(
            "nanosb-desktop: the bundled runtime installs once no sandbox runs ({running} running)"
        ),
        Ok(bundled::Outcome::UpToDate { .. }) => {}
        Err(e) => eprintln!("nanosb-desktop: cannot install the bundled runtime: {e}"),
    }
}

/// Sandboxes with a live supervisor under `home/sandboxes`.
fn runtime_mgr_running(home: &std::path::Path) -> usize {
    std::fs::read_dir(home.join("sandboxes"))
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| nanosb_host::supervisor::client::SupervisorClient::at(e.path()).is_running())
                .count()
        })
        .unwrap_or(0)
}

/// Broadcast a runtime update to the WebView.
fn emit_runtime(app: &tauri::AppHandle, update: &dto::RuntimeUpdate) {
    if let Err(e) = app.emit(RUNTIME_EVENT, update) {
        eprintln!("nanosb-desktop: failed to emit {RUNTIME_EVENT}: {e}");
    }
}
