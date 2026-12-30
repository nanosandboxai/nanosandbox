//! The window's own controls. Linux: no native title bar (`decorations:
//! false` in `tauri.conf.json`), the WebView draws the three dots. macOS
//! (`tauri.macos.conf.json`): the native frame stays (rounded corners,
//! shadow, full screen) with a transparent overlay title bar, and its own
//! traffic lights (close, minimise, zoom with macOS's Fill / tiling / full
//! screen menu) sit where the dots would be (`trafficLightPosition`); the
//! WebView keeps their space empty ([`window_native_controls`]). The app
//! menu's Window/View items act on the main window through the window API.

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
        WindowMenuAction::Zoom => zoom(&window.as_ref().window()),
        WindowMenuAction::Fullscreen => window
            .is_fullscreen()
            .and_then(|full| window.set_fullscreen(!full)),
    };
    if let Err(e) = result {
        eprintln!("nanosb-desktop: window menu {id} failed: {e}");
    }
}

/// What a double-click on the title bar does (the user's macOS setting,
/// System Settings → Desktop & Dock → "Double-click a window's title bar
/// to"; `AppleActionOnDoubleClick`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoubleClick {
    Fill,
    Minimize,
    Nothing,
}

/// The action for a value of `AppleActionOnDoubleClick` (unset: Fill, the
/// macOS default; "Maximize" and "Zoom" are older names for it).
pub fn double_click_action(setting: Option<&str>) -> DoubleClick {
    match setting {
        Some("Minimize") => DoubleClick::Minimize,
        Some("None") | Some("Do Nothing") => DoubleClick::Nothing,
        _ => DoubleClick::Fill,
    }
}

/// Zoom the window: on macOS like the system's Fill (the window takes the
/// screen's whole visible frame, between the menu bar and the Dock, with no
/// gaps; zoomed again it goes back to its earlier frame); elsewhere a
/// toggle of maximised.
pub fn zoom<R: tauri::Runtime>(window: &tauri::Window<R>) -> tauri::Result<()> {
    #[cfg(target_os = "macos")]
    {
        fill_toggle(window);
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        if window.is_maximized()? {
            window.unmaximize()
        } else {
            window.maximize()
        }
    }
}

/// A frame as (x, y, width, height).
pub type Frame = (f64, f64, f64, f64);

/// Whether `a` covers `b` (within a point: AppKit rounds frames).
pub fn same_frame(a: Frame, b: Frame) -> bool {
    (a.0 - b.0).abs() < 1.0
        && (a.1 - b.1).abs() < 1.0
        && (a.2 - b.2).abs() < 1.0
        && (a.3 - b.3).abs() < 1.0
}

/// What Fill does from `current` on a screen whose visible frame is
/// `visible`: fill it (keeping `current` to go back to), or, when it is
/// filled already, go back to the kept frame (else 80 % of the screen,
/// centred).
pub fn fill_target(current: Frame, visible: Frame, kept: Option<Frame>) -> (Frame, Option<Frame>) {
    if same_frame(current, visible) {
        let back = kept
            .filter(|k| !same_frame(*k, visible))
            .unwrap_or_else(|| {
                let (w, h) = (visible.2 * 0.8, visible.3 * 0.8);
                (
                    visible.0 + (visible.2 - w) / 2.0,
                    visible.1 + (visible.3 - h) / 2.0,
                    w,
                    h,
                )
            });
        (back, None)
    } else {
        (visible, Some(current))
    }
}

#[cfg(target_os = "macos")]
static KEPT_FRAME: std::sync::Mutex<Option<Frame>> = std::sync::Mutex::new(None);

#[cfg(target_os = "macos")]
fn fill_toggle<R: tauri::Runtime>(window: &tauri::Window<R>) {
    use objc2_app_kit::NSWindow;
    let w = window.clone();
    let queued = window.run_on_main_thread(move || {
        let Ok(ptr) = w.ns_window() else { return };
        if ptr.is_null() {
            return;
        }
        // SAFETY: `ns_window` returns this Tauri window's live `NSWindow*`
        // (owned by tao for as long as `w` exists, checked non-null above);
        // used on the main thread only, not kept past this closure.
        let ns_window: &NSWindow = unsafe { &*ptr.cast::<NSWindow>() };
        let Some(screen) = ns_window.screen() else {
            return;
        };
        let mut vis = screen.visibleFrame();
        // With the menu bar set to hide by itself, the system's own windows
        // fill up to the top edge; the visible frame still leaves the menu
        // bar's (and a notch's) band out.
        let menu_bar_hidden = objc2::MainThreadMarker::new()
            .is_some_and(|mtm| !objc2_app_kit::NSMenu::menuBarVisible(mtm));
        if menu_bar_hidden {
            let full = screen.frame();
            vis.size.height = full.origin.y + full.size.height - vis.origin.y;
        }
        let mut frame = ns_window.frame();
        let current = (
            frame.origin.x,
            frame.origin.y,
            frame.size.width,
            frame.size.height,
        );
        let visible = (vis.origin.x, vis.origin.y, vis.size.width, vis.size.height);
        let mut kept = KEPT_FRAME.lock().unwrap_or_else(|e| e.into_inner());
        let (to, keep) = fill_target(current, visible, *kept);
        *kept = keep;
        frame.origin.x = to.0;
        frame.origin.y = to.1;
        frame.size.width = to.2;
        frame.size.height = to.3;
        ns_window.setFrame_display_animate(frame, true, true);
    });
    if let Err(e) = queued {
        eprintln!("nanosb-desktop: cannot zoom the window: {e}");
    }
}

