//! Platform seam for nanosandbox: OS-specific code behind a neutral API.

pub mod local;
pub mod process;
pub mod sys;

#[cfg(unix)]
mod local_unix;
#[cfg(unix)]
mod process_unix;
