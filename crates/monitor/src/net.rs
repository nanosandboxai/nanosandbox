//! Turns the frame copies of libkrun's network tap into `net.*` events.
//!
//! Every byte parsed here was chosen by the guest or by a remote server: all
//! reads are bounds-checked, and tracked state is capped. Only metadata leaves
//! this module: addresses, ports, sizes, DNS names, the TLS server name, and the
//! method, host and path of plain HTTP requests (query values are dropped).

use crate::event::{kind, RawEvent, Source};
use std::collections::{HashMap, VecDeque};
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

const MAGIC: &[u8; 4] = b"KNA1";
/// gvproxy's gateway, which is also the resolver the guest is given.
pub const GATEWAY: Ipv4Addr = Ipv4Addr::new(192, 168, 127, 1);
const GUEST: Ipv4Addr = Ipv4Addr::new(192, 168, 127, 2);

const MAX_FLOWS: usize = 8192;
const MAX_NAMES: usize = 4096;
const MAX_QUERIES: usize = 1024;
/// Bytes of a TCP stream start kept until a server name or request is found.
const MAX_START: usize = 4096;
/// A connection attempt is reported at the latest after this time.
const OPEN_AFTER: Duration = Duration::from_secs(3);
const TCP_IDLE: Duration = Duration::from_secs(300);
const OTHER_IDLE: Duration = Duration::from_secs(60);
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    proto: u8,
    guest_port: u16,
    remote: Ipv4Addr,
    remote_port: u16,
}

struct Flow {
    started: Instant,
    last: Instant,
    inbound: bool,
    opened: bool,
    answered: bool,
    reset: bool,
    fin: [bool; 2],
    /// Frame bytes from and to the guest.
    tx: u64,
    rx: u64,
    start: Vec<u8>,
    /// The stream start was recognised or given up on.
    classified: bool,
    next_seq: Option<u32>,
    sni: Option<String>,
}

pub struct FlowTracker {
    /// Resolvers the sandbox was configured with. Others are "foreign".
    resolvers: Vec<Ipv4Addr>,
    flows: HashMap<Key, Flow>,
    /// Address to name, from answers of `resolvers` only.
    names: HashMap<Ipv4Addr, String>,
    name_order: VecDeque<Ipv4Addr>,
    queries: HashMap<(u16, u16, Ipv4Addr), (String, u16, Instant)>,
    tap_dropped: u64,
    untracked: u64,
}

fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn ip(b: &[u8], at: usize) -> Option<Ipv4Addr> {
    Some(Ipv4Addr::from(be32(b, at)?))
}

fn ev(k: &'static str) -> RawEvent {
    RawEvent::new(Source::Net, k)
}

impl FlowTracker {
    /// `resolvers`: what the sandbox was configured with; the gateway is always
    /// included.
    pub fn new(mut resolvers: Vec<Ipv4Addr>) -> Self {
        resolvers.push(GATEWAY);
        Self {
            resolvers,
            flows: HashMap::new(),
            names: HashMap::new(),
            name_order: VecDeque::new(),
            queries: HashMap::new(),
            tap_dropped: 0,
            untracked: 0,
        }
    }

    /// Feeds one datagram of the tap.
    pub fn datagram(&mut self, d: &[u8], now: Instant, out: &mut Vec<RawEvent>) {
        if d.get(..4) != Some(MAGIC) {
            return;
        }
        let Some(dropped) = d.get(4..12).and_then(|b| b.try_into().ok()) else {
            return;
        };
        let dropped = u64::from_le_bytes(dropped);
        if dropped < self.tap_dropped {
            self.tap_dropped = 0; // the VM was restarted
        }
        if dropped > self.tap_dropped {
            out.push(
                ev(kind::SENSOR_LOST)
                    .field("source", "net")
                    .field("reason", "tap")
                    .field("count", dropped - self.tap_dropped),
            );
            self.tap_dropped = dropped;
        }
        let mut rest = &d[12..];
        while let Some(h) = rest.get(..8) {
            let kept = u16::from_le_bytes([h[2], h[3]]) as usize;
            let len = u32::from_le_bytes([h[4], h[5], h[6], h[7]]);
            let Some(frame) = rest.get(8..8 + kept) else {
                return;
            };
            self.frame(h[0] == 1, frame, len, now, out);
            rest = &rest[8 + kept..];
        }
    }