/// The user's title-bar double-click setting (macOS; Fill elsewhere).
pub fn double_click_setting() -> DoubleClick {
    #[cfg(target_os = "macos")]
    {
        use objc2_foundation::{NSString, NSUserDefaults};
        let defaults = NSUserDefaults::standardUserDefaults();
        let value = defaults
            .stringForKey(&NSString::from_str("AppleActionOnDoubleClick"))
            .map(|s| s.to_string());
        double_click_action(value.as_deref())
    }
    #[cfg(not(target_os = "macos"))]
    {
        DoubleClick::Fill
    }
}

/// The window's zoom control (the dot, Window → Zoom) or, with
/// `double_click`, a double-click on the title bar (which follows the
/// user's setting: Fill, Minimize or nothing).
#[tauri::command]
pub fn window_zoom<R: tauri::Runtime>(
    window: tauri::Window<R>,
    double_click: bool,
) -> Result<(), crate::error::ApiError> {
    let action = if double_click {
        double_click_setting()
    } else {
        DoubleClick::Fill
    };
    let done = match action {
        DoubleClick::Fill => zoom(&window),
        DoubleClick::Minimize => window.minimize(),
        DoubleClick::Nothing => Ok(()),
    };
    done.map_err(|e| crate::error::ApiError::internal(format!("window zoom: {e}")))
}

/// Height of the bar at the window's top (`nsb-shell`'s first grid row), points.
#[cfg(any(target_os = "macos", test))]
const BAR: f64 = 34.0;

/// `trafficLightPosition`'s y that centres the buttons in a bar of `bar`
/// points, for buttons `height` high that AppKit puts `bottom` above the
/// title bar's lower edge. Tauri makes the title bar `height + y` high and
/// leaves `bottom` as it is. Both numbers change with macOS (26: 14 and 9).
#[cfg(any(target_os = "macos", test))]
fn lights_y(bar: f64, height: f64, bottom: f64) -> f64 {
    bar / 2.0 - height / 2.0 + bottom
}

/// Make the main window (`create: false` in `tauri.macos.conf.json`): Tauri
/// takes the traffic lights' position only here, and where they are in the
/// title bar is read from a window that is never shown.
#[cfg(target_os = "macos")]
pub fn create_window<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> tauri::Result<()> {
    let Some(config) = app.config().app.windows.first() else {
        return Ok(());
    };
    let mut window = tauri::WebviewWindowBuilder::from_config(app, config)?;
    if let (Some(at), Some((height, bottom))) = (&config.traffic_light_position, own_lights()) {
        window = window.traffic_light_position(tauri::LogicalPosition::new(
            at.x,
            lights_y(BAR, height, bottom),
        ));
    }
    window.build().map(|_| ())
}

/// The height of a window's close button, and how far AppKit puts it above
/// the title bar's lower edge.
#[cfg(target_os = "macos")]
fn own_lights() -> Option<(f64, f64)> {
    use objc2_app_kit::{NSBackingStoreType, NSWindow, NSWindowButton, NSWindowStyleMask};
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    let mtm = objc2::MainThreadMarker::new()?;
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::Resizable
        | NSWindowStyleMask::FullSizeContentView;
    let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(400.0, 300.0));
    // SAFETY: a plain window made on the main thread. It is never shown or
    // closed, and AppKit is told not to release it: only `window` owns it.
    let window = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            rect,
            style,
            NSBackingStoreType::Buffered,
            true,
        );
        window.setReleasedWhenClosed(false);
        window
    };
    let close = window.standardWindowButton(NSWindowButton::CloseButton)?;
    let frame = close.frame();
    Some((frame.size.height, frame.origin.y))
}

