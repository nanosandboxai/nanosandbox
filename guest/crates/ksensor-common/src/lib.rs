//! Binary record ABI of the eBPF kernel sensor (design
//! `docs/plans/2026-12-21-ebpf-kernel-sensor-design.md` §4.2–4.3).
//!
//! The eBPF programs write these records into one ring buffer; the guest
//! relay (`exec-agent monitor`) forwards each one unchanged in a `Record`
//! frame of `nanosb_protocol::activity_relay` (`[frame u64][record type
//! u16][record bytes]`, the record type equals [`RecordHeader::kind`]); the
//! host (`nanosb_monitor::ksensor`) turns it into the activity events the
//! audit sensor produced before.
//!
//! # Rules of the ABI
//!
//! - `#[repr(C)]`, little-endian, every padding byte an explicit `_pad*`
//!   field (written as zero), so the layout is the same on x86_64, aarch64
//!   and `bpfel`. Each size is checked at compile time below.
//! - No `bool`, no enums: flags are bits in [`RecordHeader::flags`], kinds and
//!   operations are `u16` constants ([`kind`], [`op`]).
//! - Strings are fixed byte arrays with a used length; a string that did not
//!   fit sets its `TRUNC_*` flag. `comm` is NUL-padded (at most 16 bytes).
//! - Every final record carries the syscall result in
//!   [`RecordHeader::result`]: `>= 0` success, `-errno` (−4095..=−1) failure.
//!   [`RESULT_PENDING`] may be used inside the sensor while a record waits
//!   for its result and is never sent; the host rejects it.
//! - A record is exactly `size_of` its struct; the host rejects any other
//!   length. Changing a layout bumps [`ABI_VERSION`] (sent in the relay
//!   hello).
//! - Large records (`Exec`, `FileChange`) exceed the 512-byte BPF stack; the
//!   programs build them in per-CPU scratch maps or directly in a ring-buffer
//!   reservation.
//!
//! # Common header (40 bytes, every record starts with it)
//!
//! | off | field | type | meaning |
//! |---|---|---|---|
//! | 0 | `kind` | u16 | [`kind`] constant; equals the frame's record type |
//! | 2 | `flags` | u16 | [`flags`] bits |
//! | 4 | `pid` | u32 | thread id (kernel `pid`) |
//! | 8 | `tgid` | u32 | process id (kernel `tgid`; the event's `pid`) |
//! | 12 | `ppid` | u32 | parent's tgid (`real_parent`) |
//! | 16 | `uid` | u32 | real uid when the hook ran |
//! | 20 | `euid` | u32 | effective uid when the hook ran |
//! | 24 | `ktime_ns` | u64 | `bpf_ktime_get_ns()` |
//! | 32 | `result` | i64 | syscall result (see above) |
//!
//! # Records (offsets from the start of the record)
//!
//! [`Exec`] (`kind::EXEC`, 4680 bytes): 40 `op` u16, 42 `argc` u16, 44
//! `argv_len` u16, 46 `exe_len` u16, 48 `cwd_len` u16, 50 `_pad0` u16, 52
//! `_pad1` u32, 56 `comm` [16], 72 `exe` [256], 328 `cwd` [256], 584 `argv`
//! [4096]. `argv` holds `argc` arguments, each followed by a NUL; when the
//! buffer or the [`MAX_ARGS`] limit cut the list, `argc` counts the
//! arguments copied (the last one possibly cut, still NUL-terminated) and
//! `TRUNC_ARGV` is set. The header's uid/euid are the credentials after the
//! exec.
//!
//! [`Exit`] (`kind::EXIT`, 64 bytes): 40 `exit_code` u32 (the kernel's wait
//! status: `code << 8 | signal`), 44 `_pad0` u32, 48 `comm` [16]. Sent once
//! per process (when the whole thread group has exited), `result` 0.
//!
//! [`Fork`] (`kind::FORK`, 72 bytes): 40 `child_pid` u32, 44 `child_tgid`
//! u32, 48 `clone_flags` u64, 56 `comm` [16]. Internal: no event; the host
//! uses it for the process's executable (lineage).
//!
//! [`Sock`] = [`Connect`] / [`Bind`] / [`Accept`] (`kind::CONNECT`,
//! `kind::BIND`, `kind::ACCEPT`, 192 bytes): 40 `op` u16, 42 `family` u16
//! (`AF_*`), 44 `port` u16 (host order), 46 `path_len` u16, 48 `comm` [16],
//! 64 `addr` [16] (IPv4 in the first 4 bytes, network order), 80 `path` [108]
//! (`AF_UNIX` `sun_path`), 188 `_pad0` [4]. `NO_ADDR` when the call had no
//! address (e.g. `sendmsg` on a connected socket, `accept`).
//!
//! [`Priv`] (`kind::PRIV`, 120 bytes): 40 `op` u16, 42 `_pad0` u16, 44
//! `_pad1` u32, 48 `comm` [16], 64 `new_uid`, 68 `new_euid`, 72 `new_suid`,
//! 76 `new_fsuid`, 80 `new_gid`, 84 `new_egid`, 88 `new_sgid`, 92
//! `new_fsgid` (u32 each), 96 `cap_effective` u64, 104 `cap_permitted` u64,
//! 112 `cap_inheritable` u64. The header's uid/euid are the ids before the
//! call; the `new_*` ids are what the call asks for.
//!
//! [`Tamper`] (`kind::TAMPER`, 72 bytes): 40 `op` u16, 42 `_pad0` u16, 44
//! `target_pid` u32 (signal / ptrace target, 0 if none), 48 `comm` [16], 64
//! `arg` u64 (the `bpf` command, `ptrace` request, signal number or mount
//! flags). `DENIED` when the sensor refused the call (`result` is then
//! `-EPERM`).
//!
//! [`FileChange`] (`kind::FILE_CHANGE`, 584 bytes): 40 `op` u16, 42
//! `path_len` u16, 44 `path2_len` u16, 46 `_pad0` u16, 48 `comm` [16], 64
//! `mode` u32 (open flags or new mode), 68 `_pad1` u32, 72 `path` [256], 328
//! `path2` [256]. Absolute guest paths under a watched directory; `path2` is
//! the new name of a rename / link / symlink.
//!
//! [`Ns`] (`kind::NS`, 72 bytes): 40 `op` u16, 42 `_pad0` u16, 44 `nstype`
//! u32 (`setns`), 48 `comm` [16], 64 `flags` u64 (`CLONE_NEW*` of
//! `unshare` / `clone` / `clone3`). `clone` and `clone3` are sent only with
//! namespace flags.
//!
//! [`Memfd`] (`kind::MEMFD`, 64 bytes): 40 `op` u16, 42 `_pad0` u16, 44
//! `flags` u32, 48 `comm` [16].
//!
//! [`Chroot`] (`kind::CHROOT`, 64 bytes): 40 `op` u16 (`chroot`,
//! `pivot_root`), 42 `_pad0` u16, 44 `_pad1` u32, 48 `comm` [16].
//!
//! [`Reboot`] (`kind::REBOOT`, 64 bytes): 40 `op` u16, 42 `_pad0` u16, 44
//! `cmd` u32, 48 `comm` [16].

