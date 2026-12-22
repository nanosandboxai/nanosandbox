//! Kernel-sensor records from the guest relay into `proc.*` / `fs.local.*`
//! events (eBPF kernel-sensor design §4.2–4.3). It replaced the removed
//! audit sensor's text parser and keeps its events and fields, plus `denied`
//! on `proc.tamper`.
//!
//! Each record is one fixed-layout binary struct of `ksensor-common`
//! (layouts documented there), forwarded unchanged by the relay. Everything
//! here runs on the host on bytes a compromised guest could control, so it
//! reads every field with explicit little-endian reads at fixed offsets,
//! accepts only the exact record size, validates every length, flag and
//! operation, and never panics (fuzz target `ksensor_records`).
//!
//! Signals that the sensor is degraded become `sensor.lost` (`source:
//! proc`): processes the exe map had no room for (`reason: "exe map
//! full"`, at [`KsensorParser::flush`]) and the kernel's watched-mount table
//! overflow record (`reason: "watched-mount table full"`, before its
//! `proc.tamper` event). The relay's heartbeat `lost` count is turned into
//! `sensor.lost` by the collector ([`crate::Health::lost`]).
//!
//! Every event is guest-asserted (`origin: guest`). There is no
//! `integrity: degraded` marking: guest root can no longer blind the sensor
//! or forge its records (design §4.3).
//!
//! A record that is not valid (unknown kind, wrong size, bad contents) is
//! counted and reported as `sensor.spoof` (`source: proc`): the first one of
//! each reason at once, later ones summed until the next [`KsensorParser::flush`].

use crate::event::{kind as ev, RawEvent, Source};
use ksensor_common::{self as abi, flags, kind, op};
use serde_json::Value;
use std::collections::HashMap;
use std::mem::offset_of;

/// The record ABI this parser reads (the relay's hello v2 must carry it).
pub const ABI_VERSION: u16 = abi::ABI_VERSION;

/// Processes whose executable is remembered at most (for events of later
/// records of the same process; entries leave on `Exit`).
const MAX_PROCS: usize = 65_536;

/// The guest architecture (from the relay hello).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Aarch64,
}

impl Arch {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "x86_64" => Some(Self::X86_64),
            "aarch64" => Some(Self::Aarch64),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
        }
    }
}

const MALFORMED: &str = "malformed record";
const UNKNOWN: &str = "unknown record kind";

/// Little-endian field reads; `None` past the end (never a panic).
struct Rd<'a>(&'a [u8]);

impl Rd<'_> {
    fn arr<const N: usize>(&self, off: usize) -> Option<[u8; N]> {
        self.0.get(off..off.checked_add(N)?)?.try_into().ok()
    }
    fn u16(&self, off: usize) -> Option<u16> {
        self.arr(off).map(u16::from_le_bytes)
    }
    fn u32(&self, off: usize) -> Option<u32> {
        self.arr(off).map(u32::from_le_bytes)
    }
    fn u64(&self, off: usize) -> Option<u64> {
        self.arr(off).map(u64::from_le_bytes)
    }
    fn i64(&self, off: usize) -> Option<i64> {
        self.arr(off).map(i64::from_le_bytes)
    }
    /// `len` bytes of the `cap`-byte field at `off`; `None` if `len > cap`.
    fn bytes(&self, off: usize, cap: usize, len: u16) -> Option<&[u8]> {
        let len = usize::from(len);
        if len > cap {
            return None;
        }
        self.0.get(off..off.checked_add(len)?)
    }
    fn text(&self, off: usize, cap: usize, len: u16) -> Option<String> {
        self.bytes(off, cap, len)
            .map(|b| String::from_utf8_lossy(b).into_owned())
    }
    /// A NUL-padded `comm`.
    fn comm(&self, off: usize) -> Option<String> {
        let b = self.0.get(off..off + abi::COMM_LEN)?;
        let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        Some(String::from_utf8_lossy(&b[..n]).into_owned())
    }
}

/// The common header, checked.
struct Hdr {
    kind: u16,
    flags: u16,
    tgid: u32,
    ppid: u32,
    uid: u32,
    euid: u32,
    result: i64,
}

fn header(r: &Rd) -> Option<Hdr> {
    use abi::RecordHeader as H;
    let h = Hdr {
        kind: r.u16(offset_of!(H, kind))?,
        flags: r.u16(offset_of!(H, flags))?,
        tgid: r.u32(offset_of!(H, tgid))?,
        ppid: r.u32(offset_of!(H, ppid))?,
        uid: r.u32(offset_of!(H, uid))?,
        euid: r.u32(offset_of!(H, euid))?,
        result: r.i64(offset_of!(H, result))?,
    };
    // `pid` and `ktime_ns` are not used by any event; still part of the size.
    r.u32(offset_of!(H, pid))?;
    r.u64(offset_of!(H, ktime_ns))?;
    let result_ok = h.result != abi::RESULT_PENDING && h.result >= abi::MIN_ERRNO_RESULT;
    (h.flags & !flags::ALL == 0 && result_ok).then_some(h)
}

/// The event kind of operation `o` in a record of kind `k`.
pub(crate) fn event_kind(k: u16, o: u16) -> Option<&'static str> {
    if !abi::op_allowed(k, o) {
        return None;
    }
    Some(match k {
        kind::EXEC => ev::PROC_EXEC,
        kind::CONNECT | kind::BIND | kind::ACCEPT => ev::PROC_CONNECT,
        kind::PRIV => ev::PROC_PRIV,
        kind::NS if matches!(o, op::UNSHARE | op::SETNS) => ev::PROC_PRIV,
        kind::NS | kind::TAMPER | kind::MEMFD | kind::CHROOT | kind::REBOOT => ev::PROC_TAMPER,
        kind::FILE_CHANGE => match o {
            op::UNLINK | op::UNLINKAT => ev::FS_LOCAL_UNLINK,
            op::RENAME | op::RENAMEAT | op::RENAMEAT2 => ev::FS_LOCAL_RENAME,
            _ => ev::FS_LOCAL_WRITE,
        },
        _ => return None,
    })
}

