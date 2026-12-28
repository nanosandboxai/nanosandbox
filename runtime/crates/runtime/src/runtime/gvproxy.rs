//! gvproxy process manager for libkrun VM networking
//!
//! Manages the lifecycle of `gvproxy` sidecar processes that provide
//! user-mode networking for libkrun VMs via virtio-net.
//!
//! gvproxy (from `containers/gvisor-tap-vsock`) creates a virtual network
//! stack with DHCP, DNS, and routing. The VM communicates with gvproxy
//! through a Unix datagram socket connected via `krun_add_net_unixgram`.
//!
//! Default network configuration (gvproxy defaults):
//! - Subnet: 192.168.127.0/24
//! - Gateway: 192.168.127.1 (also serves DNS)
//! - Guest IP: 192.168.127.2 (DHCP static lease)
//! - Guest MAC: 5a:94:ef:e4:0c:ee

use std::io::{BufRead, BufReader, Read as IoRead, Write as IoWrite};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

/// Guest IP address assigned by gvproxy DHCP.
pub const GUEST_IP: &str = super::DEFAULT_GUEST_IP;

/// Build the JSON body for a gvproxy `/services/forwarder/expose` request.
fn forward_body(host_port: u16, remote_host: &str, guest_port: u16, protocol: &str) -> String {
    format!(
        r#"{{"local":"127.0.0.1:{}","remote":"{}:{}","protocol":"{}"}}"#,
        host_port, remote_host, guest_port, protocol
    )
}

/// A running gvproxy instance associated with a sandbox.
pub struct GvproxyInstance {
    /// The gvproxy child process.
    child: Child,
    /// Ends it when this process is killed.
    _heir: Option<nanosb_platform::limited::Heir>,
    /// Path to the vfkit unixgram socket used by libkrun.
    socket_path: PathBuf,
    /// Path to the gvproxy HTTP control socket (for port forwarding API).
    control_socket_path: PathBuf,
    /// Path to the notification socket (for VM readiness events).
    notification_socket_path: PathBuf,
    /// The sandbox's ports are published.
    pub(super) published: bool,
}

impl GvproxyInstance {
    /// Get the socket path for use with `krun_add_net_unixgram`.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Get the notification socket path for VM lifecycle events.
    #[allow(dead_code)]
    pub fn notification_socket_path(&self) -> &Path {
        &self.notification_socket_path
    }

    /// Expose a guest port on a host port via gvproxy's HTTP control API.
    ///
    /// This dynamically adds a port forward: host `127.0.0.1:{host_port}` ->
    /// guest `192.168.127.2:{guest_port}`.
    ///
    /// `protocol` must be `"tcp"` or `"udp"`.
    ///
    /// Must be called after gvproxy has started and the control socket is ready.
    pub fn expose_port(
        &self,
        host_port: u16,
        guest_port: u16,
        protocol: &str,
    ) -> Result<(), String> {
        self.expose_port_to(host_port, guest_port, protocol, GUEST_IP)
    }

    /// Expose a guest port on a host port via gvproxy's HTTP control API,
    /// forwarding to an explicit remote host inside the guest network stack.
    ///
    /// `remote_host` is the address gvproxy forwards to inside the guest. The
    /// default is [`GUEST_IP`] (`192.168.127.2`); pass `127.0.0.1` to reach a
    /// loopback-bound server (e.g. Codex's OAuth callback).
    pub fn expose_port_to(
        &self,
        host_port: u16,
        guest_port: u16,
        protocol: &str,
        remote_host: &str,
    ) -> Result<(), String> {
        let proto = match protocol {
            "tcp" | "udp" => protocol,
            _ => {
                warn!(
                    "expose_port(): unsupported protocol '{}': expected tcp or udp",
                    protocol
                );
                return Err(format!(
                    "unsupported protocol '{}': expected tcp or udp",
                    protocol
                ));
            }
        };

        let body = forward_body(host_port, remote_host, guest_port, proto);

        info!(
            "Exposing port via gvproxy: host:{} -> {}:{} ({})",
            host_port, remote_host, guest_port, proto
        );

        // Connect to the Unix control socket and POST the expose request
        self.http_post_unix(
            &self.control_socket_path,
            "/services/forwarder/expose",
            &body,
        )
    }

