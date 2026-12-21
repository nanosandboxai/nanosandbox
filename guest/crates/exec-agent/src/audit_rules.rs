//! Pure pieces of the audit relay (`exec-agent monitor`, activity-monitoring
//! design §6.7): the v1 rule set, per-architecture syscall numbers, and the
//! byte layout of the kernel's audit netlink messages (`linux/audit.h`). The
//! I/O lives in `monitor.rs` (Linux only); everything here is testable on
//! any host.

use nanosb_protocol::activity_relay::syscalls;

/// `AUDIT_GET`, `AUDIT_SET`, `AUDIT_ADD_RULE`, `AUDIT_LIST_RULES`.
pub const AUDIT_GET: u16 = 1000;
pub const AUDIT_SET: u16 = 1001;
pub const AUDIT_ADD_RULE: u16 = 1011;

const AUDIT_STATUS_ENABLED: u32 = 0x1;
const AUDIT_STATUS_FAILURE: u32 = 0x2;
const AUDIT_STATUS_PID: u32 = 0x4;
const AUDIT_STATUS_BACKLOG_LIMIT: u32 = 0x10;
const AUDIT_STATUS_BACKLOG_WAIT_TIME: u32 = 0x20;

const AUDIT_FILTER_EXIT: u32 = 0x04;
const AUDIT_ALWAYS: u32 = 2;
const AUDIT_BITMASK_SIZE: usize = 64;
const AUDIT_MAX_FIELDS: usize = 64;
const AUDIT_ARCH: u32 = 11;
const AUDIT_DIR: u32 = 107;
const AUDIT_PERM: u32 = 106;
const AUDIT_EQUAL: u32 = 0x4000_0000;
const AUDIT_PERM_WRITE: u32 = 2;
const AUDIT_PERM_ATTR: u32 = 8;

/// `AUDIT_FAIL_PRINTK`: a full backlog is logged, never a kernel panic.
pub const FAILURE_PRINTK: u32 = 1;
/// Kernel queue for records the relay has not read yet.
pub const BACKLOG_LIMIT: u32 = 8192;

/// The guest architecture the rules are built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Aarch64,
}

impl Arch {
    pub fn current() -> Option<Self> {
        if cfg!(target_arch = "x86_64") {
            Some(Self::X86_64)
        } else if cfg!(target_arch = "aarch64") {
            Some(Self::Aarch64)
        } else {
            None
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
        }
    }

    /// `AUDIT_ARCH_*` value for the `arch` field.
    pub fn audit_arch(self) -> u32 {
        match self {
            Self::X86_64 => 0xC000_003E,
            Self::Aarch64 => 0xC000_00B7,
        }
    }

    /// Syscall number by name (tables shared with the host's parser).
    pub fn syscall(self, name: &str) -> Option<u32> {
        syscalls::number(self.audit_arch(), name)
    }

    /// Syscall name by number.
    pub fn syscall_name(self, nr: u32) -> Option<&'static str> {
        syscalls::name(self.audit_arch(), nr)
    }
}

