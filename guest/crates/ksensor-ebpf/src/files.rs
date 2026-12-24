//! `fs.local.write/unlink/rename`: file-changing calls under a watched
//! directory (design §4.2), and the tamper rule for writes into the BPF
//! filesystem and the relay's `/proc` files (design §4.4).
//!
//! - LSM hooks record a call whose target is (or may be, ruling R8) under a
//!   watched directory; the walk crosses mounts where the hook has one.
//! - Calls that fail before any LSM hook runs (DAC refusal, missing parent)
//!   are recorded by `fexit` programs on the kernel helpers that take the
//!   caller's name as a kernel copy (`struct filename`), when that name
//!   mentions a watched directory (ruling R7).
//! - A refused write is a `proc.tamper` record (`protected_write`, `DENIED`).

use aya_ebpf::{
    helpers::generated::{bpf_probe_read_kernel, bpf_probe_read_kernel_str},
    macros::{fexit, lsm},
    programs::{FExitContext, LsmContext},
};
use ksensor_common::{
    decide::{
        mentions_watched, CGROUP_V2_CONTROL_HASHES, CONTROL_NAME_MAX, NAME_BUF, PTRACE_MODE_READ,
    },
    flags, kern, kind, kind_of, op, FileChange, Tamper, PATH_LEN,
};

use crate::{
    kern::{
        arg, current_op, current_task, dentry_magic, field, is_relay, name_is16, off, rd,
        relay_tgid, BPF_FS_MAGIC, CGROUP2_SUPER_MAGIC, CGROUP_SUPER_MAGIC, PROC_SUPER_MAGIC,
    },
    maps::{EXEC_AT, INIT_TASK, PENDING, RELAY_TASK, SCRATCH},
    path::{
        full_path, kernel_str, watch_of, watched, watched_path, watched_path_of,
        watched_walk_result, Built, PathField, Watch,
    },
    record::{emit_denied_tamper, existing, is_decided, mark_decided, pending},
};

const EPERM: i32 = -1;
/// `FMODE_WRITE` (`linux/fs.h`).
const FMODE_WRITE: u32 = 0x2;
/// `__FMODE_EXEC` (`linux/fs.h`): in `f_flags` (not `f_mode`) of the open
/// of an executable by exec (`do_open_execat`).
const FMODE_EXEC_FLAG: u32 = 0x20;
/// `AT_FDCWD`.
const AT_FDCWD: i64 = -100;
/// Open flags that change a file (`O_WRONLY | O_RDWR | O_CREAT | O_TRUNC`).
const O_WRITE_MASK: u32 = 0o1 | 0o2 | 0o100 | 0o1000;
const NONE: u64 = u64::MAX;

#[inline(always)]
fn drop_pending() {
    let _ = PENDING.remove(&crate::kern::pid_tgid().0);
}

/// Record the current file call for `dentry` (on `mnt`, 0 if the hook has
/// none) when it is a recorded file syscall and the target is, or may be,
/// under a watched directory. The first hook of a call that names one wins.
/// `inode_only_known`: an inode-only hook that leaves an undecided walk to
/// the path hook of the same call.
#[inline(always)]
fn file_call(dentry: u64, mnt: u64, mode: u32, defer_unknown: bool) {
    if is_relay() {
        return;
    }
    let o = current_op();
    if kind_of(o) != kind::FILE_CHANGE {
        return;
    }
    // An earlier hook of this call found its target outside every watched
    // directory (an O_CREAT open passes path_mknod, then inode_create twice
    // on an overlayfs root, then file_open): no second walk.
    if is_decided(o) {
        return;
    }
    // One walk: its answer, then (same CPU, nothing walked in between) its
    // path.
    let w;
    if let Some(p) = existing(o) {
        // SAFETY: a pending record of kind FILE_CHANGE.
        if unsafe { (*(p as *const FileChange)).path_len } != 0 {
            return;
        }
        w = watched_walk_result(dentry, mnt);
    } else {
        w = watched_walk_result(dentry, mnt);
        match watch_of(w) {
            Watch::No => {
                mark_decided(o);
                return;
            }
            Watch::Unknown if defer_unknown => return,
            _ => {}
        }
    }
    let Some((p, _)) = pending(o) else {
        return;
    };
    // SAFETY: a pending record of kind FILE_CHANGE.
    let r = unsafe { &mut *(p as *mut FileChange) };
    if let Some(b) = watched_path_of(w, core::ptr::addr_of_mut!(r.path)) {
        r.path_len = b.len;
        if b.truncated {
            r.hdr.flags |= flags::TRUNC_PATH;
        }
        r.mode = mode;
    }
}

/// Whether a write to `dentry` must be refused: the BPF filesystem, or a
/// file of the relay under `/proc/<relay tgid>/`.
#[inline(always)]
fn protected(dentry: u64) -> bool {
    if is_relay() {
        return false;
    }
    match dentry_magic(dentry) {
        BPF_FS_MAGIC => true,
        PROC_SUPER_MAGIC => under_relay_proc(dentry),
        _ => false,
    }
}

