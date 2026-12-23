//! Kernel layouts the eBPF programs need, resolved at load time.
//!
//! The guests run two kernels (6.12 on Linux/macOS, 7.3 on Windows) with
//! different struct layouts and hook signatures. Rust eBPF has no
//! `__builtin_preserve_access_index`, so instead of compiler-emitted CO-RE
//! relocations the sensor carries its own relocation table: every kernel
//! struct field the programs read, and every hook argument position, is an
//! entry of [`KernelOffsets`]. The relay resolves them against the running
//! kernel's BTF (`/sys/kernel/btf/vmlinux`) with [`crate::btf::resolve`] and
//! writes the result into the object's read-only global `KOFF` before load
//! (`aya::EbpfLoader::set_global("KOFF", ..)`). The verifier sees the values
//! as constants. A field or argument the running kernel does not have fails
//! the load: the relay reports the error and the kernel layer does not start
//! (no guessed offsets).

/// Number of entries.
pub const COUNT: usize = SPECS.len();

/// The relocation table (one `u32` per [`SPECS`] entry, same order). For a
/// field: the byte offset in its struct. For an argument: its index in the
/// program context (`ctx.arg(n)`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KernelOffsets {
    pub v: [u32; COUNT],
}

impl KernelOffsets {
    pub const ZERO: Self = Self { v: [0; COUNT] };
}

/// What an entry resolves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spec {
    /// Byte offset of `path` (dot-separated members, anonymous unions and
    /// structs searched through) in `struct name`.
    Field(&'static str, &'static str),
    /// Position of parameter `param` of LSM hook `hook` (the BTF function
    /// `bpf_lsm_<hook>`).
    LsmArg(&'static str, &'static str),
    /// Like [`Spec::Field`], but the field may be missing (then `u32::MAX`).
    OptField(&'static str, &'static str),
    /// Position of parameter `param` of kernel function `func` (`fexit`).
    FnArg(&'static str, &'static str),
    /// Position of the return value in an `fexit` of `func` (its argument
    /// count).
    FnRet(&'static str),
}

macro_rules! specs {
    ($($id:ident = $spec:expr;)*) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        #[repr(usize)]
        enum Idx { $($id),* }
        $(pub const $id: usize = Idx::$id as usize;)*
        /// Every entry, in [`KernelOffsets`] order.
        pub const SPECS: &[Spec] = &[$($spec),*];
    };
}

use Spec::{Field as F, FnArg as FA, FnRet as FR, LsmArg as A, OptField as O};

