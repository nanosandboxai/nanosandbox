//! Client for gvproxy's HTTP API over its AF_UNIX `-listen` socket: the
//! forwarder (`/services/forwarder/{all,expose,unexpose}`) and the DNS
//! server's zones (`/services/dns/add`).

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{Error, Result, GUEST_IP};

#[cfg(unix)]
type Stream = std::os::unix::net::UnixStream;
#[cfg(windows)]
type Stream = uds_windows::UnixStream;

const API_TIMEOUT: Duration = Duration::from_secs(10);
/// Upper bound on a response we accept (the forward list is tiny).
const MAX_RESPONSE: u64 = 1 << 20;

/// Transport of a published port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Tcp,
    Udp,
}

/// One active port forward as gvproxy reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Forward {
    pub local: String,
    pub remote: String,
    pub protocol: String,
}

#[derive(Serialize)]
struct ExposeRequest<'a> {
    local: &'a str,
    remote: &'a str,
    protocol: Protocol,
}

#[derive(Serialize)]
struct UnexposeRequest<'a> {
    local: &'a str,
    protocol: Protocol,
}

/// A name gvproxy's DNS server answers inside a zone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DnsRecord {
    pub name: String,
    pub ip: Ipv4Addr,
}

/// A DNS zone served by gvproxy (`types.Zone`): `name` is fully qualified
/// (ends with `.`); a query for `<record>.<name>` gets the record's address,
/// any other name in the zone gets `default_ip` (or NXDOMAIN without one).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DnsZone {
    pub name: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub records: Vec<DnsRecord>,
    #[serde(rename = "defaultIP", skip_serializing_if = "Option::is_none")]
    pub default_ip: Option<Ipv4Addr>,
}

/// Zones that make each `name` (and every name below it) resolve to its
/// address: a zone for `name` itself with a default address (the names below
/// it) and a record in the parent zone (the name itself; gvproxy matches a
/// zone by suffix, so a zone never answers its own apex). A single-label name
/// has no parent zone and only gets the first.
pub fn dns_zones_for<'a>(names: impl IntoIterator<Item = (&'a str, Ipv4Addr)>) -> Vec<DnsZone> {
    let mut zones: Vec<DnsZone> = Vec::new();
    let mut add =
        |zone: String, record: Option<DnsRecord>, default_ip: Option<Ipv4Addr>| match zones
            .iter_mut()
            .find(|z| z.name.eq_ignore_ascii_case(&zone))
        {
            Some(z) => {
                z.records.extend(record);
                if default_ip.is_some() {
                    z.default_ip = default_ip;
                }
            }
            None => zones.push(DnsZone {
                name: zone,
                records: record.into_iter().collect(),
                default_ip,
            }),
        };
    for (name, ip) in names {
        let name = name.trim_end_matches('.').to_ascii_lowercase();
        if name.is_empty() {
            continue;
        }
        add(format!("{name}."), None, Some(ip));
        if let Some((label, parent)) = name.split_once('.') {
            add(
                format!("{parent}."),
                Some(DnsRecord {
                    name: label.to_string(),
                    ip,
                }),
                None,
            );
        }
    }
    zones
}

/// Client for one gvproxy API socket.
#[derive(Debug, Clone)]
pub struct ApiClient {
    socket: PathBuf,
}

