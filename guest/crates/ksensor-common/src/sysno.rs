//! Syscall number → [`op`](crate::op) per architecture.
//!
//! An LSM hook does not say which syscall reached it (`path_unlink` serves
//! `unlink` and `unlinkat`, `file_open` every open). The programs read the
//! current syscall number from the task's saved registers and look the
//! operation up here; a hook running inside any other syscall does nothing.
//! The `fexit` program on the syscall's wrapper (`__x64_sys_<name>` /
//! `__arm64_sys_<name>`) then finishes the record with the result, so each
//! call gives exactly one record (design §2, full parity).
//!
//! Numbers: `arch/x86/entry/syscalls/syscall_64.tbl` and
//! `scripts/syscall.tbl` (arm64, the generic table) of Linux 6.12; both are
//! stable ABI. The audit v1 subset is cross-checked against
//! `nanosb_protocol::activity_relay::syscalls` by a test in `nanosb-monitor`.

use crate::op::*;

/// Size of the dense lookup tables (every number in use is below it).
pub const TABLE_LEN: usize = 512;

/// The guest architectures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Aarch64,
}

impl Arch {
    /// Prefix of the syscall wrapper functions (`fexit` attach points).
    pub const fn wrapper_prefix(self) -> &'static str {
        match self {
            Arch::X86_64 => "__x64_sys_",
            Arch::Aarch64 => "__arm64_sys_",
        }
    }

    /// Byte offset of the syscall number in `struct pt_regs` (`orig_ax` on
    /// x86_64, `syscallno` on arm64; both fixed by the arch ABI).
    pub const fn pt_regs_syscall_nr(self) -> usize {
        match self {
            Arch::X86_64 => 15 * 8,
            Arch::Aarch64 => 35 * 8,
        }
    }

    /// Byte offsets in `struct pt_regs` of syscall arguments 0..=5. On arm64
    /// argument 0 is read from `orig_x0` (`regs[0]` becomes the return value).
    pub const fn pt_regs_args(self) -> [usize; 6] {
        match self {
            // di, si, dx, r10, r8, r9
            Arch::X86_64 => [14 * 8, 13 * 8, 12 * 8, 7 * 8, 9 * 8, 8 * 8],
            // orig_x0, x1..x5
            Arch::Aarch64 => [34 * 8, 8, 16, 24, 32, 40],
        }
    }

    pub const fn table(self) -> &'static [(u16, u16)] {
        match self {
            Arch::X86_64 => X86_64,
            Arch::Aarch64 => AARCH64,
        }
    }
}

/// x86_64: (syscall number, op).
pub const X86_64: &[(u16, u16)] = &[
    (59, EXECVE),
    (322, EXECVEAT),
    (42, CONNECT),
    (49, BIND),
    (43, ACCEPT),
    (288, ACCEPT4),
    (44, SENDTO),
    (46, SENDMSG),
    (307, SENDMMSG),
    (105, SETUID),
    (106, SETGID),
    (113, SETREUID),
    (114, SETREGID),
    (117, SETRESUID),
    (119, SETRESGID),
    (122, SETFSUID),
    (123, SETFSGID),
    (126, CAPSET),
    (272, UNSHARE),
    (308, SETNS),
    (56, CLONE),
    (435, CLONE3),
    (101, PTRACE),
    (311, PROCESS_VM_WRITEV),
    (62, KILL),
    (234, TGKILL),
    (200, TKILL),
    (165, MOUNT),
    (166, UMOUNT2),
    (429, MOVE_MOUNT),
    (321, BPF),
    (298, PERF_EVENT_OPEN),
    (425, IO_URING_SETUP),
    (175, INIT_MODULE),
    (313, FINIT_MODULE),
    (176, DELETE_MODULE),
    (319, MEMFD_CREATE),
    (161, CHROOT),
    (155, PIVOT_ROOT),
    (169, REBOOT),
    (2, OPEN),
    (257, OPENAT),
    (437, OPENAT2),
    (85, CREAT),
    (76, TRUNCATE),
    (77, FTRUNCATE),
    (82, RENAME),
    (264, RENAMEAT),
    (316, RENAMEAT2),
    (87, UNLINK),
    (263, UNLINKAT),
    (83, MKDIR),
    (258, MKDIRAT),
    (84, RMDIR),
    (86, LINK),
    (265, LINKAT),
    (88, SYMLINK),
    (266, SYMLINKAT),
    (90, CHMOD),
    (91, FCHMOD),
    (268, FCHMODAT),
    (92, CHOWN),
    (93, FCHOWN),
    (94, LCHOWN),
    (260, FCHOWNAT),
    (188, SETXATTR),
    (189, LSETXATTR),
    (190, FSETXATTR),
    (197, REMOVEXATTR),
    (198, LREMOVEXATTR),
    (199, FREMOVEXATTR),
    (133, MKNOD),
    (259, MKNODAT),
    (452, FCHMODAT2),
];

