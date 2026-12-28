//! Commands for the host tools the app runs (`gh`), started without
//! a console window on Windows (`nanosb_platform::process::
//! command_no_window`), so a GUI app shows no console flash per call. On
//! macOS and Linux they are plain commands.

use std::ffi::OsStr;
use std::process::Command;

/// `program` as a plain command, console-less, holding none of the app's
/// descriptors (`nanosb_platform::process::no_inherited_fds`).
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut c = Command::new(program);
    nanosb_platform::process::command_no_window(&mut c);
    nanosb_platform::process::no_inherited_fds(&mut c);
    c
}