/// Turns kernel-sensor records into activity events.
pub struct KsensorParser {
    arch: Arch,
    relay_tgid: Option<u32>,
    /// tgid → executable, from exec records, inherited through fork.
    exe: HashMap<u32, String>,
    /// sensor.spoof reasons seen since the last flush: (count, last type).
    spoof: Vec<(&'static str, u64, u16)>,
    /// Records rejected for their size or contents.
    pub malformed: u64,
    /// Records of a kind this host does not know.
    pub unknown: u64,
    /// Fork records (no event of their own).
    pub forks: u64,
    /// Processes not remembered because the exe map was full.
    pub exe_dropped: u64,
    /// `exe_dropped` already reported.
    exe_dropped_reported: u64,
    max_procs: usize,
}

impl KsensorParser {
    /// `arch`: from the relay hello. `relay_tgid`: the relay's process id;
    /// its own records are dropped.
    pub fn new(arch: Arch, relay_tgid: Option<u32>) -> Self {
        Self {
            arch,
            relay_tgid,
            exe: HashMap::new(),
            spoof: Vec::new(),
            malformed: 0,
            unknown: 0,
            forks: 0,
            exe_dropped: 0,
            exe_dropped_reported: 0,
            max_procs: MAX_PROCS,
        }
    }

    pub fn arch(&self) -> Arch {
        self.arch
    }

    /// One record from a v2 `Record` frame.
    pub fn push(&mut self, record_type: u16, bytes: &[u8], out: &mut Vec<RawEvent>) {
        let Some(size) = abi::record_size(record_type) else {
            self.unknown += 1;
            self.spoofed(UNKNOWN, record_type, out);
            return;
        };
        let ok = bytes.len() == size && self.record(record_type, &Rd(bytes), out).is_some();
        if !ok {
            self.malformed += 1;
            self.spoofed(MALFORMED, record_type, out);
        }
    }

    /// Report the invalid records summed since the first of their reason.
    /// Call it at every heartbeat and at the end of the stream.
    /// Also reports processes the exe map had no room for (`sensor.lost`,
    /// `reason: "exe map full"`).
    pub fn flush(&mut self, out: &mut Vec<RawEvent>) {
        let dropped = self.exe_dropped - self.exe_dropped_reported;
        if dropped > 0 {
            out.push(
                RawEvent::new(Source::Sensor, ev::SENSOR_LOST)
                    .field("source", "proc")
                    .field("reason", "exe map full")
                    .field("count", dropped),
            );
            self.exe_dropped_reported = self.exe_dropped;
        }
        for (reason, count, rtype) in std::mem::take(&mut self.spoof) {
            if count > 0 {
                out.push(spoof(reason, rtype).field("count", count));
            }
        }
    }

    fn spoofed(&mut self, reason: &'static str, rtype: u16, out: &mut Vec<RawEvent>) {
        if let Some(s) = self.spoof.iter_mut().find(|s| s.0 == reason) {
            s.1 += 1;
            s.2 = rtype;
        } else {
            out.push(spoof(reason, rtype).field("count", 1u64));
            self.spoof.push((reason, 0, rtype));
        }
    }

    fn remember(&mut self, tgid: u32, exe: String) {
        if self.exe.len() < self.max_procs || self.exe.contains_key(&tgid) {
            self.exe.insert(tgid, exe);
        } else {
            // Its later events get `exe: ""`; reported by `flush`.
            self.exe.remove(&tgid);
            self.exe_dropped += 1;
        }
    }

