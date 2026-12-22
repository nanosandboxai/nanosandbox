//! `exec-agent monitor <port> [ready-fd]`: the guest audit relay
//! (activity-monitoring design §6.7).
//!
//! Started as root by init before the workload (`KRUN_MONITOR`), it
//! 1. dials the host on vsock `port` and waits for the host's Ack (the host
//!    accepts exactly one relay connection per boot);
//! 2. registers as the audit daemon (failure mode printk, `backlog_wait_time`
//!    0 so a stalled relay never makes syscalls sleep), loads rule set v1
//!    (`audit_rules`) and locks audit until reboot;
//! 3. writes one byte to `ready-fd`, so init starts the workload only now;
//! 4. forwards every kernel audit record, unparsed, and a heartbeat with the
//!    kernel's audit status every 2 s.
//!
//! It is never restarted: if it dies the host records `sensor.dead`.
//! Setup failures are reported to the host as Error frames and the relay
//! keeps forwarding whatever the kernel sends.

#![cfg(target_os = "linux")]

use crate::vsock::VsockStream;
use exec_agent::audit_rules::{self as rules, Arch, Status};
use nanosb_protocol::activity_relay::{self as wire, AuditStatus, Frame, Kind};
use std::io::{self, Read, Write};
use std::os::fd::RawFd;
use std::time::{Duration, Instant};

const NETLINK_AUDIT: i32 = 9;

struct Netlink {
    fd: RawFd,
    seq: u32,
}

impl Netlink {
    fn open() -> Result<Self, String> {
        let fd = unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_RAW | libc::SOCK_CLOEXEC,
                NETLINK_AUDIT,
            )
        };
        if fd < 0 {
            return Err(format!(
                "socket(NETLINK_AUDIT): {}",
                io::Error::last_os_error()
            ));
        }
        // A large receive buffer: records arrive in bursts (a build's execs).
        let size: libc::c_int = 4 << 20;
        unsafe {
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_RCVBUFFORCE,
                &size as *const libc::c_int as *const libc::c_void,
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
        Ok(Self { fd, seq: 0 })
    }

    fn send(&mut self, msg_type: u16, payload: &[u8]) -> Result<u32, String> {
        self.seq += 1;
        let msg = rules::nlmsg(msg_type, rules::NLM_F_REQUEST_ACK, self.seq, payload);
        let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
        let n = unsafe {
            libc::sendto(
                self.fd,
                msg.as_ptr() as *const libc::c_void,
                msg.len(),
                0,
                &addr as *const libc::sockaddr_nl as *const libc::sockaddr,
                std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
            )
        };
        if n < 0 {
            return Err(format!("netlink send: {}", io::Error::last_os_error()));
        }
        Ok(self.seq)
    }

    /// One datagram, waiting at most `timeout`. `Ok(None)` on timeout.
    fn recv(&self, buf: &mut [u8], timeout: Duration) -> Result<Option<usize>, String> {
        let mut pfd = libc::pollfd {
            fd: self.fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let r = unsafe { libc::poll(&mut pfd, 1, timeout.as_millis() as libc::c_int) };
        if r < 0 {
            let e = io::Error::last_os_error();
            return if e.kind() == io::ErrorKind::Interrupted {
                Ok(None)
            } else {
                Err(format!("poll: {e}"))
            };
        }
        if r == 0 {
            return Ok(None);
        }
        let n = unsafe { libc::recv(self.fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len(), 0) };
        if n < 0 {
            let e = io::Error::last_os_error();
            // ENOBUFS: the socket overflowed; the kernel's `lost` counter and
            // the heartbeat report it. Keep reading.
            if e.raw_os_error() == Some(libc::ENOBUFS) || e.kind() == io::ErrorKind::Interrupted {
                return Ok(Some(0));
            }
            return Err(format!("netlink recv: {e}"));
        }
        Ok(Some(n as usize))
    }

    /// Send a request and wait for its ACK; forwards any records that arrive
    /// meanwhile through `on_record`.
    fn request(
        &mut self,
        msg_type: u16,
        payload: &[u8],
        mut on_record: impl FnMut(u16, &[u8]),
    ) -> Result<(), String> {
        let seq = self.send(msg_type, payload)?;
        let mut buf = vec![0u8; 16 * 1024];
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let Some(n) = self.recv(&mut buf, Duration::from_millis(500))? else {
                continue;
            };
            for (t, body) in rules::parse_nlmsgs(&buf[..n]) {
                if t == rules::NLMSG_ERROR {
                    let ack_seq = rules::nlmsg_ack_seq(body);
                    if ack_seq == Some(seq) || ack_seq.is_none() {
                        return match rules::nlmsg_errno(body) {
                            Some(0) | None => Ok(()),
                            Some(e) => Err(format!("audit request {msg_type}: errno {e}")),
                        };
                    }
                } else if t >= 1100 {
                    on_record(t, body);
                }
            }
        }
        Err(format!("audit request {msg_type}: no answer"))
    }
}