    /// Remove a previously exposed port forward.
    #[allow(dead_code)]
    pub fn unexpose_port(
        &self,
        host_port: u16,
        guest_port: u16,
        protocol: &str,
    ) -> Result<(), String> {
        let proto = match protocol {
            "tcp" | "udp" => protocol,
            _ => {
                warn!(
                    "unexpose_port(): unsupported protocol '{}': expected tcp or udp",
                    protocol
                );
                return Err(format!(
                    "unsupported protocol '{}': expected tcp or udp",
                    protocol
                ));
            }
        };

        let body = format!(
            r#"{{"local":"127.0.0.1:{}","remote":"{}:{}","protocol":"{}"}}"#,
            host_port, GUEST_IP, guest_port, proto
        );

        self.http_post_unix(
            &self.control_socket_path,
            "/services/forwarder/unexpose",
            &body,
        )
    }

    /// Add a custom DNS zone entry via gvproxy's HTTP control API.
    ///
    /// Maps `name` to `ip` in gvproxy's built-in DNS resolver.
    /// Example: `add_dns_zone("containers.internal", "192.168.127.1")`
    pub fn add_dns_zone(&self, name: &str, ip: &str) -> Result<(), String> {
        let body = format!(r#"{{"name":"{}","ip":"{}"}}"#, name, ip);

        info!("Adding DNS zone via gvproxy: {} -> {}", name, ip);

        self.http_post_unix(&self.control_socket_path, "/services/dns/add", &body)
    }

    /// Send an HTTP POST to a Unix domain socket.
    fn http_post_unix(&self, socket_path: &Path, path: &str, body: &str) -> Result<(), String> {
        use std::os::unix::net::UnixStream;

        let mut stream = UnixStream::connect(socket_path).map_err(|e| {
            let msg = format!(
                "Failed to connect to gvproxy control socket {}: {}",
                socket_path.display(),
                e
            );
            warn!("{}", msg);
            msg
        })?;

        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;

        let request = format!(
            "POST {} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            path,
            body.len(),
            body
        );
        stream.write_all(request.as_bytes()).map_err(|e| {
            let msg = format!("Failed to write to gvproxy control socket: {}", e);
            warn!("{}", msg);
            msg
        })?;

        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader.read_line(&mut status_line).map_err(|e| {
            let msg = format!("Failed to read gvproxy response: {}", e);
            warn!("{}", msg);
            msg
        })?;

        let status_code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);

        if (200..300).contains(&status_code) {
            Ok(())
        } else {
            // Read response body for error details
            let mut resp_body = String::new();
            // Skip headers
            loop {
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
                if line.trim().is_empty() {
                    break;
                }
            }
            let _ = reader.read_to_string(&mut resp_body);
            let msg = format!(
                "gvproxy returned HTTP {}: {}",
                status_code,
                resp_body.trim()
            );
            warn!("{}", msg);
            Err(msg)
        }
    }

    /// Check if the gvproxy child process is still running.
    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Stop the gvproxy process and clean up socket files.
    ///
    /// Sends SIGTERM first for graceful shutdown, then escalates to SIGKILL
    /// after a timeout. Uses non-blocking waits to avoid hanging in Drop.
    pub fn stop(&mut self) {
        let pid = self.child.id() as i32;
        debug!("Stopping gvproxy (pid: {})", pid);

        // Send SIGTERM for graceful shutdown
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }

        // Wait up to 3 seconds for graceful exit
        let deadline = Instant::now() + Duration::from_secs(3);
        let exited = loop {
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    debug!("gvproxy exited gracefully with status: {}", status);
                    break true;
                }
                Ok(None) if Instant::now() > deadline => break false,
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(e) => {
                    debug!("Failed to check gvproxy status: {}", e);
                    break true; // Assume gone
                }
            }
        };

        if !exited {
            // Graceful shutdown timed out — escalate to SIGKILL
            warn!("gvproxy did not exit after SIGTERM, sending SIGKILL");
            if let Err(e) = self.child.kill() {
                debug!("Failed to SIGKILL gvproxy: {} (may have already exited)", e);
            }
            // Brief non-blocking wait for SIGKILL to take effect
            let kill_deadline = Instant::now() + Duration::from_secs(2);
            loop {
                match self.child.try_wait() {
                    Ok(Some(status)) => {
                        debug!("gvproxy exited after SIGKILL with status: {}", status);
                        break;
                    }
                    Ok(None) if Instant::now() > kill_deadline => {
                        warn!("gvproxy still running after SIGKILL, abandoning wait");
                        break;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                    Err(e) => {
                        debug!("Failed to wait for gvproxy after SIGKILL: {}", e);
                        break;
                    }
                }
            }
        }

        // Clean up socket files
        for path in [
            &self.socket_path,
            &self.control_socket_path,
            &self.notification_socket_path,
        ] {
            if path.exists() {
                if let Err(e) = std::fs::remove_file(path) {
                    debug!("Failed to remove gvproxy socket {}: {}", path.display(), e);
                }
            }
        }
    }
}

