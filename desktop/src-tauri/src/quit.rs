//! Quitting with unsaved edits in the editor drawer: the WebView tells the
//! core whether it has any ([`quit_guard_set`]); the macOS menu's Quit (⌘Q,
//! the app's own item, [`MENU_QUIT`]: the stock one terminates the process
//! before anything can ask) then asks the WebView first ([`QUIT_EVENT`],
//! answered with Save / Discard / Cancel in the drawer) and quits only
//! after Save or Discard ([`app_quit`]). A quit macOS asks for (the Dock's
//! Quit, logging out, a script) reaches the app delegate's
//! `applicationShouldTerminate:`, which [`watch_terminate`] adds to tao's
//! delegate: with unsaved edits it cancels and asks the same way. The
//! window's close control goes through the window's `onCloseRequested` in
//! the WebView (`desktop/src/quit-guard.ts`).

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

/// Quit now ([`QuitAction::Exit`]), or the WebView was asked first
/// ([`QuitAction::Ask`]). Nobody to ask: quit as asked.
fn decide<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> QuitAction {
    let unsaved = app.try_state::<UnsavedEdits>().is_some_and(|u| u.get());
    match quit_action(unsaved) {
        QuitAction::Exit => QuitAction::Exit,
        QuitAction::Ask => match app.emit(QUIT_EVENT, ()) {
            Ok(()) => QuitAction::Ask,
            Err(e) => {
                eprintln!("nanosb-desktop: could not ask about unsaved edits: {e}");
                QuitAction::Exit
            }
        },
    }
}

/// The menu's Quit: quit, or ask the WebView first.
pub fn on_quit_menu<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    if decide(app) == QuitAction::Exit {
        app.exit(0);
    }
}

/// Adds `applicationShouldTerminate:` to the app delegate (tao has none,
/// so macOS would end the process at once): with unsaved edits the quit
/// is cancelled and the WebView asks ([`QUIT_EVENT`]); its Save or
/// Discard then quits through [`app_quit`], which never comes back here
/// (`AppHandle::exit` ends the loop without `terminate:`). Call once, on
/// the main thread, after launch.
#[cfg(target_os = "macos")]
pub fn watch_terminate(app: &tauri::AppHandle) {
    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
    use objc2::{sel, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSApplicationTerminateReply};
    use std::sync::OnceLock;

    static APP: OnceLock<tauri::AppHandle> = OnceLock::new();

    extern "C-unwind" fn should_terminate(
        _this: *mut AnyObject,
        _cmd: Sel,
        _sender: *mut AnyObject,
    ) -> NSApplicationTerminateReply {
        match APP.get().map(decide) {
            Some(QuitAction::Ask) => NSApplicationTerminateReply::TerminateCancel,
            _ => NSApplicationTerminateReply::TerminateNow,
        }
    }

    if APP.set(app.clone()).is_err() {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("nanosb-desktop: the quit check must be set up on the main thread");
        return;
    };
    let Some(delegate) = NSApplication::sharedApplication(mtm).delegate() else {
        eprintln!("nanosb-desktop: no app delegate for the quit check");
        return;
    };
    // SAFETY: a protocol object is an Objective-C object.
    let object: &AnyObject =
        unsafe { &*(objc2::rc::Retained::as_ptr(&delegate) as *const AnyObject) };
    let class: *const AnyClass = object.class();
    type ShouldTerminate =
        extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> NSApplicationTerminateReply;
    // SAFETY: `should_terminate` has the signature the type encoding names
    // (returns NSUInteger `Q`, takes self `@`, _cmd `:`, sender `@`); the
    // runtime calls it only through that selector.
    let added = unsafe {
        let imp: Imp = std::mem::transmute::<ShouldTerminate, Imp>(should_terminate);
        objc2::ffi::class_addMethod(
            class as *mut AnyClass,
            sel!(applicationShouldTerminate:),
            imp,
            c"Q@:@".as_ptr(),
        )
    };
    if !added.as_bool() {
        eprintln!("nanosb-desktop: the app delegate already answers applicationShouldTerminate:");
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
