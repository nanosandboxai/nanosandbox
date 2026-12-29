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

mod disk_boot;
mod disk_locks;
pub mod driver;
mod file_mounts;
#[cfg(any(windows, test))]
pub(crate) mod net_dir;
#[cfg(any(unix, test))]
mod outbound;
#[cfg(any(windows, test))]
mod own_folders;
mod root_mark;
pub mod sandbox;
pub mod validation;
pub mod volume_vm;

pub use validation::{
    validate_runtime_prerequisites, validate_runtime_prerequisites_detailed, ValidationResult,
};

// libkrun FFI bindings, libkrun backend and gvproxy networking (Unix only)
#[cfg(unix)]
mod ffi;
#[cfg(unix)]
mod guest_owner;
#[cfg(unix)]
pub(crate) mod gvproxy;
#[cfg(unix)]
mod libkrun;

#[cfg(target_os = "macos")]
pub use self::libkrun::check_firmware_loads;
#[cfg(unix)]
pub use self::libkrun::{handle_boot_vm_subprocess, BootVmRequest, LibkrunRuntime};

#[cfg(unix)]
pub use self::gvproxy::GvproxyManager;

pub use self::driver::{detect_driver, BootOutput, HoldSignal, VmDriver, WorkState};

#[cfg(windows)]
mod whp;
// The Windows driver's isolated workspace, for its tests: git is the same here.
#[cfg(all(test, not(windows)))]
#[allow(dead_code)]
#[path = "whp/workspace.rs"]
mod whp_workspace;
#[cfg(any(windows, test))]
mod workspace_fetch;
#[cfg(windows)]
pub use self::whp::{hold_support_files, missing_support_files, support_dir, WhpRuntime};

/// Windows: whether this process was started as a VM boot subprocess
/// (`<exe> --spec <vm-spec.json>`, see [`WhpRuntime`]).
#[cfg(windows)]
pub fn is_boot_vm_subprocess() -> bool {
    std::env::args_os().nth(1).is_some_and(|a| a == "--spec")
}

/// Windows: run the VM boot subprocess. Never returns.
#[cfg(windows)]
pub fn handle_boot_vm_subprocess() -> ! {
    nanosb_win_vmm::boot_subprocess_main()
}

/// Default guest IP inside the gvproxy network stack.
pub(crate) const DEFAULT_GUEST_IP: &str = "192.168.127.2";

/// Check if gvproxy is available on this system.
pub fn gvproxy_available() -> bool {
    #[cfg(unix)]
    {
        gvproxy::GvproxyManager::is_available()
    }
    #[cfg(not(unix))]
    {
        false
    }
}

use crate::config::{ConsoleSpec, ExtraMount, SandboxConfig};
use crate::error::Result;
use std::path::Path;

/// Runtime wrapper — pure VM engine.
///
/// The runtime manages VM lifecycle (create, start, stop, exec).
/// Gateway communication, SSH, and orchestration belong in the sandbox layer.
pub struct Runtime {
    backend: std::sync::Arc<dyn VmDriver>,
}

/// Saves one sandbox's work ([`VmDriver::save_work`]) without its owner's
/// lock: status and other requests answer meanwhile.
#[derive(Clone)]
pub struct WorkSaver {
    backend: std::sync::Arc<dyn VmDriver>,
    id: String,
}

impl WorkSaver {
    /// See [`VmDriver::save_work`]; blocks.
    pub fn save(&self, kill: bool, cancel: &dyn Fn() -> bool) {
        self.backend.save_work(&self.id, kill, cancel)
    }

    /// See [`VmDriver::save_moved`].
    pub fn moved(&self) -> Option<u64> {
        self.backend.save_moved(&self.id)
    }

    /// See [`VmDriver::signal_workload`].
    pub fn signal(&self, signal: HoldSignal) {
        self.backend.signal_workload(&self.id, signal)
    }
}

