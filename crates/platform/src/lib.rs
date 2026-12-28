//! Platform seam for nanosandbox: OS-specific code behind a neutral API.

pub mod beneath;
pub mod browser;
pub mod changes;
pub mod fs;
pub mod limited;
pub mod local;
pub mod open_files;
pub mod path;
pub mod pipe;
pub mod process;
pub mod shell;
pub mod sparse;
pub mod stdio;
pub mod sys;
pub mod usage;

#[cfg(unix)]
mod fs_unix;
#[cfg(windows)]
mod fs_windows;
#[cfg(unix)]
mod local_unix;
#[cfg(windows)]
mod local_windows;
mod lx;
#[cfg(unix)]
mod process_unix;
#[cfg(windows)]
mod process_windows;
#[cfg(all(test, windows))]
mod xil_tests;