impl Netlink {
    /// The kernel's audit status (`AUDIT_GET`).
    fn status(&mut self) -> Option<Status> {
        self.send(rules::AUDIT_GET, &[]).ok()?;
        let mut buf = vec![0u8; 16 * 1024];
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let Ok(Some(n)) = self.recv(&mut buf, Duration::from_millis(200)) else {
                continue;
            };
            for (t, body) in rules::parse_nlmsgs(&buf[..n]) {
                if t == rules::AUDIT_GET {
                    return Status::decode(body);
                }
            }
        }
        None
    }
}

impl Drop for Netlink {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}

fn status_of(s: &Status, rules_loaded: u32) -> AuditStatus {
    AuditStatus {
        enabled: s.enabled,
        failure: s.failure,
        lost: s.lost,
        backlog: s.backlog,
        backlog_limit: s.backlog_limit,
        backlog_wait_time: s.backlog_wait_time,
        rules: rules_loaded,
    }
}

pub fn main(args: &[String]) -> ! {
    let port: u32 = args
        .first()
        .and_then(|p| p.parse().ok())
        .unwrap_or(wire::PORT);
    let ready: Option<RawFd> = args.get(1).and_then(|f| f.parse().ok());
    let code = match run(port, ready) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("exec-agent monitor: {e}");
            1
        }
    };
    std::process::exit(code)
}

fn signal_ready(ready: Option<RawFd>) {
    if let Some(fd) = ready {
        unsafe {
            libc::write(fd, b"1".as_ptr() as *const libc::c_void, 1);
            libc::close(fd);
        }
    }
}

