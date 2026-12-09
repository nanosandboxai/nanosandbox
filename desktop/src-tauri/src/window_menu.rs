//! The window's own controls. Linux: no native title bar (`decorations:
//! false` in `tauri.conf.json`). macOS (`tauri.macos.conf.json`): the native
//! frame stays (rounded corners, shadow, full screen) with a transparent
//! overlay title bar whose standard buttons [`hide_native_buttons`] hides, so
//! the WebView's dots are the only controls. The app menu's Window/View items
//! act on the main window through the window API.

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

/// Hide AppKit's close / minimise / zoom buttons of `window` (macOS). AppKit
/// shows them again after full-screen transitions (and sometimes a resize),
/// so this also runs on every `WindowEvent::Resized`. Failures are logged.
#[cfg(target_os = "macos")]
pub fn hide_native_buttons<R: tauri::Runtime>(window: &tauri::Window<R>) {
    use objc2_app_kit::{NSWindow, NSWindowButton};
    let w = window.clone();
    let queued = window.run_on_main_thread(move || {
        let ptr = match w.ns_window() {
            Ok(ptr) => ptr,
            Err(e) => {
                eprintln!("nanosb-desktop: no NSWindow to hide its buttons: {e}");
                return;
            }
        };
        if ptr.is_null() {
            return;
        }
        // SAFETY: `ns_window` returns this Tauri window's live `NSWindow*`
        // (owned by tao for as long as `w` exists, checked non-null above),
        // and this closure runs on the main thread, where AppKit objects may
        // be used. The reference does not outlive the closure.
        let ns_window: &NSWindow = unsafe { &*ptr.cast::<NSWindow>() };
        for kind in [
            NSWindowButton::CloseButton,
            NSWindowButton::MiniaturizeButton,
            NSWindowButton::ZoomButton,
        ] {
            if let Some(button) = ns_window.standardWindowButton(kind) {
                button.setHidden(true);
            }
        }
    });
    if let Err(e) = queued {
        eprintln!("nanosb-desktop: cannot hide the native window buttons: {e}");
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

    /// Linux (the base config): frameless; our controls are the only ones.
    #[test]
    fn the_base_window_is_frameless_resizable_with_a_minimum_size() {
        let conf = read_json("tauri.conf.json");
        let w = &conf["app"]["windows"][0];
        assert_eq!(w["label"], "main");
        assert_eq!(w["decorations"], false);
        assert_eq!(w["resizable"], true);
        assert_eq!(w["shadow"], true);
        assert!(w["minWidth"].as_u64().unwrap() >= 900, "{w}");
        assert!(w["minHeight"].as_u64().unwrap() >= 600, "{w}");
    }

    /// macOS keeps the native frame (rounded corners, shadow, full screen)
    /// with a transparent overlay title bar; `windows` replaces the base
    /// array whole, so the entry must be complete.
    #[test]
    fn the_macos_window_keeps_its_native_frame_under_an_overlay_bar() {
        let base = read_json("tauri.conf.json");
        let mac = read_json("tauri.macos.conf.json");
        let w = &mac["app"]["windows"][0];
        assert_eq!(w["decorations"], true);
        assert_eq!(w["titleBarStyle"], "Overlay");
        assert_eq!(w["hiddenTitle"], true);
        assert_ne!(w["shadow"], false, "{w}");
        assert_eq!(w["theme"], "Dark");
        assert!(w["backgroundColor"].is_string(), "{w}");
        for key in [
            "label",
            "title",
            "width",
            "height",
            "minWidth",
            "minHeight",
            "resizable",
            "center",
        ] {
            assert_eq!(w[key], base["app"]["windows"][0][key], "{key}");
        }
        assert_eq!(mac["app"]["windows"].as_array().unwrap().len(), 1);
    }
}