/// The window has the system's own controls (macOS: its traffic lights in
/// the overlay title bar), so the WebView draws no dots and keeps their
/// space.
#[tauri::command]
pub fn window_native_controls() -> bool {
    cfg!(target_os = "macos")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever AppKit's numbers are, Tauri's way of moving the buttons puts
    /// their middle at the middle of the bar.
    #[test]
    fn the_traffic_lights_are_centred_in_the_bar() {
        assert_eq!(lights_y(BAR, 14.0, 9.0), 19.0);
        for (height, bottom) in [(14.0, 9.0), (16.0, 6.0), (14.0, 7.0)] {
            let title_bar = height + lights_y(BAR, height, bottom);
            let middle = title_bar - bottom - height / 2.0;
            assert_eq!(middle, BAR / 2.0, "{height} {bottom}");
        }
        let shell = include_str!("../../src/components/nsb-shell.ts");
        assert!(shell.contains("grid-template-rows: 34px "));
        let mac = read_json("tauri.macos.conf.json");
        assert_eq!(mac["app"]["windows"][0]["create"], false);
    }

    #[test]
    fn fill_takes_the_visible_frame_and_goes_back() {
        let visible = (0.0, 80.0, 1512.0, 862.0);
        let small = (100.0, 200.0, 1180.0, 720.0);
        let (to, kept) = fill_target(small, visible, None);
        assert_eq!((to, kept), (visible, Some(small)));
        let (back, kept) = fill_target(visible, visible, kept);
        assert_eq!((back, kept), (small, None));
        // Filled with nothing kept (started filled): 80 % of the screen, centred.
        let (back, _) = fill_target((0.4, 80.0, 1512.0, 862.0), visible, None);
        assert!((back.2 - 1209.6).abs() < 0.01 && (back.0 - 151.2).abs() < 0.01);
    }

    #[test]
    fn the_double_click_follows_the_macos_setting() {
        assert_eq!(double_click_action(None), DoubleClick::Fill);
        assert_eq!(double_click_action(Some("Maximize")), DoubleClick::Fill);
        assert_eq!(double_click_action(Some("Fill")), DoubleClick::Fill);
        assert_eq!(double_click_action(Some("Minimize")), DoubleClick::Minimize);
        assert_eq!(double_click_action(Some("None")), DoubleClick::Nothing);
    }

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
    /// of `core:window:default` (which already reads is-fullscreen /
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
                "core:window:default",
                "core:window:allow-start-dragging",
                "core:window:allow-close",
                // The close asks about unsaved edits, then destroys the
                // window itself (`onCloseRequested`, desktop/src/quit-guard.ts).
                "core:window:allow-destroy",
                "core:window:allow-minimize",
                "core:window:allow-toggle-maximize",
                "core:window:allow-set-fullscreen",
            ]
        );
        assert_eq!(cap["windows"], serde_json::json!(["main"]));
    }

    /// Every command the UI sends (`tests/tauri-api.json`, which the UI's own test
    /// holds against its sources) is granted, by the permissions as Tauri's build
    /// resolved them. One that is not would fail, and is not in the app.
    #[test]
    fn every_command_the_ui_sends_is_granted() {
        // Written by `tauri_build` for this build.
        let acl = read_json("gen/schemas/acl-manifests.json");
        let mut granted = std::collections::BTreeSet::new();
        let cap = read_json("capabilities/default.json");
        let ids = cap["permissions"].as_array().unwrap().iter();
        let mut ids: Vec<String> = ids
            .map(|p| p.as_str().or(p["identifier"].as_str()).unwrap().to_string())
            .collect();
        while let Some(id) = ids.pop() {
            let (plugin, name) = id.rsplit_once(':').unwrap();
            let manifest = &acl[plugin];
            let set = match name {
                "default" => &manifest["default_permission"],
                _ => &manifest["permission_sets"][name],
            };
            for inner in set["permissions"].as_array().into_iter().flatten() {
                let inner = inner.as_str().unwrap();
                ids.push(match inner.contains(':') {
                    true => inner.to_string(),
                    false => format!("{plugin}:{inner}"),
                });
            }
            let allow = &manifest["permissions"][name]["commands"]["allow"];
            assert!(set.is_object() || allow.is_array(), "no permission {id}");
            let plugin = plugin.strip_prefix("core:").unwrap_or(plugin);
            for command in allow.as_array().into_iter().flatten() {
                granted.insert(format!("plugin:{plugin}|{}", command.as_str().unwrap()));
            }
        }
        let api = read_json("../tests/tauri-api.json");
        let uses = api["uses"].as_object().unwrap().values();
        let sent = uses
            .chain([&api["sent_by_tauri"]])
            .flat_map(|c| c.as_array().unwrap());
        let missing: Vec<_> = sent
            .map(|c| c.as_str().unwrap())
            .filter(|c| !granted.contains(*c))
            .collect();
        assert!(missing.is_empty(), "not granted: {missing:?}");
        // The test sees what is not granted.
        for other in ["plugin:window|set_title", "plugin:resources|close"] {
            assert!(!granted.contains(other), "{other}");
        }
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
