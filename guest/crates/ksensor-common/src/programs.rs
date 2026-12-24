//! The sensor's programs and where the relay attaches them (design §4.2).
//! The names are the function names in `guest/crates/ksensor-ebpf`.
//!
//! The relay loads every program, after writing `KOFF` (see [`crate::kern`];
//! the load must be refused if any entry is unresolved) and the relay's tgid
//! into `RELAY_TGID` (before `lsm/bpf` is attached; otherwise the tamper
//! rules refuse the relay's own later loads). It attaches the `sys_exit_*`
//! programs first, then [`HOOKS`] (so no hook starts a record whose exit is
//! not watched yet). Any failure fails the start. The only program it may
//! skip is a `sys_exit_*` whose syscall the guest arch does not have
//! ([`crate::sysno::nr_of`] is `None`, the legacy x86_64-only ones on
//! aarch64); any other missing attach point is an error.

use crate::op;
use crate::sysno::Arch;

/// How a program attaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attach {
    /// `lsm/<hook>`.
    Lsm(&'static str),
    /// `tp_btf/<tracepoint>`.
    TpBtf(&'static str),
    /// `fentry/<kernel function>`.
    FEntry(&'static str),
    /// `fexit/<kernel function>` (not a syscall wrapper).
    FExit(&'static str),
}

/// LSM, tracepoint and fentry programs: (program name, attach point).
pub const HOOKS: &[(&str, Attach)] = &[
    ("sched_process_exec", Attach::TpBtf("sched_process_exec")),
    ("sched_process_exit", Attach::TpBtf("sched_process_exit")),
    ("sched_process_fork", Attach::TpBtf("sched_process_fork")),
    ("socket_connect", Attach::Lsm("socket_connect")),
    ("socket_bind", Attach::Lsm("socket_bind")),
    ("socket_accept", Attach::Lsm("socket_accept")),
    ("socket_sendmsg", Attach::Lsm("socket_sendmsg")),
    ("task_fix_setuid", Attach::Lsm("task_fix_setuid")),
    ("task_fix_setgid", Attach::Lsm("task_fix_setgid")),
    ("capset", Attach::Lsm("capset")),
    ("bpf", Attach::Lsm("bpf")),
    ("perf_event_open", Attach::Lsm("perf_event_open")),
    ("ptrace_access_check", Attach::Lsm("ptrace_access_check")),
    ("sb_mount", Attach::Lsm("sb_mount")),
    ("move_mount", Attach::Lsm("move_mount")),
    ("sb_umount", Attach::Lsm("sb_umount")),
    ("sb_free_security", Attach::Lsm("sb_free_security")),
    ("inode_free_security", Attach::Lsm("inode_free_security")),
    ("sb_statfs", Attach::Lsm("sb_statfs")),
    ("task_kill", Attach::Lsm("task_kill")),
    ("userns_create", Attach::Lsm("userns_create")),
    ("task_alloc", Attach::Lsm("task_alloc")),
    ("ksys_unshare", Attach::FEntry("ksys_unshare")),
    ("path_unlink", Attach::Lsm("path_unlink")),
    ("path_rename", Attach::Lsm("path_rename")),
    ("path_mknod", Attach::Lsm("path_mknod")),
    ("path_mkdir", Attach::Lsm("path_mkdir")),
    ("path_rmdir", Attach::Lsm("path_rmdir")),
    ("path_link", Attach::Lsm("path_link")),
    ("path_symlink", Attach::Lsm("path_symlink")),
    ("path_truncate", Attach::Lsm("path_truncate")),
    ("path_chmod", Attach::Lsm("path_chmod")),
    ("path_chown", Attach::Lsm("path_chown")),
    ("inode_setxattr", Attach::Lsm("inode_setxattr")),
    ("inode_removexattr", Attach::Lsm("inode_removexattr")),
    ("inode_create", Attach::Lsm("inode_create")),
    ("file_open", Attach::Lsm("file_open")),
    ("inode_permission", Attach::Lsm("inode_permission")),
    ("inode_follow_link", Attach::Lsm("inode_follow_link")),
    ("inode_readlink", Attach::Lsm("inode_readlink")),
    ("cgroup_attach_task", Attach::TpBtf("cgroup_attach_task")),
    ("file_truncate", Attach::Lsm("file_truncate")),
    ("path_chroot", Attach::Lsm("path_chroot")),
    ("sb_pivotroot", Attach::Lsm("sb_pivotroot")),
    ("file_send_sigiotask", Attach::Lsm("file_send_sigiotask")),
    ("task_prlimit", Attach::Lsm("task_prlimit")),
    ("task_setscheduler", Attach::Lsm("task_setscheduler")),
    ("task_setnice", Attach::Lsm("task_setnice")),
    ("task_setioprio", Attach::Lsm("task_setioprio")),
    // File calls that fail before any LSM hook (ruling R7).
    ("do_filp_open", Attach::FExit("do_filp_open")),
    ("do_unlinkat", Attach::FExit("do_unlinkat")),
    ("do_rmdir", Attach::FExit("do_rmdir")),
    ("do_mkdirat", Attach::FExit("do_mkdirat")),
    ("do_mknodat", Attach::FExit("do_mknodat")),
    ("do_renameat2", Attach::FExit("do_renameat2")),
    ("do_linkat", Attach::FExit("do_linkat")),
    ("do_symlinkat", Attach::FExit("do_symlinkat")),
    ("filename_lookup", Attach::FExit("filename_lookup")),
    ("vfs_truncate", Attach::FExit("vfs_truncate")),
    ("vfs_setxattr", Attach::FExit("vfs_setxattr")),
    ("vfs_removexattr", Attach::FExit("vfs_removexattr")),
    ("may_open", Attach::FExit("may_open")),
    // The result of `bpf()` (see `EXIT_ELSEWHERE`).
    ("sys_bpf_exit", Attach::FExit("__sys_bpf")),
];

/// [`HOOKS`] of the aarch64 object only: the result of `finit_module()` and
/// `delete_module()` from the raw `sys_exit` tracepoint, filtered by number
/// (see [`exit_elsewhere`]).
pub const AARCH64_HOOKS: &[(&str, Attach)] = &[("sys_exit_modules", Attach::TpBtf("sys_exit"))];

/// `sys_exit_*` programs of the x86_64 object only: the module calls,
/// finished by an `fexit` on their wrappers like every other syscall (D2
/// amendment, user decision 2026-12-23).
pub const X86_64_SYS_EXITS: &[(u16, &str)] = &[
    (op::FINIT_MODULE, "sys_exit_finit_module"),
    (op::DELETE_MODULE, "sys_exit_delete_module"),
];

/// Every `sys_exit_*` program of `arch`'s object: [`SYS_EXIT_NAMES`], plus
/// [`X86_64_SYS_EXITS`] on x86_64.
pub fn sys_exits(arch: Arch) -> impl Iterator<Item = &'static (u16, &'static str)> {
    let extra: &'static [(u16, &'static str)] = match arch {
        Arch::X86_64 => X86_64_SYS_EXITS,
        Arch::Aarch64 => &[],
    };
    SYS_EXIT_NAMES.iter().chain(extra)
}

