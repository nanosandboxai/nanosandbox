//! Nanosandbox Desktop — the Tauri app's Rust core.
//!
//! Talks to the runtime only through the NDJSON protocol (`nanosb-client`);
//! never links libkrun (`scripts/check-no-ffi.sh nanosb-desktop`).

pub mod agents;
pub mod commands;
pub mod dto;
pub mod error;
pub mod pty_bridge;
pub mod runtime_mgr;
pub mod store;
pub mod watchers;

use std::time::Duration;

use tauri::Emitter;

use crate::dto::RUNTIME_EVENT;
use crate::runtime_mgr::{RuntimeCfg, RuntimeMonitor};

/// How often the background monitor re-probes the helper.
const MONITOR_INTERVAL: Duration = Duration::from_secs(5);

/// Build and run the app.
pub fn run() {
    let monitor = RuntimeMonitor::new(RuntimeCfg::from_env(runtime_mgr::bundled_runtime_path()));
    let builder = tauri::Builder::default();
    #[cfg(target_os = "macos")]
    let builder = builder.menu(macos_menu);
    builder
        .manage(monitor)
        .manage(watchers::Watchers::default())
        .manage(commands::pty::PtyPanes::default())
        .manage(commands::workspace::Workspace::default())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let handle = app.handle().clone();
            std::thread::Builder::new()
                .name("runtime-monitor".into())
                .spawn(move || loop {
                    std::thread::sleep(MONITOR_INTERVAL);
                    commands::app::refresh_runtime(&handle).ok();
                })?;
            watchers::Watchers::spawn(app.handle().clone())?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app::app_bootstrap,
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
            commands::workspace::pane_kill,
            commands::workspace::command_run,
            commands::workspace::pane_changed_files,
            commands::workspace::pane_diff,
            commands::workspace::project_branches,
            commands::workspace::pane_env_list,
            commands::workspace::pane_env_set,
            commands::workspace::pane_mcp,
            commands::workspace::pane_skills,
        ])
        .run(tauri::generate_context!())
        .unwrap_or_else(|e| {
            eprintln!("nanosb-desktop: failed to run: {e}");
            std::process::exit(1);
        });
}

/// Tauri's default macOS menu without "Close Window": ⌘W belongs to the
/// Workspace (hide the focused pane, like the TUI's `/close`); the window's
/// close button and ⌘Q still close/quit.
#[cfg(target_os = "macos")]
fn macos_menu(app: &tauri::AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{Menu, PredefinedMenuItem as Item, Submenu};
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
            &Submenu::with_items(app, "View", true, &[&Item::fullscreen(app, None)?])?,
            &Submenu::with_items(
                app,
                "Window",
                true,
                &[&Item::minimize(app, None)?, &Item::maximize(app, None)?],
            )?,
        ],
    )
}

/// Broadcast a runtime update to the WebView.
fn emit_runtime(app: &tauri::AppHandle, update: &dto::RuntimeUpdate) {
    if let Err(e) = app.emit(RUNTIME_EVENT, update) {
        eprintln!("nanosb-desktop: failed to emit {RUNTIME_EVENT}: {e}");
    }
}
