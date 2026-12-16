//! nanosb-host — the thin host layer.
//!
//! Protocol-facing supervisor client and state types that a host-side consumer
//! (e.g. the containerd shim) needs, plus the agent create path shared by the
//! TUI and the desktop app ([`agent`]) and the `nanosb apply` orchestration
//! shared by the CLI and the desktop app ([`apply`]), with **no TUI dependencies and no VM
//! engine (libkrun FFI)**. See `docs/runtime-capability-contract.md`.

pub mod agent;
pub mod apply;
pub mod capacity;
pub mod clone_ops;
pub mod deploy;
pub mod disk;
pub mod doctor;
pub mod gitcmd;
pub mod installations;
pub mod lock;
pub mod mounts;
pub mod spec;
pub mod supervisor;

/// Serializes the tests that set the process-global `NANOSB_GUEST_BIN_DIR`
/// (`deploy` and `apply` tests).
#[cfg(test)]
pub(crate) static GUEST_BIN_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