    fn frame(
        &mut self,
        to_guest: bool,
        f: &[u8],
        len: u32,
        now: Instant,
        out: &mut Vec<RawEvent>,
    ) -> Option<()> {
        if be16(f, 12)? != 0x0800 {
            return None;
        }
        let p = f.get(14..)?;
        let ihl = (*p.first()? & 0x0f) as usize * 4;
        if p[0] >> 4 != 4 || ihl < 20 {
            return None;
        }
        // Later fragments carry no ports; their first one opened the flow.
        if be16(p, 6)? & 0x1fff != 0 {
            return None;
        }
        let proto = *p.get(9)?;
        let (src, dst) = (ip(p, 12)?, ip(p, 16)?);
        let remote = if to_guest { src } else { dst };
        if remote.is_broadcast() || (to_guest && dst != GUEST) {
            return None;
        }
        let l4 = p.get(ihl..)?;
        let (sport, dport) = match proto {
            6 | 17 => (be16(l4, 0)?, be16(l4, 2)?),
            _ => (0, 0),
        };
        // The length in the IP header, not the kept bytes, bounds the payload:
        // short frames are padded.
        let ip_len = be16(p, 2)? as usize;
        let l4 = &l4[..l4.len().min(ip_len.saturating_sub(ihl))];
        let (guest_port, remote_port) = if to_guest {
            (dport, sport)
        } else {
            (sport, dport)
        };
        if proto == 17 && (remote_port == 67 || remote_port == 68) {
            return None; // DHCP with the gateway
        }
        if proto == 17 && remote_port == 53 {
            return self.dns(to_guest, remote, guest_port, l4.get(8..)?, now, out);
        }
        let key = Key {
            proto,
            guest_port,
            remote,
            remote_port,
        };
        let (flags, seq, payload) = if proto == 6 {
            let off = (*l4.get(12)? >> 4) as usize * 4;
            (*l4.get(13)?, be32(l4, 4)?, l4.get(off..).unwrap_or(&[]))
        } else {
            (0, 0, l4.get(8..).unwrap_or(&[]))
        };
        let (syn, ack) = (flags & 0x02 != 0, flags & 0x10 != 0);

        // A new connection can reuse the ports of a finished one.
        if syn && !ack && self.flows.get(&key).is_some_and(|f| f.answered || f.reset) {
            self.close(&key, now, out);
        }
        if !self.flows.contains_key(&key) {
            // The last ACK of a connection that was just reported as closed.
            if proto == 6 && !syn && payload.is_empty() {
                return None;
            }
            if self.flows.len() >= MAX_FLOWS {
                self.untracked += 1;
                return None;
            }
            self.flows.insert(
                key,
                Flow {
                    started: now,
                    last: now,
                    inbound: to_guest,
                    opened: false,
                    answered: false,
                    reset: false,
                    fin: [false; 2],
                    tx: 0,
                    rx: 0,
                    start: Vec::new(),
                    classified: proto != 6 || to_guest,
                    next_seq: None,
                    sni: None,
                },
            );
        }
        let flow = self.flows.get_mut(&key)?;
        flow.last = now;
        if to_guest {
            flow.rx += u64::from(len);
        } else {
            flow.tx += u64::from(len);
        }
        let reset = flags & 0x04 != 0;
        flow.reset |= reset;
        flow.answered |= to_guest != flow.inbound && !reset;
        if flags & 0x01 != 0 {
            flow.fin[to_guest as usize] = true;
        }

        let mut http = None;
        if !flow.classified && !to_guest {
            if syn {
                flow.next_seq = Some(seq.wrapping_add(1));
            } else if !payload.is_empty() && flow.next_seq.is_none_or(|n| n == seq) {
                // In order only: a retransmission must not corrupt the start.
                flow.next_seq = Some(seq.wrapping_add(payload.len() as u32));
                let room = MAX_START - flow.start.len();
                flow.start
                    .extend_from_slice(&payload[..payload.len().min(room)]);
                match classify(&flow.start) {
                    Start::Incomplete if flow.start.len() < MAX_START => {}
                    Start::Tls(name) => {
                        flow.sni = name;
                        flow.classified = true;
                    }
                    Start::Http(h) => {
                        http = Some(h);
                        flow.classified = true;
                    }
                    _ => flow.classified = true,
                }
                if flow.classified {
                    flow.start = Vec::new();
                }
            }
        }
        let done = flow.reset || flow.fin == [true, true];
        let open_now = !flow.opened
            && ((flow.classified && (proto != 6 || flow.inbound || !payload.is_empty())) || done);
        if open_now {
            flow.opened = true;
            out.push(open_event(&key, flow, &self.names));
        }
        if let Some((method, host, path)) = http {
            out.push(
                ev(kind::NET_HTTP)
                    .field("method", method)
                    .field("host", host.unwrap_or_else(|| remote.to_string()))
                    .field("path", path)
                    .field("dst_ip", remote.to_string())
                    .field("dst_port", remote_port),
            );
        }
        if done {
            self.close(&key, now, out);
        }
        Some(())
    }

