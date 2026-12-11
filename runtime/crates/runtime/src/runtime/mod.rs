//! Runtime backend abstraction for sandbox execution
//!
//! This module provides platform-specific runtime backends:
//!
//! | Platform | Runtime | Hypervisor |
//! |----------|---------|------------|
//! | Linux | libkrun FFI | KVM |
//! | macOS | libkrun FFI | HVF (Hypervisor.framework) |
//!
//! The runtime is a pure VM engine. Gateway communication, SSH setup, and
//! orchestration logic belong in the sandbox layer.

pub mod sandbox;
pub mod validation;

pub use validation::{
    validate_runtime_prerequisites, validate_runtime_prerequisites_detailed, ValidationResult,
};

// libkrun FFI bindings — libkrun-sys rlib on all platforms
mod ffi;

// libkrun runtime backend
mod libkrun;

// gvproxy networking (Unix only — uses Unix sockets)
pub(crate) mod gvproxy;

pub use self::libkrun::{handle_boot_vm_subprocess, BootVmRequest, LibkrunRuntime};

pub use self::gvproxy::GvproxyManager;

/// Check if gvproxy is available on this system.
pub fn gvproxy_available() -> bool {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        gvproxy::GvproxyManager::is_available()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        false
    }
}

use crate::config::{ConsoleSpec, ExtraMount, SandboxConfig};
use crate::error::Result;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
use crate::error::Error;
use std::path::Path;
use tracing::info;

/// Runtime backend enum — pure VM engine.
///
/// All platforms use the same backend:
/// - Linux/macOS: `Libkrun` (direct FFI via libkrun C API)
pub enum RuntimeBackend {
    Libkrun(LibkrunRuntime),
}

impl RuntimeBackend {
    pub fn name(&self) -> &str {
        match self {
            RuntimeBackend::Libkrun(_) => "libkrun",
        }
    }

    pub async fn create(
        &self,
        id: &str,
        config: &SandboxConfig,
        bundle_path: Option<&Path>,
    ) -> Result<()> {
        match self {
            RuntimeBackend::Libkrun(r) => r.create(id, config, bundle_path).await,
        }
    }

    pub async fn start(&self, id: &str) -> Result<()> {
        match self {
            RuntimeBackend::Libkrun(r) => r.start(id).await,
        }
    }

    /// Start the VM in next mode with console fds and extra mounts.
    pub async fn start_next(
        &self,
        id: &str,
        console: Option<ConsoleSpec>,
        extra_mounts: Vec<ExtraMount>,
    ) -> Result<()> {
        match self {
            RuntimeBackend::Libkrun(r) => r.start_next(id, console, extra_mounts).await,
        }
    }

    /// Dynamically forward a guest port to the same host port via gvproxy.
    pub fn expose_port(&self, id: &str, port: u16) -> std::result::Result<(), String> {
        self.expose_port_to(id, port, gvproxy::GUEST_IP)
    }

    /// Forward a guest port to an explicit remote host inside the guest stack.
    pub fn expose_port_to(
        &self,
        id: &str,
        port: u16,
        remote_host: &str,
    ) -> std::result::Result<(), String> {
        match self {
            RuntimeBackend::Libkrun(r) => r.expose_port_to(id, port, remote_host),
        }
    }

    /// Get the guest IP address for a sandbox.
    pub fn guest_ip(&self, id: &str) -> Option<String> {
        match self {
            RuntimeBackend::Libkrun(r) => r.guest_ip(id),
        }
    }

    pub fn is_vm_running(&self, id: &str) -> bool {
        match self {
            RuntimeBackend::Libkrun(r) => r.is_vm_running(id),
        }
    }

    pub fn vm_pid(&self, id: &str) -> Option<i32> {
        match self {
            RuntimeBackend::Libkrun(r) => r.vm_pid(id),
        }
    }

    pub fn vm_exit_code(&self, id: &str) -> Option<i32> {
        match self {
            RuntimeBackend::Libkrun(r) => r.vm_exit_code(id),
        }
    }

    pub async fn stop(&self, id: &str) -> Result<()> {
        match self {
            RuntimeBackend::Libkrun(r) => r.stop(id).await,
        }
    }

    pub async fn destroy(&self, id: &str) -> Result<()> {
        match self {
            RuntimeBackend::Libkrun(r) => r.destroy(id).await,
        }
    }
}

/// Detect and create the runtime for the current platform
pub async fn detect_runtime() -> Result<RuntimeBackend> {
    info!("Initializing libkrun FFI runtime - direct VM management");
    let runtime = LibkrunRuntime::new().await?;
    info!("Using libkrun FFI runtime");
    Ok(RuntimeBackend::Libkrun(runtime))
}

/// Runtime wrapper — pure VM engine.
///
/// The runtime manages VM lifecycle (create, start, stop, exec).
/// Gateway communication, SSH, and orchestration belong in the sandbox layer.
pub struct Runtime {
    backend: RuntimeBackend,
}

impl Runtime {
    pub async fn new() -> Result<Self> {
        let backend = detect_runtime().await?;
        Ok(Self { backend })
    }

    pub fn name(&self) -> &str {
        self.backend.name()
    }