/// Every hook of `arch`'s object: [`HOOKS`], plus [`AARCH64_HOOKS`] on
/// aarch64.
pub fn hooks(arch: Arch) -> impl Iterator<Item = &'static (&'static str, Attach)> {
    let extra: &'static [(&'static str, Attach)] = match arch {
        Arch::Aarch64 => AARCH64_HOOKS,
        Arch::X86_64 => &[],
    };
    HOOKS.iter().chain(extra)
}

/// Every syscall operation ([`op::is_syscall`]) has a `sys_exit_<op::name>` `fexit` program, attached to
/// the syscall's wrapper: [`crate::sysno::Arch::wrapper_prefix`] +
/// [`syscall_fn`]. A syscall the guest arch does not have (the legacy
/// x86_64-only ones on aarch64) has no wrapper and is skipped: nothing can
/// call it.
pub fn sys_exit_program(o: u16) -> Option<&'static str> {
    SYS_EXIT_NAMES
        .iter()
        .find(|(x, _)| *x == o)
        .map(|(_, n)| *n)
}

/// Syscalls whose result is taken by another program than a
/// `sys_exit_<name>` on the wrapper. An `fexit` on `__arm64_sys_bpf`,
/// `__arm64_sys_finit_module` or `__arm64_sys_delete_module` is attached
/// but never runs on the 6.12 guest kernel (ftrace resolves the name to a
/// dead weak `COND_SYSCALL` copy; measured run count 0). `bpf()` is
/// finished by `fexit/__sys_bpf` on every arch.
pub const EXIT_ELSEWHERE: &[(u16, &str)] = &[(op::BPF, "sys_bpf_exit")];

