//! Kernel audit records from the guest relay into `proc.*` / `fs.local.*`
//! events (activity-monitoring design §6.7).
//!
//! The relay forwards raw records; everything here runs on the host on bytes
//! a compromised guest controls, so it has hard caps and a fuzz target. A
//! record is `audit(<sec>.<ms>:<serial>): key=value ...`; the records of one
//! syscall share a serial and end with `EOE`.
//!
//! Every event is guest-asserted (`origin: guest`). After workload code first
//! gains uid 0, or for the whole run when the sandbox runs as root, events
//! carry `integrity: "degraded"` (§5): guest root can forge this stream.

use crate::event::{kind, RawEvent, Source};
use nanosb_protocol::activity_relay::syscalls;
use serde_json::Value;
use std::collections::BTreeMap;

pub const SYSCALL: u16 = 1300;
pub const PATH: u16 = 1302;
pub const CONFIG_CHANGE: u16 = 1305;
pub const SOCKADDR: u16 = 1306;
pub const CWD: u16 = 1307;
pub const EXECVE: u16 = 1309;
pub const EOE: u16 = 1320;
pub const PROCTITLE: u16 = 1327;

/// Records of one serial kept at most; serials in flight at most.
const MAX_RECORDS: usize = 64;
const MAX_PENDING: usize = 256;
const MAX_ARGS: usize = 256;
const MAX_VALUE: usize = 4096;

/// Field values the kernel hex-encodes when they hold spaces or quotes.
const HEX_FIELDS: &[&str] = &["exe", "comm", "cwd", "name", "proctitle"];

const PRIVILEGE: &[&str] = &[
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
];
const TAMPER: &[&str] = &[
    "ptrace",
    "process_vm_writev",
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
];
const SIGNALS: &[&str] = &["kill", "tgkill", "tkill"];
const NETWORK: &[&str] = &["connect", "bind", "accept", "accept4"];

/// One parsed record.
#[derive(Debug, Clone)]
struct Record {
    rtype: u16,
    fields: Vec<(String, String)>,
}

impl Record {
    fn get(&self, k: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_str())
    }
}

/// Splits `audit(...): k=v k2="v 2"` into (serial, fields).
fn parse(rtype: u16, text: &str) -> Option<(u64, Vec<(String, String)>)> {
    let rest = text.strip_prefix("audit(")?;
    let close = rest.find("):")?;
    let serial = rest[..close].rsplit(':').next()?.parse().ok()?;
    let mut fields = Vec::new();
    let mut s = rest[close + 2..].trim_start();
    while !s.is_empty() && fields.len() < MAX_ARGS + 32 {
        let Some(eq) = s.find('=') else { break };
        let key = s[..eq].trim().to_owned();
        s = &s[eq + 1..];
        let (val, next) = if let Some(q) = s.strip_prefix('"') {
            match q.find('"') {
                Some(end) => (&q[..end], &q[end + 1..]),
                None => (q, ""),
            }
        } else {
            match s.find(' ') {
                Some(end) => (&s[..end], &s[end..]),
                None => (s, ""),
            }
        };
        let mut v: String = val.chars().take(MAX_VALUE).collect();
        // EXECVE arguments are strings (hex when unsafe); SYSCALL `a0`-`a3`
        // are numbers, always hex, and `saddr` stays hex for `sockaddr`.
        let is_arg =
            rtype == EXECVE && key.starts_with('a') && key[1..].bytes().all(|b| b.is_ascii_digit());
        if (HEX_FIELDS.contains(&key.as_str()) || is_arg) && !s.starts_with('"') {
            if let Some(decoded) = unhex(&v) {
                v = decoded;
            }
        }
        // The kernel also splits a record into `key=` fields we do not
        // use: keep them anyway (bounded) so an event can quote them.
        fields.push((key, v));
        s = next.trim_start();
    }
    Some((serial, fields))
}

/// The kernel hex-encodes untrusted strings: even length, uppercase hex.
fn unhex(s: &str) -> Option<String> {
    if s.len() < 2
        || !s.len().is_multiple_of(2)
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
    {
        return None;
    }
    let bytes: Vec<u8> = (0..s.len())
        .step_by(2)
        .filter_map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect();
    // argv words are NUL-separated in a hex PROCTITLE.
    Some(String::from_utf8_lossy(&bytes).replace('\0', " "))
}