/// Rule set v1, syscall-exit rules (design §6.7). Left out, on purpose:
/// `exit_group` and `clone` (spike B measured them as the bulk of the
/// overhead; process ends come from the exec channel), and `sendto` /
/// `sendmsg` / `sendmmsg`: "unconnected sockets only" needs a filter on the
/// destination argument, which audit cannot express (it filters `a0`-`a3`;
/// `dest_addr` is the fifth), and unfiltered they log every TCP write.
/// Unconnected UDP traffic is recorded by the network tap instead.
pub const PROCESS: &[&str] = &["execve", "execveat"];
pub const NETWORK: &[&str] = &["connect", "bind", "accept", "accept4"];
pub const PRIVILEGE: &[&str] = &[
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
pub const TAMPER: &[&str] = &[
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
];
/// Syscalls that can change a file; directory watches apply to these only. A
/// watch on every syscall makes the kernel evaluate it at each syscall exit
/// (every read and write), which spike B measured as most of the cost.
pub const FILE_CHANGE: &[&str] = &[
    "open",
    "openat",
    "openat2",
    "creat",
    "truncate",
    "ftruncate",
    "rename",
    "renameat",
    "renameat2",
    "unlink",
    "unlinkat",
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

/// Directories whose writes are watched (write and attribute changes, any
/// process): scratch space off virtiofs, and the persistence and credential
/// targets of a disk-image rootfs, which the virtiofs file tap cannot see.
/// Not `/home` or `/work`: project trees are large and on virtiofs shares.
pub const WATCHED_DIRS: &[&str] = &[
    "/tmp",
    "/dev/shm",
    "/run",
    "/etc",
    "/root",
    "/usr/local/bin",
];

/// One `struct audit_rule_data` (`linux/audit.h`), native endian.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    mask: [u32; AUDIT_BITMASK_SIZE],
    fields: Vec<(u32, u32, u32)>, // (field, op, value)
    buf: Vec<u8>,
}

impl Rule {
    fn exit(arch: Arch) -> Self {
        Self {
            mask: [0; AUDIT_BITMASK_SIZE],
            fields: vec![(AUDIT_ARCH, AUDIT_EQUAL, arch.audit_arch())],
            buf: Vec::new(),
        }
    }

    /// A syscall-exit rule for `names` (those the architecture has).
    pub fn syscalls(arch: Arch, names: &[&str]) -> Self {
        let mut r = Self::exit(arch);
        for nr in names.iter().filter_map(|n| arch.syscall(n)) {
            r.mask[(nr / 32) as usize] |= 1 << (nr % 32);
        }
        r
    }

    /// A directory watch: writes and attribute changes under `dir`.
    pub fn dir_watch(arch: Arch, dir: &str) -> Self {
        // Only on file-changing syscalls (`FILE_CHANGE`); `perm` then keeps
        // the writes and attribute changes.
        let mut r = Self::syscalls(arch, FILE_CHANGE);
        r.fields.push((AUDIT_DIR, AUDIT_EQUAL, dir.len() as u32));
        r.fields
            .push((AUDIT_PERM, AUDIT_EQUAL, AUDIT_PERM_WRITE | AUDIT_PERM_ATTR));
        r.buf = dir.as_bytes().to_vec();
        r
    }

    /// Whether the rule selects syscall `nr`.
    pub fn has_syscall(&self, nr: u32) -> bool {
        self.mask[(nr / 32) as usize] & (1 << (nr % 32)) != 0
    }

    /// The `audit_rule_data` bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut fields = [0u32; AUDIT_MAX_FIELDS];
        let mut values = [0u32; AUDIT_MAX_FIELDS];
        let mut flags = [0u32; AUDIT_MAX_FIELDS];
        for (i, (f, op, v)) in self.fields.iter().enumerate().take(AUDIT_MAX_FIELDS) {
            fields[i] = *f;
            flags[i] = *op;
            values[i] = *v;
        }
        let mut out = Vec::with_capacity(1040 + self.buf.len());
        for v in [AUDIT_FILTER_EXIT, AUDIT_ALWAYS, self.fields.len() as u32] {
            out.extend_from_slice(&v.to_ne_bytes());
        }
        for arr in [&self.mask, &fields, &values, &flags] {
            for v in arr.iter() {
                out.extend_from_slice(&v.to_ne_bytes());
            }
        }
        out.extend_from_slice(&(self.buf.len() as u32).to_ne_bytes());
        out.extend_from_slice(&self.buf);
        out
    }
}

/// Every rule of set v1 for `arch`.
pub fn rule_set(arch: Arch) -> Vec<Rule> {
    let mut rules = syscall_rules(arch);
    rules.extend(watch_rules(arch));
    rules
}