specs! {
    TASK_PID = F("task_struct", "pid");
    TASK_TGID = F("task_struct", "tgid");
    TASK_REAL_PARENT = F("task_struct", "real_parent");
    TASK_CRED = F("task_struct", "cred");
    TASK_MM = F("task_struct", "mm");
    TASK_FS = F("task_struct", "fs");
    TASK_EXIT_CODE = F("task_struct", "exit_code");
    TASK_SIGNAL = F("task_struct", "signal");
    TASK_FLAGS = F("task_struct", "flags");
    SIGNAL_LIVE = F("signal_struct", "live.counter");
    CRED_UID = F("cred", "uid.val");
    CRED_GID = F("cred", "gid.val");
    CRED_SUID = F("cred", "suid.val");
    CRED_SGID = F("cred", "sgid.val");
    CRED_EUID = F("cred", "euid.val");
    CRED_EGID = F("cred", "egid.val");
    CRED_FSUID = F("cred", "fsuid.val");
    CRED_FSGID = F("cred", "fsgid.val");
    CRED_CAP_INHERITABLE = F("cred", "cap_inheritable.val");
    CRED_CAP_PERMITTED = F("cred", "cap_permitted.val");
    CRED_CAP_EFFECTIVE = F("cred", "cap_effective.val");
    MM_ARG_START = F("mm_struct", "arg_start");
    MM_ARG_END = F("mm_struct", "arg_end");
    FS_ROOT = F("fs_struct", "root");
    FS_PWD = F("fs_struct", "pwd");
    PATH_MNT = F("path", "mnt");
    PATH_DENTRY = F("path", "dentry");
    DENTRY_PARENT = F("dentry", "d_parent");
    DENTRY_NAME_LEN = F("dentry", "d_name.len");
    DENTRY_NAME = F("dentry", "d_name.name");
    DENTRY_INODE = F("dentry", "d_inode");
    DENTRY_SB = F("dentry", "d_sb");
    INODE_INO = F("inode", "i_ino");
    SB_MAGIC = F("super_block", "s_magic");
    SB_DEV = F("super_block", "s_dev");
    SB_ROOT = F("super_block", "s_root");
    MOUNT_MNT = F("mount", "mnt");
    MOUNT_PARENT = F("mount", "mnt_parent");
    MOUNT_MOUNTPOINT = F("mount", "mnt_mountpoint");
    VFSMOUNT_ROOT = F("vfsmount", "mnt_root");
    FILE_PATH = F("file", "f_path");
    FILE_FLAGS = F("file", "f_flags");
    FILE_MODE = F("file", "f_mode");
    BPRM_FILE = F("linux_binprm", "file");
    SOCKET_SK = F("socket", "sk");
    SK_FAMILY = F("sock_common", "skc_family");
    SK_DADDR = F("sock_common", "skc_daddr");
    SK_DPORT = F("sock_common", "skc_dport");
    SK_V6_DADDR = O("sock_common", "skc_v6_daddr");
    MSGHDR_NAME = F("msghdr", "msg_name");
    MSGHDR_NAMELEN = F("msghdr", "msg_namelen");
    FILENAME_NAME = F("filename", "name");
    OPEN_FLAGS_FLAG = F("open_flags", "open_flag");
    TASK_FILES = F("task_struct", "files");
    FILES_FDT = F("files_struct", "fdt");
    FDT_MAX_FDS = F("fdtable", "max_fds");
    FDT_FD = F("fdtable", "fd");
    TASK_NSPROXY = F("task_struct", "nsproxy");
    NSPROXY_MNT_NS = F("nsproxy", "mnt_ns");
    MNT_NS_ROOT = F("mnt_namespace", "root");
    PROC_INODE_PID = F("proc_inode", "pid");
    PROC_INODE_VFS = F("proc_inode", "vfs_inode");
    PID_TASKS = F("pid", "tasks");
    TASK_PID_LINKS = F("task_struct", "pid_links");

    A_BPF_CMD = A("bpf", "cmd");
    A_BPF_ATTR = A("bpf", "attr");
    A_PERF_TYPE = A("perf_event_open", "type");
    A_PTRACE_CHILD = A("ptrace_access_check", "child");
    A_PTRACE_MODE = A("ptrace_access_check", "mode");
    A_MOUNT_PATH = A("sb_mount", "path");
    A_MOUNT_FLAGS = A("sb_mount", "flags");
    A_MOVE_FROM = A("move_mount", "from_path");
    A_MOVE_TO = A("move_mount", "to_path");
    A_UMOUNT_MNT = A("sb_umount", "mnt");
    A_SB_FREE_SB = A("sb_free_security", "sb");
    A_UMOUNT_FLAGS = A("sb_umount", "flags");
    A_KILL_TASK = A("task_kill", "p");
    A_KILL_SIG = A("task_kill", "sig");
    A_ALLOC_FLAGS = A("task_alloc", "clone_flags");
    A_UNLINK_DIR = A("path_unlink", "dir");
    A_UNLINK_DENTRY = A("path_unlink", "dentry");
    A_MKDIR_DIR = A("path_mkdir", "dir");
    A_MKDIR_DENTRY = A("path_mkdir", "dentry");
    A_MKDIR_MODE = A("path_mkdir", "mode");
    A_RMDIR_DIR = A("path_rmdir", "dir");
    A_RMDIR_DENTRY = A("path_rmdir", "dentry");
    A_MKNOD_DIR = A("path_mknod", "dir");
    A_MKNOD_DENTRY = A("path_mknod", "dentry");
    A_MKNOD_MODE = A("path_mknod", "mode");
    A_TRUNCATE_PATH = A("path_truncate", "path");
    A_SYMLINK_DIR = A("path_symlink", "dir");
    A_SYMLINK_DENTRY = A("path_symlink", "dentry");
    A_SYMLINK_OLD = A("path_symlink", "old_name");
    A_LINK_OLD = A("path_link", "old_dentry");
    A_LINK_DIR = A("path_link", "new_dir");
    A_LINK_NEW = A("path_link", "new_dentry");
    A_RENAME_OLD_DIR = A("path_rename", "old_dir");
    A_RENAME_OLD = A("path_rename", "old_dentry");
    A_RENAME_NEW_DIR = A("path_rename", "new_dir");
    A_RENAME_NEW = A("path_rename", "new_dentry");
    A_CHMOD_PATH = A("path_chmod", "path");
    A_CHMOD_MODE = A("path_chmod", "mode");
    A_CHOWN_PATH = A("path_chown", "path");
    A_CREATE_DENTRY = A("inode_create", "dentry");
    A_CREATE_MODE = A("inode_create", "mode");
    A_SETXATTR_DENTRY = A("inode_setxattr", "dentry");
    A_REMOVEXATTR_DENTRY = A("inode_removexattr", "dentry");
    A_OPEN_FILE = A("file_open", "file");
    A_FTRUNCATE_FILE = A("file_truncate", "file");
    A_CONNECT_ADDR = A("socket_connect", "address");
    A_CONNECT_LEN = A("socket_connect", "addrlen");
    A_BIND_ADDR = A("socket_bind", "address");
    A_BIND_LEN = A("socket_bind", "addrlen");
    A_ACCEPT_NEW = A("socket_accept", "newsock");
    A_SENDMSG_MSG = A("socket_sendmsg", "msg");
    A_SETUID_NEW = A("task_fix_setuid", "new");
    A_SETGID_NEW = A("task_fix_setgid", "new");
    A_CAPSET_OLD = A("capset", "old");
    A_CAPSET_EFFECTIVE = A("capset", "effective");
    A_CAPSET_INHERITABLE = A("capset", "inheritable");
    A_CAPSET_PERMITTED = A("capset", "permitted");
    A_SIGIO_TASK = A("file_send_sigiotask", "tsk");
    A_SIGIO_SIG = A("file_send_sigiotask", "sig");
    A_PRLIMIT_TCRED = A("task_prlimit", "tcred");
    A_SETSCHED_TASK = A("task_setscheduler", "p");
    A_SETNICE_TASK = A("task_setnice", "p");
    A_SETIOPRIO_TASK = A("task_setioprio", "p");

    // Kernel helpers whose `fexit` records file calls that fail before any
    // LSM hook (their names are kernel copies, `struct filename`).
    FILP_OPEN_DFD = FA("do_filp_open", "dfd");
    FILP_OPEN_NAME = FA("do_filp_open", "pathname");
    FILP_OPEN_OP = FA("do_filp_open", "op");
    FILP_OPEN_RET = FR("do_filp_open");
    UNLINKAT_DFD = FA("do_unlinkat", "dfd");
    UNLINKAT_NAME = FA("do_unlinkat", "name");
    UNLINKAT_RET = FR("do_unlinkat");
    RMDIR_DFD = FA("do_rmdir", "dfd");
    RMDIR_NAME = FA("do_rmdir", "name");
    RMDIR_RET = FR("do_rmdir");
    MKDIRAT_DFD = FA("do_mkdirat", "dfd");
    MKDIRAT_NAME = FA("do_mkdirat", "name");
    MKDIRAT_RET = FR("do_mkdirat");
    MKNODAT_DFD = FA("do_mknodat", "dfd");
    MKNODAT_NAME = FA("do_mknodat", "name");
    MKNODAT_RET = FR("do_mknodat");
    RENAMEAT2_OLDDFD = FA("do_renameat2", "olddfd");
    RENAMEAT2_FROM = FA("do_renameat2", "from");
    RENAMEAT2_NEWDFD = FA("do_renameat2", "newdfd");
    RENAMEAT2_TO = FA("do_renameat2", "to");
    RENAMEAT2_RET = FR("do_renameat2");
    LINKAT_OLDDFD = FA("do_linkat", "olddfd");
    LINKAT_OLD = FA("do_linkat", "old");
    LINKAT_NEWDFD = FA("do_linkat", "newdfd");
    LINKAT_NEW = FA("do_linkat", "new");
    LINKAT_RET = FR("do_linkat");
    SYMLINKAT_FROM = FA("do_symlinkat", "from");
    SYMLINKAT_NEWDFD = FA("do_symlinkat", "newdfd");
    SYMLINKAT_TO = FA("do_symlinkat", "to");
    SYMLINKAT_RET = FR("do_symlinkat");
    LOOKUP_DFD = FA("filename_lookup", "dfd");
    LOOKUP_NAME = FA("filename_lookup", "name");
    LOOKUP_RET = FR("filename_lookup");
    VFS_TRUNCATE_PATH = FA("vfs_truncate", "path");
    VFS_TRUNCATE_RET = FR("vfs_truncate");
    VFS_SETXATTR_DENTRY = FA("vfs_setxattr", "dentry");
    VFS_SETXATTR_RET = FR("vfs_setxattr");
    VFS_REMOVEXATTR_DENTRY = FA("vfs_removexattr", "dentry");
    VFS_REMOVEXATTR_RET = FR("vfs_removexattr");
    MAY_OPEN_PATH = FA("may_open", "path");
    MAY_OPEN_ACC = FA("may_open", "acc_mode");
    MAY_OPEN_FLAG = FA("may_open", "flag");
    MAY_OPEN_RET = FR("may_open");
    SYS_BPF_RET = FR("__sys_bpf");
    SYS_BPF_CMD = FA("__sys_bpf", "cmd");
    MOUNT_NS = F("mount", "mnt_ns");
    // Anonymous mount namespaces (open_tree clones, fsmount): 6.12 marks
    // them with `seq == 0`, 7.x with `is_anon`. One of the two resolves;
    // with neither, every namespace root counts as anonymous (undecided).
    MNT_NS_SEQ = O("mnt_namespace", "seq");
    MNT_NS_IS_ANON = O("mnt_namespace", "is_anon");
    A_PIVOT_NEW = A("sb_pivotroot", "new_path");
    A_STATFS_DENTRY = A("sb_statfs", "dentry");
    A_INODE_FREE = A("inode_free_security", "inode");
    // The relay's cgroup v2 membership, for refusing `cgroup.kill` and
    // `cgroup.freeze` on a cgroup that holds it. `kernfs_node.parent` is
    // `__parent` from 6.15 on: one of the two resolves.
    TASK_CGROUPS = F("task_struct", "cgroups");
    CSS_SET_DFL_CGRP = F("css_set", "dfl_cgrp");
    CGROUP_KN = F("cgroup", "kn");
    INODE_PRIVATE = F("inode", "i_private");
    KN_PARENT = O("kernfs_node", "parent");
    KN_PARENT_NEW = O("kernfs_node", "__parent");
    A_PERM_FILE = A("file_permission", "file");
    A_PERM_MASK = A("file_permission", "mask");
    A_FOLLOW_DENTRY = A("inode_follow_link", "dentry");
    A_READLINK_DENTRY = A("inode_readlink", "dentry");
    A_IPERM_INODE = A("inode_permission", "inode");
    A_IPERM_MASK = A("inode_permission", "mask");
    INODE_SB = F("inode", "i_sb");
    KN_NAME = F("kernfs_node", "name");
}