/// A SYSCALL argument (`a0`-`a3`): always hex, without `0x`.
fn arg(r: &Record, k: &str) -> Option<u64> {
    u64::from_str_radix(r.get(k)?, 16).ok()
}

fn num(r: &Record, k: &str) -> Option<u64> {
    let v = r.get(k)?;
    v.parse().ok().or_else(|| u64::from_str_radix(v, 16).ok())
}

/// `saddr` (a `struct sockaddr`, hex) to (family, address, port).
fn sockaddr(hex_text: &str) -> Option<(&'static str, String, u16)> {
    let b: Vec<u8> = (0..hex_text.len() / 2)
        .filter_map(|i| u8::from_str_radix(hex_text.get(i * 2..i * 2 + 2)?, 16).ok())
        .collect();
    let family = u16::from_le_bytes([*b.first()?, *b.get(1)?]);
    match family {
        2 if b.len() >= 8 => Some((
            "inet",
            format!("{}.{}.{}.{}", b[4], b[5], b[6], b[7]),
            u16::from_be_bytes([b[2], b[3]]),
        )),
        10 if b.len() >= 24 => {
            let a: [u8; 16] = b[8..24].try_into().ok()?;
            Some((
                "inet6",
                std::net::Ipv6Addr::from(a).to_string(),
                u16::from_be_bytes([b[2], b[3]]),
            ))
        }
        1 => {
            let path: Vec<u8> = b[2..].iter().copied().take_while(|&c| c != 0).collect();
            Some(("unix", String::from_utf8_lossy(&path).into_owned(), 0))
        }
        _ => Some(("other", String::new(), 0)),
    }
}

/// Reassembles records by serial and maps each syscall to an event.
pub struct AuditParser {
    arch: u32,
    relay_pid: Option<u64>,
    degraded: bool,
    pending: BTreeMap<u64, Vec<Record>>,
    /// Records that could not be parsed, or serials dropped at the cap.
    pub malformed: u64,
}

impl AuditParser {
    /// `arch`: the relay's `AUDIT_ARCH_*`. `root_run`: the sandbox runs its
    /// workload as root (Docker, `run_as_root`), so nothing is trusted.
    pub fn new(arch: u32, relay_pid: Option<u64>, root_run: bool) -> Self {
        Self {
            arch,
            relay_pid,
            degraded: root_run,
            pending: BTreeMap::new(),
            malformed: 0,
        }
    }

    pub fn arch_from_name(name: &str) -> u32 {
        match name {
            "aarch64" => syscalls::AUDIT_ARCH_AARCH64,
            _ => syscalls::AUDIT_ARCH_X86_64,
        }
    }

    /// Whether the stream is no longer trusted (§5).
    pub fn degraded(&self) -> bool {
        self.degraded
    }

    /// One raw record from the relay.
    pub fn push(&mut self, rtype: u16, text: &[u8], out: &mut Vec<RawEvent>) {
        let text = String::from_utf8_lossy(text);
        let Some((serial, fields)) = parse(rtype, &text) else {
            self.malformed += 1;
            return;
        };
        if rtype == EOE {
            if let Some(recs) = self.pending.remove(&serial) {
                self.emit(recs, out);
            }
            return;
        }
        let rec = Record { rtype, fields };
        // Standalone records (no SYSCALL record follows).
        if rtype == CONFIG_CHANGE {
            self.emit(vec![rec], out);
            return;
        }
        if !self.pending.contains_key(&serial) && self.pending.len() >= MAX_PENDING {
            // Oldest serial first; it lost its EOE.
            if let Some((&old, _)) = self.pending.iter().next() {
                if let Some(recs) = self.pending.remove(&old) {
                    self.emit(recs, out);
                }
            }
        }
        let recs = self.pending.entry(serial).or_default();
        if recs.len() < MAX_RECORDS {
            recs.push(rec);
        } else {
            self.malformed += 1;
        }
    }

    /// Emit everything still waiting for its EOE (end of stream).
    pub fn flush(&mut self, out: &mut Vec<RawEvent>) {
        for (_, recs) in std::mem::take(&mut self.pending) {
            self.emit(recs, out);
        }
    }