/// The module calls on aarch64 (stubs returning `ENOSYS` with modules
/// compiled out, so nothing else runs inside them): finished by
/// `tp_btf/sys_exit` filtered to their numbers (user decision D2,
/// 2026-12-22). On x86_64 the wrapper `fexit` runs and the tracepoint's
/// cost at every syscall exit is avoided ([`X86_64_SYS_EXITS`]; D2
/// amendment, user decision 2026-12-23).
pub const AARCH64_EXIT_ELSEWHERE: &[(u16, &str)] = &[
    (op::FINIT_MODULE, "sys_exit_modules"),
    (op::DELETE_MODULE, "sys_exit_modules"),
];

/// [`EXIT_ELSEWHERE`] of `arch`.
pub fn exit_elsewhere(arch: Arch) -> impl Iterator<Item = &'static (u16, &'static str)> {
    let extra: &'static [(u16, &'static str)] = match arch {
        Arch::Aarch64 => AARCH64_EXIT_ELSEWHERE,
        Arch::X86_64 => &[],
    };
    EXIT_ELSEWHERE.iter().chain(extra)
}

/// The kernel function name of a syscall (`SYSCALL_DEFINE<n>(name, ..)`)
/// where it differs from the syscall's name.
pub fn syscall_fn(o: u16) -> Option<&'static str> {
    match o {
        op::UMOUNT2 => Some("umount"),
        _ => op::name(o),
    }
}

macro_rules! sys_exit_names {
    ($($op:ident => $name:literal,)*) => {
        /// (op, `fexit` program name).
        pub const SYS_EXIT_NAMES: &[(u16, &str)] = &[$((op::$op, $name)),*];
    };
}

