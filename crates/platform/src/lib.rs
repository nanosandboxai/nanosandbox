//! Platform seam for nanosandbox: OS-specific code behind a neutral API.

pub mod local;
pub mod process;

#[cfg(unix)]
mod local_unix;
#[cfg(unix)]
mod process_unix;
