//! Nanosandbox Desktop — the Tauri app's Rust core.
//!
//! Talks to the runtime only through the NDJSON protocol (`nanosb-client`);
//! never links libkrun (`scripts/check-no-ffi.sh nanosb-desktop`).

pub mod acting;
pub mod activity;
pub mod addon;
pub mod addon_form;
pub mod addon_identities;
pub mod addon_images;
pub mod addon_library;
pub mod addon_look;
pub mod addon_place_project;
pub mod addon_pr;
pub mod addon_project;
pub mod addon_run;
pub mod addon_terminal;
pub mod agents;
pub mod artifact_store;
pub mod backoff;
pub mod branch_changes;
pub mod bundled;
pub mod commands;
pub mod commit;
pub mod dto;
pub mod edit_file;
pub mod entry_migrate;
pub mod entry_store;
pub mod env_vars;
pub mod error;
pub mod extra_volumes;
pub mod file_history;
pub mod file_view;
pub mod files_watch;
pub mod folder_changes;
pub mod folder_first;
pub mod folder_git;
pub mod force_stop;
pub mod fsio;
pub mod git_project;
pub mod guest_files;
pub mod helper_diag;
pub mod helper_stop;
pub mod home_talks;
pub mod home_volume;
pub mod import;
pub mod keys;
pub mod launch;
pub mod line_diff;
pub mod local_origin;
pub mod looks;
pub mod mcp_broker;
pub mod mcp_catalog;
pub mod mcp_store;
pub mod new_agent;
pub mod persist;
pub mod preflight;
pub mod project_gets;
pub mod project_list;
pub mod project_setup;
pub mod pty_bridge;
pub mod pull_request;
pub mod pushed;
pub mod quit;
pub mod recent;
pub mod reconcile;
pub mod registry_logins;
pub mod remove;
pub mod repo_list;
pub mod repo_look;
pub mod repos;
pub mod restart;
pub mod resume;
pub mod review;
pub mod runtime_mgr;
pub mod runtime_sup;
pub mod sandbox_artifacts;
pub mod sandbox_mcp;
pub mod sandbox_skills;
pub mod save_out;
pub mod self_check;
pub mod sessions;
pub mod sessions_watch;
pub mod settings_store;
pub mod skill_store;
pub mod sources;
pub mod start_env;
pub mod startup;
pub mod stopped;
pub mod stopping;
pub mod store;
#[cfg(all(test, windows))]
mod test_links;
pub mod timing;
pub mod tools;
pub mod uncategorized;
pub mod updater;
pub mod validation;
pub mod vault;
pub mod watchers;
pub mod window_menu;

use tauri::Emitter;

use crate::dto::RUNTIME_EVENT;
use crate::runtime_mgr::RuntimeCfg;
use crate::runtime_sup::RuntimeMonitor;