impl ApiClient {
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
        }
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Publish `guest_port` of the guest on `host` (must be 127.0.0.1).
    pub fn expose(&self, host: SocketAddr, guest_port: u16, protocol: Protocol) -> Result<()> {
        let local = loopback(host)?.to_string();
        let remote = SocketAddrV4::new(GUEST_IP, guest_port).to_string();
        let body = serde_json::to_vec(&ExposeRequest {
            local: &local,
            remote: &remote,
            protocol,
        })
        .map_err(|e| Error::Invalid(e.to_string()))?;
        self.call("expose", "POST", "/services/forwarder/expose", &body)
            .map(drop)
    }

    /// Remove the forward listening on `host`.
    pub fn unexpose(&self, host: SocketAddr, protocol: Protocol) -> Result<()> {
        let local = loopback(host)?.to_string();
        let body = serde_json::to_vec(&UnexposeRequest {
            local: &local,
            protocol,
        })
        .map_err(|e| Error::Invalid(e.to_string()))?;
        self.call("unexpose", "POST", "/services/forwarder/unexpose", &body)
            .map(drop)
    }

    /// Add (or replace) a zone in gvproxy's DNS server.
    pub fn add_dns_zone(&self, zone: &DnsZone) -> Result<()> {
        let body = serde_json::to_vec(zone).map_err(|e| Error::Invalid(e.to_string()))?;
        self.call("dns add", "POST", "/services/dns/add", &body)
            .map(drop)
    }

    /// Active forwards.
    pub fn forwards(&self) -> Result<Vec<Forward>> {
        let body = self.call("list", "GET", "/services/forwarder/all", &[])?;
        serde_json::from_slice(&body).map_err(|e| Error::BadResponse(e.to_string()))
    }

    fn call(&self, op: &'static str, method: &str, path: &str, body: &[u8]) -> Result<Vec<u8>> {
        let mut s = Stream::connect(&self.socket)?;
        s.set_read_timeout(Some(API_TIMEOUT))?;
        s.set_write_timeout(Some(API_TIMEOUT))?;
        s.write_all(&request(method, path, body))?;
        let raw = read_response(&mut s)?;
        let (status, body) = parse_response(&raw)?;
        if status != 200 {
            return Err(Error::Api {
                op,
                status,
                body: String::from_utf8_lossy(&body).trim().to_string(),
            });
        }
        Ok(body)
    }
}

/// Only 127.0.0.1 may be published (no LAN exposure, no firewall prompt).
fn loopback(host: SocketAddr) -> Result<SocketAddr> {
    match host {
        SocketAddr::V4(v4) if v4.ip().is_loopback() && host.port() != 0 => Ok(host),
        SocketAddr::V4(v4) if v4.ip().is_loopback() => {
            Err(Error::Invalid("host port 0: pick a port first".into()))
        }
        _ => Err(Error::NotLoopback(host)),
    }
}

/// An HTTP/1.0 request (the server closes the connection after replying).
fn request(method: &str, path: &str, body: &[u8]) -> Vec<u8> {
    let mut r = format!("{method} {path} HTTP/1.0\r\nHost: gvproxy\r\n");
    if !body.is_empty() {
        r.push_str("Content-Type: application/json\r\n");
    }
    r.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    let mut out = r.into_bytes();
    out.extend_from_slice(body);
    out
}

/// Status code and body of a raw HTTP/1.x response.
/// Read one HTTP response: until its `Content-Length` body is complete, or
/// until EOF when it has none. Reads in large chunks.
///
/// Waiting for EOF alone is not enough on Windows: an AF_UNIX socket whose
/// peer wrote the reply and closed can, rarely, never report EOF to a reader
/// that took the reply in several small reads (`read_to_end` probes with 32
/// bytes first), and the call then hung until the read timeout (seen about
/// once in 600 calls on the test VM).
fn read_response(s: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let mut raw = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let k = s.read(&mut chunk)?;
        if k == 0 {
            return Ok(raw);
        }
        raw.extend_from_slice(&chunk[..k]);
        if raw.len() as u64 > MAX_RESPONSE {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("response larger than {MAX_RESPONSE} bytes"),
            ));
        }
        if response_complete(&raw) {
            return Ok(raw);
        }
    }
}

/// Whether `raw` holds a whole response with a `Content-Length` header.
fn response_complete(raw: &[u8]) -> bool {
    let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return false;
    };
    let head = String::from_utf8_lossy(&raw[..split]);
    let len = head.lines().skip(1).find_map(|l| {
        let (name, value) = l.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case("content-length")
            .then(|| value.trim().parse::<usize>().ok())
            .flatten()
    });
    len.is_some_and(|n| raw.len() >= split + 4 + n)
}