/// The syscall rules of set v1 (path-independent).
pub fn syscall_rules(arch: Arch) -> Vec<Rule> {
    vec![
        Rule::syscalls(arch, PROCESS),
        Rule::syscalls(arch, NETWORK),
        Rule::syscalls(arch, PRIVILEGE),
        Rule::syscalls(arch, TAMPER),
    ]
}

/// The directory watches of set v1. Paths resolve in the root of the
/// process that adds them, so in disk mode they are added after
/// `exec-agent boot` switched into the image's root.
pub fn watch_rules(arch: Arch) -> Vec<Rule> {
    WATCHED_DIRS
        .iter()
        .map(|d| Rule::dir_watch(arch, d))
        .collect()
}

/// One `struct audit_status` for `AUDIT_SET` (44 bytes, native endian).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Status {
    pub mask: u32,
    pub enabled: u32,
    pub failure: u32,
    pub pid: u32,
    pub rate_limit: u32,
    pub backlog_limit: u32,
    pub lost: u32,
    pub backlog: u32,
    pub version: u32,
    pub backlog_wait_time: u32,
    pub backlog_wait_time_actual: u32,
}

pub const STATUS_LEN: usize = 44;

impl Status {
    /// Register `pid` as the audit daemon, enable audit, log (not panic) on a
    /// full backlog, and never make syscalls wait for the backlog.
    pub fn register(pid: u32) -> Self {
        Self {
            mask: AUDIT_STATUS_PID
                | AUDIT_STATUS_ENABLED
                | AUDIT_STATUS_FAILURE
                | AUDIT_STATUS_BACKLOG_LIMIT
                | AUDIT_STATUS_BACKLOG_WAIT_TIME,
            enabled: 1,
            failure: FAILURE_PRINTK,
            pid,
            backlog_limit: BACKLOG_LIMIT,
            backlog_wait_time: 0,
            ..Self::default()
        }
    }

    /// Lock the configuration until reboot (`enabled = 2`, immutable).
    pub fn lock() -> Self {
        Self {
            mask: AUDIT_STATUS_ENABLED,
            enabled: 2,
            ..Self::default()
        }
    }

    pub fn encode(&self) -> [u8; STATUS_LEN] {
        let mut out = [0u8; STATUS_LEN];
        let v = [
            self.mask,
            self.enabled,
            self.failure,
            self.pid,
            self.rate_limit,
            self.backlog_limit,
            self.lost,
            self.backlog,
            self.version,
            self.backlog_wait_time,
            self.backlog_wait_time_actual,
        ];
        for (i, x) in v.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&x.to_ne_bytes());
        }
        out
    }

    /// Parse an `AUDIT_GET` reply (older kernels send fewer fields).
    pub fn decode(b: &[u8]) -> Option<Self> {
        let at = |i: usize| -> u32 {
            b.get(i * 4..i * 4 + 4)
                .map(|s| u32::from_ne_bytes([s[0], s[1], s[2], s[3]]))
                .unwrap_or(0)
        };
        if b.len() < 32 {
            return None;
        }
        Some(Self {
            mask: at(0),
            enabled: at(1),
            failure: at(2),
            pid: at(3),
            rate_limit: at(4),
            backlog_limit: at(5),
            lost: at(6),
            backlog: at(7),
            version: at(8),
            backlog_wait_time: at(9),
            backlog_wait_time_actual: at(10),
        })
    }
}

/// First audit record type: records use a payload-only `nlmsg_len`.
pub const AUDIT_FIRST_RECORD: u16 = 1100;

/// `NLM_F_REQUEST | NLM_F_ACK`.
pub const NLM_F_REQUEST_ACK: u16 = 0x1 | 0x4;
/// `NLMSG_ERROR`.
pub const NLMSG_ERROR: u16 = 2;