/// Whether a write to `dentry` could kill, freeze or starve the relay or
/// init (PID 1) through a cgroup: a cgroup v2 control file
/// (`ksensor_common::decide::CGROUP_V2_CONTROLS`) of a cgroup that holds
/// either of them (its own or an ancestor), or any cgroup v1
/// `freezer.state`. Checked at open only (design §4.4 amendment, user
/// decision 2026-12-23): the set of cgroups that hold the relay or init is
/// fixed, since moves of either are refused (`inode_permission`), so a file
/// opened before a move gains nothing. No LSM hook sees the move itself:
/// `cgroup_attach_task` records it, and the relay ends when it left its own
/// cgroup.
#[inline(always)]
fn stops_a_protected(dentry: u64) -> bool {
    if is_relay() || relay_tgid() == 0 {
        return false;
    }
    match dentry_magic(dentry) {
        CGROUP_SUPER_MAGIC => name_is16(dentry, b"freezer.state"),
        CGROUP2_SUPER_MAGIC => {
            if !is_control_name(dentry) {
                return false;
            }
            // The cgroup directory's kernfs node.
            let dir: u64 = field(dentry, kern::DENTRY_PARENT);
            let dir_inode: u64 = field(dir, kern::DENTRY_INODE);
            let target: u64 = field(dir_inode, kern::INODE_PRIVATE);
            let relay = RELAY_TASK.get(0).copied().unwrap_or(0);
            let init = INIT_TASK.get(0).copied().unwrap_or(0);
            cgroup_holds(relay, target) || cgroup_holds(init, target)
        }
        _ => false,
    }
}