#![cfg_attr(not(test), no_std)]

use core::mem::size_of;

pub mod btf;
pub mod decide;
pub mod kern;
pub mod programs;
pub mod sysno;

/// Version of this ABI; the relay sends it in its hello (`abi`).
pub const ABI_VERSION: u16 = 1;

/// Marks a record whose result is not known yet. Never sent.
pub const RESULT_PENDING: i64 = i64::MIN;
/// Lowest valid failure result (`-MAX_ERRNO`).
pub const MIN_ERRNO_RESULT: i64 = -4095;

pub const COMM_LEN: usize = 16;
pub const PATH_LEN: usize = 256;
pub const ARGV_LEN: usize = 4096;
pub const UNIX_PATH_LEN: usize = 108;
/// Most arguments copied into [`Exec::argv`].
pub const MAX_ARGS: usize = 256;

/// Record kinds (`RecordHeader::kind`, and the frame's record type).
pub mod kind {
    pub const EXEC: u16 = 1;
    pub const EXIT: u16 = 2;
    pub const FORK: u16 = 3;
    pub const CONNECT: u16 = 4;
    pub const BIND: u16 = 5;
    pub const ACCEPT: u16 = 6;
    pub const PRIV: u16 = 7;
    pub const TAMPER: u16 = 8;
    pub const FILE_CHANGE: u16 = 9;
    pub const NS: u16 = 10;
    pub const MEMFD: u16 = 11;
    pub const CHROOT: u16 = 12;
    pub const REBOOT: u16 = 13;
}

/// `RecordHeader::flags` bits.
pub mod flags {
    pub const TRUNC_EXE: u16 = 1 << 0;
    pub const TRUNC_CWD: u16 = 1 << 1;
    pub const TRUNC_ARGV: u16 = 1 << 2;
    pub const TRUNC_PATH: u16 = 1 << 3;
    pub const TRUNC_PATH2: u16 = 1 << 4;
    /// The sensor denied the call (tamper protection, design §4.4).
    pub const DENIED: u16 = 1 << 8;
    /// A socket call without a destination address.
    pub const NO_ADDR: u16 = 1 << 9;
    /// Every defined bit; a record with any other bit set is rejected.
    pub const ALL: u16 =
        TRUNC_EXE | TRUNC_CWD | TRUNC_ARGV | TRUNC_PATH | TRUNC_PATH2 | DENIED | NO_ADDR;
}

/// Operations: the syscall a record stands for. The host's events carry
/// [`op::name`] as `op`, the same names the audit sensor used.
pub mod op {
    pub const EXECVE: u16 = 1;
    pub const EXECVEAT: u16 = 2;

    pub const CONNECT: u16 = 10;
    pub const BIND: u16 = 11;
    pub const ACCEPT: u16 = 12;
    pub const ACCEPT4: u16 = 13;
    pub const SENDTO: u16 = 14;
    pub const SENDMSG: u16 = 15;
    pub const SENDMMSG: u16 = 16;

    pub const SETUID: u16 = 20;
    pub const SETGID: u16 = 21;
    pub const SETREUID: u16 = 22;
    pub const SETREGID: u16 = 23;
    pub const SETRESUID: u16 = 24;
    pub const SETRESGID: u16 = 25;
    pub const SETFSUID: u16 = 26;
    pub const SETFSGID: u16 = 27;
    pub const CAPSET: u16 = 28;

    pub const UNSHARE: u16 = 30;
    pub const SETNS: u16 = 31;
    pub const CLONE: u16 = 32;
    pub const CLONE3: u16 = 33;

