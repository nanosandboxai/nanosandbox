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
/// Where gvproxy answers DNS queries.
pub const GATEWAY_IP: &str = "192.168.127.1";
/// How long gvproxy has for making its socket.
const READY: Duration = Duration::from_secs(5);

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
    /// The folder of the three, removed once gvproxy has ended.
    _dir: SocketDir,
    /// The sandbox's ports are published.
    pub(super) published: bool,
}

/// The folder of a gvproxy's sockets, which only this user can enter. Dropped, it is
/// removed.
struct SocketDir(PathBuf);

impl SocketDir {
    /// `/tmp/nanosb-<sandbox_id>`: below `/tmp`, as a socket's path may have 103
    /// bytes on macOS and a sandbox's own folder can be longer than that. One that a
    /// killed run left is replaced; another user's is an error.
    fn new(sandbox_id: &str) -> Result<Self, String> {
        let path = PathBuf::from(format!("/tmp/nanosb-{sandbox_id}"));
        let failed = |e: std::io::Error| format!("gvproxy's folder {}: {e}", path.display());
        match std::fs::remove_dir_all(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(failed(e)),
            _ => {}
        }
        let mut builder = std::fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        // (An error when anything is there again.)
        builder.create(&path).map_err(failed)?;
        Ok(Self(path))
    }
}

impl Drop for SocketDir {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            debug!("Failed to remove {}: {}", self.0.display(), e);
        }
    }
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

    /// Stop the gvproxy process.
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
    /// It makes a Unix datagram socket `vfkit.sock` for the VM and `control.sock`
    /// for the HTTP API (port forwarding, DNS zones, etc.) in its [`SocketDir`].
    ///
    /// `limits` are the arguments that limit where the guest's traffic may go
    /// (`outbound::gvproxy_args`). With any, a gvproxy that does not know them or is
    /// not ready in time is an error.
    pub fn start(sandbox_id: &str, limits: &[String]) -> Result<GvproxyInstance, String> {
        let binary = Self::find_binary().ok_or_else(|| match limits {
            [] => "gvproxy binary not found".to_string(),
            _ => "gvproxy binary not found, and nothing else can enforce the sandbox's \
                  network.scope (or NANOSB_OUTBOUND_DENY)"
                .to_string(),
        })?;
        Self::start_binary(&binary, sandbox_id, limits, READY)
    }

    fn start_binary(
        binary: &Path,
        sandbox_id: &str,
        limits: &[String],
        timeout: Duration,
    ) -> Result<GvproxyInstance, String> {
        let dir = SocketDir::new(sandbox_id)?;
        let socket_path = dir.0.join("vfkit.sock");
        let control_socket_path = dir.0.join("control.sock");
        let notification_socket_path = dir.0.join("notify.sock");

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
        let mut cmd = Command::new(binary);
        cmd.args(gvproxy_args(&socket_uri, &control_uri))
            .args(limits)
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

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn gvproxy: {}", e))?;

        info!("gvproxy started (pid: {})", child.id());
        // It does not look for the end of this process, as the VM does.
        let heir = nanosb_platform::limited::Heir::new(child.id(), &[&dir.0]);
        if heir.is_none() {
            warn!("gvproxy will not end by itself if this process is killed");
        }

        // Wait for the socket to appear (gvproxy needs a moment to create it)
        let start = Instant::now();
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
                    _dir: dir,
                    published: false,
                });
            }
            // One that ended makes none.
            if !matches!(child.try_wait(), Ok(None)) {
                break;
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
            _dir: dir,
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
                // (Go's flag package says this, and lists all flags after it.)
                let unknown = stderr
                    .lines()
                    .find(|l| l.starts_with("flag provided but not defined"));
                if let (false, Some(unknown)) = (limits.is_empty(), unknown) {
                    return Err(format!(
                        "{} can't limit outbound traffic, which the sandbox's network.scope \
                         (or NANOSB_OUTBOUND_DENY) needs: {unknown}",
                        binary.display()
                    ));
                }
                Err(format!(
                    "gvproxy exited early with status {} (stderr: {})",
                    status,
                    stderr.trim()
                ))
            }
            Ok(None) if !limits.is_empty() => {
                Err(format!("gvproxy's socket was not ready after {timeout:?}"))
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
    fn the_sockets_folder_is_for_this_user_alone() {
        use std::os::unix::fs::PermissionsExt;
        // As long as an id is.
        let id = format!("5e3ab8d0-6c51-4a0e-9a57-{:012x}", std::process::id());
        let left = PathBuf::from(format!("/tmp/nanosb-{id}"));
        std::fs::create_dir(&left).unwrap();
        std::fs::set_permissions(&left, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(left.join("vfkit.sock"), "").unwrap();

        let dir = SocketDir::new(&id).unwrap();
        assert_eq!(dir.0, left);
        let mode = std::fs::metadata(&left).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        assert_eq!(std::fs::read_dir(&left).unwrap().count(), 0);
        assert!(left.join("control.sock").as_os_str().len() <= 103);
        drop(dir);
        assert!(!left.exists());

        // Another user's, or here a file's place, is not taken.
        let e = SocketDir::new("none/such").err().expect("no folder");
        assert!(e.contains("/tmp/nanosb-none/such"), "{e}");
    }

    /// A program in gvproxy's place, which runs `script`.
    fn fake(dir: &Path, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("gvproxy");
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn limits_that_gvproxy_does_not_enforce_fail_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let limits = ["-outbound-deny".to_string(), "10.0.0.0/8".to_string()];
        let start = |script: &str, name: &str, limits: &[String], timeout: Duration| {
            let binary = fake(dir.path(), script);
            let id = format!("test-{name}-{}", std::process::id());
            let got = GvproxyManager::start_binary(&binary, &id, limits, timeout);
            let got = got.map(|mut g| g.is_alive());
            assert!(!Path::new(&format!("/tmp/nanosb-{id}")).exists());
            got
        };
        let (short, long) = (Duration::from_millis(300), Duration::from_secs(20));
        // As a gvproxy without the flags does.
        let old =
            "echo 'flag provided but not defined: -outbound-deny' >&2; echo Usage >&2; exit 1";
        let e = start(old, "old", &limits, long).unwrap_err();
        assert!(e.contains("can't limit outbound traffic"), "{e}");
        assert!(e.contains("-outbound-deny") && !e.contains("Usage"), "{e}");
        // Not ready in time.
        let e = start("exec sleep 30", "slow", &limits, short).unwrap_err();
        assert!(e.contains("not ready after 300ms"), "{e}");
        // Without limits it goes on, as ever.
        assert_eq!(start("exec sleep 30", "any", &[], short), Ok(true));
        // It gets the limits.
        let args = dir.path().join("args");
        let ready = format!(
            "echo \"$@\" >'{}'; : >\"${{2#unixgram://}}\"; exec sleep 30",
            args.display()
        );
        assert_eq!(start(&ready, "ready", &limits, long), Ok(true));
        let args = std::fs::read_to_string(args).unwrap();
        assert!(args.contains(" -outbound-deny 10.0.0.0/8 "), "{args}");
    }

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