fn run(port: u32, ready: Option<RawFd>) -> Result<(), String> {
    // Never the OOM killer's choice.
    let _ = std::fs::write("/proc/self/oom_score_adj", "-1000");
    let arch = Arch::current().ok_or("unsupported architecture")?;

    let mut host = match VsockStream::connect_host(port) {
        Ok(h) => h,
        Err(e) => {
            // No host collector: let the workload start; the host reports
            // coverage.missing for proc.
            signal_ready(ready);
            return Err(e);
        }
    };
    let hello = serde_json::to_vec(&wire::Hello {
        v: 1,
        arch: arch.name().into(),
        pid: Some(std::process::id()),
        abi: None,
    })
    .unwrap_or_default();
    host.write_all(&wire::encode(Kind::Hello, &hello))
        .map_err(|e| e.to_string())?;
    host.set_read_timeout(10)?;
    let mut dec = wire::Decoder::new();
    let mut b = [0u8; 64];
    loop {
        let n = host
            .read(&mut b)
            .map_err(|e| format!("waiting for the host: {e}"))?;
        if n == 0 {
            signal_ready(ready);
            return Err("host closed the relay connection (not accepted)".into());
        }
        dec.push(&b[..n]);
        if let Ok(Some(Frame::Ack)) = dec.next_frame() {
            break;
        }
    }

    let mut frame: u64 = 0;
    let mut out: Vec<u8> = Vec::new();
    let mut nl = Netlink::open()?;
    let mut loaded = 0u32;
    let queue = |t: u16, body: &[u8], frame: &mut u64, out: &mut Vec<u8>| {
        *frame += 1;
        out.extend(wire::record(*frame, t, trim_nul(body)));
    };
    let setup_err =
        |msg: String, out: &mut Vec<u8>| out.extend(wire::encode(Kind::Error, msg.as_bytes()));

    // Disk mode: init's root is the boot disk, and `exec-agent boot` switches
    // into the image's root afterwards. Watch paths would resolve in the wrong
    // root, so boot adds them and locks (`finalize_after_root_switch`); only
    // trusted root code runs until then.
    let defer = std::env::current_exe()
        .map(|p| p == std::path::Path::new(DISK_MODE_AGENT))
        .unwrap_or(false);
    let pid = std::process::id();
    let mut pending: Vec<(u16, Vec<u8>)> = Vec::new();
    if let Err(e) = nl.request(rules::AUDIT_SET, &Status::register(pid).encode(), |t, b| {
        pending.push((t, b.to_vec()))
    }) {
        setup_err(format!("register as audit daemon: {e}"), &mut out);
    }
    let rule_list = if defer {
        rules::syscall_rules(arch)
    } else {
        rules::rule_set(arch)
    };
    for r in rule_list {
        match nl.request(rules::AUDIT_ADD_RULE, &r.encode(), |t, b| {
            pending.push((t, b.to_vec()))
        }) {
            Ok(()) => loaded += 1,
            // EEXIST: already loaded (cannot happen on a fresh boot).
            Err(e) => setup_err(format!("add rule: {e}"), &mut out),
        }
    }
    if !defer {
        if let Err(e) = nl.request(rules::AUDIT_SET, &Status::lock().encode(), |t, b| {
            pending.push((t, b.to_vec()))
        }) {
            setup_err(format!("lock audit: {e}"), &mut out);
        }
    }
    for (t, b) in pending.drain(..) {
        queue(t, &b, &mut frame, &mut out);
    }
    host.write_all(&out).map_err(|e| e.to_string())?;
    out.clear();
    signal_ready(ready);

    let mut buf = vec![0u8; 64 * 1024];
    let beat = Duration::from_secs(wire::HEARTBEAT_SECS);
    let mut last_beat = Instant::now() - beat;
    loop {
        if last_beat.elapsed() >= beat {
            last_beat = Instant::now();
            let _ = nl.send(rules::AUDIT_GET, &[]);
        }
        let wait = beat
            .saturating_sub(last_beat.elapsed())
            .max(Duration::from_millis(50));
        if let Some(n) = nl.recv(&mut buf, wait)? {
            for (t, body) in rules::parse_nlmsgs(&buf[..n]) {
                match t {
                    rules::AUDIT_GET => {
                        if let Some(s) = Status::decode(body) {
                            frame += 1;
                            out.extend(wire::heartbeat(frame, &status_of(&s, loaded)));
                        }
                    }
                    rules::NLMSG_ERROR => {}
                    t if t >= 1100 => queue(t, body, &mut frame, &mut out),
                    _ => {}
                }
            }
        }
        if !out.is_empty() {
            // The host is gone: relay death is terminal (design §6.7).
            host.write_all(&out)
                .map_err(|e| format!("host write: {e}"))?;
            out.clear();
        }
    }
}

/// Where the exec agent runs from in disk mode (`runtime::disk_boot::GUEST_AGENT`).
const DISK_MODE_AGENT: &str = "/.nanosb/exec-agent";

/// Disk mode, called by `exec-agent boot` in the image's root and before the
/// workload exists: add the directory watches (their paths now resolve in the
/// right root) and lock audit. A no-op unless the relay registered and left
/// audit enabled but unlocked (no monitoring: audit stays off).
pub fn finalize_after_root_switch() {
    let Some(arch) = Arch::current() else { return };
    let Ok(mut nl) = Netlink::open() else { return };
    match nl.status() {
        Some(s) if s.enabled == 1 => {}
        _ => return,
    }
    for r in rules::watch_rules(arch) {
        let _ = nl.request(rules::AUDIT_ADD_RULE, &r.encode(), |_, _| {});
    }
    let _ = nl.request(rules::AUDIT_SET, &Status::lock().encode(), |_, _| {});
}

fn trim_nul(b: &[u8]) -> &[u8] {
    let end = b.iter().rposition(|&c| c != 0).map_or(0, |i| i + 1);
    &b[..end]
}