    pub const PTRACE: u16 = 40;
    pub const PROCESS_VM_WRITEV: u16 = 41;
    pub const KILL: u16 = 42;
    pub const TGKILL: u16 = 43;
    pub const TKILL: u16 = 44;
    pub const MOUNT: u16 = 45;
    pub const UMOUNT2: u16 = 46;
    pub const MOVE_MOUNT: u16 = 47;
    pub const BPF: u16 = 48;
    pub const PERF_EVENT_OPEN: u16 = 49;
    pub const IO_URING_SETUP: u16 = 50;
    pub const INIT_MODULE: u16 = 51;
    pub const FINIT_MODULE: u16 = 52;
    pub const DELETE_MODULE: u16 = 53;
    // Denial-only tamper ops (design §4.4): not recorded per call, only
    // when the sensor refuses an action against the relay or its files.
    /// `prlimit64` on the relay.
    pub const PRLIMIT64: u16 = 54;
    /// `sched_setscheduler` / `sched_setparam` / `sched_setattr` /
    /// `sched_setaffinity` on the relay (`arg` = the syscall number).
    pub const SCHED_SETSCHEDULER: u16 = 55;
    /// `setpriority` on the relay.
    pub const SETPRIORITY: u16 = 56;
    /// `ioprio_set` on the relay.
    pub const IOPRIO_SET: u16 = 57;
    /// A `SIGIO`/`SIGURG` owner signal (`fcntl(F_SETOWN/F_SETSIG)`) to the
    /// relay (`arg` = the signal).
    pub const FCNTL: u16 = 58;
    /// A write, create or remove in the BPF filesystem or in
    /// `/proc/<relay>/` (`arg` = the file op of the call, 0 if none).
    pub const PROTECTED_WRITE: u16 = 59;

    /// Ops that never stand for a recorded syscall: no syscall table entry
    /// and no `sys_exit_*` program.
    pub const DENIAL_ONLY: &[u16] = &[
        PRLIMIT64,
        SCHED_SETSCHEDULER,
        SETPRIORITY,
        IOPRIO_SET,
        FCNTL,
        PROTECTED_WRITE,
        CGROUP_MOVE,
    ];

    /// Whether `o` is a recorded syscall (not a denial-only op).
    pub fn is_syscall(o: u16) -> bool {
        name(o).is_some() && !DENIAL_ONLY.contains(&o)
    }

    pub const MEMFD_CREATE: u16 = 60;
    pub const CHROOT: u16 = 61;
    pub const PIVOT_ROOT: u16 = 62;
    pub const REBOOT: u16 = 63;

    pub const OPEN: u16 = 70;
    pub const OPENAT: u16 = 71;
    pub const OPENAT2: u16 = 72;
    pub const CREAT: u16 = 73;
    pub const TRUNCATE: u16 = 74;
    pub const FTRUNCATE: u16 = 75;
    pub const RENAME: u16 = 76;
    pub const RENAMEAT: u16 = 77;
    pub const RENAMEAT2: u16 = 78;
    pub const UNLINK: u16 = 79;
    pub const UNLINKAT: u16 = 80;
    pub const MKDIR: u16 = 81;
    pub const MKDIRAT: u16 = 82;
    pub const RMDIR: u16 = 83;
    pub const LINK: u16 = 84;
    pub const LINKAT: u16 = 85;
    pub const SYMLINK: u16 = 86;
    pub const SYMLINKAT: u16 = 87;
    pub const CHMOD: u16 = 88;
    pub const FCHMOD: u16 = 89;
    pub const FCHMODAT: u16 = 90;
    pub const CHOWN: u16 = 91;
    pub const FCHOWN: u16 = 92;
    pub const LCHOWN: u16 = 93;
    pub const FCHOWNAT: u16 = 94;
    pub const SETXATTR: u16 = 95;
    pub const LSETXATTR: u16 = 96;
    pub const FSETXATTR: u16 = 97;
    pub const REMOVEXATTR: u16 = 98;
    pub const LREMOVEXATTR: u16 = 99;
    pub const FREMOVEXATTR: u16 = 100;
    pub const MKNOD: u16 = 101;
    pub const MKNODAT: u16 = 102;
    pub const FCHMODAT2: u16 = 103;

    /// A cgroup move of the relay or init (PID 1) by another process
    /// (`tp_btf/cgroup_attach_task`, after the fact: no LSM hook can refuse
    /// it): a notice, not a denial (`arg` = 0).
    pub const CGROUP_MOVE: u16 = 104;

