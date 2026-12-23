//! The VM driver seam: one trait per hypervisor backend.

use crate::config::{ConsoleSpec, ExtraMount, SandboxConfig};
use crate::error::Result;
use std::path::Path;

/// A hypervisor backend that can create, run and tear down sandbox VMs.
#[async_trait::async_trait]
pub trait VmDriver: Send + Sync {
    fn name(&self) -> &'static str;
    async fn create(
        &self,
        id: &str,
        config: &SandboxConfig,
        bundle_path: Option<&Path>,
    ) -> Result<()>;
    async fn start(&self, id: &str) -> Result<()>;
    /// Start the VM in next mode with console fds and extra mounts.
    async fn start_next(
        &self,
        id: &str,
        console: Option<ConsoleSpec>,
        extra_mounts: Vec<ExtraMount>,
    ) -> Result<()>;
    /// Forward a guest port to an explicit remote host inside the guest stack.
    fn expose_port_to(
        &self,
        id: &str,
        port: u16,
        remote_host: &str,
    ) -> std::result::Result<(), String>;
    fn guest_ip(&self, id: &str) -> Option<String>;
    fn is_vm_running(&self, id: &str) -> bool;
    fn vm_pid(&self, id: &str) -> Option<i32>;
    fn vm_exit_code(&self, id: &str) -> Option<i32>;
    async fn stop(&self, id: &str) -> Result<()>;
    async fn destroy(&self, id: &str) -> Result<()>;
}

#[cfg(unix)]
#[async_trait::async_trait]
impl VmDriver for super::LibkrunRuntime {
    fn name(&self) -> &'static str {
        "libkrun"
    }
    async fn create(
        &self,
        id: &str,
        config: &SandboxConfig,
        bundle_path: Option<&Path>,
    ) -> Result<()> {
        super::LibkrunRuntime::create(self, id, config, bundle_path).await
    }
    async fn start(&self, id: &str) -> Result<()> {
        super::LibkrunRuntime::start(self, id).await
    }
    async fn start_next(
        &self,
        id: &str,
        console: Option<ConsoleSpec>,
        extra_mounts: Vec<ExtraMount>,
    ) -> Result<()> {
        super::LibkrunRuntime::start_next(self, id, console, extra_mounts).await
    }
    fn expose_port_to(
        &self,
        id: &str,
        port: u16,
        remote_host: &str,
    ) -> std::result::Result<(), String> {
        super::LibkrunRuntime::expose_port_to(self, id, port, remote_host)
    }
    fn guest_ip(&self, id: &str) -> Option<String> {
        super::LibkrunRuntime::guest_ip(self, id)
    }
    fn is_vm_running(&self, id: &str) -> bool {
        super::LibkrunRuntime::is_vm_running(self, id)
    }
    fn vm_pid(&self, id: &str) -> Option<i32> {
        super::LibkrunRuntime::vm_pid(self, id)
    }
    fn vm_exit_code(&self, id: &str) -> Option<i32> {
        super::LibkrunRuntime::vm_exit_code(self, id)
    }
    async fn stop(&self, id: &str) -> Result<()> {
        super::LibkrunRuntime::stop(self, id).await
    }
    async fn destroy(&self, id: &str) -> Result<()> {
        super::LibkrunRuntime::destroy(self, id).await
    }
}

/// The driver for this platform. Unix: libkrun.
#[cfg(unix)]
pub async fn detect_driver() -> Result<Box<dyn VmDriver>> {
    tracing::info!("Initializing libkrun FFI runtime - direct VM management");
    let runtime = super::LibkrunRuntime::new().await?;
    tracing::info!("Using libkrun FFI runtime");
    Ok(Box::new(runtime))
}

/// Windows: native WHP microVMs through libkrun (`nanosb-win-vmm`).
#[cfg(windows)]
pub async fn detect_driver() -> Result<Box<dyn VmDriver>> {
    let runtime = super::WhpRuntime::new()?;
    tracing::info!("Using WHP runtime (libkrun on Windows Hypervisor Platform)");
    Ok(Box::new(runtime))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_driver_is_libkrun() {
        if let Ok(d) = detect_driver().await {
            assert_eq!(d.name(), "libkrun");
        }
    }

    /// With the WHP support files (the Windows test VM, an install) the
    /// driver is WHP; without them (a hosted CI runner) detection refuses
    /// and names the missing files.
    #[cfg(windows)]
    #[tokio::test]
    async fn windows_driver_is_whp() {
        match super::super::missing_support_files() {
            None => {
                let d = detect_driver().await.expect("WHP driver");
                assert_eq!(d.name(), "whp");
            }
            Some(missing) => match detect_driver().await {
                Ok(d) => panic!("driver {} without the support files", d.name()),
                Err(e) => {
                    let e = e.to_string();
                    assert!(e.contains("WHP support files missing"), "{e}");
                    assert!(e.contains(&missing), "{e}");
                }
            },
        }
    }
}