/// Whether `dentry`'s name is in `CGROUP_V2_CONTROLS` (by its hash).
#[inline(always)]
fn is_control_name(dentry: u64) -> bool {
    let len: u32 = field(dentry, kern::DENTRY_NAME_LEN);
    if len as usize > CONTROL_NAME_MAX {
        return false;
    }
    let name: u64 = field(dentry, kern::DENTRY_NAME);
    let b: [u8; CONTROL_NAME_MAX] = rd(name);
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0;
    while i < CONTROL_NAME_MAX {
        if i < len as usize {
            h ^= b[i] as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        i += 1;
    }
    let mut k = 0;
    while k < CGROUP_V2_CONTROL_HASHES.len() {
        if CGROUP_V2_CONTROL_HASHES[k] == h {
            return true;
        }
        k += 1;
    }
    false
}

/// Whether the cgroup v2 directory node `target` holds `task` (its cgroup
/// or an ancestor of it). An unknown task (0) holds nothing.
#[inline(always)]
fn cgroup_holds(task: u64, target: u64) -> bool {
    if task == 0 || target == 0 {
        return false;
    }
    let css_set: u64 = field(task, kern::TASK_CGROUPS);
    let cgrp: u64 = field(css_set, kern::CSS_SET_DFL_CGRP);
    let mut kn: u64 = field(cgrp, kern::CGROUP_KN);
    let parent = if off(kern::KN_PARENT) != u32::MAX as u64 {
        off(kern::KN_PARENT)
    } else {
        off(kern::KN_PARENT_NEW)
    };
    let mut i = 0;
    while i < 16 {
        if kn == 0 {
            return false;
        }
        if kn == target {
            return true;
        }
        kn = rd(kn.wrapping_add(parent));
        i += 1;
    }
    // Deeper than 16 levels: refuse rather than guess.
    true
}

/// The thread group a `/proc` dentry belongs to (its proc inode's task;
/// 0: not tied to a task, e.g. `/proc/sys`).
#[inline(always)]
fn proc_tgid(dentry: u64) -> u32 {
    let inode: u64 = field(dentry, kern::DENTRY_INODE);
    if inode == 0 {
        return 0;
    }
    // container_of(inode, struct proc_inode, vfs_inode)
    let pi = inode.wrapping_sub(off(kern::PROC_INODE_VFS));
    let pid: u64 = field(pi, kern::PROC_INODE_PID);
    if pid == 0 {
        return 0;
    }
    // pid->tasks[PIDTYPE_PID].first is the task's pid_links[PIDTYPE_PID].
    let first: u64 = field(pid, kern::PID_TASKS);
    if first == 0 {
        return 0;
    }
    crate::kern::task_tgid(first.wrapping_sub(off(kern::TASK_PID_LINKS)))
}

/// What of init's `/proc` entries is refused to every process but the
/// relay: `environ` (the boot env), `fd/*` (its control socket) and, for a
/// path walk, `root` and `cwd` (in disk mode, the boot directory under the
/// image's root). Other reads of `/proc/1` (`stat`, `status`, `cmdline`,
/// `io`, `readlink` of `root`, `cwd`, `exe`) are not.
#[derive(Clone, Copy, PartialEq, Eq)]
enum InitEntry {
    Environ,
    FdLink,
    /// A path walk through a link: `fd/*`, `root`, `cwd`.
    Walk,
}

#[inline(always)]
fn init_secret(dentry: u64, what: InitEntry) -> bool {
    if is_relay() || relay_tgid() == 0 || dentry_magic(dentry) != PROC_SUPER_MAGIC {
        return false;
    }
    let dir: u64 = field(dentry, kern::DENTRY_PARENT);
    let named = match what {
        InitEntry::Environ => name_is16(dentry, b"environ"),
        InitEntry::FdLink => name_is16(dir, b"fd"),
        InitEntry::Walk => {
            name_is16(dir, b"fd") || name_is16(dentry, b"root") || name_is16(dentry, b"cwd")
        }
    };
    named && proc_tgid(dentry) == 1
}

#[inline(always)]
fn deny_init_read() -> i32 {
    emit_denied_tamper(op::PTRACE, 1, PTRACE_MODE_READ);
    EPERM
}

/// Whether a `/proc` dentry belongs to the relay: its proc inode's task
/// (any thread, `/proc/<tid>/...` included) is in the relay's thread group.
/// Entries not tied to a task (`/proc/sys`, `/proc/irq`, ...) have no pid.
#[inline(always)]
fn under_relay_proc(dentry: u64) -> bool {
    let r = relay_tgid();
    r != 0 && proc_tgid(dentry) == r
}

/// Refuse a write into a protected place and record it as `proc.tamper`:
/// on the call's own pending tamper record (e.g. `bpf(BPF_OBJ_PIN)`), else
/// as a `protected_write` record (`arg` = the call's op).
#[inline(always)]
fn deny_write(dentry: u64) -> i32 {
    let o = current_op();
    if kind_of(o) == kind::TAMPER {
        if let Some(p) = existing(o) {
            // SAFETY: a pending Tamper record.
            unsafe { (*(p as *mut Tamper)).hdr.flags |= flags::DENIED };
            return EPERM;
        }
    }
    if kind_of(o) == kind::FILE_CHANGE {
        // Decided: the tamper record is the call's record.
        mark_decided(o);
    }
    let target = if matches!(
        dentry_magic(dentry),
        PROC_SUPER_MAGIC | CGROUP_SUPER_MAGIC | CGROUP2_SUPER_MAGIC
    ) {
        relay_tgid()
    } else {
        0
    };
    emit_denied_tamper(op::PROTECTED_WRITE, target, o as u64);
    EPERM
}

/// Common body: refuse a protected target, else record a watched one.
#[inline(always)]
fn one_path(dentry: u64, mnt: u64, mode: u32, defer_unknown: bool) -> i32 {
    if protected(dentry) {
        return deny_write(dentry);
    }
    file_call(dentry, mnt, mode, defer_unknown);
    0
}

/// The dentry and mount of a `struct path *`.
#[inline(always)]
fn path_parts(path: u64) -> (u64, u64) {
    (field(path, kern::PATH_DENTRY), field(path, kern::PATH_MNT))
}

#[inline(always)]
fn dir_mnt(path: u64) -> u64 {
    field(path, kern::PATH_MNT)
}

#[lsm(hook = "path_unlink")]
pub fn path_unlink(ctx: LsmContext) -> i32 {
    let m = dir_mnt(arg(&ctx, kern::A_UNLINK_DIR));
    one_path(arg(&ctx, kern::A_UNLINK_DENTRY), m, 0, false)
}

#[lsm(hook = "path_rmdir")]
pub fn path_rmdir(ctx: LsmContext) -> i32 {
    let m = dir_mnt(arg(&ctx, kern::A_RMDIR_DIR));
    one_path(arg(&ctx, kern::A_RMDIR_DENTRY), m, 0, false)
}

#[lsm(hook = "path_mkdir")]
pub fn path_mkdir(ctx: LsmContext) -> i32 {
    let m = dir_mnt(arg(&ctx, kern::A_MKDIR_DIR));
    let mode = arg(&ctx, kern::A_MKDIR_MODE) as u32;
    one_path(arg(&ctx, kern::A_MKDIR_DENTRY), m, mode, false)
}

/// Also every `open(O_CREAT)` of a new file (`may_o_create`).
#[lsm(hook = "path_mknod")]
pub fn path_mknod(ctx: LsmContext) -> i32 {
    let m = dir_mnt(arg(&ctx, kern::A_MKNOD_DIR));
    let mode = arg(&ctx, kern::A_MKNOD_MODE) as u32;
    one_path(arg(&ctx, kern::A_MKNOD_DENTRY), m, mode, false)
}

#[lsm(hook = "path_truncate")]
pub fn path_truncate(ctx: LsmContext) -> i32 {
    let (d, m) = path_parts(arg(&ctx, kern::A_TRUNCATE_PATH));
    one_path(d, m, 0, false)
}

#[lsm(hook = "path_chmod")]
pub fn path_chmod(ctx: LsmContext) -> i32 {
    let (d, m) = path_parts(arg(&ctx, kern::A_CHMOD_PATH));
    one_path(d, m, arg(&ctx, kern::A_CHMOD_MODE) as u32, false)
}

#[lsm(hook = "path_chown")]
pub fn path_chown(ctx: LsmContext) -> i32 {
    let (d, m) = path_parts(arg(&ctx, kern::A_CHOWN_PATH));
    one_path(d, m, 0, false)
}

/// Creations from syscalls also pass `path_mknod` (with the mount), which
/// decides them; this inode-only hook adds only what it can place under a
/// watched directory itself.
#[lsm(hook = "inode_create")]
pub fn inode_create(ctx: LsmContext) -> i32 {
    let mode = arg(&ctx, kern::A_CREATE_MODE) as u32;
    one_path(arg(&ctx, kern::A_CREATE_DENTRY), 0, mode, true)
}

/// Inode-only: a target the walk cannot place is recorded anyway (R8).
#[lsm(hook = "inode_setxattr")]
pub fn inode_setxattr(ctx: LsmContext) -> i32 {
    one_path(arg(&ctx, kern::A_SETXATTR_DENTRY), 0, 0, false)
}

#[lsm(hook = "inode_removexattr")]
pub fn inode_removexattr(ctx: LsmContext) -> i32 {
    one_path(arg(&ctx, kern::A_REMOVEXATTR_DENTRY), 0, 0, false)
}

/// `open` with write access (read-only opens return at once).
#[lsm(hook = "file_open")]
pub fn file_open(ctx: LsmContext) -> i32 {
    note_init();
    let file = arg(&ctx, kern::A_OPEN_FILE);
    let fmode: u32 = field(file, kern::FILE_MODE);
    let (d, m) = path_parts(file + off(kern::FILE_PATH));
    if init_secret(d, InitEntry::Environ) {
        return deny_init_read();
    }
    // The executable of an `execveat`: `sched_process_exec` cannot tell it
    // from `execve` by the saved syscall number on x86_64 (`EXEC_AT`).
    if field::<u32>(file, kern::FILE_FLAGS) & FMODE_EXEC_FLAG != 0 && current_op() == op::EXECVEAT {
        let _ = EXEC_AT.insert(&crate::kern::pid_tgid().0, &1, 0);
    }
    if fmode & FMODE_WRITE == 0 {
        return 0;
    }
    if stops_a_protected(d) {
        return deny_write(d);
    }
    let flags_: u32 = field(file, kern::FILE_FLAGS);
    one_path(d, m, flags_, false)
}

/// Note init's task the first time init opens a file with the sensor on.
#[inline(always)]
fn note_init() {
    if INIT_TASK.get(0).copied().unwrap_or(0) != 0 {
        return;
    }
    let task = current_task();
    if crate::kern::task_tgid(task) == 1 {
        let _ = INIT_TASK.set(0, &task, 0);
    }
}

/// `inode_permission` for a write: the root cgroup's `cgroup.procs` and
/// `cgroup.threads` are refused to every process but the relay and init.
/// Opening them for write, and every cgroup v2 migration whose common
/// ancestor is the root (`cgroup_procs_write_permission` checks
/// `MAY_WRITE` on the ancestor's `cgroup.procs`), so no other process can
/// move init (in the root) or the relay (in `/nanosb-relay`); the workload
/// lives under `/nanosb-workload`, where Docker and runc move freely.
/// Other calls (every path walk) return after two reads.
#[lsm(hook = "inode_permission")]
pub fn inode_permission(ctx: LsmContext) -> i32 {
    let mask = arg(&ctx, kern::A_IPERM_MASK) as u32;
    if mask & MAY_WRITE == 0 {
        return 0;
    }
    let inode = arg(&ctx, kern::A_IPERM_INODE);
    let sb: u64 = field(inode, kern::INODE_SB);
    let magic: u64 = field(sb, kern::SB_MAGIC);
    if magic != CGROUP2_SUPER_MAGIC || is_relay() || relay_tgid() == 0 {
        return 0;
    }
    if crate::kern::task_tgid(current_task()) == 1 {
        return 0;
    }
    let kn: u64 = field(inode, kern::INODE_PRIVATE);
    let parent_off = if off(kern::KN_PARENT) != u32::MAX as u64 {
        off(kern::KN_PARENT)
    } else {
        off(kern::KN_PARENT_NEW)
    };
    let dir: u64 = rd(kn.wrapping_add(parent_off));
    if dir == 0 {
        return 0;
    }
    // The hierarchy's root directory has no parent.
    let up: u64 = rd(dir.wrapping_add(parent_off));
    if up != 0 {
        return 0;
    }
    let name: u64 = field(kn, kern::KN_NAME);
    let b: [u8; 16] = rd(name);
    let procs = b[..13] == *b"cgroup.procs\0";
    let threads = b[..15] == *b"cgroup.threads\0";
    if !(procs || threads) {
        return 0;
    }
    emit_denied_tamper(op::CGROUP_MOVE, 0, mask as u64);
    EPERM
}

/// A path walk through a symlink: `/proc/1/fd/<n>` (reopening one of
/// init's fds), `/proc/1/root` and `/proc/1/cwd` are refused.
#[lsm(hook = "inode_follow_link")]
pub fn inode_follow_link(ctx: LsmContext) -> i32 {
    if init_secret(arg(&ctx, kern::A_FOLLOW_DENTRY), InitEntry::Walk) {
        return deny_init_read();
    }
    0
}

/// `readlink` of `/proc/1/fd/<n>` is refused (what init holds open).
#[lsm(hook = "inode_readlink")]
pub fn inode_readlink(ctx: LsmContext) -> i32 {
    if init_secret(arg(&ctx, kern::A_READLINK_DENTRY), InitEntry::FdLink) {
        return deny_init_read();
    }
    0
}

/// `ftruncate` and `open(O_TRUNC)` (the file-based truncate hook; needed
/// for `ftruncate` parity next to `path_truncate`).
#[lsm(hook = "file_truncate")]
pub fn file_truncate(ctx: LsmContext) -> i32 {
    let file = arg(&ctx, kern::A_FTRUNCATE_FILE);
    let (d, m) = path_parts(file + off(kern::FILE_PATH));
    one_path(d, m, 0, false)
}

/// `rename`: old name in `path`, new name in `path2`; recorded when either
/// side is (or may be) watched.
#[lsm(hook = "path_rename")]
pub fn path_rename(ctx: LsmContext) -> i32 {
    let old_m = dir_mnt(arg(&ctx, kern::A_RENAME_OLD_DIR));
    let new_m = dir_mnt(arg(&ctx, kern::A_RENAME_NEW_DIR));
    let old = arg(&ctx, kern::A_RENAME_OLD);
    let new = arg(&ctx, kern::A_RENAME_NEW);
    if protected(old) {
        return deny_write(old);
    }
    if protected(new) {
        return deny_write(new);
    }
    two_paths(old, old_m, new, new_m, 0);
    0
}

/// `link`: existing name in `path`, new name in `path2`.
#[lsm(hook = "path_link")]
pub fn path_link(ctx: LsmContext) -> i32 {
    let old = arg(&ctx, kern::A_LINK_OLD);
    let new = arg(&ctx, kern::A_LINK_NEW);
    let m = dir_mnt(arg(&ctx, kern::A_LINK_DIR));
    if protected(new) {
        return deny_write(new);
    }
    two_paths(old, m, new, m, 0);
    0
}

/// `symlink`: the target text in `path`, the new link in `path2`.
#[lsm(hook = "path_symlink")]
pub fn path_symlink(ctx: LsmContext) -> i32 {
    let new = arg(&ctx, kern::A_SYMLINK_DENTRY);
    let m = dir_mnt(arg(&ctx, kern::A_SYMLINK_DIR));
    if protected(new) {
        return deny_write(new);
    }
    if is_relay() {
        return 0;
    }
    let o = current_op();
    if kind_of(o) != kind::FILE_CHANGE || existing(o).is_some() {
        return 0;
    }
    if watched(new, m) == Watch::No {
        mark_decided(o);
        return 0;
    }
    let Some((p, _)) = pending(o) else {
        return 0;
    };
    // SAFETY: a pending record of kind FILE_CHANGE.
    let r = unsafe { &mut *(p as *mut FileChange) };
    if let Some(b) = watched_path(new, m, core::ptr::addr_of_mut!(r.path2)) {
        r.path2_len = b.len;
        if b.truncated {
            r.hdr.flags |= flags::TRUNC_PATH2;
        }
    }
    let t = kernel_str(
        arg(&ctx, kern::A_SYMLINK_OLD),
        core::ptr::addr_of_mut!(r.path),
    );
    r.path_len = t.len;
    if t.truncated {
        r.hdr.flags |= flags::TRUNC_PATH;
    }
    0
}

/// No walk made (see `two_paths`): a value `ks_watched_walk` never returns.
const NONE_WALK: u64 = u64::MAX - 1;

/// Record a two-name call when either name is (or may be) watched.
#[inline(always)]
fn two_paths(old: u64, old_mnt: u64, new: u64, new_mnt: u64, mode: u32) {
    if is_relay() {
        return;
    }
    let o = current_op();
    if kind_of(o) != kind::FILE_CHANGE || existing(o).is_some() {
        return;
    }
    // Each name is walked once where its walk can be reused: a path is built
    // from the walk made just before it on this CPU (`watched_path_of`).
    let wo = watched_walk_result(old, old_mnt);
    let wn = if watch_of(wo) == Watch::No {
        let wn = watched_walk_result(new, new_mnt);
        if watch_of(wn) == Watch::No {
            mark_decided(o);
            return;
        }
        wn
    } else {
        NONE_WALK
    };
    let Some((p, _)) = pending(o) else {
        return;
    };
    // SAFETY: a pending record of kind FILE_CHANGE.
    let r = unsafe { &mut *(p as *mut FileChange) };
    let (a, b);
    if wn != NONE_WALK {
        // The old name is outside every watched directory, the new one is
        // (or may be) inside, and the last walk was the new name's.
        b = watched_path_of(wn, core::ptr::addr_of_mut!(r.path2)).unwrap_or(Built {
            len: 0,
            truncated: true,
        });
        a = full_path(old, old_mnt, core::ptr::addr_of_mut!(r.path));
    } else {
        // The last walk was the old name's.
        a = watched_path_of(wo, core::ptr::addr_of_mut!(r.path)).unwrap_or(Built {
            len: 0,
            truncated: true,
        });
        b = second(new, new_mnt, core::ptr::addr_of_mut!(r.path2));
    }
    r.path_len = a.len;
    r.path2_len = b.len;
    if a.truncated {
        r.hdr.flags |= flags::TRUNC_PATH;
    }
    if b.truncated {
        r.hdr.flags |= flags::TRUNC_PATH2;
    }
    r.mode = mode;
}

/// A name of a two-name record: watched-relative when possible, else the
/// full path on `mnt`.
#[inline(always)]
fn second(dentry: u64, mnt: u64, dst: *mut [u8; PATH_LEN]) -> Built {
    match watched_path(dentry, mnt, dst) {
        Some(b) => b,
        None => full_path(dentry, mnt, dst),
    }
}

// ---------------------------------------------------------------------------
// Calls that fail before any LSM hook (ruling R7).
// ---------------------------------------------------------------------------

/// The `struct file *` of descriptor `fd` of the current task (0 if none).
#[inline(always)]
pub fn fd_file(fd: i64) -> u64 {
    if fd < 0 {
        return 0;
    }
    let files: u64 = field(current_task(), kern::TASK_FILES);
    let fdt: u64 = field(files, kern::FILES_FDT);
    let max: u32 = field(fdt, kern::FDT_MAX_FDS);
    if fd as u64 >= max as u64 {
        return 0;
    }
    let arr: u64 = field(fdt, kern::FDT_FD);
    rd(arr.wrapping_add((fd as u64) * 8))
}

/// Global function: the directory a relative name is resolved against
/// (`dfd`: `AT_FDCWD` = the cwd, else that descriptor's file), written to
/// the scratch `base`. Returns `len | cut << 16`, or `NONE`.
#[inline(never)]
#[unsafe(no_mangle)]
pub extern "C" fn ks_dir_of_dfd(dfd: i64) -> u64 {
    let Some(s) = SCRATCH.get_ptr_mut(0) else {
        return NONE;
    };
    // SAFETY: per-CPU scratch; `base` is a PATH_LEN field.
    let dst = unsafe { core::ptr::addr_of_mut!((*s).base.b) };
    let (d, m) = if dfd == AT_FDCWD {
        let fs: u64 = field(current_task(), kern::TASK_FS);
        if fs == 0 {
            return NONE;
        }
        path_parts(fs + off(kern::FS_PWD))
    } else {
        let f = fd_file(dfd);
        if f == 0 {
            return NONE;
        }
        path_parts(f + off(kern::FILE_PATH))
    };
    let b = full_path(d, m, dst);
    b.len as u64 | (b.truncated as u64) << 16
}

/// Global function: join `dfd`'s directory and the kernel copy of a name
/// (`struct filename *`) in the scratch `join` buffer and copy it to `dst`.
/// Returns `len | truncated << 16 | undecided << 17` (undecided: the text
/// does not mention a watched directory, or the name or the directory path
/// was cut or unknown), or `NONE` when the name cannot be read.
#[inline(never)]
#[unsafe(no_mangle)]
pub extern "C" fn ks_name_record(dfd: i64, filename: u64, dst: *mut PathField) -> u64 {
    if dst.is_null() {
        return NONE;
    }
    let name: u64 = field(filename, kern::FILENAME_NAME);
    if name == 0 {
        return NONE;
    }
    let first: u8 = rd(name);
    let base = if first == b'/' { 0 } else { ks_dir_of_dfd(dfd) };
    let Some(s) = SCRATCH.get_ptr_mut(0) else {
        return NONE;
    };
    // SAFETY: per-CPU scratch.
    let s = unsafe { &mut *s };
    let mut undecided = first != b'/' && (base == NONE || base >> 16 & 1 != 0);
    let mut pos = 0usize;
    if first != b'/' && base != NONE {
        let bl = (base & 0xffff) as usize;
        let bl = if bl > PATH_LEN - 1 { PATH_LEN - 1 } else { bl };
        if bl > 0 {
            // SAFETY: `bl` ≤ PATH_LEN - 1 bytes from the scratch `base`.
            unsafe {
                bpf_probe_read_kernel(
                    s.join.as_mut_ptr().cast(),
                    bl as u32,
                    s.base.b.as_ptr() as *const _,
                );
            }
        }
        s.join[bl & (NAME_BUF - 1)] = b'/';
        // At most PATH_LEN, so the name read below stays inside `join`.
        pos = bl + 1;
    }
    let pos = if pos > PATH_LEN { PATH_LEN } else { pos };
    // SAFETY: `pos + PATH_LEN` ≤ NAME_BUF; the helper NUL-terminates.
    let n = unsafe {
        bpf_probe_read_kernel_str(
            s.join.as_mut_ptr().add(pos).cast(),
            PATH_LEN as u32,
            name as *const _,
        )
    };
    if n <= 0 {
        return NONE;
    }
    let name_cut = n as usize >= PATH_LEN;
    undecided |= name_cut;
    let total = pos + ((n as usize - 1) & (PATH_LEN - 1));
    if !undecided && ks_mentions(s.join.as_ptr() as *const NameBuf, total as u64) == 0 {
        // Not provably anywhere: recorded as undecided (R11).
        undecided = true;
    }
    let len = if total > PATH_LEN { PATH_LEN } else { total };
    if len > 0 {
        // SAFETY: `dst` holds PATH_LEN bytes and `len` ≤ PATH_LEN.
        unsafe {
            bpf_probe_read_kernel(dst as *mut _, len as u32, s.join.as_ptr() as *const _);
        }
    }
    let cut = total > PATH_LEN || name_cut || undecided;
    len as u64 | (cut as u64) << 16 | (undecided as u64) << 17
}

/// The joined name buffer, as a struct so a global function knows its size.
#[repr(C)]
pub struct NameBuf {
    pub b: [u8; NAME_BUF],
}

/// Global function (verified once, with an unknown length): whether the
/// first `len` bytes of `buf` mention a watched directory
/// (`ksensor_common::decide::mentions_watched`).
#[inline(never)]
#[unsafe(no_mangle)]
pub extern "C" fn ks_mentions(buf: *const NameBuf, len: u64) -> u64 {
    if buf.is_null() {
        return 0;
    }
    // SAFETY: `buf` points at NAME_BUF bytes (its type, checked by the
    // verifier at the call).
    mentions_watched(unsafe { &(*buf).b }, len as usize) as u64
}

/// Start the pending record of a failed file call from one or two names,
/// if a name mentions a watched directory and no LSM hook recorded the
/// call. The syscall's `fexit` adds the result.
#[inline(always)]
fn failed_names(want: &[u16], ret: i64, a: Option<(i64, u64)>, b: Option<(i64, u64)>, mode: u32) {
    if ret >= 0 || ret < -4095 || is_relay() {
        return;
    }
    let o = current_op();
    if !want.contains(&o) || existing(o).is_some() || is_decided(o) {
        return;
    }
    let Some((p, _)) = pending(o) else {
        return;
    };
    // SAFETY: a fresh pending record of kind FILE_CHANGE.
    let r = unsafe { &mut *(p as *mut FileChange) };
    let v1 = match a {
        Some((dfd, name)) => {
            ks_name_record(dfd, name, core::ptr::addr_of_mut!(r.path) as *mut PathField)
        }
        None => NONE,
    };
    let v2 = match b {
        Some((dfd, name)) => ks_name_record(
            dfd,
            name,
            core::ptr::addr_of_mut!(r.path2) as *mut PathField,
        ),
        None => NONE,
    };
    // Recorded whatever the names say (ruling R11): only an object can
    // prove a call outside every watched directory. A name that does not
    // mention one (or could not be read) marks the record undecided.
    if a.is_some() && (v1 == NONE || v1 >> 16 & 3 != 0) {
        r.hdr.flags |= flags::TRUNC_PATH;
    }
    if v1 != NONE {
        r.path_len = (v1 & 0xffff) as u16;
    }
    if b.is_some() && (v2 == NONE || v2 >> 16 & 3 != 0) {
        r.hdr.flags |= flags::TRUNC_PATH2;
    }
    if v2 != NONE {
        r.path2_len = (v2 & 0xffff) as u16;
    }
    r.mode = mode;
}

/// Start the pending record of a failed call on a resolved target (the
/// path or dentry is known; the walk decides, R8).
#[inline(always)]
fn failed_target(want: &[u16], ret: i64, dentry: u64, mnt: u64) {
    if ret >= 0 || ret < -4095 || is_relay() {
        return;
    }
    let o = current_op();
    if !want.contains(&o) || existing(o).is_some() {
        return;
    }
    if watched(dentry, mnt) == Watch::No {
        mark_decided(o);
        return;
    }
    let Some((p, _)) = pending(o) else {
        return;
    };
    // SAFETY: a fresh pending record of kind FILE_CHANGE.
    let r = unsafe { &mut *(p as *mut FileChange) };
    match watched_path(dentry, mnt, core::ptr::addr_of_mut!(r.path)) {
        Some(b) => {
            r.path_len = b.len;
            if b.truncated {
                r.hdr.flags |= flags::TRUNC_PATH;
            }
        }
        None => drop_pending(),
    }
}

/// `fexit/do_filp_open`: every open/openat/openat2/creat; recorded when it
/// failed with write intent.
#[fexit(function = "do_filp_open")]
pub fn do_filp_open(ctx: FExitContext) -> i32 {
    let ret = arg(&ctx, kern::FILP_OPEN_RET) as i64;
    if ret >= 0 || ret < -4095 {
        return 0;
    }
    let oflags: u32 = field(arg(&ctx, kern::FILP_OPEN_OP), kern::OPEN_FLAGS_FLAG);
    if oflags & O_WRITE_MASK == 0 {
        return 0;
    }
    let dfd = arg(&ctx, kern::FILP_OPEN_DFD) as i32 as i64;
    failed_names(
        &[op::OPEN, op::OPENAT, op::OPENAT2, op::CREAT],
        ret,
        Some((dfd, arg(&ctx, kern::FILP_OPEN_NAME))),
        None,
        oflags,
    );
    0
}

#[fexit(function = "do_unlinkat")]
pub fn do_unlinkat(ctx: FExitContext) -> i32 {
    let ret = arg(&ctx, kern::UNLINKAT_RET) as i32 as i64;
    let dfd = arg(&ctx, kern::UNLINKAT_DFD) as i32 as i64;
    failed_names(
        &[op::UNLINK, op::UNLINKAT],
        ret,
        Some((dfd, arg(&ctx, kern::UNLINKAT_NAME))),
        None,
        0,
    );
    0
}

#[fexit(function = "do_rmdir")]
pub fn do_rmdir(ctx: FExitContext) -> i32 {
    let ret = arg(&ctx, kern::RMDIR_RET) as i32 as i64;
    let dfd = arg(&ctx, kern::RMDIR_DFD) as i32 as i64;
    failed_names(
        &[op::RMDIR, op::UNLINKAT],
        ret,
        Some((dfd, arg(&ctx, kern::RMDIR_NAME))),
        None,
        0,
    );
    0
}

#[fexit(function = "do_mkdirat")]
pub fn do_mkdirat(ctx: FExitContext) -> i32 {
    let ret = arg(&ctx, kern::MKDIRAT_RET) as i32 as i64;
    let dfd = arg(&ctx, kern::MKDIRAT_DFD) as i32 as i64;
    failed_names(
        &[op::MKDIR, op::MKDIRAT],
        ret,
        Some((dfd, arg(&ctx, kern::MKDIRAT_NAME))),
        None,
        0,
    );
    0
}

#[fexit(function = "do_mknodat")]
pub fn do_mknodat(ctx: FExitContext) -> i32 {
    let ret = arg(&ctx, kern::MKNODAT_RET) as i32 as i64;
    let dfd = arg(&ctx, kern::MKNODAT_DFD) as i32 as i64;
    failed_names(
        &[op::MKNOD, op::MKNODAT],
        ret,
        Some((dfd, arg(&ctx, kern::MKNODAT_NAME))),
        None,
        0,
    );
    0
}

#[fexit(function = "do_renameat2")]
pub fn do_renameat2(ctx: FExitContext) -> i32 {
    let ret = arg(&ctx, kern::RENAMEAT2_RET) as i32 as i64;
    let a = (
        arg(&ctx, kern::RENAMEAT2_OLDDFD) as i32 as i64,
        arg(&ctx, kern::RENAMEAT2_FROM),
    );
    let b = (
        arg(&ctx, kern::RENAMEAT2_NEWDFD) as i32 as i64,
        arg(&ctx, kern::RENAMEAT2_TO),
    );
    failed_names(
        &[op::RENAME, op::RENAMEAT, op::RENAMEAT2],
        ret,
        Some(a),
        Some(b),
        0,
    );
    0
}

#[fexit(function = "do_linkat")]
pub fn do_linkat(ctx: FExitContext) -> i32 {
    let ret = arg(&ctx, kern::LINKAT_RET) as i32 as i64;
    let a = (
        arg(&ctx, kern::LINKAT_OLDDFD) as i32 as i64,
        arg(&ctx, kern::LINKAT_OLD),
    );
    let b = (
        arg(&ctx, kern::LINKAT_NEWDFD) as i32 as i64,
        arg(&ctx, kern::LINKAT_NEW),
    );
    failed_names(&[op::LINK, op::LINKAT], ret, Some(a), Some(b), 0);
    0
}

/// `symlink`: only the new link's name is a place; the target text is not
/// checked (it is not created).
#[fexit(function = "do_symlinkat")]
pub fn do_symlinkat(ctx: FExitContext) -> i32 {
    let ret = arg(&ctx, kern::SYMLINKAT_RET) as i32 as i64;
    let b = (
        arg(&ctx, kern::SYMLINKAT_NEWDFD) as i32 as i64,
        arg(&ctx, kern::SYMLINKAT_TO),
    );
    // Only the link's own name is a place; the target text is not a path
    // to decide on. The link name goes to `path2`, as the LSM hook does.
    failed_names(&[op::SYMLINK, op::SYMLINKAT], ret, None, Some(b), 0);
    0
}

/// `fexit/filename_lookup`: the lookup of chmod/chown/truncate/xattr names
/// (their LSM hooks run only after a successful lookup). Every other
/// syscall returns after the op check.
#[fexit(function = "filename_lookup")]
pub fn filename_lookup(ctx: FExitContext) -> i32 {
    let ret = arg(&ctx, kern::LOOKUP_RET) as i32 as i64;
    if ret >= 0 {
        return 0;
    }
    let dfd = arg(&ctx, kern::LOOKUP_DFD) as i32 as i64;
    failed_names(
        &[
            op::CHMOD,
            op::FCHMODAT,
            op::FCHMODAT2,
            op::CHOWN,
            op::LCHOWN,
            op::FCHOWNAT,
            op::TRUNCATE,
            op::SETXATTR,
            op::LSETXATTR,
            op::REMOVEXATTR,
            op::LREMOVEXATTR,
        ],
        ret,
        Some((dfd, arg(&ctx, kern::LOOKUP_NAME))),
        None,
        0,
    );
    0
}

/// `fexit/vfs_truncate`: `truncate` refused by permission checks that run
/// before `path_truncate`.
#[fexit(function = "vfs_truncate")]
pub fn vfs_truncate(ctx: FExitContext) -> i32 {
    let ret = arg(&ctx, kern::VFS_TRUNCATE_RET) as i32 as i64;
    let (d, m) = path_parts(arg(&ctx, kern::VFS_TRUNCATE_PATH));
    failed_target(&[op::TRUNCATE], ret, d, m);
    0
}

/// `fexit/vfs_setxattr` / `vfs_removexattr`: refused by `xattr_permission`
/// before the LSM hook (inode-only: an undecided walk is recorded).
#[fexit(function = "vfs_setxattr")]
pub fn vfs_setxattr(ctx: FExitContext) -> i32 {
    let ret = arg(&ctx, kern::VFS_SETXATTR_RET) as i32 as i64;
    let d = arg(&ctx, kern::VFS_SETXATTR_DENTRY);
    failed_target(&[op::SETXATTR, op::LSETXATTR, op::FSETXATTR], ret, d, 0);
    0
}

#[fexit(function = "vfs_removexattr")]
pub fn vfs_removexattr(ctx: FExitContext) -> i32 {
    let ret = arg(&ctx, kern::VFS_REMOVEXATTR_RET) as i32 as i64;
    let d = arg(&ctx, kern::VFS_REMOVEXATTR_DENTRY);
    failed_target(
        &[op::REMOVEXATTR, op::LREMOVEXATTR, op::FREMOVEXATTR],
        ret,
        d,
        0,
    );
    0
}

/// For the `sys_exit_*` fallback: an fd-based file call (ftruncate, fchmod,
/// fchown, fsetxattr, fremovexattr) that failed before any hook, on a file
/// under a watched directory. Fills the pending record's path; returns
/// whether it is watched.
///
/// # Safety
/// `r` is a fresh pending FileChange record.
#[inline(always)]
pub unsafe fn fd_target(r: *mut FileChange, fd: i64) -> bool {
    let f = fd_file(fd);
    if f == 0 {
        return false;
    }
    let (d, m) = path_parts(f + off(kern::FILE_PATH));
    let r = &mut *r;
    match watched_path(d, m, core::ptr::addr_of_mut!(r.path)) {
        Some(b) => {
            r.path_len = b.len;
            if b.truncated {
                r.hdr.flags |= flags::TRUNC_PATH;
            }
            true
        }
        None => false,
    }
}

/// `MAY_WRITE` (`linux/fs.h`).
const MAY_WRITE: u32 = 0x2;
/// `O_TRUNC`.
const O_TRUNC: u32 = 0o1000;

/// `fexit/may_open`: an open with write access refused on the resolved
/// target (DAC, read-only mount, ...), before `file_open` runs. The decision
/// uses the target itself (its path, with the mount), so a name that
/// reaches a watched directory through a symlink, `..`, or a long or
/// relative name is still matched (ruling R7). Called once per open, not
/// per path component; a success returns at once. (Creating a file, and
/// mkdir/unlink/rmdir/rename/link/symlink, pass their LSM path hook before
/// the parent directory's permission check, so those are recorded there.)
#[fexit(function = "may_open")]
pub fn may_open(ctx: FExitContext) -> i32 {
    let ret = arg(&ctx, kern::MAY_OPEN_RET) as i32;
    if ret == 0 {
        return 0;
    }
    let acc = arg(&ctx, kern::MAY_OPEN_ACC) as u32;
    let oflag = arg(&ctx, kern::MAY_OPEN_FLAG) as u32;
    if acc & MAY_WRITE == 0 && oflag & O_TRUNC == 0 {
        return 0;
    }
    failed_target(
        &[op::OPEN, op::OPENAT, op::OPENAT2, op::CREAT],
        ret as i64,
        field(arg(&ctx, kern::MAY_OPEN_PATH), kern::PATH_DENTRY),
        field(arg(&ctx, kern::MAY_OPEN_PATH), kern::PATH_MNT),
    );
    0
}
