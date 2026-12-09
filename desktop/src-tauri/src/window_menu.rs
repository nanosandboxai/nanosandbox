//! The window has no native title bar (`decorations: false` in
//! `tauri.conf.json`): the WebView draws its own controls. On macOS the app
//! menu's Window/View items act on the main window through the same window
//! API, because AppKit's stock items (`performMiniaturize:`,
//! `toggleFullScreen:`) do nothing on a window without a title bar.

/// Menu id of Window → Minimize (⌘M).
pub const MENU_MINIMIZE: &str = "window-minimize";
/// Menu id of Window → Zoom.
pub const MENU_ZOOM: &str = "window-zoom";
/// Menu id of View → Toggle Full Screen (⌃⌘F).
pub const MENU_FULLSCREEN: &str = "window-fullscreen";

/// What a window menu item does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowMenuAction {
    Minimize,
    Zoom,
    Fullscreen,
}

/// The action of menu item `id`, or `None` for any other item.
pub fn window_menu_action(id: &str) -> Option<WindowMenuAction> {
    match id {
        MENU_MINIMIZE => Some(WindowMenuAction::Minimize),
        MENU_ZOOM => Some(WindowMenuAction::Zoom),
        MENU_FULLSCREEN => Some(WindowMenuAction::Fullscreen),
        _ => None,
    }
}

/// Run a window menu item on the main window; failures are logged.
pub fn on_menu_event<R: tauri::Runtime>(app: &tauri::AppHandle<R>, id: &str) {
    use tauri::Manager;
    let Some(action) = window_menu_action(id) else {
        return;
    };
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let result = match action {
        WindowMenuAction::Minimize => window.minimize(),
        WindowMenuAction::Zoom => window.is_maximized().and_then(|maximized| {
            if maximized {
                window.unmaximize()
            } else {
                window.maximize()
            }
        }),
        WindowMenuAction::Fullscreen => window
            .is_fullscreen()
            .and_then(|full| window.set_fullscreen(!full)),
    };
    if let Err(e) = result {
        eprintln!("nanosb-desktop: window menu {id} failed: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_ids_map_to_window_actions() {
        assert_eq!(
            window_menu_action(MENU_MINIMIZE),
            Some(WindowMenuAction::Minimize)
        );
        assert_eq!(window_menu_action(MENU_ZOOM), Some(WindowMenuAction::Zoom));
        assert_eq!(
            window_menu_action(MENU_FULLSCREEN),
            Some(WindowMenuAction::Fullscreen)
        );
        assert_eq!(window_menu_action("quit"), None);
    }

    fn read_json(rel: &str) -> serde_json::Value {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap()
    }

    /// The own window controls need exactly these window permissions on top
    /// of `core:default` (whose window set already reads is-fullscreen /
    /// is-focused / is-maximized and toggles maximise from a drag region).
    #[test]
    fn capability_grants_only_the_window_permissions_the_controls_use() {
        let cap = read_json("capabilities/default.json");
        let window: Vec<&str> = cap["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|p| p.as_str())
            .filter(|p| p.starts_with("core:window:"))
            .collect();
        assert_eq!(
            window,
            [
                "core:window:allow-start-dragging",
                "core:window:allow-close",
                "core:window:allow-minimize",
                "core:window:allow-toggle-maximize",
                "core:window:allow-set-fullscreen",
            ]
        );
        assert_eq!(cap["windows"], serde_json::json!(["main"]));
    }

    #[test]
    fn the_main_window_is_frameless_resizable_with_a_minimum_size() {
        let conf = read_json("tauri.conf.json");
        let w = &conf["app"]["windows"][0];
        assert_eq!(w["label"], "main");
        assert_eq!(w["decorations"], false);
        assert_eq!(w["resizable"], true);
        assert_eq!(w["shadow"], true);
        assert!(w["minWidth"].as_u64().unwrap() >= 900, "{w}");
        assert!(w["minHeight"].as_u64().unwrap() >= 600, "{w}");
        // No macOS title-bar overlay left over (it would draw the native
        // traffic lights on top of our own).
        assert!(w.get("titleBarStyle").is_none(), "{w}");
        assert!(w.get("trafficLightPosition").is_none(), "{w}");
    }
}