    fn dns(
        &mut self,
        to_guest: bool,
        server: Ipv4Addr,
        guest_port: u16,
        msg: &[u8],
        now: Instant,
        out: &mut Vec<RawEvent>,
    ) -> Option<()> {
        let id = (be16(msg, 0)?, guest_port, server);
        let (name, after) = dns_name(msg, 12)?;
        let qtype = be16(msg, after)?;
        if !to_guest {
            if self.queries.len() >= MAX_QUERIES {
                self.untracked += 1;
                return None;
            }
            self.queries.insert(id, (name, qtype, now));
            return Some(());
        }
        self.queries.remove(&id)?; // an answer nobody asked for labels nothing
        let rcode = be16(msg, 2)? & 0x0f;
        let mut answers = Vec::new();
        let mut at = after + 4;
        for _ in 0..be16(msg, 6)?.min(64) {
            let Some((_, a)) = dns_name(msg, at) else {
                break;
            };
            let (Some(rtype), Some(len)) = (be16(msg, a), be16(msg, a + 8)) else {
                break;
            };
            let data = a + 10;
            match rtype {
                1 => {
                    let Some(addr) = ip(msg, data) else { break };
                    if self.resolvers.contains(&server) {
                        self.learn(addr, &name);
                    }
                    answers.push(addr.to_string());
                }
                28 => {
                    let Some(b) = msg.get(data..data + 16) else {
                        break;
                    };
                    let b: [u8; 16] = b.try_into().ok()?;
                    answers.push(std::net::Ipv6Addr::from(b).to_string());
                }
                5 => {
                    if let Some((cname, _)) = dns_name(msg, data) {
                        answers.push(cname);
                    }
                }
                _ => {}
            }
            at = data + len as usize;
        }
        out.push(
            dns_event(self.resolvers.contains(&server), server, &name, qtype)
                .field("answers", answers)
                .field(
                    "result",
                    match rcode {
                        0 => "ok",
                        3 => "no_such_name",
                        5 => "refused",
                        _ => "error",
                    },
                ),
        );
        Some(())
    }

    fn learn(&mut self, addr: Ipv4Addr, name: &str) {
        if self.names.insert(addr, name.to_owned()).is_none() {
            self.name_order.push_back(addr);
            if self.name_order.len() > MAX_NAMES {
                if let Some(old) = self.name_order.pop_front() {
                    self.names.remove(&old);
                }
            }
        }
    }

