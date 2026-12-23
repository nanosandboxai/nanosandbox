//! Quitting with unsaved edits in the editor drawer: the WebView tells the
//! core whether it has any ([`quit_guard_set`]); the macOS menu's Quit (⌘Q,
//! the app's own item, [`MENU_QUIT`]: the stock one terminates the process
//! before anything can ask) then asks the WebView first ([`QUIT_EVENT`],
//! answered with Save / Discard / Cancel in the drawer) and quits only
//! after Save or Discard ([`app_quit`]). The window's close control goes
//! through the window's `onCloseRequested` in the WebView
//! (`desktop/src/quit-guard.ts`).

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{Emitter, Manager};

/// Menu id of the app menu's Quit (⌘Q).
pub const MENU_QUIT: &str = "app-quit";
/// Sent to the WebView when Quit was asked for with unsaved edits.
pub const QUIT_EVENT: &str = "app://quit-asked";

/// Whether the editor drawer has edits not saved (the WebView says).
#[derive(Debug, Default)]
pub struct UnsavedEdits(AtomicBool);

impl UnsavedEdits {
    pub fn set(&self, unsaved: bool) {
        self.0.store(unsaved, Ordering::SeqCst);
    }
    pub fn get(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// What Quit does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitAction {
    /// Nothing unsaved: quit now.
    Exit,
    /// Ask the WebView first ([`QUIT_EVENT`]).
    Ask,
}

/// What Quit does with `unsaved` edits or none.
pub fn quit_action(unsaved: bool) -> QuitAction {
    match unsaved {
        true => QuitAction::Ask,
        false => QuitAction::Exit,
    }
}

/// The menu's Quit: quit, or ask the WebView first.
pub fn on_quit_menu<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    let unsaved = app.try_state::<UnsavedEdits>().is_some_and(|u| u.get());
    match quit_action(unsaved) {
        QuitAction::Exit => app.exit(0),
        QuitAction::Ask => {
            if let Err(e) = app.emit(QUIT_EVENT, ()) {
                // Nobody to ask: quit as asked.
                eprintln!("nanosb-desktop: could not ask about unsaved edits: {e}");
                app.exit(0);
            }
        }
    }
}

/// The editor drawer has edits not saved, or not any more.
#[tauri::command]
pub fn quit_guard_set(app: tauri::AppHandle, unsaved: bool) {
    app.state::<UnsavedEdits>().set(unsaved);
}

/// Quit now (the edits were saved or discarded).
#[tauri::command]
pub fn app_quit(app: tauri::AppHandle) {
    app.state::<UnsavedEdits>().set(false);
    app.exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quit_asks_only_with_unsaved_edits() {
        assert_eq!(quit_action(false), QuitAction::Exit);
        assert_eq!(quit_action(true), QuitAction::Ask);
        let u = UnsavedEdits::default();
        assert!(!u.get());
        u.set(true);
        assert!(u.get());
        u.set(false);
        assert!(!u.get());
    }
}