    /// Validate and map one record of the right size; `None` = malformed.
    fn record(&mut self, k: u16, r: &Rd, out: &mut Vec<RawEvent>) -> Option<()> {
        let h = header(r)?;
        if h.kind != k {
            return None;
        }
        let relay = self.relay_tgid == Some(h.tgid);
        match k {
            kind::EXIT => {
                use abi::Exit as T;
                let status = r.u32(offset_of!(T, exit_code))?;
                let comm = r.comm(offset_of!(T, comm))?;
                let exe = self.exe.remove(&h.tgid).unwrap_or_default();
                if !relay {
                    let mut e = proc_event(ev::PROC_EXIT)
                        .field("pid", h.tgid)
                        .field("ppid", h.ppid)
                        .field("uid", h.uid)
                        .field("euid", h.euid)
                        .field("exe", exe)
                        .field("comm", comm)
                        .field("code", (status >> 8) & 0xff);
                    if status & 0x7f != 0 {
                        e = e.field("signal", status & 0x7f);
                    }
                    out.push(e);
                }
                return Some(());
            }
            kind::FORK => {
                use abi::Fork as T;
                let child = r.u32(offset_of!(T, child_tgid))?;
                r.u32(offset_of!(T, child_pid))?;
                r.u64(offset_of!(T, clone_flags))?;
                r.comm(offset_of!(T, comm))?;
                self.forks += 1;
                if child != h.tgid {
                    match self.exe.get(&h.tgid).cloned() {
                        Some(exe) => self.remember(child, exe),
                        // Unknown parent: forget whatever a reused pid had
                        // (its Exit may have been lost).
                        None => {
                            self.exe.remove(&child);
                        }
                    }
                }
                return Some(());
            }
            _ => {}
        }

        // Every other kind carries `op` at the same offset (40), and `comm`.
        let o = r.u16(offset_of!(abi::Exec, op))?;
        let ek = event_kind(k, o)?;
        let name = op::name(o)?;
        let comm_off = match k {
            kind::EXEC => offset_of!(abi::Exec, comm),
            kind::CONNECT | kind::BIND | kind::ACCEPT => offset_of!(abi::Sock, comm),
            kind::PRIV => offset_of!(abi::Priv, comm),
            kind::TAMPER => offset_of!(abi::Tamper, comm),
            kind::FILE_CHANGE => offset_of!(abi::FileChange, comm),
            kind::NS => offset_of!(abi::Ns, comm),
            kind::MEMFD => offset_of!(abi::Memfd, comm),
            kind::CHROOT => offset_of!(abi::Chroot, comm),
            _ => offset_of!(abi::Reboot, comm),
        };
        let comm = r.comm(comm_off)?;
        let success = h.result >= 0;
        let mut truncated = false;
        let (mut uid, mut euid) = (h.uid, h.euid);

        // Kind-specific fields, read (and validated) before any event.
        let mut extra: Vec<(&'static str, Value)> = Vec::new();
        let mut exec_exe = None;
        let mut target = None;
        let mut overflow = false;
        match k {
            kind::EXEC => {
                use abi::Exec as T;
                let exe = r.text(
                    offset_of!(T, exe),
                    abi::PATH_LEN,
                    r.u16(offset_of!(T, exe_len))?,
                )?;
                let cwd = r.text(
                    offset_of!(T, cwd),
                    abi::PATH_LEN,
                    r.u16(offset_of!(T, cwd_len))?,
                )?;
                let argc = usize::from(r.u16(offset_of!(T, argc))?);
                let packed = r.bytes(
                    offset_of!(T, argv),
                    abi::ARGV_LEN,
                    r.u16(offset_of!(T, argv_len))?,
                )?;
                // `argc` words, each NUL-terminated, nothing after them.
                let body = match packed.split_last() {
                    Some((0, body)) => body,
                    None => &[][..],
                    Some(_) => return None,
                };
                let words: Vec<Value> = if packed.is_empty() {
                    Vec::new()
                } else {
                    body.split(|&b| b == 0)
                        .map(|w| Value::from(String::from_utf8_lossy(w).into_owned()))
                        .collect()
                };
                if words.len() != argc || argc > abi::MAX_ARGS {
                    return None;
                }
                truncated =
                    h.flags & (flags::TRUNC_EXE | flags::TRUNC_CWD | flags::TRUNC_ARGV) != 0;
                extra.push(("argv", Value::from(words)));
                extra.push(("cwd", Value::from(cwd)));
                exec_exe = Some(exe);
            }
            kind::CONNECT | kind::BIND | kind::ACCEPT => {
                use abi::Sock as T;
                let family = r.u16(offset_of!(T, family))?;
                let port = r.u16(offset_of!(T, port))?;
                let addr: [u8; 16] = r.arr(offset_of!(T, addr))?;
                let path = r.text(
                    offset_of!(T, path),
                    abi::UNIX_PATH_LEN,
                    r.u16(offset_of!(T, path_len))?,
                )?;
                if h.flags & flags::NO_ADDR == 0 {
                    let (fam, ip, port) = match family {
                        2 => (
                            "inet",
                            std::net::Ipv4Addr::new(addr[0], addr[1], addr[2], addr[3]).to_string(),
                            port,
                        ),
                        10 => ("inet6", std::net::Ipv6Addr::from(addr).to_string(), port),
                        1 => ("unix", path, 0),
                        _ => ("other", String::new(), 0),
                    };
                    extra.push(("family", Value::from(fam)));
                    extra.push(("dst_ip", Value::from(ip)));
                    extra.push(("dst_port", Value::from(port)));
                }
            }
            kind::PRIV => {
                use abi::Priv as T;
                let new_uid = r.u32(offset_of!(T, new_uid))?;
                let new_euid = r.u32(offset_of!(T, new_euid))?;
                r.u64(offset_of!(T, cap_inheritable))?;
                // Audit reported the ids at syscall exit: the new ones
                // after a success, the old ones after a failure.
                if success {
                    (uid, euid) = (new_uid, new_euid);
                }
            }
            kind::TAMPER => {
                use abi::Tamper as T;
                let t = r.u32(offset_of!(T, target_pid))?;
                let arg = r.u64(offset_of!(T, arg))?;
                // The kernel's one-time note that the watched-mount table is
                // full (design §4.2): from then on undecided writes are
                // recorded, so the sensor is degraded.
                overflow = o == op::MOUNT && arg == u64::MAX && h.result == 0 && t == 0;
                if matches!(o, op::KILL | op::TGKILL | op::TKILL) {
                    // Only signals to init or the relay are tampering.
                    let hits = t == 1 || Some(t) == self.relay_tgid;
                    if !hits && h.flags & flags::DENIED == 0 {
                        return Some(());
                    }
                    target = Some(t);
                } else if t != 0 {
                    target = Some(t);
                }
            }
            kind::FILE_CHANGE => {
                use abi::FileChange as T;
                let path = r.text(
                    offset_of!(T, path),
                    abi::PATH_LEN,
                    r.u16(offset_of!(T, path_len))?,
                )?;
                let path2 = r.text(
                    offset_of!(T, path2),
                    abi::PATH_LEN,
                    r.u16(offset_of!(T, path2_len))?,
                )?;
                r.u32(offset_of!(T, mode))?;
                truncated = h.flags & (flags::TRUNC_PATH | flags::TRUNC_PATH2) != 0;
                let paths: Vec<Value> = [path, path2]
                    .into_iter()
                    .filter(|p| !p.is_empty())
                    .map(Value::from)
                    .collect();
                extra.push(("paths", Value::from(paths)));
            }
            kind::NS => {
                r.u64(offset_of!(abi::Ns, flags))?;
            }
            _ => {}
        }

        // Reported even when the relay's own start-up tagging overflowed.
        if overflow {
            out.push(
                RawEvent::new(Source::Sensor, ev::SENSOR_LOST)
                    .field("source", "proc")
                    .field("reason", "watched-mount table full")
                    .field("count", 1u64),
            );
        }
        if relay {
            return Some(());
        }
        // As audit's `exe`: the process's image at syscall exit. After a
        // failed exec that is still the caller's (the attempted path stays
        // in `argv[0]`).
        let exe = match exec_exe {
            Some(exe) if success => {
                self.remember(h.tgid, exe.clone());
                exe
            }
            _ => self.exe.get(&h.tgid).cloned().unwrap_or_default(),
        };

        let mut e = if k == kind::FILE_CHANGE {
            // The audit sensor's `fs.local.*` fields.
            RawEvent::new(Source::Fs, ek)
                .guest_origin()
                .field("op", name)
                .field("pid", h.tgid)
                .field("exe", exe)
                .field("success", success)
        } else {
            proc_event(ek)
                .field("op", name)
                .field("pid", h.tgid)
                .field("ppid", h.ppid)
                .field("uid", uid)
                .field("euid", euid)
                .field("exe", exe)
                .field("comm", comm)
                .field("success", success)
                .field("exit", h.result.to_string())
        };
        for (key, v) in extra {
            e = e.field(key, v);
        }
        if let Some(t) = target {
            e = e.field("target_pid", t);
        }
        if ek == ev::PROC_TAMPER {
            e = e.field("denied", h.flags & flags::DENIED != 0);
        }
        if truncated {
            e = e.field("truncated", true);
        }
        out.push(e);
        Some(())
    }
}

fn proc_event(k: &'static str) -> RawEvent {
    RawEvent::new(Source::Proc, k).guest_origin()
}

fn spoof(reason: &'static str, rtype: u16) -> RawEvent {
    RawEvent::new(Source::Sensor, ev::SENSOR_SPOOF)
        .field("source", "proc")
        .field("reason", reason)
        .field("record_type", rtype)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ksensor_common::{self as abi, flags, kind, op, put_str, Record};
    use serde_json::{json, Map, Value};

    const RELAY: u32 = 50;

    fn hdr(k: u16, tgid: u32, result: i64) -> abi::RecordHeader {
        abi::RecordHeader {
            kind: k,
            flags: 0,
            pid: tgid,
            tgid,
            ppid: 1,
            uid: 1000,
            euid: 1000,
            ktime_ns: 5,
            result,
        }
    }

    fn comm(c: &str) -> [u8; abi::COMM_LEN] {
        let mut b = [0u8; abi::COMM_LEN];
        put_str(&mut b, c.as_bytes());
        b
    }

    fn exec(tgid: u32, result: i64, exe: &str, argv: &[&str], cwd: &str) -> abi::Exec {
        let mut r = abi::Exec::zeroed();
        r.hdr = hdr(kind::EXEC, tgid, result);
        r.op = op::EXECVE;
        r.comm = comm(exe.rsplit('/').next().unwrap());
        r.exe_len = put_str(&mut r.exe, exe.as_bytes()).0;
        r.cwd_len = put_str(&mut r.cwd, cwd.as_bytes()).0;
        let mut packed = Vec::new();
        for a in argv {
            packed.extend_from_slice(a.as_bytes());
            packed.push(0);
        }
        r.argv_len = put_str(&mut r.argv, &packed).0;
        r.argc = argv.len() as u16;
        r
    }

    fn file(tgid: u32, o: u16, path: &str, path2: &str) -> abi::FileChange {
        let mut r = abi::FileChange::zeroed();
        r.hdr = hdr(kind::FILE_CHANGE, tgid, 0);
        r.op = o;
        r.path_len = put_str(&mut r.path, path.as_bytes()).0;
        r.path2_len = put_str(&mut r.path2, path2.as_bytes()).0;
        r
    }

    fn tamper(tgid: u32, o: u16, target: u32, result: i64, denied: bool) -> abi::Tamper {
        let mut r = abi::Tamper::zeroed();
        r.hdr = hdr(kind::TAMPER, tgid, result);
        if denied {
            r.hdr.flags |= flags::DENIED;
        }
        r.op = o;
        r.target_pid = target;
        r.comm = comm("x");
        r
    }

    fn run(p: &mut KsensorParser, recs: &[(u16, Vec<u8>)]) -> Vec<Map<String, Value>> {
        let mut out = Vec::new();
        for (t, b) in recs {
            p.push(*t, b, &mut out);
        }
        out.into_iter()
            .map(|e| {
                let (src, k, origin, _, mut f) = e.into_parts();
                f.insert("kind".into(), k.into());
                f.insert("src".into(), serde_json::to_value(src).unwrap());
                f.insert("origin".into(), serde_json::to_value(origin).unwrap());
                f
            })
            .collect()
    }

    fn one<T: Record>(r: &T) -> Vec<(u16, Vec<u8>)> {
        let b = r.as_bytes().to_vec();
        vec![(u16::from_le_bytes([b[0], b[1]]), b)]
    }

    fn parser() -> KsensorParser {
        KsensorParser::new(Arch::X86_64, Some(RELAY))
    }

    #[test]
    fn exec_record_becomes_proc_exec() {
        let mut p = parser();
        let ev = run(
            &mut p,
            &one(&exec(
                200,
                0,
                "/usr/bin/curl",
                &["curl", "-d", "hello world"],
                "/work",
            )),
        );
        assert_eq!(ev.len(), 1);
        let e = &ev[0];
        assert_eq!(e["kind"], "proc.exec");
        assert_eq!(e["src"], "proc");
        assert_eq!(e["origin"], "guest");
        assert_eq!(e["op"], "execve");
        assert_eq!(e["argv"], json!(["curl", "-d", "hello world"]));
        assert_eq!(
            (e["pid"].as_u64(), e["ppid"].as_u64()),
            (Some(200), Some(1))
        );
        assert_eq!(
            (e["uid"].as_u64(), e["euid"].as_u64()),
            (Some(1000), Some(1000))
        );
        assert_eq!(e["exe"], "/usr/bin/curl");
        assert_eq!(e["comm"], "curl");
        assert_eq!(e["cwd"], "/work");
        assert_eq!(e["success"], true);
        assert_eq!(e["exit"], "0");
        assert!(!e.contains_key("integrity"), "no degraded marking");
        assert!(!e.contains_key("truncated"));
    }

    #[test]
    fn exec_truncation_is_flagged() {
        let mut p = parser();
        let mut r = exec(200, 0, "/bin/sh", &["sh", "-c"], "/");
        r.hdr.flags |= flags::TRUNC_ARGV;
        let ev = run(&mut p, &one(&r));
        assert_eq!(ev[0]["truncated"], true);
        assert_eq!(ev[0]["argv"], json!(["sh", "-c"]));
    }

    #[test]
    fn failed_exec_is_recorded_with_exit() {
        let mut p = parser();
        let ev = run(&mut p, &one(&exec(201, -2, "/nope", &["/nope"], "/work")));
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0]["kind"], "proc.exec");
        assert_eq!(ev[0]["success"], false);
        assert_eq!(ev[0]["exit"], "-2");
        assert_eq!(ev[0]["argv"], json!(["/nope"]));
        assert_eq!(ev[0]["exe"], "", "caller unknown: not the attempted path");
        // A known caller keeps its own executable, before and after.
        let mut p = parser();
        let mut recs = one(&exec(201, 0, "/bin/sh", &["sh"], "/"));
        recs.extend(one(&exec(201, -13, "/nope", &["/nope"], "/")));
        recs.extend(one(&tamper(201, op::IO_URING_SETUP, 0, -1, false)));
        let ev = run(&mut p, &recs);
        assert_eq!(ev[0]["exe"], "/bin/sh", "success: the new image");
        assert_eq!(ev[1]["exe"], "/bin/sh", "failure: the caller's image");
        assert_eq!(ev[1]["argv"], json!(["/nope"]));
        assert_eq!(ev[2]["exe"], "/bin/sh");
    }