/// One netlink message: 16-byte `nlmsghdr` + payload, padded to 4 bytes.
pub fn nlmsg(msg_type: u16, flags: u16, seq: u32, payload: &[u8]) -> Vec<u8> {
    let len = 16 + payload.len();
    let mut out = Vec::with_capacity((len + 3) & !3);
    out.extend_from_slice(&(len as u32).to_ne_bytes());
    out.extend_from_slice(&msg_type.to_ne_bytes());
    out.extend_from_slice(&flags.to_ne_bytes());
    out.extend_from_slice(&seq.to_ne_bytes());
    out.extend_from_slice(&0u32.to_ne_bytes()); // port id: the kernel
    out.extend_from_slice(payload);
    out.resize((len + 3) & !3, 0);
    out
}

/// Split a netlink datagram into `(type, payload)` messages.
pub fn parse_nlmsgs(mut b: &[u8]) -> Vec<(u16, &[u8])> {
    let mut out = Vec::new();
    while b.len() >= 16 {
        let len = u32::from_ne_bytes([b[0], b[1], b[2], b[3]]) as usize;
        let t = u16::from_ne_bytes([b[4], b[5]]);
        // Audit *records* (type >= 1100) break the netlink convention: the
        // kernel sets `nlmsg_len` to the payload length only, without the
        // header (`audit_log_end`: "audit length doesn't include header").
        // Each comes in its own datagram, so take the payload and stop.
        if t >= AUDIT_FIRST_RECORD {
            out.push((t, &b[16..(16 + len).min(b.len())]));
            break;
        }
        if len < 16 || len > b.len() {
            break;
        }
        out.push((t, &b[16..len]));
        let next = (len + 3) & !3;
        if next >= b.len() {
            break;
        }
        b = &b[next..];
    }
    out
}

/// The sequence number an `NLMSG_ERROR` payload answers: the payload is
/// `[errno i32][the request's nlmsghdr]`, whose `seq` is at offset 8.
pub fn nlmsg_ack_seq(payload: &[u8]) -> Option<u32> {
    payload
        .get(12..16)
        .map(|s| u32::from_ne_bytes([s[0], s[1], s[2], s[3]]))
}