fn parse_response(raw: &[u8]) -> Result<(u16, Vec<u8>)> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| Error::BadResponse(format!("no header end in {} bytes", raw.len())))?;
    let head = std::str::from_utf8(&raw[..split])
        .map_err(|_| Error::BadResponse("non-UTF-8 header".into()))?;
    let status_line = head.lines().next().unwrap_or("");
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or("");
    let status = parts
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|_| version.starts_with("HTTP/1."))
        .ok_or_else(|| Error::BadResponse(format!("bad status line {status_line:?}")))?;
    Ok((status, raw[split + 4..].to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Yields its bytes in small pieces and then blocks (an error here),
    /// like a socket whose EOF never arrives.
    struct NoEof {
        data: Vec<u8>,
        pos: usize,
    }

    impl Read for NoEof {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.pos == self.data.len() {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            let n = buf.len().min(7).min(self.data.len() - self.pos);
            buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    #[test]
    fn a_response_with_content_length_needs_no_eof() {
        let reply =
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\ncontent-length: 2\r\n\r\n[]";
        let mut r = NoEof {
            data: reply.to_vec(),
            pos: 0,
        };
        assert_eq!(read_response(&mut r).unwrap(), reply);
        // Without a length the reply ends at EOF only.
        let mut r = NoEof {
            data: b"HTTP/1.1 500 Internal Server Error\r\n\r\nport busy\n".to_vec(),
            pos: 0,
        };
        assert!(read_response(&mut r).is_err());
        let mut eof: &[u8] = b"HTTP/1.1 500 x\r\n\r\nport busy\n";
        assert_eq!(
            read_response(&mut eof).unwrap(),
            b"HTTP/1.1 500 x\r\n\r\nport busy\n"
        );
    }

    #[test]
    fn dns_zones_cover_the_name_and_below() {
        let ip = Ipv4Addr::new(10, 0, 0, 7);
        let other = Ipv4Addr::new(10, 0, 0, 8);
        let z = dns_zones_for([
            ("db.internal", ip),
            ("cache.internal.", other),
            ("solo", ip),
        ]);
        assert_eq!(z.len(), 4);
        assert_eq!(z[0].name, "db.internal.");
        assert_eq!(z[0].default_ip, Some(ip));
        assert_eq!(z[1].name, "internal.");
        assert_eq!(
            z[1].records,
            [
                DnsRecord {
                    name: "db".into(),
                    ip
                },
                DnsRecord {
                    name: "cache".into(),
                    ip: other
                }
            ]
        );
        assert_eq!(z[1].default_ip, None);
        assert_eq!(z[3].name, "solo.");
        let json = serde_json::to_string(&z[0]).unwrap();
        assert_eq!(json, r#"{"name":"db.internal.","defaultIP":"10.0.0.7"}"#);
        let json = serde_json::to_string(&z[1]).unwrap();
        assert!(
            json.contains(r#""records":[{"name":"db","ip":"10.0.0.7"}"#),
            "{json}"
        );
    }

    #[test]
    fn request_has_length_and_json_type() {
        let r = String::from_utf8(request("POST", "/x", b"{}")).unwrap();
        assert!(r.starts_with("POST /x HTTP/1.0\r\n"));
        assert!(r.contains("Content-Type: application/json\r\n"));
        assert!(r.ends_with("Content-Length: 2\r\n\r\n{}"));
        let g = String::from_utf8(request("GET", "/y", b"")).unwrap();
        assert!(!g.contains("Content-Type"));
        assert!(g.ends_with("Content-Length: 0\r\n\r\n"));
    }

    #[test]
    fn parses_status_and_body() {
        let (s, b) = parse_response(b"HTTP/1.1 200 OK\r\nA: b\r\n\r\n[1]").unwrap();
        assert_eq!((s, b.as_slice()), (200, &b"[1]"[..]));
        let (s, _) = parse_response(b"HTTP/1.0 500 Internal\r\n\r\nboom").unwrap();
        assert_eq!(s, 500);
        assert!(parse_response(b"garbage").is_err());
        assert!(parse_response(b"SPDY 200\r\n\r\n").is_err());
    }

    #[test]
    fn only_loopback_with_a_port_is_accepted() {
        assert!(loopback("127.0.0.1:8080".parse().unwrap()).is_ok());
        assert!(matches!(
            loopback("0.0.0.0:8080".parse().unwrap()),
            Err(Error::NotLoopback(_))
        ));
        assert!(matches!(
            loopback("192.168.1.5:8080".parse().unwrap()),
            Err(Error::NotLoopback(_))
        ));
        assert!(matches!(
            loopback("[::1]:8080".parse().unwrap()),
            Err(Error::NotLoopback(_))
        ));
        assert!(matches!(
            loopback("127.0.0.1:0".parse().unwrap()),
            Err(Error::Invalid(_))
        ));
    }

    #[test]
    fn expose_body_matches_gvproxy_types() {
        let v = serde_json::to_value(ExposeRequest {
            local: "127.0.0.1:1",
            remote: "192.168.127.2:2",
            protocol: Protocol::Tcp,
        })
        .unwrap();
        assert_eq!(
            v,
            serde_json::json!({"local":"127.0.0.1:1","remote":"192.168.127.2:2","protocol":"tcp"})
        );
    }
}