    #[test]
    fn fork_from_unknown_parent_forgets_a_stale_child() {
        let mut p = parser();
        // pid 300 ran /old; its Exit was lost; the pid is reused by a child
        // of a process the parser never saw exec.
        let mut fork = abi::Fork::zeroed();
        fork.hdr = hdr(kind::FORK, 200, 0);
        fork.child_pid = 300;
        fork.child_tgid = 300;
        let mut recs = one(&exec(300, 0, "/old", &["old"], "/"));
        recs.extend(one(&fork));
        recs.extend(one(&tamper(300, op::IO_URING_SETUP, 0, -1, false)));
        let ev = run(&mut p, &recs);
        assert_eq!(ev[1]["exe"], "", "not the dead process's exe");
    }

    #[test]
    fn exe_map_full_is_counted_and_reported() {
        let mut p = parser();
        p.max_procs = 1;
        let mut out = Vec::new();
        for tgid in [201, 202, 203] {
            p.push(
                kind::EXEC,
                exec(tgid, 0, "/bin/x", &["x"], "/").as_bytes(),
                &mut out,
            );
        }
        assert_eq!(p.exe_dropped, 2);
        assert_eq!(out.len(), 3);
        p.flush(&mut out);
        let f = out.pop().unwrap();
        assert_eq!(f.kind(), "sensor.lost");
        let f = f.into_parts().4;
        assert_eq!(f["source"], "proc");
        assert_eq!(f["reason"], "exe map full");
        assert_eq!(f["count"], 2);
        p.flush(&mut out);
        assert_eq!(out.len(), 3, "reported once");
        // Updating a known process still works when full.
        p.push(
            kind::EXEC,
            exec(201, 0, "/bin/y", &["y"], "/").as_bytes(),
            &mut out,
        );
        assert_eq!(p.exe_dropped, 2);
    }