    /// Every operation and its syscall name.
    pub const NAMES: &[(u16, &str)] = &[
        (EXECVE, "execve"),
        (EXECVEAT, "execveat"),
        (CONNECT, "connect"),
        (BIND, "bind"),
        (ACCEPT, "accept"),
        (ACCEPT4, "accept4"),
        (SENDTO, "sendto"),
        (SENDMSG, "sendmsg"),
        (SENDMMSG, "sendmmsg"),
        (SETUID, "setuid"),
        (SETGID, "setgid"),
        (SETREUID, "setreuid"),
        (SETREGID, "setregid"),
        (SETRESUID, "setresuid"),
        (SETRESGID, "setresgid"),
        (SETFSUID, "setfsuid"),
        (SETFSGID, "setfsgid"),
        (CAPSET, "capset"),
        (UNSHARE, "unshare"),
        (SETNS, "setns"),
        (CLONE, "clone"),
        (CLONE3, "clone3"),
        (PTRACE, "ptrace"),
        (PROCESS_VM_WRITEV, "process_vm_writev"),
        (KILL, "kill"),
        (TGKILL, "tgkill"),
        (TKILL, "tkill"),
        (MOUNT, "mount"),
        (UMOUNT2, "umount2"),
        (MOVE_MOUNT, "move_mount"),
        (BPF, "bpf"),
        (PERF_EVENT_OPEN, "perf_event_open"),
        (IO_URING_SETUP, "io_uring_setup"),
        (INIT_MODULE, "init_module"),
        (FINIT_MODULE, "finit_module"),
        (DELETE_MODULE, "delete_module"),
        (PRLIMIT64, "prlimit64"),
        (SCHED_SETSCHEDULER, "sched_setscheduler"),
        (SETPRIORITY, "setpriority"),
        (IOPRIO_SET, "ioprio_set"),
        (FCNTL, "fcntl"),
        (PROTECTED_WRITE, "protected_write"),
        (MEMFD_CREATE, "memfd_create"),
        (CHROOT, "chroot"),
        (PIVOT_ROOT, "pivot_root"),
        (REBOOT, "reboot"),
        (OPEN, "open"),
        (OPENAT, "openat"),
        (OPENAT2, "openat2"),
        (CREAT, "creat"),
        (TRUNCATE, "truncate"),
        (FTRUNCATE, "ftruncate"),
        (RENAME, "rename"),
        (RENAMEAT, "renameat"),
        (RENAMEAT2, "renameat2"),
        (UNLINK, "unlink"),
        (UNLINKAT, "unlinkat"),
        (MKDIR, "mkdir"),
        (MKDIRAT, "mkdirat"),
        (RMDIR, "rmdir"),
        (LINK, "link"),
        (LINKAT, "linkat"),
        (SYMLINK, "symlink"),
        (SYMLINKAT, "symlinkat"),
        (CHMOD, "chmod"),
        (FCHMOD, "fchmod"),
        (FCHMODAT, "fchmodat"),
        (CHOWN, "chown"),
        (FCHOWN, "fchown"),
        (LCHOWN, "lchown"),
        (FCHOWNAT, "fchownat"),
        (SETXATTR, "setxattr"),
        (LSETXATTR, "lsetxattr"),
        (FSETXATTR, "fsetxattr"),
        (REMOVEXATTR, "removexattr"),
        (LREMOVEXATTR, "lremovexattr"),
        (FREMOVEXATTR, "fremovexattr"),
        (MKNOD, "mknod"),
        (MKNODAT, "mknodat"),
        (FCHMODAT2, "fchmodat2"),
        (CGROUP_MOVE, "cgroup_move"),
    ];

    /// The syscall name of `op`.
    pub fn name(op: u16) -> Option<&'static str> {
        let mut i = 0;
        while i < NAMES.len() {
            if NAMES[i].0 == op {
                return Some(NAMES[i].1);
            }
            i += 1;
        }
        None
    }

    /// The operation named `name`.
    pub fn by_name(name: &str) -> Option<u16> {
        NAMES.iter().find(|(_, n)| *n == name).map(|(op, _)| *op)
    }
}

/// Whether a record of kind `k` may carry operation `o`.
pub fn op_allowed(k: u16, o: u16) -> bool {
    use op::*;
    match k {
        kind::EXEC => matches!(o, EXECVE | EXECVEAT),
        kind::CONNECT => matches!(o, CONNECT | SENDTO | SENDMSG | SENDMMSG),
        kind::BIND => o == BIND,
        kind::ACCEPT => matches!(o, ACCEPT | ACCEPT4),
        kind::PRIV => (SETUID..=CAPSET).contains(&o),
        kind::NS => (UNSHARE..=CLONE3).contains(&o),
        kind::TAMPER => (PTRACE..=PROTECTED_WRITE).contains(&o) || o == CGROUP_MOVE,
        kind::MEMFD => o == MEMFD_CREATE,
        kind::CHROOT => matches!(o, CHROOT | PIVOT_ROOT),
        kind::REBOOT => o == REBOOT,
        kind::FILE_CHANGE => (OPEN..=FCHMODAT2).contains(&o),
        _ => false,
    }
}

/// The record kind of operation `o` (the one kind [`op_allowed`] accepts it
/// for), 0 for an unknown op.
pub const fn kind_of(o: u16) -> u16 {
    use op::*;
    match o {
        EXECVE | EXECVEAT => kind::EXEC,
        CONNECT | SENDTO | SENDMSG | SENDMMSG => kind::CONNECT,
        BIND => kind::BIND,
        ACCEPT | ACCEPT4 => kind::ACCEPT,
        SETUID..=CAPSET => kind::PRIV,
        UNSHARE..=CLONE3 => kind::NS,
        PTRACE..=PROTECTED_WRITE | CGROUP_MOVE => kind::TAMPER,
        MEMFD_CREATE => kind::MEMFD,
        CHROOT | PIVOT_ROOT => kind::CHROOT,
        REBOOT => kind::REBOOT,
        OPEN..=FCHMODAT2 => kind::FILE_CHANGE,
        _ => 0,
    }
}

/// `bpf()` commands and program types (`linux/bpf.h`, stable uapi), and the
/// tamper rules of design §4.4 for `lsm/bpf`.
/// When a record wakes the relay (design §4.3; user decision D1,
/// 2026-12-22). A wake-up per record costs an IPI and, in a VM, an exit on
/// every record (measured: +17 % on a C build). Records are submitted
/// without a wake-up; the relay drains the ring at least every
/// [`wake::DRAIN_MS`] and is woken at once when [`wake::FORCE_AT`] bytes
/// wait, so a burst is drained early. Loss accounting is unchanged: only a
/// failed reserve (a full ring) loses a record, and it is counted.
pub mod wake {
    /// `BPF_RB_NO_WAKEUP`.
    pub const NO_WAKEUP: u64 = 1;
    /// `BPF_RB_FORCE_WAKEUP`.
    pub const FORCE_WAKEUP: u64 = 2;
    /// Waiting bytes from which a record wakes the relay (1/8 of the
    /// 8 MiB ring).
    pub const FORCE_AT: u64 = 1 << 20;
    /// Longest time the relay sleeps between drains, in milliseconds.
    pub const DRAIN_MS: u64 = 20;

    /// Submit flags for a record when `waiting` bytes are in the ring
    /// (`bpf_ringbuf_query(BPF_RB_AVAIL_DATA)`).
    pub const fn submit_flags(waiting: u64) -> u64 {
        if waiting >= FORCE_AT {
            FORCE_WAKEUP
        } else {
            NO_WAKEUP
        }
    }
}