/// Highest argument position the programs can read (`ctx.arg(0..=MAX_ARG)`).
pub const MAX_ARG: u32 = 7;

/// Fields the programs read as a scalar of a fixed width: (entry, bytes).
/// The relay refuses to load when the running kernel's BTF gives a field
/// another size ([`crate::btf::field_sizes`], [`size_mismatches`]). Fields
/// used only for their address (embedded structs: `FS_ROOT`, `FS_PWD`,
/// `FILE_PATH`, `PROC_INODE_VFS`, `TASK_PID_LINKS`, `MOUNT_MNT`) and
/// `PID_TASKS` (an array whose first element is read) are not listed.
pub const READ_SIZES: &[(usize, u32)] = &[
    (TASK_PID, 4),
    (TASK_TGID, 4),
    (TASK_REAL_PARENT, 8),
    (TASK_CRED, 8),
    (TASK_MM, 8),
    (TASK_FS, 8),
    (TASK_EXIT_CODE, 4),
    (TASK_SIGNAL, 8),
    (TASK_FLAGS, 4),
    (SIGNAL_LIVE, 4),
    (CRED_UID, 4),
    (CRED_GID, 4),
    (CRED_SUID, 4),
    (CRED_SGID, 4),
    (CRED_EUID, 4),
    (CRED_EGID, 4),
    (CRED_FSUID, 4),
    (CRED_FSGID, 4),
    (CRED_CAP_INHERITABLE, 8),
    (CRED_CAP_PERMITTED, 8),
    (CRED_CAP_EFFECTIVE, 8),
    (MM_ARG_START, 8),
    (MM_ARG_END, 8),
    (PATH_MNT, 8),
    (PATH_DENTRY, 8),
    (DENTRY_PARENT, 8),
    (DENTRY_NAME_LEN, 4),
    (DENTRY_NAME, 8),
    (DENTRY_INODE, 8),
    (DENTRY_SB, 8),
    (INODE_INO, 8),
    (SB_MAGIC, 8),
    (SB_DEV, 4),
    (SB_ROOT, 8),
    (MOUNT_PARENT, 8),
    (MOUNT_MOUNTPOINT, 8),
    (VFSMOUNT_ROOT, 8),
    (FILE_FLAGS, 4),
    (FILE_MODE, 4),
    (BPRM_FILE, 8),
    (SOCKET_SK, 8),
    (SK_FAMILY, 2),
    (SK_DADDR, 4),
    (SK_DPORT, 2),
    (SK_V6_DADDR, 16),
    (MSGHDR_NAME, 8),
    (MSGHDR_NAMELEN, 4),
    (FILENAME_NAME, 8),
    (OPEN_FLAGS_FLAG, 4),
    (TASK_FILES, 8),
    (FILES_FDT, 8),
    (FDT_MAX_FDS, 4),
    (FDT_FD, 8),
    (TASK_NSPROXY, 8),
    (NSPROXY_MNT_NS, 8),
    (MNT_NS_ROOT, 8),
    (PROC_INODE_PID, 8),
    (MOUNT_NS, 8),
    (MNT_NS_SEQ, 8),
    (MNT_NS_IS_ANON, 1),
    (TASK_CGROUPS, 8),
    (CSS_SET_DFL_CGRP, 8),
    (CGROUP_KN, 8),
    (INODE_PRIVATE, 8),
    (KN_PARENT, 8),
    (KN_PARENT_NEW, 8),
    (INODE_SB, 8),
    (KN_NAME, 8),
];

/// Entries of [`READ_SIZES`] whose size in `sizes` (from
/// [`crate::btf::field_sizes`]) differs: (entry, expected, actual). A
/// missing field (`u32::MAX`) is not a mismatch: resolving `KOFF` already
/// refuses a missing required one, and an optional one may be absent.
pub fn size_mismatches(sizes: &[u32; COUNT]) -> impl Iterator<Item = (usize, u32, u32)> + '_ {
    READ_SIZES.iter().filter_map(move |&(i, want)| {
        let got = sizes[i];
        (got != want && got != u32::MAX).then_some((i, want, got))
    })
}