    pub fn binary_path(&self) -> &str {
        self.backend.name()
    }

    pub async fn create(
        &self,
        id: &str,
        config: &SandboxConfig,
        bundle_path: Option<&Path>,
    ) -> Result<()> {
        self.backend.create(id, config, bundle_path).await
    }

    pub async fn start(&self, id: &str) -> Result<()> {
        self.backend.start(id).await
    }

    /// Start the VM in next mode with console fds and extra mounts.
    pub async fn start_next(
        &self,
        id: &str,
        console: Option<ConsoleSpec>,
        extra_mounts: Vec<ExtraMount>,
    ) -> Result<()> {
        self.backend.start_next(id, console, extra_mounts).await
    }

    /// Dynamically forward a guest port to the same host port via gvproxy.
    pub fn expose_port(&self, id: &str, port: u16) -> std::result::Result<(), String> {
        self.backend.expose_port(id, port)
    }

    /// Forward a guest port to an explicit remote host inside the guest stack.
    pub fn expose_port_to(
        &self,
        id: &str,
        port: u16,
        remote_host: &str,
    ) -> std::result::Result<(), String> {
        self.backend.expose_port_to(id, port, remote_host)
    }

    /// Get the guest IP address for a sandbox.
    pub fn guest_ip(&self, id: &str) -> Option<String> {
        self.backend.guest_ip(id)
    }

    /// Check if the VM process is still running.
    pub fn is_vm_running(&self, id: &str) -> bool {
        self.backend.is_vm_running(id)
    }

    /// Get the VM process id (if spawned).
    pub fn vm_pid(&self, id: &str) -> Option<i32> {
        self.backend.vm_pid(id)
    }

    /// Get the VM exit code (if the VM has exited).
    pub fn vm_exit_code(&self, id: &str) -> Option<i32> {
        self.backend.vm_exit_code(id)
    }

    /// Graceful stop: SIGTERM to the VM process group, SIGKILL after a timeout.
    pub async fn kill(&self, id: &str) -> Result<()> {
        self.backend.stop(id).await
    }

    /// Freeze the VM process (SIGSTOP on Unix). Synchronous: callers may hold
    /// a `std::sync::MutexGuard` (the supervisor teardown does).
    pub fn pause(&self, id: &str) -> Result<()> {
        let pid = self.running_vm_pid(id)?;
        nanosb_platform::process::suspend(pid).map_err(|e| vm_control_error(pid, e))
    }

    /// Thaw a paused VM process (SIGCONT on Unix). Synchronous.
    pub fn resume(&self, id: &str) -> Result<()> {
        let pid = self.running_vm_pid(id)?;
        nanosb_platform::process::resume(pid).map_err(|e| vm_control_error(pid, e))
    }

    /// Stop the VM process immediately (`Force`, SIGKILL on Unix) or ask it to
    /// stop (`Graceful`, SIGTERM on Unix). Synchronous; does not wait for exit.
    pub fn stop_vm(&self, id: &str, kind: nanosb_platform::process::StopKind) -> Result<()> {
        let pid = self.running_vm_pid(id)?;
        nanosb_platform::process::terminate(pid, kind).map_err(|e| vm_control_error(pid, e))
    }

    /// The VM pid, or `InvalidState` when the sandbox has no (valid) VM process.
    fn running_vm_pid(&self, id: &str) -> Result<i32> {
        self.backend
            .vm_pid(id)
            .filter(|&pid| pid > 0)
            .ok_or_else(|| {
                crate::error::Error::InvalidState(format!("sandbox {id} has no running VM"))
            })
    }

    /// Delete a VM and clean up resources.
    pub async fn delete(&self, id: &str) -> Result<()> {
        self.backend.destroy(id).await
    }
}

fn vm_control_error(pid: i32, e: std::io::Error) -> crate::error::Error {
    crate::error::Error::InvalidState(format!("failed to signal VM {pid}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_runtime_creation() {
        match Runtime::new().await {
            Ok(runtime) => {
                println!("Runtime detected: {}", runtime.name());
                assert!(!runtime.name().is_empty());
            }
            Err(e) => {
                println!("Runtime not available: {}", e);
            }
        }
    }

    #[tokio::test]
    async fn pause_unknown_sandbox_is_invalid_state() {
        if let Ok(rt) = Runtime::new().await {
            assert!(matches!(
                rt.pause("no-such-sandbox"),
                Err(crate::error::Error::InvalidState(_))
            ));
        }
    }

    #[tokio::test]
    async fn resume_unknown_sandbox_is_invalid_state() {
        if let Ok(rt) = Runtime::new().await {
            assert!(matches!(
                rt.resume("no-such-sandbox"),
                Err(crate::error::Error::InvalidState(_))
            ));
        }
    }

    #[tokio::test]
    async fn stop_vm_unknown_sandbox_is_invalid_state() {
        if let Ok(rt) = Runtime::new().await {
            assert!(matches!(
                rt.stop_vm("no-such-sandbox", nanosb_platform::process::StopKind::Force),
                Err(crate::error::Error::InvalidState(_))
            ));
        }
    }
}