impl Runtime {
    pub async fn new() -> Result<Self> {
        let backend = detect_driver().await?;
        Ok(Self {
            backend: backend.into(),
        })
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
        self.backend.expose_port_to(id, port, DEFAULT_GUEST_IP)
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

    /// Whether the workload of a VM that has ended ran at all.
    pub fn workload_ran(&self, id: &str) -> bool {
        self.backend.workload_ran(id)
    }

    /// Whether the guest keeps writes in memory that go to a disk.
    pub fn writes_to_disks(&self, id: &str) -> bool {
        self.backend.writes_to_disks(id)
    }

    /// What the last boot's host side wants the user to know.
    pub fn boot_notices(&self, id: &str) -> Vec<String> {
        self.backend.boot_notices(id)
    }

    /// Why the guest agent gave up the last boot, when it said so.
    pub fn boot_failure(&self, id: &str) -> Option<String> {
        self.backend.boot_failure(id)
    }

    /// See [`VmDriver::boot_output`].
    pub fn boot_output(&self, id: &str) -> Option<BootOutput> {
        self.backend.boot_output(id)
    }

    /// Get the VM exit code (if the VM has exited).
    pub fn vm_exit_code(&self, id: &str) -> Option<i32> {
        self.backend.vm_exit_code(id)
    }

    /// A [`WorkSaver`] for sandbox `id`.
    pub fn saver(&self, id: &str) -> WorkSaver {
        WorkSaver {
            backend: self.backend.clone(),
            id: id.to_string(),
        }
    }

    /// See [`VmDriver::work_state`].
    pub fn work_state(&self, id: &str) -> Option<WorkState> {
        self.backend.work_state(id)
    }

    /// See [`VmDriver::workload_ended`].
    pub fn workload_ended(&self, id: &str) -> Option<(i32, std::time::SystemTime)> {
        self.backend.workload_ended(id)
    }

    /// See [`VmDriver::signal_workload`].
    pub fn signal_workload(&self, id: &str, signal: HoldSignal) {
        self.backend.signal_workload(id, signal)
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
        if kind == nanosb_platform::process::StopKind::Force {
            self.backend.killed(id);
        }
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

/// The transport of a published port, `tcp` or `udp`. Ports are published on this
/// computer's `127.0.0.1` only (no LAN exposure, no firewall prompt); another
/// `bind_address` is refused, not left out, `::1` too: nothing would answer there.
pub(crate) fn publish_protocol(pm: &crate::config::PortMapping) -> Result<&'static str> {
    if let Some(addr) = pm.bind_address.as_deref().filter(|a| !a.is_empty()) {
        if !["localhost", "127.0.0.1"].contains(&addr) {
            return Err(crate::error::Error::InvalidConfig(format!(
                "port {} can't be published on {addr}: ports are published on 127.0.0.1 only",
                pm.host_port
            )));
        }
    }
    match pm.protocol.to_ascii_lowercase().as_str() {
        "tcp" | "" => Ok("tcp"),
        "udp" => Ok("udp"),
        other => Err(crate::error::Error::InvalidConfig(format!(
            "port {}: unknown protocol {other:?} (tcp or udp)",
            pm.host_port
        ))),
    }
}

/// For how long a start tries to publish a port: the network process of a run that was
/// killed may have it for a moment.
pub(crate) const PUBLISH_WITHIN: std::time::Duration = std::time::Duration::from_secs(3);

/// Whether another program has the port `host` of 127.0.0.1.
#[cfg(any(windows, test))]
fn is_taken(host: u16, proto: &str) -> bool {
    let at = ("127.0.0.1", host);
    let free = match proto {
        "udp" => std::net::UdpSocket::bind(at).map(drop),
        _ => std::net::TcpListener::bind(at).map(drop),
    };
    free.is_err_and(|e| e.kind() == std::io::ErrorKind::AddrInUse)
}

/// Wait up to `within` for those of `ports` that are taken. The rest is said by who
/// publishes them.
#[cfg(any(windows, test))]
pub(crate) fn wait_for_ports(ports: &[(u16, u16, &'static str)], within: std::time::Duration) {
    let deadline = std::time::Instant::now() + within;
    for (host, _, proto) in ports {
        while is_taken(*host, proto) && std::time::Instant::now() < deadline {
            tracing::info!("port {host} is taken, trying again");
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
}

/// The ports to publish: host, guest and transport ([`publish_protocol`]). The same
/// one asked for twice is one.
pub(crate) fn ports_to_publish(
    asked: &[crate::config::PortMapping],
) -> Result<Vec<(u16, u16, &'static str)>> {
    let mut ports = Vec::new();
    for pm in asked {
        let port = (pm.host_port, pm.container_port, publish_protocol(pm)?);
        if !ports.contains(&port) {
            ports.push(port);
        }
    }
    Ok(ports)
}

#[cfg(test)]
mod publish_tests {
    #[test]
    fn a_port_asked_for_twice_is_published_once() {
        let tcp = crate::config::PortMapping::tcp;
        let mut udp = tcp(8080, 80);
        udp.protocol = "udp".into();
        let mut local = tcp(8080, 80);
        local.bind_address = Some("127.0.0.1".into());
        let asked = [tcp(8080, 80), udp, tcp(8080, 80), local, tcp(8080, 81)];
        let ports = super::ports_to_publish(&asked).unwrap();
        // (Two guest ports behind one of the host stay a mistake.)
        let want = [(8080, 80, "tcp"), (8080, 80, "udp"), (8080, 81, "tcp")];
        assert_eq!(ports, want);
    }

    #[test]
    fn only_a_port_that_is_taken_is_waited_for() {
        use std::time::{Duration, Instant};
        let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let (t, u) = (tcp.local_addr().unwrap(), udp.local_addr().unwrap());
        assert!(super::is_taken(t.port(), "tcp") && super::is_taken(u.port(), "udp"));
        let ports = [(t.port(), 80, "tcp"), (u.port(), 53, "udp")];
        let limit = Duration::from_secs(60);
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(300));
                drop((tcp, udp));
            });
            let since = Instant::now();
            super::wait_for_ports(&ports, limit);
            assert!((Duration::from_millis(250)..limit).contains(&since.elapsed()));
        });
        // One that nobody has takes no time, and one that stays taken only so long.
        let since = Instant::now();
        super::wait_for_ports(&ports, limit);
        assert!(since.elapsed() < Duration::from_secs(5));
        let _stays = std::net::TcpListener::bind(t).unwrap();
        super::wait_for_ports(&ports, Duration::from_millis(300));
        assert!(since.elapsed() < limit);
    }

    #[test]
    fn a_port_is_published_on_loopback_or_refused() {
        let mut pm = crate::config::PortMapping::tcp(8080, 80);
        let said = |pm: &crate::config::PortMapping| {
            super::publish_protocol(pm).map_err(|e| e.to_string())
        };
        assert_eq!(said(&pm), Ok("tcp"));
        pm.protocol = "UDP".into();
        for loopback in ["", "127.0.0.1", "localhost"] {
            pm.bind_address = Some(loopback.into());
            assert_eq!(said(&pm), Ok("udp"), "{loopback}");
        }
        for other in ["0.0.0.0", "192.168.1.5", "::", "::1", "example.org"] {
            pm.bind_address = Some(other.into());
            let why = said(&pm).unwrap_err();
            assert!(why.contains("8080") && why.contains(other), "{why}");
        }
        pm.bind_address = None;
        pm.protocol = "sctp".into();
        assert!(said(&pm).unwrap_err().contains("sctp"));
    }
}
