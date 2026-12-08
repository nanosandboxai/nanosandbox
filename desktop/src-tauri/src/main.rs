// Hide the console window on Windows release builds (no-op elsewhere).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    nanosb_desktop::timing::start();
    nanosb_desktop::run();
}