    #[test]
    fn later_events_carry_the_exe_of_the_process() {
        let mut p = parser();
        let mut fork = abi::Fork::zeroed();
        fork.hdr = hdr(kind::FORK, 200, 0);
        fork.child_pid = 300;
        fork.child_tgid = 300;
        let mut exit = abi::Exit::zeroed();
        exit.hdr = hdr(kind::EXIT, 300, 0);
        exit.exit_code = 3 << 8;
        exit.comm = comm("curl");
        let mut recs = one(&exec(200, 0, "/usr/bin/curl", &["curl"], "/"));
        recs.extend(one(&fork));
        recs.extend(one(&tamper(300, op::IO_URING_SETUP, 0, -1, false)));
        recs.extend(one(&exit));
        recs.extend(one(&tamper(300, op::IO_URING_SETUP, 0, -1, false)));
        let ev = run(&mut p, &recs);
        assert_eq!(ev.len(), 4, "fork makes no event");
        assert_eq!(ev[1]["exe"], "/usr/bin/curl", "inherited through fork");
        assert_eq!(ev[2]["kind"], "proc.exit");
        assert_eq!(ev[2]["pid"], 300);
        assert_eq!(ev[2]["code"], 3);
        assert_eq!(ev[2]["exe"], "/usr/bin/curl");
        assert_eq!(ev[3]["exe"], "", "forgotten after exit");
    }