sys_exit_names! {
    EXECVE => "sys_exit_execve",
    EXECVEAT => "sys_exit_execveat",
    CONNECT => "sys_exit_connect",
    BIND => "sys_exit_bind",
    ACCEPT => "sys_exit_accept",
    ACCEPT4 => "sys_exit_accept4",
    SENDTO => "sys_exit_sendto",
    SENDMSG => "sys_exit_sendmsg",
    SENDMMSG => "sys_exit_sendmmsg",
    SETUID => "sys_exit_setuid",
    SETGID => "sys_exit_setgid",
    SETREUID => "sys_exit_setreuid",
    SETREGID => "sys_exit_setregid",
    SETRESUID => "sys_exit_setresuid",
    SETRESGID => "sys_exit_setresgid",
    SETFSUID => "sys_exit_setfsuid",
    SETFSGID => "sys_exit_setfsgid",
    CAPSET => "sys_exit_capset",
    UNSHARE => "sys_exit_unshare",
    SETNS => "sys_exit_setns",
    CLONE => "sys_exit_clone",
    CLONE3 => "sys_exit_clone3",
    PTRACE => "sys_exit_ptrace",
    PROCESS_VM_WRITEV => "sys_exit_process_vm_writev",
    KILL => "sys_exit_kill",
    TGKILL => "sys_exit_tgkill",
    TKILL => "sys_exit_tkill",
    MOUNT => "sys_exit_mount",
    UMOUNT2 => "sys_exit_umount2",
    MOVE_MOUNT => "sys_exit_move_mount",
    PERF_EVENT_OPEN => "sys_exit_perf_event_open",
    IO_URING_SETUP => "sys_exit_io_uring_setup",
    INIT_MODULE => "sys_exit_init_module",
    MEMFD_CREATE => "sys_exit_memfd_create",
    CHROOT => "sys_exit_chroot",
    PIVOT_ROOT => "sys_exit_pivot_root",
    REBOOT => "sys_exit_reboot",
    OPEN => "sys_exit_open",
    OPENAT => "sys_exit_openat",
    OPENAT2 => "sys_exit_openat2",
    CREAT => "sys_exit_creat",
    TRUNCATE => "sys_exit_truncate",
    FTRUNCATE => "sys_exit_ftruncate",
    RENAME => "sys_exit_rename",
    RENAMEAT => "sys_exit_renameat",
    RENAMEAT2 => "sys_exit_renameat2",
    UNLINK => "sys_exit_unlink",
    UNLINKAT => "sys_exit_unlinkat",
    MKDIR => "sys_exit_mkdir",
    MKDIRAT => "sys_exit_mkdirat",
    RMDIR => "sys_exit_rmdir",
    LINK => "sys_exit_link",
    LINKAT => "sys_exit_linkat",
    SYMLINK => "sys_exit_symlink",
    SYMLINKAT => "sys_exit_symlinkat",
    CHMOD => "sys_exit_chmod",
    FCHMOD => "sys_exit_fchmod",
    FCHMODAT => "sys_exit_fchmodat",
    CHOWN => "sys_exit_chown",
    FCHOWN => "sys_exit_fchown",
    LCHOWN => "sys_exit_lchown",
    FCHOWNAT => "sys_exit_fchownat",
    SETXATTR => "sys_exit_setxattr",
    LSETXATTR => "sys_exit_lsetxattr",
    FSETXATTR => "sys_exit_fsetxattr",
    REMOVEXATTR => "sys_exit_removexattr",
    LREMOVEXATTR => "sys_exit_lremovexattr",
    FREMOVEXATTR => "sys_exit_fremovexattr",
    MKNOD => "sys_exit_mknod",
    MKNODAT => "sys_exit_mknodat",
    FCHMODAT2 => "sys_exit_fchmodat2",
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_syscall_op_has_a_sys_exit_program_named_after_it() {
        for arch in [Arch::X86_64, Arch::Aarch64] {
            let elsewhere: Vec<_> = exit_elsewhere(arch).collect();
            let syscalls: Vec<_> = op::NAMES
                .iter()
                .filter(|(o, _)| op::is_syscall(*o) && !elsewhere.iter().any(|(x, _)| x == o))
                .collect();
            let exits: Vec<_> = sys_exits(arch).collect();
            assert_eq!(exits.len(), syscalls.len(), "{arch:?}");
            for (o, name) in syscalls {
                let p = exits.iter().find(|(x, _)| x == o).unwrap().1;
                assert_eq!(p, format!("sys_exit_{name}"), "{name}");
            }
            for o in op::DENIAL_ONLY {
                assert!(!exits.iter().any(|(x, _)| x == o));
            }
            // Every call is finished by exactly one program.
            for (o, p) in &elsewhere {
                assert!(!exits.iter().any(|(x, _)| x == o), "{arch:?} {p}");
                assert!(hooks(arch).any(|(n, _)| n == p), "{p}");
            }
        }
        for (o, _) in X86_64_SYS_EXITS {
            assert_eq!(sys_exit_program(*o), None, "not on aarch64");
        }
        assert_eq!(sys_exit_program(0), None);
    }

    #[test]
    fn syscall_functions_follow_syscall_define() {
        assert_eq!(syscall_fn(op::UMOUNT2), Some("umount"));
        assert_eq!(syscall_fn(op::OPENAT), Some("openat"));
        assert_eq!(syscall_fn(0), None);
    }

    #[test]
    fn hook_names_are_unique_and_the_lsm_ones_name_their_hook() {
        for arch in [Arch::X86_64, Arch::Aarch64] {
            let all: Vec<_> = hooks(arch).collect();
            for (i, (n, a)) in all.iter().enumerate() {
                assert!(all[i + 1..].iter().all(|(m, _)| m != n), "{n}");
                match a {
                    Attach::Lsm(h) | Attach::TpBtf(h) | Attach::FEntry(h) | Attach::FExit(h) => {
                        let elsewhere = exit_elsewhere(arch).any(|(_, p)| p == n);
                        assert!(n == h || elsewhere, "{n} attaches to {h}")
                    }
                }
            }
        }
        // Writes are checked at open only (§4.4 amendment, 2026-12-23).
        assert!(!HOOKS.iter().any(|(n, _)| *n == "file_permission"));
    }
}