impl Drop for GvproxyInstance {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Manages gvproxy process lifecycle.
pub struct GvproxyManager;

impl GvproxyManager {
    /// Check if gvproxy is available on this system.
    pub fn is_available() -> bool {
        Self::find_binary().is_some()
    }

    /// The gvproxy of an installation with its own files: `<dir>/bin/gvproxy`,
    /// or none (never another installation's).
    pub fn own_binary(dir: &Path) -> Option<PathBuf> {
        let own = dir.join("bin/gvproxy");
        own.is_file().then_some(own)
    }

    /// Find the gvproxy binary: with `NANOSB_RUNTIME_DIR` set (an
    /// installation with its own files), only its `bin/gvproxy`; else in
    /// common locations.
    pub fn find_binary() -> Option<PathBuf> {
        if let Some(dir) = crate::config::runtime_dir() {
            return Self::own_binary(&dir);
        }
        // Check PATH first
        if let Ok(output) = Command::new("which").arg("gvproxy").output() {
            if output.status.success() {
                let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if !path.is_empty() {
                    return Some(PathBuf::from(path));
                }
            }
        }

        // NANOSB_HOME/bin is authoritative, then ~/.nanosandbox/bin (user-local install)
        let nanosb_path = nanosb_platform::sys::nanosb_home().join("bin/gvproxy");
        if nanosb_path.exists() {
            return Some(nanosb_path);
        }
        if let Ok(home) = std::env::var("HOME") {
            let nanosandbox_path = PathBuf::from(&home).join(".nanosandbox/bin/gvproxy");
            if nanosandbox_path.exists() {
                return Some(nanosandbox_path);
            }
            // Legacy location
            let local_path = PathBuf::from(&home).join(".local/bin/gvproxy");
            if local_path.exists() {
                return Some(local_path);
            }
        }

        // Check well-known system locations
        let known_paths = [
            "/usr/local/bin/gvproxy",
            "/opt/homebrew/bin/gvproxy",
            "/usr/bin/gvproxy",
            "/usr/libexec/podman/gvproxy",
        ];

        for path in &known_paths {
            let p = Path::new(path);
            if p.exists() {
                return Some(p.to_path_buf());
            }
        }

        None
    }

    /// Start a gvproxy instance for the given sandbox.
    ///
    /// Creates a unique Unix datagram socket at `/tmp/nanosb-{sandbox_id}-vfkit.sock`
    /// and a control socket at `/tmp/nanosb-{sandbox_id}-control.sock` for the
    /// HTTP API (port forwarding, DNS zones, etc.).
    pub fn start(sandbox_id: &str) -> Result<GvproxyInstance, String> {
        let binary = Self::find_binary().ok_or_else(|| "gvproxy binary not found".to_string())?;

        let socket_path = PathBuf::from(format!("/tmp/nanosb-{}-vfkit.sock", sandbox_id));
        let control_socket_path = PathBuf::from(format!("/tmp/nanosb-{}-control.sock", sandbox_id));
        let notification_socket_path =
            PathBuf::from(format!("/tmp/nanosb-{}-notify.sock", sandbox_id));

        // Clean up any stale sockets from a previous run
        for path in [
            &socket_path,
            &control_socket_path,
            &notification_socket_path,
        ] {
            if path.exists() {
                let _ = std::fs::remove_file(path);
            }
        }

        let socket_uri = format!("unixgram://{}", socket_path.display());
        let control_uri = format!("unix://{}", control_socket_path.display());
        let notification_uri = format!("unix://{}", notification_socket_path.display());

        info!(
            "Starting gvproxy: {} --listen-vfkit {} -listen {}",
            binary.display(),
            socket_uri,
            control_uri
        );

        // gvproxy forwards host 127.0.0.1:<ssh-port> to guest :22 by default.
        // Nothing uses it (the terminal runs over the vsock exec channel), and
        // it is one more way into the guest, so it is disabled (TTY-9 #297).
        let mut cmd = Command::new(&binary);
        cmd.args(gvproxy_args(&socket_uri, &control_uri))
            .arg("--notification")
            .arg(&notification_uri)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());