    fn sock(k: u16, o: u16, family: u16, addr: &[u8], port: u16, result: i64) -> abi::Sock {
        let mut r = abi::Sock::zeroed();
        r.hdr = hdr(k, 300, result);
        r.op = o;
        r.family = family;
        r.port = port;
        r.addr[..addr.len()].copy_from_slice(addr);
        r.comm = comm("nc");
        r
    }

    #[test]
    fn connect_record_has_family_ip_port_result() {
        let mut p = parser();
        let mut v6 = [0u8; 16];
        v6[15] = 1;
        let mut unix = sock(kind::CONNECT, op::CONNECT, 1, &[], 0, -111);
        unix.path_len = put_str(&mut unix.path, b"/run/docker.sock").0;
        let mut accept = sock(kind::ACCEPT, op::ACCEPT4, 0, &[], 0, 4);
        accept.hdr.flags |= flags::NO_ADDR;
        let mut recs = one(&sock(
            kind::CONNECT,
            op::CONNECT,
            2,
            &[169, 254, 169, 254],
            443,
            0,
        ));
        recs.extend(one(&sock(kind::CONNECT, op::SENDTO, 10, &v6, 53, -101)));
        recs.extend(one(&unix));
        recs.extend(one(&sock(kind::BIND, op::BIND, 2, &[0, 0, 0, 0], 8080, 0)));
        recs.extend(one(&accept));
        let ev = run(&mut p, &recs);
        assert_eq!(ev.len(), 5);
        assert!(ev.iter().all(|e| e["kind"] == "proc.connect"));
        assert_eq!(ev[0]["op"], "connect");
        assert_eq!(ev[0]["family"], "inet");
        assert_eq!(ev[0]["dst_ip"], "169.254.169.254");
        assert_eq!(ev[0]["dst_port"], 443);
        assert_eq!(
            (ev[0]["success"].clone(), ev[0]["exit"].clone()),
            (json!(true), json!("0"))
        );
        assert_eq!(ev[1]["op"], "sendto");
        assert_eq!(ev[1]["family"], "inet6");
        assert_eq!(ev[1]["dst_ip"], "::1");
        assert_eq!(
            (ev[1]["success"].clone(), ev[1]["exit"].clone()),
            (json!(false), json!("-101"))
        );
        assert_eq!(ev[2]["family"], "unix");
        assert_eq!(ev[2]["dst_ip"], "/run/docker.sock");
        assert_eq!(ev[2]["dst_port"], 0);
        assert_eq!(ev[3]["op"], "bind");
        assert_eq!(ev[3]["dst_port"], 8080);
        assert_eq!(ev[4]["op"], "accept4");
        assert!(!ev[4].contains_key("family"), "no address, as audit");
        assert_eq!(ev[4]["exit"], "4");
    }

    #[test]
    fn priv_gaining_root() {
        let mut p = parser();
        let mut r = abi::Priv::zeroed();
        r.hdr = hdr(kind::PRIV, 10, 0);
        r.op = op::SETUID;
        r.new_uid = 1000;
        r.new_euid = 0;
        let mut failed = r;
        failed.hdr.result = -1;
        let mut ns = abi::Ns::zeroed();
        ns.hdr = hdr(kind::NS, 10, 0);
        ns.op = op::UNSHARE;
        ns.flags = 0x1000_0000;
        let mut clone = ns;
        clone.op = op::CLONE3;
        let mut recs = one(&r);
        recs.extend(one(&failed));
        recs.extend(one(&ns));
        recs.extend(one(&clone));
        let ev = run(&mut p, &recs);
        assert_eq!(ev[0]["kind"], "proc.priv");
        assert_eq!(ev[0]["op"], "setuid");
        assert_eq!(
            (ev[0]["uid"].as_u64(), ev[0]["euid"].as_u64()),
            (Some(1000), Some(0))
        );
        assert_eq!(ev[0]["success"], true);
        assert_eq!(ev[1]["euid"], 1000, "a failed call keeps the old ids");
        assert_eq!(ev[1]["success"], false);
        assert_eq!(ev[2]["kind"], "proc.priv");
        assert_eq!(ev[2]["op"], "unshare");
        assert_eq!(ev[3]["kind"], "proc.tamper");
        assert_eq!(ev[3]["op"], "clone3");
        assert!(ev.iter().all(|e| !e.contains_key("integrity")));
    }

    #[test]
    fn sensor_protection_denials_are_denied_tamper_events() {
        // Denial-only ops (design §4.4): writes into bpffs or the relay's
        // /proc files, and resource/priority/signal actions on the relay.
        let mut p = parser();
        let mut recs = Vec::new();
        for o in [
            op::PROTECTED_WRITE,
            op::PRLIMIT64,
            op::SCHED_SETSCHEDULER,
            op::SETPRIORITY,
            op::IOPRIO_SET,
            op::FCNTL,
        ] {
            recs.extend(one(&tamper(11, o, RELAY, -1, true)));
        }
        let ev = run(&mut p, &recs);
        let ops: Vec<_> = ev.iter().map(|e| e["op"].as_str().unwrap()).collect();
        assert_eq!(
            ops,
            [
                "protected_write",
                "prlimit64",
                "sched_setscheduler",
                "setpriority",
                "ioprio_set",
                "fcntl"
            ]
        );
        for e in &ev {
            assert_eq!(e["kind"], "proc.tamper");
            assert_eq!(e["denied"], true);
            assert_eq!(e["success"], false);
            assert_eq!(e["exit"], "-1");
            assert_eq!(e["target_pid"], RELAY);
        }
    }

