//! gvproxy.exe sidecar for nanosandbox on Windows: lifecycle, stream link to
//! the VM, port-forward API.
//!
//! One [`Gvproxy`] per sandbox. It starts `gvproxy.exe` with two AF_UNIX
//! listeners in a private directory:
//!
//! - the **VM link** ([`Gvproxy::vm_link`]): a QEMU-framed stream socket that
//!   the VMM attaches its virtio-net device to (libkrun
//!   `krun_net_device_new_unixstream_path`). The guest gets `192.168.127.2`
//!   from gvproxy's DHCP, gateway/DNS `192.168.127.1`, and reaches the
//!   internet through the host's network stack (no admin, no virtual switch).
//! - the **API** socket, used for port publishing: [`Gvproxy::expose`] /
//!   [`Gvproxy::unexpose`] / [`Gvproxy::forwards`]. Published ports always
//!   bind `127.0.0.1` (never all interfaces, so no firewall prompt and no LAN
//!   exposure).
//!
//! [`GvproxyConfig::scope`] limits where the guest's outbound traffic may go
//! (see [`Scope`]); gvproxy enforces it on the host.
//!
//! On Windows the process is put in a Job Object with kill-on-close, so it
//! cannot outlive its owner even if the owner is killed. The API client and
//! the argument building are OS-neutral (unit-tested everywhere); the crate is
//! used by nanosandbox only under `cfg(windows)`.

mod api;
mod scope;
mod sidecar;

pub use api::{dns_zones_for, ApiClient, DnsRecord, DnsZone, Forward, Protocol};
pub use scope::{Scope, HOST_LOOPBACK, LOCAL_NETWORKS};
pub use sidecar::{Gvproxy, GvproxyConfig};

use std::net::SocketAddr;
use std::path::PathBuf;

/// Guest address gvproxy hands out by DHCP (static lease for the MAC below).
pub const GUEST_IP: std::net::Ipv4Addr = std::net::Ipv4Addr::new(192, 168, 127, 2);
/// Gateway / DNS address inside the guest network.
pub const GATEWAY_IP: std::net::Ipv4Addr = std::net::Ipv4Addr::new(192, 168, 127, 1);
/// MAC address of the guest NIC that gets [`GUEST_IP`] (gvproxy's static lease).
pub const GUEST_MAC: [u8; 6] = [0x5a, 0x94, 0xef, 0xe4, 0x0c, 0xee];

/// Errors from the sidecar and its API.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("gvproxy executable not found: {0}")]
    NotFound(PathBuf),
    #[error("start gvproxy: {0}")]
    Spawn(#[source] std::io::Error),
    /// gvproxy runs, but its sockets did not appear. `last_line` as in
    /// [`Error::Exited`].
    #[error("gvproxy did not create {path} within {secs} s: {}; see {log}", said(.last_line))]
    StartTimeout {
        path: PathBuf,
        secs: u64,
        last_line: String,
        log: PathBuf,
    },
    /// gvproxy ended before its sockets existed. `last_line` is the last line
    /// of its log, empty when it wrote none, or why the log can't be read.
    #[error("gvproxy ended while it started ({}): {}; see {log}", exit_code(.code), said(.last_line))]
    Exited {
        code: Option<i32>,
        last_line: String,
        log: PathBuf,
    },
    #[error("gvproxy API I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("gvproxy API {op} failed: HTTP {status}: {body}")]
    Api {
        op: &'static str,
        status: u16,
        body: String,
    },
    #[error("gvproxy API returned a malformed response: {0}")]
    BadResponse(String),
    #[error("only loopback (127.0.0.1) host addresses may be published, got {0}")]
    NotLoopback(SocketAddr),
    #[error("{0}")]
    Invalid(String),
}

fn exit_code(code: &Option<i32>) -> String {
    match code {
        Some(c) => format!("exit code {c}"),
        None => "no exit code".into(),
    }
}

fn said(last_line: &str) -> &str {
    match last_line {
        "" => "it wrote nothing",
        line => line,
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// The `unix://` URL form gvproxy (Go) accepts for an AF_UNIX path. On
/// Windows, Go wants the drive-relative form: `C:\a\b.sock` → `unix:///a/b.sock`
/// (resolved on the current drive), so the socket must live on the same
/// drive as gvproxy's working directory; [`Gvproxy::start`] sets it.
pub fn unix_url(path: &std::path::Path) -> String {
    let p = path.to_string_lossy();
    let rest = match p.as_bytes() {
        [d, b':', ..] if d.is_ascii_alphabetic() => &p[2..],
        _ => &p[..],
    };
    format!("unix://{}", rest.replace('\\', "/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn unix_url_drops_the_drive_and_uses_slashes() {
        assert_eq!(
            unix_url(Path::new(r"C:\Users\u\AppData\gv\api.sock")),
            "unix:///Users/u/AppData/gv/api.sock"
        );
        assert_eq!(
            unix_url(Path::new("/tmp/x/api.sock")),
            "unix:///tmp/x/api.sock"
        );
    }
}