pub mod bpf {
    /// `enum bpf_cmd`.
    pub mod cmd {
        pub const MAP_CREATE: u32 = 0;
        pub const MAP_LOOKUP_ELEM: u32 = 1;
        pub const MAP_UPDATE_ELEM: u32 = 2;
        pub const MAP_DELETE_ELEM: u32 = 3;
        pub const MAP_GET_NEXT_KEY: u32 = 4;
        pub const PROG_LOAD: u32 = 5;
        pub const OBJ_PIN: u32 = 6;
        pub const OBJ_GET: u32 = 7;
        pub const PROG_ATTACH: u32 = 8;
        pub const PROG_DETACH: u32 = 9;
        pub const PROG_TEST_RUN: u32 = 10;
        pub const PROG_GET_NEXT_ID: u32 = 11;
        pub const MAP_GET_NEXT_ID: u32 = 12;
        pub const PROG_GET_FD_BY_ID: u32 = 13;
        pub const MAP_GET_FD_BY_ID: u32 = 14;
        pub const OBJ_GET_INFO_BY_FD: u32 = 15;
        pub const PROG_QUERY: u32 = 16;
        pub const RAW_TRACEPOINT_OPEN: u32 = 17;
        pub const BTF_LOAD: u32 = 18;
        pub const BTF_GET_FD_BY_ID: u32 = 19;
        pub const TASK_FD_QUERY: u32 = 20;
        pub const MAP_LOOKUP_AND_DELETE_ELEM: u32 = 21;
        pub const MAP_FREEZE: u32 = 22;
        pub const BTF_GET_NEXT_ID: u32 = 23;
        pub const MAP_LOOKUP_BATCH: u32 = 24;
        pub const MAP_LOOKUP_AND_DELETE_BATCH: u32 = 25;
        pub const MAP_UPDATE_BATCH: u32 = 26;
        pub const MAP_DELETE_BATCH: u32 = 27;
        pub const LINK_CREATE: u32 = 28;
        pub const LINK_UPDATE: u32 = 29;
        pub const LINK_GET_FD_BY_ID: u32 = 30;
        pub const LINK_GET_NEXT_ID: u32 = 31;
        pub const ENABLE_STATS: u32 = 32;
        pub const ITER_CREATE: u32 = 33;
        pub const LINK_DETACH: u32 = 34;
        pub const PROG_BIND_MAP: u32 = 35;
        pub const TOKEN_CREATE: u32 = 36;
    }

    /// `enum bpf_prog_type`.
    pub mod prog {
        pub const SOCKET_FILTER: u32 = 1;
        pub const KPROBE: u32 = 2;
        pub const SCHED_CLS: u32 = 3;
        pub const SCHED_ACT: u32 = 4;
        pub const TRACEPOINT: u32 = 5;
        pub const XDP: u32 = 6;
        pub const PERF_EVENT: u32 = 7;
        pub const CGROUP_SKB: u32 = 8;
        pub const CGROUP_SOCK: u32 = 9;
        pub const CGROUP_DEVICE: u32 = 15;
        pub const RAW_TRACEPOINT: u32 = 17;
        pub const CGROUP_SOCK_ADDR: u32 = 18;
        pub const CGROUP_SYSCTL: u32 = 23;
        pub const RAW_TRACEPOINT_WRITABLE: u32 = 24;
        pub const CGROUP_SOCKOPT: u32 = 25;
        pub const TRACING: u32 = 26;
        pub const STRUCT_OPS: u32 = 27;
        pub const EXT: u32 = 28;
        pub const LSM: u32 = 29;
    }

    /// Bits of the `SENSOR_IDS` map value: which kind of sensor object an id
    /// names (program, map and link ids are separate number spaces).
    pub mod sensor_id {
        pub const PROG: u8 = 1 << 0;
        pub const MAP: u8 = 1 << 1;
        pub const LINK: u8 = 1 << 2;
    }

    /// Program types nobody but the relay may load: everything that could
    /// observe or override the kernel (and so blind or replace the sensor):
    /// kprobe, tracepoint, perf-event, raw tracepoint, tracing
    /// (`fentry`/`fexit`/`tp_btf`/iterators), `EXT` (freplace), LSM, and
    /// `STRUCT_OPS` (sched_ext could starve the relay; runc does not use it).
    pub const fn prog_type_denied(prog_type: u32) -> bool {
        matches!(
            prog_type,
            prog::KPROBE
                | prog::TRACEPOINT
                | prog::PERF_EVENT
                | prog::RAW_TRACEPOINT
                | prog::RAW_TRACEPOINT_WRITABLE
                | prog::TRACING
                | prog::EXT
                | prog::LSM
                | prog::STRUCT_OPS
        )
    }

    /// Whether `lsm/bpf` lets a `bpf(cmd, attr)` call through (design §4.4).
    ///
    /// - The relay (it loads and runs the sensor) may do anything.
    /// - Any command aimed at a sensor object is refused: `*_GET_FD_BY_ID` of
    ///   a sensor program, map or link (the only way another process could
    ///   get a handle on one; the relay pins nothing and its fds are behind
    ///   `ptrace_access_check`), and with that every detach, link update and
    ///   map access. `target_is_sensor` says whether the call names one.
    /// - `PROG_LOAD` of a [`prog_type_denied`] type is refused.
    /// - Everything else is allowed, in particular the cgroup-device
    ///   programs runc loads and attaches for Docker.
    pub const fn bpf_cmd_allowed(
        cmd: u32,
        prog_type: u32,
        target_is_sensor: bool,
        caller_is_relay: bool,
    ) -> bool {
        if caller_is_relay {
            return true;
        }
        if target_is_sensor {
            return false;
        }
        !(cmd == cmd::PROG_LOAD && prog_type_denied(prog_type))
    }