    #[test]
    fn tag_table_overflow_is_reported_as_sensor_lost() {
        let mut p = parser();
        let mut over = tamper(11, op::MOUNT, 0, 0, false);
        over.arg = u64::MAX;
        let mut mount = tamper(11, op::MOUNT, 0, 0, false);
        mount.arg = 4096;
        let mut recs = one(&over);
        recs.extend(one(&mount));
        let ev = run(&mut p, &recs);
        let kinds: Vec<_> = ev.iter().map(|e| e["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["sensor.lost", "proc.tamper", "proc.tamper"]);
        assert_eq!(ev[0]["source"], "proc");
        assert_eq!(ev[0]["reason"], "watched-mount table full");
        assert_eq!(ev[0]["count"], 1);
        // Also when the relay's own start-up tagging overflowed.
        let mut relay_over = tamper(RELAY, op::MOUNT, 0, 0, false);
        relay_over.arg = u64::MAX;
        let ev = run(&mut p, &one(&relay_over));
        let kinds: Vec<_> = ev.iter().map(|e| e["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["sensor.lost"]);
    }

    #[test]
    fn tamper_denied_flag() {
        let mut p = parser();
        let mut memfd = abi::Memfd::zeroed();
        memfd.hdr = hdr(kind::MEMFD, 11, 3);
        memfd.op = op::MEMFD_CREATE;
        let mut chroot = abi::Chroot::zeroed();
        chroot.hdr = hdr(kind::CHROOT, 11, -1);
        chroot.op = op::PIVOT_ROOT;
        let mut reboot = abi::Reboot::zeroed();
        reboot.hdr = hdr(kind::REBOOT, 11, -1);
        reboot.op = op::REBOOT;
        let mut recs = one(&tamper(11, op::BPF, 0, -1, true));
        recs.extend(one(&tamper(11, op::KILL, RELAY, -1, true)));
        recs.extend(one(&tamper(11, op::KILL, 1234, 0, false)));
        recs.extend(one(&tamper(11, op::TGKILL, 1, 0, false)));
        recs.extend(one(&tamper(11, op::IO_URING_SETUP, 0, -1, false)));
        recs.extend(one(&memfd));
        recs.extend(one(&chroot));
        recs.extend(one(&reboot));
        let ev = run(&mut p, &recs);
        let ops: Vec<_> = ev.iter().map(|e| e["op"].as_str().unwrap()).collect();
        assert_eq!(
            ops,
            [
                "bpf",
                "kill",
                "tgkill",
                "io_uring_setup",
                "memfd_create",
                "pivot_root",
                "reboot"
            ],
            "a kill of an ordinary process is not tamper"
        );
        assert!(ev.iter().all(|e| e["kind"] == "proc.tamper"));
        assert_eq!(ev[0]["denied"], true);
        assert_eq!(ev[0]["success"], false);
        assert_eq!(ev[1]["target_pid"], RELAY);
        assert_eq!(ev[1]["denied"], true);
        assert_eq!(ev[2]["target_pid"], 1);
        assert_eq!(ev[2]["denied"], false);
        assert_eq!(ev[3]["denied"], false);
        assert_eq!(ev[4]["success"], true);
        assert_eq!(ev[4]["exit"], "3");
    }

    #[test]
    fn file_change_kinds_map_to_fs_local_write() {
        let mut p = parser();
        let ev = run(&mut p, &one(&file(20, op::OPENAT, "/tmp/payload", "")));
        assert_eq!(ev[0]["kind"], "fs.local.write");
        assert_eq!(ev[0]["src"], "fs");
        assert_eq!(ev[0]["origin"], "guest");
        assert_eq!(ev[0]["op"], "openat");
        assert_eq!(ev[0]["pid"], 20);
        assert_eq!(ev[0]["success"], true);
        assert_eq!(ev[0]["paths"], json!(["/tmp/payload"]));
        for o in [
            op::MKDIR,
            op::RMDIR,
            op::CHMOD,
            op::FCHOWNAT,
            op::SETXATTR,
            op::TRUNCATE,
        ] {
            let ev = run(&mut p, &one(&file(20, o, "/etc/x", "")));
            assert_eq!(ev[0]["kind"], "fs.local.write", "{o}");
        }
    }

    #[test]
    fn file_change_kinds_map_to_fs_local_unlink_and_rename() {
        let mut p = parser();
        let mut recs = one(&file(20, op::UNLINKAT, "/tmp/a", ""));
        recs.extend(one(&file(20, op::RENAMEAT2, "/tmp/a", "/etc/cron.d/a")));
        recs.extend(one(&file(20, op::SYMLINK, "/usr/local/bin/x", "/tmp/x")));
        let ev = run(&mut p, &recs);
        assert_eq!(ev[0]["kind"], "fs.local.unlink");
        assert_eq!(ev[1]["kind"], "fs.local.rename");
        assert_eq!(ev[1]["paths"], json!(["/tmp/a", "/etc/cron.d/a"]));
        assert_eq!(ev[2]["kind"], "fs.local.write");
        assert_eq!(ev[2]["op"], "symlink");
    }

    #[test]
    fn relay_own_records_dropped() {
        let mut p = parser();
        let mut recs = one(&exec(RELAY, 0, "/exec-agent", &["exec-agent"], "/"));
        recs.extend(one(&file(RELAY, op::OPENAT, "/run/x", "")));
        recs.extend(one(&tamper(RELAY, op::BPF, 0, 0, false)));
        let ev = run(&mut p, &recs);
        assert!(ev.is_empty());
        assert_eq!(p.malformed + p.unknown, 0);
    }

    #[test]
    fn truncated_record_is_rejected_not_panicking() {
        let mut p = parser();
        let full = exec(200, 0, "/bin/ls", &["ls"], "/").as_bytes().to_vec();
        let mut out = Vec::new();
        for n in [0, 1, 39, 40, 41, full.len() - 1] {
            p.push(kind::EXEC, &full[..n], &mut out);
        }
        let mut long = full.clone();
        long.push(0);
        p.push(kind::EXEC, &long, &mut out);
        // Header kind disagrees with the frame's record type.
        p.push(kind::EXIT, &full, &mut out);
        assert_eq!(p.malformed, 8);
        // Invalid contents of a record of the right size.
        let bad: Vec<abi::Exec> = vec![
            {
                let mut r = exec(200, 0, "/bin/ls", &["ls"], "/");
                r.exe_len = 257;
                r
            },
            {
                let mut r = exec(200, 0, "/bin/ls", &["ls"], "/");
                r.argc = 2;
                r
            },
            {
                let mut r = exec(200, 0, "/bin/ls", &["ls"], "/");
                r.hdr.result = abi::RESULT_PENDING;
                r
            },
            {
                let mut r = exec(200, 0, "/bin/ls", &["ls"], "/");
                r.hdr.flags = 0x8000;
                r
            },
            {
                let mut r = exec(200, 0, "/bin/ls", &["ls"], "/");
                r.op = op::BPF;
                r
            },
        ];
        for r in &bad {
            p.push(kind::EXEC, r.as_bytes(), &mut out);
        }
        assert_eq!(p.malformed, 13);
        assert!(out.iter().all(|e| e.kind() == "sensor.spoof"));
        assert_eq!(out.len(), 1, "one event, the rest coalesced");
        p.flush(&mut out);
        let ev: Vec<_> = out.into_iter().map(|e| e.into_parts().4).collect();
        assert_eq!(ev[0]["reason"], "malformed record");
        assert_eq!(ev[1]["count"], 12);
        assert_eq!(ev[1]["source"], "proc");
    }

    #[test]
    fn unknown_kind_is_counted_not_dropped_silently() {
        let mut p = parser();
        let mut out = Vec::new();
        p.push(99, &[0u8; 64], &mut out);
        p.push(0, &[], &mut out);
        assert_eq!(p.unknown, 2);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind(), "sensor.spoof");
        let f = out.remove(0).into_parts().4;
        assert_eq!(f["reason"], "unknown record kind");
        assert_eq!(f["record_type"], 99);
        p.flush(&mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out.remove(0).into_parts().4["count"], 1);
        p.flush(&mut out);
        assert!(out.is_empty(), "nothing left to report");
    }

    /// The syscalls the replaced sensor recorded (its rule set v1, both
    /// architectures): each must still have an operation and an event.
    const V1_SYSCALLS: &[&str] = &[
        "execve",
        "execveat",
        "connect",
        "bind",
        "accept",
        "accept4",
        "sendto",
        "setuid",
        "setgid",
        "setreuid",
        "setregid",
        "setresuid",
        "setresgid",
        "setfsuid",
        "setfsgid",
        "capset",
        "unshare",
        "setns",
        "ptrace",
        "process_vm_writev",
        "kill",
        "tgkill",
        "tkill",
        "mount",
        "umount2",
        "pivot_root",
        "chroot",
        "bpf",
        "perf_event_open",
        "memfd_create",
        "io_uring_setup",
        "reboot",
        "init_module",
        "finit_module",
        "delete_module",
        "open",
        "openat",
        "openat2",
        "creat",
        "unlink",
        "unlinkat",
        "rename",
        "renameat",
        "renameat2",
        "truncate",
        "ftruncate",
        "mkdir",
        "mkdirat",
        "rmdir",
        "link",
        "linkat",
        "symlink",
        "symlinkat",
        "chmod",
        "fchmod",
        "fchmodat",
        "chown",
        "fchown",
        "lchown",
        "fchownat",
        "setxattr",
        "lsetxattr",
        "fsetxattr",
    ];

    #[test]
    fn every_v1_syscall_has_an_op_and_an_event_kind() {
        for name in V1_SYSCALLS {
            let o = op::by_name(name).unwrap_or_else(|| panic!("no op for {name}"));
            let k = [
                kind::EXEC,
                kind::CONNECT,
                kind::BIND,
                kind::ACCEPT,
                kind::PRIV,
                kind::TAMPER,
                kind::FILE_CHANGE,
                kind::NS,
                kind::MEMFD,
                kind::CHROOT,
                kind::REBOOT,
            ]
            .into_iter()
            .find(|k| abi::op_allowed(*k, o))
            .unwrap_or_else(|| panic!("no kind for {name}"));
            assert!(event_kind(k, o).is_some(), "{name}");
        }
    }

    #[test]
    fn hostile_bytes_never_panic() {
        let mut p = parser();
        let mut out = Vec::new();
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        for k in 0..=14u16 {
            let size = abi::record_size(k).unwrap_or(64);
            for _ in 0..200 {
                let bytes: Vec<u8> = (0..size)
                    .map(|_| {
                        seed ^= seed << 13;
                        seed ^= seed >> 7;
                        seed ^= seed << 17;
                        seed as u8
                    })
                    .collect();
                let mut b = bytes;
                if b.len() >= 2 {
                    b[..2].copy_from_slice(&k.to_le_bytes());
                }
                p.push(k, &b, &mut out);
            }
        }
        p.flush(&mut out);
    }
}
