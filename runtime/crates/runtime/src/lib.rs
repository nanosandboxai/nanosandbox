//! Runtime - VM-based sandbox engine
//!
//! Runtime provides hardware-isolated execution environments using
//! [libkrun](https://github.com/containers/libkrun) via direct FFI.
//!
//! # Features
//!
//! - **VM-Level Isolation**: Each sandbox runs in its own microVM
//! - **OCI Image Support**: Use any container image from any registry
//! - **Fast Boot Times**: Sub-second VM startup
//! - **Cross-Platform**: Linux (KVM) and macOS Apple Silicon (HVF)
//!
//! # Example
//!
//! ```no_run
//! use runtime::{Sandbox, SandboxConfig};
//!
//! #[tokio::main]
//! async fn main() -> anyhow::Result<()> {
//!     let config = SandboxConfig::builder()
//!         .name("my-sandbox")
//!         .image("python:3.12-slim")
//!         .cpus(1)
//!         .memory_mb(512)
//!         .build();
//!
//!     let mut sandbox = Sandbox::create(config).await?;
//!     sandbox.start().await?;
//!
//!     // Command execution and logs are handled by the sandbox supervisor
//!     // via the virtio-console channel.
//!
//!     sandbox.destroy().await?;
//!     Ok(())
//! }
//! ```

// Missing docs: warn locally but don't block CI (tracked separately)
#![allow(missing_docs)]
#![warn(clippy::all)]

/// DNS servers a sandbox gets when `network.dns` is empty.
pub const DEFAULT_DNS: [&str; 2] = ["8.8.8.8", "1.1.1.1"];

/// Path of the supervisor's datagram socket for network activity, passed to the
/// VM process.
pub const NET_AUDIT_SOCKET_ENV: &str = "NANOSB_NET_AUDIT_SOCKET";

/// Path of the supervisor's unix socket for the guest audit relay, passed to
/// the VM process (activity-monitoring design §6.7). When set, the guest's
/// vsock port [`AUDIT_RELAY_PORT`] is bridged to it and init starts the relay
/// (`KRUN_MONITOR`) before the workload.
pub const MONITOR_SOCKET_ENV: &str = "NANOSB_MONITOR_SOCKET";
/// Path of the supervisor's datagram socket for virtiofs file activity,
/// passed to the VM process (activity-monitoring design §6.5).
pub const FS_AUDIT_SOCKET_ENV: &str = "NANOSB_FS_AUDIT_SOCKET";

/// Guest vsock port the audit relay dials (`activity_relay::PORT`).
pub const AUDIT_RELAY_PORT: u32 = 1025;

/// The VM's exit code when the guest init stopped it because the
/// kernel-sensor relay (`KRUN_MONITOR`) is not running: it never became
/// ready, it exited while the VM ran, or it did not drain its records at the
/// workload's end (libkrun fork `init.c`, `MONITOR_STOP_EXIT`; keep both in
/// sync). With the `proc` layer on, the supervisor reads it as a monitoring
/// failure, never as the workload's status.
pub const MONITOR_STOP_EXIT: i32 = 122;

pub mod auth;
mod blob_download;
pub mod boot_progress;
pub use runtime_config as config;
pub mod disk_image;
pub mod error;
pub mod exec;
mod exec_frame;
pub mod firmware;
pub mod image;
pub mod oci;
pub mod registry;
pub mod runtime;
pub mod sandbox;
mod tls_roots;

/// Tests that change or depend on process environment variables (the
/// Windows `NANOSB_DEPS_DIR` ones) hold this lock so they never see each
/// other's values.
#[cfg(all(test, windows))]
pub(crate) static TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

// Re-exports
pub use auth::CredentialStore;
pub use boot_progress::{BootEvent, BootPhase, BootProgressFn};
pub use error::{Error, Result};
pub use image::{ImageManager, ImageRef, LayerProgress, PruneResult, PullProgressFn, PulledImage};
pub use oci::OciBundle;
pub use registry::{SandboxInfo, SandboxRegistry};
pub use runtime::{detect_driver, Runtime};
pub use runtime_config::{
    ConsoleSpec, ExtraMount, Mount, MountType, NetworkConfig, NetworkMode, NetworkScope,
    PortMapping, ProjectConfig, RegistryConfig, RuntimeMode, SandboxConfig, WorkspaceMode,
};
pub use sandbox::{ProgressFn, Sandbox, SandboxStatus};

/// Prelude module for convenient imports
pub mod prelude {
    pub use crate::auth::CredentialStore;
    pub use crate::error::{Error, Result};
    pub use crate::image::{ImageManager, ImageRef, PulledImage};
    pub use crate::oci::OciBundle;
    pub use crate::registry::{SandboxInfo, SandboxRegistry};
    pub use crate::runtime::Runtime;
    pub use crate::sandbox::*;
    pub use runtime_config::*;
}