    /// Call about once a second: reports slow connection attempts, unanswered
    /// DNS queries, idle flows and anything that could not be tracked.
    pub fn tick(&mut self, now: Instant, out: &mut Vec<RawEvent>) {
        for (key, f) in &mut self.flows {
            if !f.opened && now.saturating_duration_since(f.started) >= OPEN_AFTER {
                f.opened = true;
                out.push(open_event(key, f, &self.names));
            }
        }
        let idle: Vec<Key> = self
            .flows
            .iter()
            .filter(|(k, f)| {
                let limit = if k.proto == 6 { TCP_IDLE } else { OTHER_IDLE };
                now.saturating_duration_since(f.last) >= limit
            })
            .map(|(k, _)| *k)
            .collect();
        for k in idle {
            self.close(&k, now, out);
        }
        self.queries.retain(|(_, _, server), (name, qtype, at)| {
            let waiting = now.saturating_duration_since(*at) < QUERY_TIMEOUT;
            if !waiting {
                out.push(
                    dns_event(self.resolvers.contains(server), *server, name, *qtype)
                        .field("result", "no_answer"),
                );
            }
            waiting
        });
        if self.untracked > 0 {
            out.push(
                ev(kind::SENSOR_LOST)
                    .field("source", "net")
                    .field("reason", "too_many_flows")
                    .field("count", std::mem::take(&mut self.untracked)),
            );
        }
    }

    /// Reports everything still open.
    pub fn finish(&mut self, now: Instant, out: &mut Vec<RawEvent>) {
        let keys: Vec<Key> = self.flows.keys().copied().collect();
        for k in keys {
            self.close(&k, now, out);
        }
        self.tick(now + QUERY_TIMEOUT, out);
    }

    fn close(&mut self, key: &Key, now: Instant, out: &mut Vec<RawEvent>) {
        let Some(mut f) = self.flows.remove(key) else {
            return;
        };
        if !f.opened {
            f.opened = true;
            out.push(open_event(key, &f, &self.names));
        }
        let result = match (f.answered, f.reset) {
            (false, true) => "refused",
            (false, false) => "no_answer",
            (true, true) => "reset",
            (true, false) => "ok",
        };
        out.push(
            describe(ev(kind::NET_FLOW_CLOSE), key, &f, &self.names)
                .field("result", result)
                .field("bytes_tx", f.tx)
                .field("bytes_rx", f.rx)
                .field(
                    "duration_ms",
                    now.saturating_duration_since(f.started).as_millis() as u64,
                ),
        );
    }
}

fn dns_event(known: bool, server: Ipv4Addr, name: &str, qtype: u16) -> RawEvent {
    let k = if known {
        kind::NET_DNS
    } else {
        kind::NET_DNS_FOREIGN
    };
    let t = match qtype {
        1 => "A".into(),
        5 => "CNAME".into(),
        12 => "PTR".into(),
        15 => "MX".into(),
        16 => "TXT".into(),
        28 => "AAAA".into(),
        33 => "SRV".into(),
        65 => "HTTPS".into(),
        n => format!("TYPE{n}"),
    };
    ev(k)
        .field("name", name)
        .field("type", t)
        .field("server", server.to_string())
}

fn open_event(key: &Key, f: &Flow, names: &HashMap<Ipv4Addr, String>) -> RawEvent {
    let k = if f.inbound {
        kind::NET_LISTEN
    } else {
        kind::NET_FLOW_OPEN
    };
    describe(ev(k), key, f, names)
}

fn describe(e: RawEvent, key: &Key, f: &Flow, names: &HashMap<Ipv4Addr, String>) -> RawEvent {
    let proto = match key.proto {
        1 => "icmp".into(),
        6 => "tcp".into(),
        17 => "udp".into(),
        n => format!("ip{n}"),
    };
    let mut e = e
        .field("proto", proto)
        .field("dst_ip", key.remote.to_string());
    if matches!(key.proto, 6 | 17) {
        e = e
            .field("src_port", key.guest_port)
            .field("dst_port", key.remote_port);
    }
    // The resolver's answer is a fact about the address. The server name is only
    // what the guest wrote into its own request.
    let (name, source) = match (names.get(&key.remote), &f.sni) {
        (Some(n), _) => (Some(n), "dns"),
        (None, Some(s)) => (Some(s), "sni"),
        (None, None) => (None, "none"),
    };
    if let Some(n) = name {
        e = e.field("name", n.as_str());
    }
    if let Some(s) = &f.sni {
        e = e.field("sni", s.as_str());
    }
    e.field("name_source", source)
        .field("dst_scope", scope(key.remote))
}