        // Create a new process group so gvproxy can be killed as a group.
        unsafe {
            cmd.pre_exec(|| {
                libc::setpgid(0, 0);
                Ok(())
            });
        }

        let child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn gvproxy: {}", e))?;

        info!("gvproxy started (pid: {})", child.id());
        // It does not look for the end of this process, as the VM does.
        let sockets = [
            &*socket_path,
            &*control_socket_path,
            &*notification_socket_path,
        ];
        let heir = nanosb_platform::limited::Heir::new(child.id(), &sockets);
        if heir.is_none() {
            warn!("gvproxy will not end by itself if this process is killed");
        }

        // Wait for the socket to appear (gvproxy needs a moment to create it)
        let start = Instant::now();
        let timeout = Duration::from_secs(5);
        let poll_interval = Duration::from_millis(50);

        while start.elapsed() < timeout {
            if socket_path.exists() {
                info!("gvproxy socket ready: {}", socket_path.display());
                return Ok(GvproxyInstance {
                    child,
                    _heir: heir,
                    socket_path,
                    control_socket_path,
                    notification_socket_path,
                    published: false,
                });
            }
            std::thread::sleep(poll_interval);
        }

        // Timeout -- try to get stderr for diagnostics
        let mut instance = GvproxyInstance {
            child,
            _heir: heir,
            socket_path: socket_path.clone(),
            control_socket_path,
            notification_socket_path,
            published: false,
        };

        // Check if the process is still running
        match instance.child.try_wait() {
            Ok(Some(status)) => {
                // Process exited early -- read stderr
                let stderr = if let Some(ref mut stderr) = instance.child.stderr {
                    let mut buf = String::new();
                    use std::io::Read;
                    let _ = stderr.read_to_string(&mut buf);
                    buf
                } else {
                    String::new()
                };
                Err(format!(
                    "gvproxy exited early with status {} (stderr: {})",
                    status,
                    stderr.trim()
                ))
            }
            Ok(None) => {
                // Still running but socket not created
                warn!(
                    "gvproxy socket not ready after {:?}, proceeding anyway",
                    timeout
                );
                Ok(instance)
            }
            Err(e) => Err(format!("Failed to check gvproxy status: {}", e)),
        }
    }
}

/// gvproxy command-line arguments (before `--notification`). `-ssh-port -1`
/// disables gvproxy's default host 127.0.0.1 -> guest :22 forward.
fn gvproxy_args(socket_uri: &str, control_uri: &str) -> Vec<String> {
    vec![
        "--listen-vfkit".into(),
        socket_uri.into(),
        "-listen".into(),
        control_uri.into(),
        "-ssh-port".into(),
        "-1".into(),
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_installation_uses_only_its_own_gvproxy() {
        let dir = std::env::temp_dir().join(format!("nanosb-gvproxy-own-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        // None there: none at all (never one from PATH or another install).
        assert_eq!(super::GvproxyManager::own_binary(&dir), None);
        std::fs::write(dir.join("bin/gvproxy"), b"#!/bin/sh\n").unwrap();
        assert_eq!(
            super::GvproxyManager::own_binary(&dir),
            Some(dir.join("bin/gvproxy"))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gvproxy_command_disables_ssh_forward() {
        let args = super::gvproxy_args("unixgram:///n.sock", "unix:///c.sock");
        let pos = args
            .iter()
            .position(|a| a == "-ssh-port")
            .expect("-ssh-port");
        assert_eq!(args[pos + 1], "-1");
        assert_eq!(args.iter().filter(|a| *a == "-ssh-port").count(), 1);
        assert_eq!(
            &args[..4],
            [
                "--listen-vfkit",
                "unixgram:///n.sock",
                "-listen",
                "unix:///c.sock"
            ]
        );
    }

    use super::*;

    #[test]
    fn forward_body_defaults_to_guest_ip() {
        let body = forward_body(1455, GUEST_IP, 1455, "tcp");
        assert_eq!(
            body,
            r#"{"local":"127.0.0.1:1455","remote":"192.168.127.2:1455","protocol":"tcp"}"#
        );
    }

    #[test]
    fn forward_body_uses_loopback_remote() {
        let body = forward_body(1455, "127.0.0.1", 1455, "tcp");
        assert_eq!(
            body,
            r#"{"local":"127.0.0.1:1455","remote":"127.0.0.1:1455","protocol":"tcp"}"#
        );
    }
}