/// aarch64 (generic table; no `open`, `creat`, `rename`, `unlink`,
/// `mkdir`, `rmdir`, `link`, `symlink`, `chmod`, `chown`, `lchown`,
/// `mknod`).
pub const AARCH64: &[(u16, u16)] = &[
    (221, EXECVE),
    (281, EXECVEAT),
    (203, CONNECT),
    (200, BIND),
    (202, ACCEPT),
    (242, ACCEPT4),
    (206, SENDTO),
    (211, SENDMSG),
    (269, SENDMMSG),
    (146, SETUID),
    (144, SETGID),
    (145, SETREUID),
    (143, SETREGID),
    (147, SETRESUID),
    (149, SETRESGID),
    (151, SETFSUID),
    (152, SETFSGID),
    (91, CAPSET),
    (97, UNSHARE),
    (268, SETNS),
    (220, CLONE),
    (435, CLONE3),
    (117, PTRACE),
    (271, PROCESS_VM_WRITEV),
    (129, KILL),
    (131, TGKILL),
    (130, TKILL),
    (40, MOUNT),
    (39, UMOUNT2),
    (429, MOVE_MOUNT),
    (280, BPF),
    (241, PERF_EVENT_OPEN),
    (425, IO_URING_SETUP),
    (105, INIT_MODULE),
    (273, FINIT_MODULE),
    (106, DELETE_MODULE),
    (279, MEMFD_CREATE),
    (51, CHROOT),
    (41, PIVOT_ROOT),
    (142, REBOOT),
    (56, OPENAT),
    (437, OPENAT2),
    (45, TRUNCATE),
    (46, FTRUNCATE),
    (38, RENAMEAT),
    (276, RENAMEAT2),
    (35, UNLINKAT),
    (34, MKDIRAT),
    (37, LINKAT),
    (36, SYMLINKAT),
    (52, FCHMOD),
    (53, FCHMODAT),
    (55, FCHOWN),
    (54, FCHOWNAT),
    (5, SETXATTR),
    (6, LSETXATTR),
    (7, FSETXATTR),
    (14, REMOVEXATTR),
    (15, LREMOVEXATTR),
    (16, FREMOVEXATTR),
    (33, MKNODAT),
    (452, FCHMODAT2),
];

const fn dense(pairs: &[(u16, u16)]) -> [u16; TABLE_LEN] {
    let mut t = [0u16; TABLE_LEN];
    let mut i = 0;
    while i < pairs.len() {
        let (nr, o) = pairs[i];
        assert!((nr as usize) < TABLE_LEN);
        assert!(t[nr as usize] == 0, "duplicate syscall number");
        t[nr as usize] = o;
        i += 1;
    }
    t
}

/// Dense tables: `OPS_X86_64[nr]` is the op of syscall `nr`, 0 if the
/// sensor does not record it. The eBPF object embeds the one of its arch.
pub const OPS_X86_64: [u16; TABLE_LEN] = dense(X86_64);
pub const OPS_AARCH64: [u16; TABLE_LEN] = dense(AARCH64);

/// The op of syscall `nr` on `arch`, 0 when not recorded (also for numbers
/// out of range, e.g. `-1` outside a syscall).
pub const fn op_of(arch: Arch, nr: u64) -> u16 {
    if nr >= TABLE_LEN as u64 {
        return 0;
    }
    match arch {
        Arch::X86_64 => OPS_X86_64[nr as usize],
        Arch::Aarch64 => OPS_AARCH64[nr as usize],
    }
}

/// The syscall number of `op` on `arch`.
pub fn nr_of(arch: Arch, o: u16) -> Option<u16> {
    arch.table()
        .iter()
        .find(|(_, x)| *x == o)
        .map(|(nr, _)| *nr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_op_has_a_syscall_on_x86_64_and_the_aarch64_ones_are_the_generic_set() {
        let ops = || NAMES.iter().filter(|(o, _)| is_syscall(*o));
        for (o, name) in ops() {
            assert!(nr_of(Arch::X86_64, *o).is_some(), "x86_64 {name}");
        }
        let legacy = [
            OPEN, CREAT, RENAME, UNLINK, MKDIR, RMDIR, LINK, SYMLINK, CHMOD, CHOWN, LCHOWN, MKNOD,
        ];
        for (o, name) in ops() {
            assert_eq!(
                nr_of(Arch::Aarch64, *o).is_none(),
                legacy.contains(o),
                "aarch64 {name}"
            );
        }
        for o in DENIAL_ONLY {
            assert_eq!(nr_of(Arch::X86_64, *o), None);
        }
    }

    #[test]
    fn lookup_round_trips_and_rejects_out_of_range() {
        for arch in [Arch::X86_64, Arch::Aarch64] {
            for (nr, o) in arch.table() {
                assert_eq!(op_of(arch, u64::from(*nr)), *o);
            }
            assert_eq!(op_of(arch, u64::MAX), 0, "-1: not in a syscall");
            assert_eq!(op_of(arch, TABLE_LEN as u64), 0);
        }
        assert_eq!(op_of(Arch::X86_64, 0), 0, "read is not recorded");
        assert_eq!(op_of(Arch::Aarch64, 63), 0, "read is not recorded");
        assert_eq!(op_of(Arch::Aarch64, 56), OPENAT);
        assert_eq!(op_of(Arch::X86_64, 257), OPENAT);
    }
}