    fn event(&self, k: &'static str) -> RawEvent {
        let e = RawEvent::new(Source::Proc, k).guest_origin();
        if self.degraded {
            e.field("integrity", "degraded")
        } else {
            e
        }
    }

    fn emit(&mut self, recs: Vec<Record>, out: &mut Vec<RawEvent>) {
        if let Some(cc) = recs.iter().find(|r| r.rtype == CONFIG_CHANGE) {
            // Rule or setting changes after the relay locked audit. The
            // relay's own setup changes are expected.
            if num(cc, "pid") == self.relay_pid && self.relay_pid.is_some() {
                return;
            }
            let op = cc.get("op").unwrap_or("config_change").to_owned();
            out.push(
                self.event(kind::PROC_TAMPER)
                    .field("op", "audit_config")
                    .field("detail", op)
                    .field("pid", num(cc, "pid").unwrap_or(0))
                    .field("res", cc.get("res").unwrap_or("").to_owned()),
            );
            return;
        }
        let Some(sc) = recs.iter().find(|r| r.rtype == SYSCALL) else {
            return;
        };
        let arch = sc
            .get("arch")
            .and_then(|a| u32::from_str_radix(a, 16).ok())
            .unwrap_or(self.arch);
        let nr = num(sc, "syscall").unwrap_or(u64::MAX) as u32;
        let Some(op) = syscalls::name(arch, nr) else {
            return;
        };
        let pid = num(sc, "pid").unwrap_or(0);
        if self.relay_pid == Some(pid) {
            return;
        }
        let success = sc.get("success") == Some("yes");
        let uid = num(sc, "uid").unwrap_or(u64::MAX);
        let euid = num(sc, "euid").unwrap_or(u64::MAX);
        let base = |e: RawEvent| -> RawEvent {
            e.field("op", op)
                .field("pid", pid)
                .field("ppid", num(sc, "ppid").unwrap_or(0))
                .field("uid", uid)
                .field("euid", euid)
                .field("exe", sc.get("exe").unwrap_or("").to_owned())
                .field("comm", sc.get("comm").unwrap_or("").to_owned())
                .field("success", success)
                .field("exit", sc.get("exit").unwrap_or("").to_owned())
        };
        let path_of = |i: usize| -> Option<String> {
            recs.iter()
                .filter(|r| r.rtype == PATH)
                .find(|r| num(r, "item") == Some(i as u64))
                .and_then(|r| r.get("name"))
                .map(str::to_owned)
        };
        let gained_root = success && uid != 0 && euid == 0;

        let ev = if op == "execve" || op == "execveat" {
            let mut argv: Vec<Value> = Vec::new();
            if let Some(ex) = recs.iter().find(|r| r.rtype == EXECVE) {
                let argc = num(ex, "argc").unwrap_or(0).min(MAX_ARGS as u64) as usize;
                for i in 0..argc {
                    match ex.get(&format!("a{i}")) {
                        Some(a) => argv.push(Value::from(a)),
                        None => break,
                    }
                }
            }
            let cwd = recs
                .iter()
                .find(|r| r.rtype == CWD)
                .and_then(|r| r.get("cwd"))
                .unwrap_or("")
                .to_owned();
            Some(
                base(self.event(kind::PROC_EXEC))
                    .field("argv", argv)
                    .field("cwd", cwd),
            )
        } else if NETWORK.contains(&op) {
            let mut e = base(self.event(kind::PROC_CONNECT));
            if let Some((family, addr, port)) = recs
                .iter()
                .find(|r| r.rtype == SOCKADDR)
                .and_then(|r| r.get("saddr"))
                .and_then(|s| {
                    sockaddr(
                        &s.chars()
                            .filter(|c| c.is_ascii_hexdigit())
                            .collect::<String>(),
                    )
                })
            {
                e = e
                    .field("family", family)
                    .field("dst_ip", addr)
                    .field("dst_port", port);
            }
            Some(e)
        } else if PRIVILEGE.contains(&op) {
            Some(base(self.event(kind::PROC_PRIV)))
        } else if TAMPER.contains(&op) {
            Some(base(self.event(kind::PROC_TAMPER)))
        } else if SIGNALS.contains(&op) {
            // Only signals to init or the relay are tampering; ordinary
            // `kill` between workload processes is not recorded.
            let target = match op {
                "tgkill" => arg(sc, "a1"),
                _ => arg(sc, "a0"),
            };
            let hits = target.is_some_and(|t| t == 1 || Some(t) == self.relay_pid);
            hits.then(|| {
                base(self.event(kind::PROC_TAMPER)).field("target_pid", target.unwrap_or(0))
            })
        } else {
            // File syscalls caught by a directory watch.
            let k = match op {
                "unlink" | "unlinkat" => kind::FS_LOCAL_UNLINK,
                "rename" | "renameat" | "renameat2" => kind::FS_LOCAL_RENAME,
                _ => kind::FS_LOCAL_WRITE,
            };
            let mut e = RawEvent::new(Source::Fs, k).guest_origin().field("op", op);
            if self.degraded {
                e = e.field("integrity", "degraded");
            }
            let paths: Vec<Value> = (0..4).filter_map(path_of).map(Value::from).collect();
            Some(
                e.field("pid", pid)
                    .field("exe", sc.get("exe").unwrap_or("").to_owned())
                    .field("success", success)
                    .field("paths", paths),
            )
        };
        if let Some(e) = ev {
            out.push(e);
        }
        // Everything after the first root gain by workload code is
        // untrusted (§5). The event that gained it is still trusted.
        if gained_root {
            self.degraded = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(p: &mut AuditParser, recs: &[(u16, &str)]) -> Vec<serde_json::Map<String, Value>> {
        let mut out = Vec::new();
        for (t, text) in recs {
            p.push(*t, text.as_bytes(), &mut out);
        }
        out.into_iter()
            .map(|e| {
                let (_, k, _, _, mut f) = e.into_parts();
                f.insert("kind".into(), k.into());
                f
            })
            .collect()
    }

    const X86: u32 = syscalls::AUDIT_ARCH_X86_64;

    #[test]
    fn exec_is_reassembled_from_its_records() {
        let mut p = AuditParser::new(X86, Some(50), false);
        let ev = run(
            &mut p,
            &[
                (
                    SYSCALL,
                    r#"audit(1700000000.100:42): arch=c000003e syscall=59 success=yes exit=0 a0=55 ppid=1 pid=200 auid=4294967295 uid=1000 gid=1000 euid=1000 comm="curl" exe="/usr/bin/curl" key=(null)"#,
                ),
                (
                    EXECVE,
                    r#"audit(1700000000.100:42): argc=3 a0="curl" a1="-d" a2=68656C6C6F20776F726C64"#,
                ),
                (CWD, r#"audit(1700000000.100:42): cwd="/work""#),
                (EOE, "audit(1700000000.100:42): "),
            ],
        );
        assert_eq!(ev.len(), 1);
        let e = &ev[0];
        assert_eq!(e["kind"], "proc.exec");
        assert_eq!(e["argv"], serde_json::json!(["curl", "-d", "hello world"]));
        assert_eq!(
            (e["pid"].as_u64(), e["ppid"].as_u64()),
            (Some(200), Some(1))
        );
        assert_eq!(e["exe"], "/usr/bin/curl");
        assert_eq!(e["cwd"], "/work");
        assert!(!e.contains_key("integrity"));
    }

    #[test]
    fn connect_carries_the_destination() {
        let mut p = AuditParser::new(X86, None, false);
        let ev = run(
            &mut p,
            &[
                (
                    SYSCALL,
                    r#"audit(1.0:7): arch=c000003e syscall=42 success=yes exit=0 pid=300 ppid=1 uid=1000 euid=1000 comm="nc" exe="/bin/nc""#,
                ),
                (
                    SOCKADDR,
                    "audit(1.0:7): saddr=020001BBA9FEA9FE0000000000000000",
                ),
                (EOE, "audit(1.0:7): "),
            ],
        );
        assert_eq!(ev[0]["kind"], "proc.connect");
        assert_eq!(ev[0]["dst_ip"], "169.254.169.254");
        assert_eq!(ev[0]["dst_port"], 443);
    }

    #[test]
    fn root_gain_degrades_everything_after_it() {
        let mut p = AuditParser::new(X86, None, false);
        let ev = run(
            &mut p,
            &[
                (
                    SYSCALL,
                    r#"audit(1.0:1): arch=c000003e syscall=105 success=yes exit=0 pid=10 ppid=1 uid=1000 euid=0 comm="su" exe="/bin/su""#,
                ),
                (EOE, "audit(1.0:1): "),
                (
                    SYSCALL,
                    r#"audit(1.0:2): arch=c000003e syscall=425 success=no exit=-1 pid=11 ppid=10 uid=0 euid=0 comm="x" exe="/x""#,
                ),
                (EOE, "audit(1.0:2): "),
            ],
        );
        assert_eq!(ev[0]["kind"], "proc.priv");
        assert!(
            !ev[0].contains_key("integrity"),
            "the gain itself is trusted"
        );
        assert_eq!(ev[1]["kind"], "proc.tamper");
        assert_eq!(ev[1]["op"], "io_uring_setup");
        assert_eq!(ev[1]["integrity"], "degraded");
        assert!(p.degraded());
        assert!(
            AuditParser::new(X86, None, true).degraded(),
            "root runs start degraded"
        );
    }

    #[test]
    fn signals_only_matter_against_init_or_the_relay() {
        let mut p = AuditParser::new(X86, Some(50), false);
        let ev = run(
            &mut p,
            &[
                (SYSCALL, "audit(1.0:1): arch=c000003e syscall=62 success=yes exit=0 a0=1234 a1=f pid=10 uid=1000 euid=1000"),
                (EOE, "audit(1.0:1): "),
                (SYSCALL, "audit(1.0:2): arch=c000003e syscall=62 success=no exit=-1 a0=32 a1=9 pid=10 uid=1000 euid=1000"),
                (EOE, "audit(1.0:2): "),
            ],
        );
        assert_eq!(ev.len(), 1, "kill of pid 0x1234 is ordinary");
        assert_eq!(ev[0]["target_pid"], 50);
    }

    #[test]
    fn relay_events_are_skipped_and_config_changes_are_tamper() {
        let mut p = AuditParser::new(X86, Some(50), false);
        let ev = run(
            &mut p,
            &[
                (CONFIG_CHANGE, "audit(1.0:1): auid=4294967295 ses=4294967295 op=add_rule key=(null) list=4 res=1 pid=50"),
                (CONFIG_CHANGE, "audit(1.0:2): auid=0 ses=1 op=remove_rule key=(null) list=4 res=0 pid=77"),
            ],
        );
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0]["op"], "audit_config");
        assert_eq!(ev[0]["detail"], "remove_rule");
    }

    #[test]
    fn watched_writes_become_fs_local_events() {
        let mut p = AuditParser::new(X86, None, false);
        let ev = run(
            &mut p,
            &[
                (
                    SYSCALL,
                    r#"audit(1.0:3): arch=c000003e syscall=257 success=yes exit=3 pid=20 uid=1000 euid=1000 exe="/bin/sh""#,
                ),
                (PATH, r#"audit(1.0:3): item=0 name="/tmp/" inode=1"#),
                (PATH, r#"audit(1.0:3): item=1 name="/tmp/payload" inode=2"#),
                (EOE, "audit(1.0:3): "),
            ],
        );
        assert_eq!(ev[0]["kind"], "fs.local.write");
        assert_eq!(ev[0]["paths"], serde_json::json!(["/tmp/", "/tmp/payload"]));
    }

    #[test]
    fn hostile_input_is_bounded() {
        let mut p = AuditParser::new(X86, None, false);
        let mut out = Vec::new();
        for i in 0..2000u64 {
            let t = format!("audit(1.0:{i}): arch=c000003e syscall=59 pid=1");
            p.push(SYSCALL, t.as_bytes(), &mut out);
        }
        assert!(p.pending.len() <= MAX_PENDING);
        p.push(SYSCALL, b"garbage", &mut out);
        p.push(SYSCALL, "audit(\u{0}".as_bytes(), &mut out);
        assert!(p.malformed >= 2);
        p.flush(&mut out);
        assert!(p.pending.is_empty());
    }
}
