//! nanosb-host — the thin host layer.
//!
//! Protocol-facing supervisor client and state types that a host-side consumer
//! (e.g. the containerd shim) needs, plus the agent create path shared by the
//! TUI and the desktop app ([`agent`]) and the `nanosb apply` orchestration
//! shared by the CLI and the desktop app ([`apply`]), with **no TUI dependencies and no VM
//! engine (libkrun FFI)**. See `docs/runtime-capability-contract.md`.

pub mod agent;
pub mod apply;
pub mod boot_env;
pub mod capacity;
pub mod clone_ops;
pub mod conversations;
pub mod deploy;
pub mod disk;
pub mod doctor;
#[cfg(unix)]
pub mod folder_disk;
pub mod forks;
pub mod gitcmd;
pub mod home_volume;
pub mod installations;
pub mod left_gvproxy;
pub mod lock;
pub mod mounts;
pub mod shared_volumes;
pub mod sharing;
pub mod spec;
pub mod starting;
pub mod supervisor;
#[cfg(test)]
mod test_endpoint;
pub mod volumes;

/// Serializes the tests that set or read process-global env:
/// `NANOSB_GUEST_BIN_DIR`, `NANOSB_HOME` (anything that resolves
/// `nanosb_home()` / `sandboxes_root()`) and the admission knobs (`deploy`,
/// `apply`, `capacity` and `supervisor` tests). A test that reads
/// `NANOSB_HOME` without it can see another test's temporary value.
#[cfg(test)]
pub(crate) static GUEST_BIN_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