/// Where an address points, so a sandbox reaching into the local network stands out.
pub fn scope(a: Ipv4Addr) -> &'static str {
    let o = a.octets();
    if a == GATEWAY || (o[0], o[1], o[2]) == (192, 168, 127) {
        "sandbox_network"
    } else if a == Ipv4Addr::new(169, 254, 169, 254) {
        "cloud_metadata"
    } else if a.is_loopback() {
        "loopback"
    } else if a.is_link_local() {
        "link_local"
    } else if a.is_private() || (o[0] == 100 && o[1] & 0xc0 == 64) {
        "private_network"
    } else {
        "internet"
    }
}

/// Reads a possibly compressed name; returns it and the offset after it.
fn dns_name(msg: &[u8], mut at: usize) -> Option<(String, usize)> {
    let mut name = String::new();
    let mut end = None;
    for _ in 0..64 {
        let n = *msg.get(at)? as usize;
        match n & 0xc0 {
            0 if n == 0 => return Some((name, end.unwrap_or(at + 1))),
            0 => {
                let label = msg.get(at + 1..at + 1 + n)?;
                if name.len() + n > 253 {
                    return None;
                }
                if !name.is_empty() {
                    name.push('.');
                }
                name.push_str(&String::from_utf8_lossy(label));
                at += 1 + n;
            }
            0xc0 => {
                let target = (be16(msg, at)? & 0x3fff) as usize;
                end.get_or_insert(at + 2);
                at = target;
            }
            _ => return None,
        }
    }
    None // pointer loop
}

type HttpRequest = (String, Option<String>, String);

enum Start {
    Incomplete,
    Tls(Option<String>),
    Http(HttpRequest),
    Other,
}

const METHODS: [&str; 9] = [
    "GET ", "POST ", "PUT ", "HEAD ", "DELETE ", "OPTIONS ", "PATCH ", "CONNECT ", "TRACE ",
];

fn classify(s: &[u8]) -> Start {
    if s[0] == 0x16 {
        let Some(len) = be16(s, 3) else {
            return Start::Incomplete;
        };
        let end = 5 + len as usize;
        if s.len() < end && s.len() < MAX_START {
            return Start::Incomplete;
        }
        return Start::Tls(client_hello_name(&s[..s.len().min(end)]));
    }
    let head = String::from_utf8_lossy(s);
    if METHODS.iter().any(|m| head.starts_with(m)) {
        if !head.contains("\r\n\r\n") && s.len() < MAX_START {
            return Start::Incomplete;
        }
        let mut lines = head.split("\r\n");
        let mut first = lines.next().unwrap_or_default().split(' ');
        let method = first.next().unwrap_or_default().to_owned();
        let path = drop_query_values(first.next().unwrap_or("/"));
        let host = lines.take_while(|l| !l.is_empty()).find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("host").then(|| v.trim().to_owned())
        });
        return Start::Http((method, host, path));
    }
    if METHODS.iter().any(|m| m.as_bytes().starts_with(s)) {
        return Start::Incomplete;
    }
    Start::Other
}

/// `/a?token=x&b=1` becomes `/a?token=&b=`: names help, values can be secrets.
fn drop_query_values(target: &str) -> String {
    let target = target.split('#').next().unwrap_or_default();
    let Some((path, query)) = target.split_once('?') else {
        return target.to_owned();
    };
    let names: Vec<String> = query
        .split('&')
        .map(|p| match p.split_once('=') {
            Some((k, _)) => format!("{k}="),
            None => String::new(), // a bare value has no name to keep
        })
        .collect();
    format!("{path}?{}", names.join("&"))
}