    /// The `sensor_id` kind a command's `attr` id names, or 0 when the
    /// command names no object by id. (`prog_id`, `map_id` and `link_id` all
    /// sit at offset 0 of `union bpf_attr` for these commands.)
    pub const fn id_kind_of(cmd: u32) -> u8 {
        match cmd {
            cmd::PROG_GET_FD_BY_ID => sensor_id::PROG,
            cmd::MAP_GET_FD_BY_ID => sensor_id::MAP,
            cmd::LINK_GET_FD_BY_ID => sensor_id::LINK,
            _ => 0,
        }
    }

    /// `security_perf_event_open` `type` values (`linux/security.h`).
    pub mod perf {
        pub const OPEN: u32 = 0;
        pub const CPU: u32 = 1;
        pub const KERNEL: u32 = 2;
        pub const TRACEPOINT: u32 = 3;
    }

    /// Whether `lsm/perf_event_open` allows a check of `kind` (design §4.4:
    /// perf events that trace the kernel are refused for everyone but the
    /// relay; user-space profiling stays possible).
    pub const fn perf_open_allowed(kind: u32, caller_is_relay: bool) -> bool {
        caller_is_relay || !matches!(kind, perf::KERNEL | perf::TRACEPOINT)
    }
}
pub use bpf::bpf_cmd_allowed;

