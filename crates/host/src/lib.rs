//! nanosb-host — the thin host layer.
//!
//! Protocol-facing supervisor client and state types that a host-side consumer
//! (e.g. the containerd shim) needs, plus the agent create path shared by the
//! TUI and the desktop app ([`agent`]), with **no TUI dependencies and no VM
//! engine (libkrun FFI)**. See `docs/runtime-capability-contract.md`.

pub mod agent;
pub mod capacity;
pub mod clone_ops;
pub mod deploy;
pub mod disk;
pub mod gitcmd;
pub mod lock;
pub mod spec;
pub mod supervisor;