fn client_hello_name(rec: &[u8]) -> Option<String> {
    let h = rec.get(5..)?;
    if *h.first()? != 1 {
        return None;
    }
    let mut at = 4 + 2 + 32;
    at += 1 + *h.get(at)? as usize; // session id
    at += 2 + be16(h, at)? as usize; // cipher suites
    at += 1 + *h.get(at)? as usize; // compression
    at += 2; // extensions length
    while let (Some(t), Some(len)) = (be16(h, at), be16(h, at + 2)) {
        let body = at + 4;
        if t == 0 {
            let n = be16(h, body + 3)? as usize;
            let name = h.get(body + 5..body + 5 + n)?;
            return (n <= 253).then(|| String::from_utf8_lossy(name).into_owned());
        }
        at = body + len as usize;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Redactor;
    use serde_json::{json, Map, Value};

    const REMOTE: Ipv4Addr = Ipv4Addr::new(93, 184, 216, 34);

    fn packet(to_guest: bool, remote: Ipv4Addr, proto: u8, l4: &[u8]) -> Vec<u8> {
        let mut f = vec![0u8; 12];
        f.extend([8, 0, 0x45, 0]);
        f.extend(((20 + l4.len()) as u16).to_be_bytes());
        f.extend([0, 0, 0, 0, 64, proto, 0, 0]);
        let (s, d) = if to_guest {
            (remote, GUEST)
        } else {
            (GUEST, remote)
        };
        f.extend(s.octets());
        f.extend(d.octets());
        f.extend(l4);
        f
    }

    fn tcp(to_guest: bool, port: u16, flags: u8, seq: u32, data: &[u8]) -> Vec<u8> {
        let (s, d) = if to_guest {
            (port, 40000)
        } else {
            (40000u16, port)
        };
        let mut l = s.to_be_bytes().to_vec();
        l.extend(d.to_be_bytes());
        l.extend(seq.to_be_bytes());
        l.extend([0, 0, 0, 0, 0x50, flags, 0, 0, 0, 0, 0, 0]);
        l.extend(data);
        packet(to_guest, REMOTE, 6, &l)
    }

    fn dns(to_guest: bool, server: Ipv4Addr, name: &str, answer: Option<Ipv4Addr>) -> Vec<u8> {
        let mut m = vec![
            0,
            9,
            0x81,
            0x80,
            0,
            1,
            0,
            answer.is_some() as u8,
            0,
            0,
            0,
            0,
        ];
        for l in name.split('.') {
            m.push(l.len() as u8);
            m.extend(l.as_bytes());
        }
        m.extend([0, 0, 1, 0, 1]);
        if let Some(a) = answer {
            m.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
            m.extend(a.octets());
        }
        let (s, d) = if to_guest {
            (53u16, 5555u16)
        } else {
            (5555, 53)
        };
        let mut l = s.to_be_bytes().to_vec();
        l.extend(d.to_be_bytes());
        l.extend([0, 0, 0, 0]);
        l.extend(m);
        packet(to_guest, server, 17, &l)
    }

    fn hello(name: &str) -> Vec<u8> {
        let mut ext = vec![0, 0];
        ext.extend((name.len() as u16 + 5).to_be_bytes());
        ext.extend((name.len() as u16 + 3).to_be_bytes());
        ext.push(0);
        ext.extend((name.len() as u16).to_be_bytes());
        ext.extend(name.as_bytes());
        let mut h = vec![1, 0, 0, 0, 3, 3];
        h.extend([0; 32]);
        h.extend([0, 0, 2, 0x13, 1, 1, 0]);
        h.extend((ext.len() as u16).to_be_bytes());
        h.extend(ext);
        let mut r = vec![0x16, 3, 1];
        r.extend((h.len() as u16).to_be_bytes());
        r.extend(h);
        r
    }

    fn wrap(dropped: u64, frames: &[(bool, Vec<u8>)]) -> Vec<u8> {
        let mut d = MAGIC.to_vec();
        d.extend(dropped.to_le_bytes());
        for (to_guest, f) in frames {
            d.extend([*to_guest as u8, 0]);
            d.extend((f.len() as u16).to_le_bytes());
            d.extend((f.len() as u32).to_le_bytes());
            d.extend(f);
        }
        d
    }

    struct T(FlowTracker, Instant);
    impl T {
        fn new() -> Self {
            Self(FlowTracker::new(Vec::new()), Instant::now())
        }
        fn feed(&mut self, frames: &[(bool, Vec<u8>)]) -> Vec<(String, Map<String, Value>)> {
            let mut out = Vec::new();
            self.0.datagram(&wrap(0, frames), self.1, &mut out);
            Self::read(out)
        }
        fn after(&mut self, secs: u64) -> Vec<(String, Map<String, Value>)> {
            self.1 += Duration::from_secs(secs);
            let mut out = Vec::new();
            self.0.tick(self.1, &mut out);
            Self::read(out)
        }
        fn read(out: Vec<RawEvent>) -> Vec<(String, Map<String, Value>)> {
            let r = Redactor::with_random_key();
            out.into_iter()
                .map(|e| {
                    let c = r.apply(e).into_inner();
                    (c.kind().to_owned(), c.fields().clone())
                })
                .collect()
        }
    }

    #[test]
    fn https_connection_gets_names_sizes_and_result() {
        let mut t = T::new();
        let e = t.feed(&[
            (false, dns(false, GATEWAY, "example.com", None)),
            (true, dns(true, GATEWAY, "example.com", Some(REMOTE))),
        ]);
        assert_eq!(e[0].0, "net.dns");
        assert_eq!(e[0].1["answers"], json!(["93.184.216.34"]));

        let h = hello("cdn.example.com");
        let (a, b) = h.split_at(40);
        let e = t.feed(&[
            (false, tcp(false, 443, 2, 100, b"")),
            (true, tcp(true, 443, 0x12, 1, b"")),
            (false, tcp(false, 443, 0x10, 101, a)),
            (false, tcp(false, 443, 0x10, 101, a)), // retransmission
            (false, tcp(false, 443, 0x10, 141, b)),
        ]);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].0, "net.flow.open");
        assert_eq!(e[0].1["name"], "example.com");
        assert_eq!(e[0].1["name_source"], "dns");
        assert_eq!(e[0].1["sni"], "cdn.example.com");
        assert_eq!(e[0].1["dst_scope"], "internet");

        let e = t.feed(&[
            (false, tcp(false, 443, 0x11, 200, b"")),
            (true, tcp(true, 443, 0x11, 9, b"")),
            (false, tcp(false, 443, 0x10, 201, b"")),
        ]);
        assert_eq!(e.len(), 1, "the final ACK is not a new connection");
        assert!(t.after(10).is_empty());
        assert_eq!(e[0].0, "net.flow.close");
        assert_eq!(e[0].1["result"], "ok");
        assert!(e[0].1["bytes_tx"].as_u64() > e[0].1["bytes_rx"].as_u64());
    }

    #[test]
    fn refused_and_unanswered_attempts_are_reported() {
        let mut t = T::new();
        let e = t.feed(&[
            (false, tcp(false, 22, 2, 1, b"")),
            (true, tcp(true, 22, 0x14, 0, b"")),
        ]);
        assert_eq!(
            (e[0].0.as_str(), e[1].0.as_str()),
            ("net.flow.open", "net.flow.close")
        );
        assert_eq!(e[1].1["result"], "refused");

        assert!(t.feed(&[(false, tcp(false, 8443, 2, 1, b""))]).is_empty());
        assert_eq!(t.after(4)[0].0, "net.flow.open");
        let e = t.after(400);
        assert_eq!(e[0].1["result"], "no_answer");
    }

    #[test]
    fn http_request_keeps_no_values_and_no_body() {
        let mut t = T::new();
        let e = t.feed(&[
            (false, tcp(false, 80, 2, 0, b"")),
            (
                false,
                tcp(
                    false,
                    80,
                    0x18,
                    1,
                    b"POST /up?id=SECRET1&SECRET2 HTTP/1.1\r\nCookie: SECRET3\r\nhost: a.b\r\n\r\nSECRET4",
                ),
            ),
        ]);
        assert_eq!(e[1].0, "net.http");
        assert_eq!(
            (&e[1].1["method"], &e[1].1["host"]),
            (&json!("POST"), &json!("a.b"))
        );
        assert_eq!(e[1].1["path"], "/up?id=&");
        assert!(!format!("{e:?}").contains("SECRET"));
    }

    #[test]
    fn foreign_resolver_is_flagged_and_cannot_name_flows() {
        let other = Ipv4Addr::new(8, 8, 8, 8);
        let mut t = T::new();
        let e = t.feed(&[
            (false, dns(false, other, "good.example", None)),
            (true, dns(true, other, "good.example", Some(REMOTE))),
            // An answer without a query, pretending to be the gateway.
            (true, dns(true, GATEWAY, "fake.example", Some(REMOTE))),
            (false, tcp(false, 22, 2, 1, b"")),
            (true, tcp(true, 22, 0x14, 0, b"")),
        ]);
        assert_eq!(e[0].0, "net.dns.foreign");
        assert_eq!(e[1].1["name_source"], "none");
        t.feed(&[(false, dns(false, GATEWAY, "slow.example", None))]);
        assert_eq!(t.after(6)[0].1["result"], "no_answer");
    }

    #[test]
    fn inbound_connections_are_listen_events() {
        let mut t = T::new();
        let e = t.feed(&[(true, tcp(true, 50000, 2, 1, b""))]);
        assert_eq!((e.len(), e[0].0.as_str()), (1, "net.listen"));
    }

    #[test]
    fn scopes() {
        for (a, s) in [
            ([169, 254, 169, 254], "cloud_metadata"),
            ([192, 168, 1, 10], "private_network"),
            ([100, 64, 0, 1], "private_network"),
            ([192, 168, 127, 254], "sandbox_network"),
            ([1, 1, 1, 1], "internet"),
        ] {
            assert_eq!(scope(Ipv4Addr::from(a)), s);
        }
    }

    #[test]
    fn lost_records_are_reported_once() {
        let mut t = FlowTracker::new(Vec::new());
        let mut out = Vec::new();
        for d in [5, 5, 7] {
            t.datagram(&wrap(d, &[]), Instant::now(), &mut out);
        }
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn flow_table_is_capped() {
        let mut t = FlowTracker::new(Vec::new());
        let now = Instant::now();
        let mut out = Vec::new();
        for i in 0..MAX_FLOWS as u32 + 10 {
            let mut f = tcp(false, 443, 2, 1, b"");
            f[30..34].copy_from_slice(&(0x0b00_0000 + i).to_be_bytes());
            t.datagram(&wrap(0, &[(false, f)]), now, &mut out);
        }
        assert_eq!(t.flows.len(), MAX_FLOWS);
        t.tick(now, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind(), kind::SENSOR_LOST);
    }

    #[test]
    fn damaged_input_never_panics() {
        let seeds = [
            tcp(false, 443, 2, 0, b""),
            tcp(false, 443, 0x18, 1, &hello("example.com")),
            tcp(false, 80, 0x18, 1, b"GET /?a=b HTTP/1.1\r\nHost: x\r\n\r\n"),
            dns(false, GATEWAY, "example.com", None),
            dns(true, GATEWAY, "example.com", Some(REMOTE)),
        ];
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as usize
        };
        let mut t = FlowTracker::new(Vec::new());
        let mut out = Vec::new();
        for i in 0..60_000 {
            let mut f = seeds[i % seeds.len()].clone();
            for _ in 0..rnd() % 6 {
                let at = rnd() % f.len();
                f[at] = rnd() as u8;
            }
            f.truncate(rnd() % (f.len() + 1));
            let mut d = wrap(0, &[(rnd() % 2 == 0, f)]);
            if i % 7 == 0 {
                d.truncate(rnd() % (d.len() + 1));
            }
            t.datagram(&d, Instant::now(), &mut out);
            out.clear();
        }
        t.finish(Instant::now(), &mut out);
    }
}