/// The errno of an `NLMSG_ERROR` payload (0 is an ACK).
pub fn nlmsg_errno(payload: &[u8]) -> Option<i32> {
    payload
        .get(..4)
        .map(|s| -i32::from_ne_bytes([s[0], s[1], s[2], s[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_rule_syscall_exists_on_both_architectures() {
        for arch in [Arch::X86_64, Arch::Aarch64] {
            for name in PROCESS.iter().chain(NETWORK).chain(PRIVILEGE).chain(TAMPER) {
                assert!(arch.syscall(name).is_some(), "{name} on {arch:?}");
            }
            for name in ["execve", "connect", "io_uring_setup"] {
                let nr = arch.syscall(name).unwrap();
                assert_eq!(arch.syscall_name(nr), Some(name));
            }
        }
        assert_eq!(Arch::X86_64.syscall("execve"), Some(59));
        assert_eq!(Arch::Aarch64.syscall("execve"), Some(221));
    }

    #[test]
    fn rule_bytes_match_audit_rule_data() {
        let r = Rule::syscalls(Arch::X86_64, &["execve", "connect"]);
        let b = r.encode();
        assert_eq!(b.len(), 1040, "3 + 4*64 u32 + buflen");
        let u = |i: usize| u32::from_ne_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
        assert_eq!((u(0), u(1), u(2)), (AUDIT_FILTER_EXIT, AUDIT_ALWAYS, 1));
        // mask starts at word 3: execve 59 -> word 1 bit 27; connect 42 -> word 1 bit 10.
        assert_eq!(u(3 + 1), (1 << 27) | (1 << 10));
        assert!(r.has_syscall(59) && r.has_syscall(42) && !r.has_syscall(2));
        // fields[0] = AUDIT_ARCH, values[0] = arch, fieldflags[0] = equal.
        assert_eq!(u(3 + 64), AUDIT_ARCH);
        assert_eq!(u(3 + 128), 0xC000_003E);
        assert_eq!(u(3 + 192), AUDIT_EQUAL);
        assert_eq!(u(3 + 256), 0, "no string buffer");
    }

    #[test]
    fn dir_watch_carries_its_path() {
        let b = Rule::dir_watch(Arch::Aarch64, "/tmp").encode();
        assert_eq!(b.len(), 1040 + 4);
        assert_eq!(&b[1040..], b"/tmp");
        let u = |i: usize| u32::from_ne_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
        assert_eq!(u(2), 3, "arch, dir and perm fields");
        assert_eq!(u(3 + 64 + 1), AUDIT_DIR);
        assert_eq!(u(3 + 128 + 1), 4, "dir value is the path length");
        assert_eq!(u(3 + 256), 4, "buflen");
    }

    #[test]
    fn rule_set_has_syscall_and_watch_rules() {
        let rules = rule_set(Arch::X86_64);
        assert_eq!(rules.len(), 4 + WATCHED_DIRS.len());
        assert!(rules[0].has_syscall(59));
        assert!(rules[3].has_syscall(425), "io_uring_setup is a tamper rule");
        let watch = rules.last().unwrap();
        assert!(
            watch.has_syscall(257) && watch.has_syscall(82),
            "openat and rename are watched"
        );
        assert!(
            !watch.has_syscall(0) && !watch.has_syscall(1),
            "read and write are not"
        );
        for arch in [Arch::X86_64, Arch::Aarch64] {
            assert!(arch.syscall("openat").is_some() && arch.syscall("fchmodat").is_some());
        }
    }

    #[test]
    fn status_round_trips_and_registers_safely() {
        let s = Status::register(42);
        assert_eq!(s.failure, FAILURE_PRINTK, "never AUDIT_FAIL_PANIC");
        assert_eq!(s.backlog_wait_time, 0, "never make syscalls wait");
        assert_eq!(Status::decode(&s.encode()), Some(s));
        assert_eq!(Status::lock().enabled, 2);
        assert_eq!(Status::decode(&[0; 8]), None);
    }

    #[test]
    fn netlink_messages_round_trip() {
        let m1 = nlmsg(AUDIT_SET, NLM_F_REQUEST_ACK, 1, &Status::lock().encode());
        assert_eq!(m1.len() % 4, 0);
        let mut both = m1.clone();
        both.extend(nlmsg(NLMSG_ERROR, 0, 1, &0i32.to_ne_bytes()));
        let msgs = parse_nlmsgs(&both);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].0, AUDIT_SET);
        assert_eq!(msgs[0].1.len(), STATUS_LEN);
        assert_eq!(nlmsg_errno(msgs[1].1), Some(0));
        // A real ACK echoes the request's header after the errno.
        let req = nlmsg(AUDIT_ADD_RULE, NLM_F_REQUEST_ACK, 7, &[]);
        let mut ack = 0i32.to_ne_bytes().to_vec();
        ack.extend_from_slice(&req[..16]);
        assert_eq!(nlmsg_ack_seq(&ack), Some(7));
        assert_eq!(nlmsg_errno(&ack), Some(0));
        assert_eq!(nlmsg_ack_seq(&[0; 8]), None);
        assert!(parse_nlmsgs(&[1, 2, 3]).is_empty());
        // A kernel audit record: nlmsg_len counts the payload only.
        let text = b"audit(1797867575.680:39): argc=3 a0=\"/bin/ls\" a1=\"-la\" a2=\"/etc\"";
        let mut rec = (text.len() as u32).to_ne_bytes().to_vec();
        rec.extend_from_slice(&1309u16.to_ne_bytes());
        rec.extend_from_slice(&[0; 10]);
        rec.extend_from_slice(text);
        let msgs = parse_nlmsgs(&rec);
        assert_eq!(
            msgs,
            vec![(1309, &text[..])],
            "the whole record, not 16 bytes short"
        );
    }
}