/// Build and run the app.
pub fn run() {
    // Closing the app never kills sandboxes: rebuild the grid from the last
    // run's workspace.json (panes wait for the runtime, then reattach).
    let home = nanosb_host::supervisor::nanosb_home();
    // The app's own runtime folder, before anything spawns: sets
    // NANOSB_RUNTIME_DIR for this process, so the helper, every supervisor
    // and the in-process lookups use the app's files, never the CLI's.
    let runtime_dir = runtime_mgr::select_runtime_dir(&home);
    let settings = settings_store::SettingsStore::open(settings_store::settings_file(&home));
    let mut loaded = persist::load_workspace(&home);
    settings_store::apply_default_layout(
        &mut loaded.workspace,
        settings.get().appearance.default_layout,
    );
    let workspace = commands::workspace::Workspace::from_persisted(loaded.workspace);
    // Secret values live in the app's own encrypted store
    // ($NANOSB_HOME/desktop/secrets.vault + secrets.key).
    let secret_store = commands::secret_store::Vault::new(vault::VaultStore::for_home(&home));
    let key_resolver = commands::keys::Keys::new(keys::KeyResolver::new(
        Box::new(keys::process_env),
        Box::new(secret_store.clone()),
    ));
    key_resolver.set_custom(settings.get().keys.custom);
    let sandbox_env = env_vars::SandboxEnvStore::for_home(&home);
    // The one-time move into the Secrets and Environment stores, before
    // anything can read them.
    let migration_notice = commands::secret_store::migrate_stores_at_launch(
        &home,
        &settings,
        &secret_store,
        &sandbox_env,
    );
    workspace.seed_created_on_load(&home.join("sandboxes"));
    let load_warning = loaded.warning;
    let builder = tauri::Builder::default();
    #[cfg(target_os = "macos")]
    let builder = builder
        .menu(macos_menu)
        .on_menu_event(|app, event| match event.id().as_ref() {
            quit::MENU_QUIT => quit::on_quit_menu(app),
            id => window_menu::on_menu_event(app, id),
        });
    builder
        .manage(watchers::Watchers::default())
        .manage(quit::UnsavedEdits::default())
        .manage(commands::pty::PtyPanes::default())
        .manage(addon_run::Runner::default())
        .manage(addon_terminal::Terminals::default())
        .manage(workspace)
        .manage(settings)
        .manage(key_resolver)
        .manage(secret_store)
        .manage(sandbox_env)
        .manage(commands::env::Recreating::default())
        .manage(commands::app::Notices::default())
        .manage(commands::logs::LogStreams::default())
        .manage(commands::images::ImagePulls::default())
        .manage(commands::project::Copies::default())
        .manage(commands::mcp_auth::McpBroker::default())
        .manage(commands::mcp::McpChecks::default())
        .manage(commands::workflow::Discards::default())
        .manage(commands::update::monitor())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        // In-app updates (updater.rs): the key comes from `updater::PUBKEY`,
        // the manifest URL from `commands::update`; the config's empty
        // `plugins.updater.pubkey` is only there because the plugin needs one.
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(move |app| {
            // First, as Tauri does with the windows it makes from the config.
            #[cfg(target_os = "macos")]
            window_menu::create_window(app.handle())?;
            // The desktop owns the runtime's lifecycle: install the bundled
            // runtime into its version folder, start the helper, supervise
            // it (runtime_sup). An explicit NANOSB_RUNTIME_DIR is used as is.
            let bundle = match &runtime_dir {
                Some(runtime_mgr::RuntimeDir::Own(_)) => bundled_runtime(app.handle()),
                _ => None,
            };
            let monitor = RuntimeMonitor::new(RuntimeCfg::from_env(
                runtime_dir.as_ref().map(|d| d.path().to_path_buf()),
            ))
            .with_bundle(bundle);
            tauri::Manager::manage(app, monitor);
            commands::runtime::spawn_supervisor(app.handle())?;
            commands::update::spawn_checker(app.handle())?;
            // The Dock's Quit and logging out ask about unsaved edits too.
            #[cfg(target_os = "macos")]
            quit::watch_terminate(app.handle());
            // settings.json values that fell back to built-ins.
            let notices = tauri::Manager::state::<settings_store::SettingsStore>(app)
                .view()
                .notices;
            let cut_off = commands::workflow::discards_cut_off(&home);
            for notice in notices.into_iter().chain(migration_notice).chain(cut_off) {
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
            // A secret store that can't be read is said at launch.
            commands::secret_store::report_store_problem(app.handle());
            watchers::Watchers::spawn(app.handle().clone())?;
            // `/sync`'s global default is the TUI's `[gitsync]` setting.
            tauri::Manager::state::<commands::workspace::Workspace>(app)
                .set_gitsync(sandbox::settings::UserSettings::load().gitsync);
            commands::workflow::spawn_commit_poller(app.handle().clone())?;
            // Live Changed files: the panel reads the list again when a clone changes.
            files_watch::spawn(app.handle().clone())?;
            // Live Sessions: the panel reads the list again when the agent saves.
            sessions_watch::spawn(app.handle().clone())?;
            sessions_watch::spawn_asking(app.handle().clone())?;
            // The MCP sign-in proxy (127.0.0.1, `mcp.broker.port`).
            commands::mcp_auth::start(app.handle(), home.clone());
            commands::addon::spawn(app.handle(), &home)?;
            persist::start(app.handle(), home, load_warning)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app::app_bootstrap,
            commands::app::startup_notices,
            commands::runtime::runtime_state,
            commands::runtime::startup_get,
            commands::runtime::startup_retry,
            commands::update::update_get,
            commands::update::update_check,
            commands::update::update_restart,
            commands::runtime::runtime_restart,
            commands::runtime::runtime_repair,
            commands::runtime::runtime_info,
            commands::runtime::runtime_files,
            commands::runtime::runtime_log_open,
            commands::sandboxes::sandboxes_list,
            commands::sandboxes::sandbox_action,
            commands::sandboxes::sandbox_stop_and_remove,
            commands::sandboxes::sandbox_save_work,
            commands::sandboxes::sandboxes_project_work,
            commands::sandboxes::sandboxes_prune_stopped,
            commands::sandboxes::metrics_subscribe,
            commands::sandboxes::view_visibility,
            commands::pty::pty_open,
            commands::pty::pty_input,
            commands::pty::pty_resize,
            commands::pty::pty_ack,
            commands::pty::pty_close,
            commands::pty::pane_new_conversation,
            commands::pty::pane_resume_session,
            commands::pty::pane_sessions,
            commands::pty::pane_session_delete,
            commands::workspace::workspace_snapshot,
            commands::workspace::pane_attach,
            commands::workspace::pane_focus,
            commands::workspace::pane_zoom,
            commands::workspace::pane_hide,
            commands::workspace::layout_set,
            commands::workspace::drawer_width_get,
            commands::workspace::drawer_width_set,
            commands::workspace::sandboxes_drawer_width_get,
            commands::workspace::sandboxes_drawer_width_set,
            commands::workspace::pane_kill,
            commands::workspace::command_run,
            commands::workflow::command_confirm,
            commands::workspace::pane_changed_files,
            commands::workspace::pane_look_now,
            commands::workspace::pane_diff,
            commands::branch::pane_repos,
            commands::branch::pane_branch_changes,
            commands::branch::pane_earlier_files,
            commands::branch::pane_branch_open,
            commands::branch::pane_file_view,
            commands::branch::pane_file_history,
            commands::branch::pane_file_commit,
            commands::branch::pane_file_open,
            commands::branch::pane_file_save,
            commands::branch::pane_commit,
            commands::branch::pane_save_files,
            commands::branch::pane_save_cancel,
            commands::branch::pane_saved_reveal,
            commands::branch::sandbox_save_files,
            commands::branch::sandboxes_unsaved_files,
            commands::branch::pane_pr_info,
            commands::branch::pane_pr_create,
            commands::branch::pane_push_branch,
            commands::workspace::project_branches,
            commands::agents::agents_catalog,
            commands::agents::agent_create,
            commands::agents::pane_retry,
            commands::agents::env_keys,
            commands::agents::recent_projects,
            commands::agents::project_status,
            commands::agents::agent_check,
            commands::palette::palette_complete,
            commands::logs::logs_follow,
            commands::logs::logs_stop,
            commands::logs::logs_recent,
            commands::logs::pane_boot_log,
            commands::sandboxes::sandbox_last_run,
            commands::sandboxes::sandbox_details,
            commands::sandboxes::sandbox_reveal_project,
            commands::sandboxes::sandbox_boot_phase,
            commands::start::pane_start,
            commands::fs::fs_list,
            commands::fs::fs_read,
            commands::fs::fs_upload,
            commands::snapshots::snapshot_list,
            commands::snapshots::snapshot_create,
            commands::snapshots::snapshot_restore,
            commands::snapshots::snapshot_fork,
            commands::snapshots::snapshot_remove,
            commands::snapshots::sandbox_fork,
            commands::secret_store::secret_store_status,
            commands::secret_store::secret_store_reset,
            commands::volumes::volume_list,
            commands::volumes::volume_create,
            commands::volumes::volume_remove,
            commands::volumes::volume_browse,
            commands::volumes::volume_create_shared,
            commands::volumes::volume_save,
            commands::volumes::volume_versions,
            commands::volumes::volume_restore,
            commands::volumes::volume_copy,
            commands::images::image_list,
            commands::images::image_pull,
            commands::import::import_preview,
            commands::import::import_apply,
            commands::images::image_pull_cancel,
            commands::images::image_remove,
            commands::images::image_prune,
            commands::images::registry_logins,
            commands::images::registry_login_save,
            commands::images::registry_login_remove,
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
            commands::skills::skills_list,
            commands::skills::skill_get,
            commands::skills::skill_save,
            commands::artifacts::artifacts_list,
            commands::artifacts::artifacts_check,
            commands::artifacts::artifacts_add,
            commands::artifacts::artifact_save,
            commands::artifacts::artifact_delete,
            commands::artifacts::artifact_export,
            commands::artifacts::sandbox_artifacts,
            commands::artifacts::sandbox_artifacts_put,
            commands::artifacts::sandbox_artifact_update,
            commands::artifacts::sandbox_artifact_remove,
            commands::artifacts::sandbox_artifact_keep,
            commands::skills::skill_delete,
            commands::skills::skill_usage,
            commands::skills::skill_set_default,
            commands::skills::skills_catalog,
            commands::skills::skills_add,
            commands::skills::skills_import_scan,
            commands::skills::skill_read_file,
            commands::skills::skill_update,
            commands::skills::skill_update_preview,
            commands::skills::skill_catalogs,
            commands::skills::skill_catalog_save,
            commands::skills::skill_catalog_set_enabled,
            commands::skills::skill_catalog_delete,
            commands::skills::sandbox_skills_get,
            commands::skills::sandbox_skills_apply,
            commands::agents::project_setup_get,
            window_menu::window_zoom,
            window_menu::window_native_controls,
            quit::quit_guard_set,
            quit::app_quit,
            commands::workflow::discards_run,
            commands::skills::sandbox_skills_save_picks,
            commands::mcp::mcp_list,
            commands::mcp::mcp_save,
            commands::mcp::mcp_delete,
            commands::mcp::mcp_usage,
            commands::mcp::mcp_set_default,
            commands::mcp::sandbox_mcp_get,
            commands::mcp::sandbox_mcp_save_picks,
            commands::mcp::sandbox_mcp_apply,
            commands::mcp::mcp_catalog,
            commands::mcp::mcp_catalogs,
            commands::mcp::mcp_catalog_save,
            commands::mcp::mcp_catalog_set_enabled,
            commands::mcp::mcp_catalog_delete,
            commands::mcp::mcp_add,
            commands::mcp::mcp_import_scan,
            commands::mcp::mcp_import_locations,
            commands::mcp::mcp_test,
            commands::mcp::mcp_check,
            commands::mcp::mcp_ignore,
            commands::mcp_auth::mcp_auth_status,
            commands::mcp_auth::mcp_auth_retry,
            commands::mcp_auth::mcp_sign_in,
            commands::mcp_auth::mcp_sign_in_cancel,
            commands::mcp_auth::mcp_sign_out,
            commands::mcp_auth::mcp_broker_notes,
            commands::env::store_list,
            commands::env::store_save,
            commands::env::store_delete,
            commands::env::store_import_preview,
            commands::env::env_file_vars,
            commands::env::store_import_apply,
            commands::env::sandbox_env_get,
            commands::env::sandbox_picks_set,
            commands::env::sandbox_env_file_set,
            commands::env::sandbox_recreate,
            commands::project::project_current,
            commands::project::project_select,
            commands::project::project_pills,
            commands::project::projects_list,
            commands::addon::place_project_new,
            commands::addon::place_project_form,
            commands::addon::place_project_change,
            commands::addon::place_project_delete,
            commands::addon::place_project_back,
            commands::addon::project_left,
            commands::addon::place_home,
            commands::addon::place_library,
            commands::addon::place_library_entry,
            commands::addon::place_library_save,
            commands::addon::place_library_asked,
            commands::addon::place_library_again,
            commands::addon::place_library_cancel,
            commands::addon::place_library_delete,
            commands::addon::place_library_sign_in,
            commands::addon::place_library_sign_out,
            commands::addon::place_image_check,
            commands::addon::place_identities,
            commands::addon::place_identity_off,
            commands::addon::place_identity_page,
            commands::project::project_add,
            commands::project::project_save,
            commands::project::project_gets,
            commands::project::project_give,
            commands::project::project_folder_look,
            commands::project::project_copy,
            commands::project::project_copy_cancel,
            commands::project::project_repositories,
            commands::project::project_repository_look,
            commands::project::project_forget,
            commands::project::project_reveal,
            commands::addon::addon_view,
            commands::addon::addon_choose,
            commands::addon::addon_focus,
            commands::addon::addon_trial,
            commands::addon::addon_act,
            commands::addon::addon_forget,
            commands::addon::addon_look,
            commands::addon::addon_pull_request,
            commands::addon::addon_terminal_open,
            commands::addon::addon_terminal_input,
            commands::addon::addon_terminal_resize,
            commands::addon::addon_terminal_drawn,
            commands::addon::addon_terminal_close,
            commands::addon::addon_form,
            commands::addon::addon_create,
        ])
        .build(tauri::generate_context!())
        .unwrap_or_else(|e| {
            eprintln!("nanosb-desktop: failed to build: {e}");
            std::process::exit(1);
        })
        .run(|app, event| {
            // A running `/discard` is waited for first, with the window there.
            if let tauri::RunEvent::ExitRequested { api, code, .. } = &event {
                if commands::workflow::discards_hold(app, code.unwrap_or(0)) {
                    api.prevent_exit();
                }
            }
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
            // Decision R1: stop the helper only if this app started it and
            // nothing else uses it (runtime_sup::RuntimeMonitor::quit).
            // The updater's restart (`AppHandle::restart`) exits without
            // this event: `update_restart` calls `commands::runtime::on_exit`
            // itself. A downloaded update is installed here when
            // `updates.install_on_quit` is on.
            if matches!(event, tauri::RunEvent::Exit) {
                commands::workflow::discards_end(app);
                commands::update::on_exit(app);
                commands::runtime::on_exit(app);
            }
        });
}

/// Tauri's default macOS menu without "Close Window": ⌘W belongs to the
/// Workspace (hide the focused pane, like the TUI's `/close`); the window's
/// close control and ⌘Q still close/quit, both asking first about unsaved
/// edits in the editor drawer ([`quit`]). Minimize (⌘M), Zoom and Toggle
/// Full Screen (⌃⌘F) are our own items ([`window_menu`]): the window has no
/// title bar, so AppKit's stock ones would do nothing.
#[cfg(target_os = "macos")]
fn macos_menu(app: &tauri::AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem as Item, Submenu};
    let item =
        |id: &str, label: &str, accel: Option<&str>| MenuItem::with_id(app, id, label, true, accel);
    let name = app.package_info().name.clone();
    let quit = format!("Quit {name}");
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
                    // Our own Quit (⌘Q): it asks about unsaved edits first
                    // (the stock item ends the process at once).
                    &item(quit::MENU_QUIT, &quit, Some("Cmd+Q"))?,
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

/// The runtime shipped inside a packaged app ([`bundled`]); `None` in a dev
/// build (no bundled helper next to the executable).
fn bundled_runtime(app: &tauri::AppHandle) -> Option<bundled::Bundle> {
    use tauri::Manager;
    let helper = runtime_mgr::bundled_runtime_path()?;
    let sidecar_dir = helper.parent()?.to_path_buf();
    let resources = app
        .path()
        .resource_dir()
        .ok()?
        .join(bundled::RESOURCE_SUBDIR);
    Some(bundled::Bundle {
        helper,
        sidecar_dir,
        resources,
        layout: bundled::Layout::HOST,
    })
}

/// Broadcast a runtime update to the WebView.
fn emit_runtime(app: &tauri::AppHandle, update: &dto::RuntimeUpdate) {
    if let Err(e) = app.emit(RUNTIME_EVENT, update) {
        eprintln!("nanosb-desktop: failed to emit {RUNTIME_EVENT}: {e}");
    }
}
