//! Hardened host-git commands for sandbox project clones.
//!
//! Moved to [`nanosb_host::gitcmd`] so the desktop app shares it without
//! linking this crate; re-exported here for existing callers.

pub use nanosb_host::gitcmd::*;