/// The header every record starts with.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RecordHeader {
    pub kind: u16,
    pub flags: u16,
    pub pid: u32,
    pub tgid: u32,
    pub ppid: u32,
    pub uid: u32,
    pub euid: u32,
    pub ktime_ns: u64,
    pub result: i64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exec {
    pub hdr: RecordHeader,
    pub op: u16,
    pub argc: u16,
    pub argv_len: u16,
    pub exe_len: u16,
    pub cwd_len: u16,
    pub _pad0: u16,
    pub _pad1: u32,
    pub comm: [u8; COMM_LEN],
    pub exe: [u8; PATH_LEN],
    pub cwd: [u8; PATH_LEN],
    pub argv: [u8; ARGV_LEN],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exit {
    pub hdr: RecordHeader,
    pub exit_code: u32,
    pub _pad0: u32,
    pub comm: [u8; COMM_LEN],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fork {
    pub hdr: RecordHeader,
    pub child_pid: u32,
    pub child_tgid: u32,
    pub clone_flags: u64,
    pub comm: [u8; COMM_LEN],
}

/// `connect` / `sendto` / `sendmsg`, `bind`, `accept` (one layout).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sock {
    pub hdr: RecordHeader,
    pub op: u16,
    pub family: u16,
    pub port: u16,
    pub path_len: u16,
    pub comm: [u8; COMM_LEN],
    pub addr: [u8; 16],
    pub path: [u8; UNIX_PATH_LEN],
    pub _pad0: [u8; 4],
}
pub type Connect = Sock;
pub type Bind = Sock;
pub type Accept = Sock;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Priv {
    pub hdr: RecordHeader,
    pub op: u16,
    pub _pad0: u16,
    pub _pad1: u32,
    pub comm: [u8; COMM_LEN],
    pub new_uid: u32,
    pub new_euid: u32,
    pub new_suid: u32,
    pub new_fsuid: u32,
    pub new_gid: u32,
    pub new_egid: u32,
    pub new_sgid: u32,
    pub new_fsgid: u32,
    pub cap_effective: u64,
    pub cap_permitted: u64,
    pub cap_inheritable: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tamper {
    pub hdr: RecordHeader,
    pub op: u16,
    pub _pad0: u16,
    pub target_pid: u32,
    pub comm: [u8; COMM_LEN],
    pub arg: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileChange {
    pub hdr: RecordHeader,
    pub op: u16,
    pub path_len: u16,
    pub path2_len: u16,
    pub _pad0: u16,
    pub comm: [u8; COMM_LEN],
    pub mode: u32,
    pub _pad1: u32,
    pub path: [u8; PATH_LEN],
    pub path2: [u8; PATH_LEN],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ns {
    pub hdr: RecordHeader,
    pub op: u16,
    pub _pad0: u16,
    pub nstype: u32,
    pub comm: [u8; COMM_LEN],
    pub flags: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Memfd {
    pub hdr: RecordHeader,
    pub op: u16,
    pub _pad0: u16,
    pub flags: u32,
    pub comm: [u8; COMM_LEN],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chroot {
    pub hdr: RecordHeader,
    pub op: u16,
    pub _pad0: u16,
    pub _pad1: u32,
    pub comm: [u8; COMM_LEN],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reboot {
    pub hdr: RecordHeader,
    pub op: u16,
    pub _pad0: u16,
    pub cmd: u32,
    pub comm: [u8; COMM_LEN],
}

const _: () = assert!(size_of::<RecordHeader>() == 40);
const _: () = assert!(size_of::<Exec>() == 4680);
const _: () = assert!(size_of::<Exit>() == 64);
const _: () = assert!(size_of::<Fork>() == 72);
const _: () = assert!(size_of::<Sock>() == 192);
const _: () = assert!(size_of::<Priv>() == 120);
const _: () = assert!(size_of::<Tamper>() == 72);
const _: () = assert!(size_of::<FileChange>() == 584);
const _: () = assert!(size_of::<Ns>() == 72);
const _: () = assert!(size_of::<Memfd>() == 64);
const _: () = assert!(size_of::<Chroot>() == 64);
const _: () = assert!(size_of::<Reboot>() == 64);
/// The largest record; must fit `activity_relay::MAX_PAYLOAD` (64 KiB) with
/// the 10-byte record prefix.
pub const MAX_RECORD: usize = size_of::<Exec>();
const _: () = assert!(MAX_RECORD + 10 <= 64 * 1024);

/// The exact length of a record of kind `k`, `None` for an unknown kind.
pub const fn record_size(k: u16) -> Option<usize> {
    Some(match k {
        kind::EXEC => size_of::<Exec>(),
        kind::EXIT => size_of::<Exit>(),
        kind::FORK => size_of::<Fork>(),
        kind::CONNECT | kind::BIND | kind::ACCEPT => size_of::<Sock>(),
        kind::PRIV => size_of::<Priv>(),
        kind::TAMPER => size_of::<Tamper>(),
        kind::FILE_CHANGE => size_of::<FileChange>(),
        kind::NS => size_of::<Ns>(),
        kind::MEMFD => size_of::<Memfd>(),
        kind::CHROOT => size_of::<Chroot>(),
        kind::REBOOT => size_of::<Reboot>(),
        _ => return None,
    })
}

/// A record type: plain integers and byte arrays, no implicit padding (the
/// size checks above), so every bit pattern is valid and its bytes are its
/// wire form on a little-endian machine.
///
/// # Safety
/// Implemented only for the `#[repr(C)]` records of this crate.
pub unsafe trait Record: Copy + 'static {
    const KIND_SIZE: usize;
    /// An all-zero record.
    fn zeroed() -> Self {
        // SAFETY: every field is an integer or a byte array (trait contract).
        unsafe { core::mem::zeroed() }
    }
    /// The record's bytes (its wire form on little-endian targets).
    fn as_bytes(&self) -> &[u8] {
        // SAFETY: `Self` has no padding and no invalid bit patterns (trait
        // contract); the slice covers exactly the value.
        unsafe { core::slice::from_raw_parts(self as *const Self as *const u8, Self::KIND_SIZE) }
    }
}

macro_rules! record {
    ($($t:ty),*) => {$(
        // SAFETY: `#[repr(C)]`, integers and byte arrays only, padding
        // explicit (sizes asserted above).
        unsafe impl Record for $t {
            const KIND_SIZE: usize = size_of::<$t>();
        }
    )*};
}
record!(
    RecordHeader,
    Exec,
    Exit,
    Fork,
    Sock,
    Priv,
    Tamper,
    FileChange,
    Ns,
    Memfd,
    Chroot,
    Reboot
);

/// Copy `src` into a fixed field; returns (used length, truncated).
pub fn put_str(dst: &mut [u8], src: &[u8]) -> (u16, bool) {
    let n = src.len().min(dst.len());
    dst[..n].copy_from_slice(&src[..n]);
    (n as u16, n < src.len())
}

#[cfg(test)]
mod tests {

    #[test]
    fn records_wake_the_relay_only_past_the_threshold() {
        assert_eq!(wake::submit_flags(0), wake::NO_WAKEUP);
        assert_eq!(wake::submit_flags(wake::FORCE_AT - 1), wake::NO_WAKEUP);
        assert_eq!(wake::submit_flags(wake::FORCE_AT), wake::FORCE_WAKEUP);
        assert_eq!(wake::submit_flags(u64::MAX), wake::FORCE_WAKEUP);
    }

    use super::*;
    use core::mem::offset_of;

    #[test]
    fn offsets_match_the_documented_layout() {
        assert_eq!(offset_of!(RecordHeader, ktime_ns), 24);
        assert_eq!(offset_of!(RecordHeader, result), 32);
        assert_eq!(offset_of!(Exec, comm), 56);
        assert_eq!(offset_of!(Exec, exe), 72);
        assert_eq!(offset_of!(Exec, cwd), 328);
        assert_eq!(offset_of!(Exec, argv), 584);
        assert_eq!(offset_of!(Exit, comm), 48);
        assert_eq!(offset_of!(Fork, clone_flags), 48);
        assert_eq!(offset_of!(Sock, addr), 64);
        assert_eq!(offset_of!(Sock, path), 80);
        assert_eq!(offset_of!(Priv, new_uid), 64);
        assert_eq!(offset_of!(Priv, cap_effective), 96);
        assert_eq!(offset_of!(Tamper, arg), 64);
        assert_eq!(offset_of!(FileChange, path), 72);
        assert_eq!(offset_of!(FileChange, path2), 328);
        assert_eq!(offset_of!(Ns, flags), 64);
        assert_eq!(offset_of!(Reboot, cmd), 44);
    }

    #[test]
    fn every_op_has_one_kind_and_a_unique_name() {
        let kinds = [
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
        ];
        for (o, name) in op::NAMES {
            let n = kinds.iter().filter(|k| op_allowed(**k, *o)).count();
            assert_eq!(n, 1, "{name} belongs to exactly one kind");
            assert_eq!(op::by_name(name), Some(*o));
            assert_eq!(op::name(*o), Some(*name));
        }
        assert!(!op_allowed(kind::EXIT, op::EXECVE));
        assert!(!op_allowed(kind::FORK, op::CLONE));
    }

    #[test]
    fn denial_only_ops_are_tamper_ops_without_a_syscall_program() {
        for o in op::DENIAL_ONLY {
            assert_eq!(kind_of(*o), kind::TAMPER, "{o}");
            assert!(op::name(*o).is_some());
            assert!(!op::is_syscall(*o));
        }
        assert!(op::is_syscall(op::OPENAT));
        assert!(op::DENIAL_ONLY.contains(&op::PROTECTED_WRITE));
        assert!(op::DENIAL_ONLY.contains(&op::PRLIMIT64));
    }

    #[test]
    fn kind_of_is_the_one_kind_op_allowed_accepts() {
        for (o, name) in op::NAMES {
            let k = kind_of(*o);
            assert!(k != 0 && op_allowed(k, *o), "{name}");
        }
        assert_eq!(kind_of(0), 0);
        assert_eq!(kind_of(9999), 0);
    }

    #[test]
    fn record_sizes_cover_every_kind() {
        for k in 1..=13 {
            assert!(record_size(k).is_some(), "kind {k}");
        }
        assert_eq!(record_size(0), None);
        assert_eq!(record_size(14), None);
        assert_eq!(record_size(kind::EXEC), Some(MAX_RECORD));
    }

    #[test]
    fn cgroup_device_prog_load_allowed() {
        use bpf::{cmd, prog};
        // runc / Docker on cgroup v2: device programs, and the other cgroup
        // and network types, load and attach as before.
        for t in [
            prog::CGROUP_DEVICE,
            prog::CGROUP_SKB,
            prog::CGROUP_SOCK,
            prog::CGROUP_SOCK_ADDR,
            prog::CGROUP_SYSCTL,
            prog::CGROUP_SOCKOPT,
            prog::SOCKET_FILTER,
            prog::SCHED_CLS,
            prog::XDP,
        ] {
            assert!(bpf_cmd_allowed(cmd::PROG_LOAD, t, false, false), "type {t}");
        }
        for c in [
            cmd::PROG_ATTACH,
            cmd::PROG_DETACH,
            cmd::LINK_CREATE,
            cmd::PROG_QUERY,
        ] {
            assert!(bpf_cmd_allowed(c, 0, false, false), "cmd {c}");
        }
    }

    #[test]
    fn tracing_lsm_ext_perf_prog_load_denied() {
        use bpf::{cmd, prog};
        for t in [
            prog::KPROBE,
            prog::TRACEPOINT,
            prog::PERF_EVENT,
            prog::RAW_TRACEPOINT,
            prog::RAW_TRACEPOINT_WRITABLE,
            prog::TRACING,
            prog::EXT,
            prog::LSM,
            prog::STRUCT_OPS,
        ] {
            assert!(
                !bpf_cmd_allowed(cmd::PROG_LOAD, t, false, false),
                "type {t}"
            );
        }
        // The program type only matters for loads.
        assert!(bpf_cmd_allowed(cmd::MAP_CREATE, prog::LSM, false, false));
    }

    #[test]
    fn detach_or_get_fd_of_sensor_object_denied() {
        use bpf::{cmd, id_kind_of, sensor_id};
        // What `lsm/bpf` enforces: a `*_GET_FD_BY_ID` naming a sensor
        // object (the only way to get a handle on one; detach, link update
        // and map access all need that handle) is refused.
        for (c, k) in [
            (cmd::PROG_GET_FD_BY_ID, sensor_id::PROG),
            (cmd::MAP_GET_FD_BY_ID, sensor_id::MAP),
            (cmd::LINK_GET_FD_BY_ID, sensor_id::LINK),
        ] {
            assert_eq!(id_kind_of(c), k, "cmd {c}");
            assert!(!bpf_cmd_allowed(c, 0, true, false), "cmd {c}");
            assert!(bpf_cmd_allowed(c, 0, false, false), "cmd {c}, other object");
        }
        // No other command names an object by id: the program never sets
        // `target_is_sensor` for them.
        for c in (0..=40).filter(|c| {
            !matches!(
                *c,
                cmd::PROG_GET_FD_BY_ID | cmd::MAP_GET_FD_BY_ID | cmd::LINK_GET_FD_BY_ID
            )
        }) {
            assert_eq!(id_kind_of(c), 0, "cmd {c}");
        }
    }

    #[test]
    fn relay_may_do_anything() {
        use bpf::prog;
        for c in 0..=40 {
            for t in [prog::LSM, prog::TRACING, prog::EXT, prog::CGROUP_DEVICE] {
                assert!(bpf_cmd_allowed(c, t, true, true), "cmd {c} type {t}");
                assert!(bpf_cmd_allowed(c, t, false, true), "cmd {c} type {t}");
            }
        }
    }

    #[test]
    fn unrelated_map_ops_allowed() {
        use bpf::cmd;
        for c in [
            cmd::MAP_CREATE,
            cmd::MAP_LOOKUP_ELEM,
            cmd::MAP_UPDATE_ELEM,
            cmd::MAP_DELETE_ELEM,
            cmd::MAP_GET_NEXT_KEY,
            cmd::MAP_GET_NEXT_ID,
            cmd::PROG_GET_NEXT_ID,
            cmd::BTF_LOAD,
            cmd::OBJ_GET_INFO_BY_FD,
            cmd::ENABLE_STATS,
        ] {
            assert!(bpf_cmd_allowed(c, 0, false, false), "cmd {c}");
        }
    }

    #[test]
    fn bytes_are_little_endian_fields() {
        let mut t = Tamper::zeroed();
        t.hdr.kind = kind::TAMPER;
        t.hdr.result = -1;
        t.op = op::PTRACE;
        let b = t.as_bytes();
        assert_eq!(b.len(), 72);
        assert_eq!(&b[..2], &kind::TAMPER.to_le_bytes());
        assert_eq!(&b[32..40], &(-1i64).to_le_bytes());
        assert_eq!(&b[40..42], &op::PTRACE.to_le_bytes());
        let mut f = [0u8; 4];
        assert_eq!(put_str(&mut f, b"abcdef"), (4, true));
        assert_eq!(put_str(&mut f, b"ab"), (2, false));
    }
}
