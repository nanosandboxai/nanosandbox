// Hide the console window on Windows release builds (no-op elsewhere).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    sandbox::clone_worker::run_if_asked();
    // `--self-check [<report file>]`: the launch's runtime steps, no window.
    if let Some(code) = nanosb_desktop::self_check::from_args(std::env::args_os()) {
        std::process::exit(code);
    }
    nanosb_desktop::timing::start();
    nanosb_desktop::run();
}
