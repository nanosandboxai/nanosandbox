//! `fs.local.write/unlink/rename`: file-changing calls under a watched
//! directory (design §4.2). Each hook returns at once unless the thread is
//! in one of the recorded file syscalls and the dentry has a watched
//! ancestor. Writes into the BPF filesystem and into the relay's `/proc`
//! files are refused (design §4.4).

use aya_ebpf::{macros::lsm, programs::LsmContext};
use ksensor_common::{flags, kern, kind, kind_of, FileChange, PATH_LEN};

use crate::{
    kern::{
        arg, current_op, dentry_magic, field, is_relay, off, relay_tgid, BPF_FS_MAGIC,
        PROC_SUPER_MAGIC,
    },
    maps::SCRATCH,
    path::{full_path, is_watched, kernel_str, watched_path, Built},
    record::{existing, pending},
    tamper::denied_in_call,
};

const EPERM: i32 = -1;
/// `FMODE_WRITE` (`linux/fs.h`).
const FMODE_WRITE: u32 = 0x2;

/// The second path of a record: watched-relative when possible, else the
/// full path on `mnt` (0: no mount known, path left empty).
#[inline(always)]
fn second(dentry: u64, mnt: u64, dst: *mut [u8; PATH_LEN]) -> Built {
    match watched_path(dentry, dst) {
        Some(b) => b,
        None if mnt != 0 => full_path(dentry, mnt, dst),
        None => Built {
            len: 0,
            truncated: false,
        },
    }
}

/// Record the current file call for `dentry` when it is one of the
/// recorded file syscalls and `dentry` is under a watched directory. The
/// first hook of a call that names a watched path wins.
#[inline(always)]
fn file_call(dentry: u64, mode: u32) {
    if is_relay() {
        return;
    }
    let o = current_op();
    if kind_of(o) != kind::FILE_CHANGE {
        return;
    }
    if let Some(p) = existing(o) {
        // SAFETY: a pending record of kind FILE_CHANGE.
        if unsafe { (*(p as *const FileChange)).path_len } != 0 {
            return;
        }
    } else if !is_watched(dentry) {
        // The common case: nothing pending, not watched.
        return;
    }
    let Some((p, _)) = pending(o) else {
        return;
    };
    // SAFETY: a pending record of kind FILE_CHANGE.
    let r = unsafe { &mut *(p as *mut FileChange) };
    if let Some(b) = watched_path(dentry, core::ptr::addr_of_mut!(r.path)) {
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

/// Whether a `/proc` dentry is inside `/proc/<relay>/` (up to
/// `/proc/<relay>/task/<tid>/<file>`).
#[inline(always)]
fn under_relay_proc(dentry: u64) -> bool {
    let r = relay_tgid();
    if r == 0 {
        return false;
    }
    let Some(s) = SCRATCH.get_ptr_mut(0) else {
        return false;
    };
    // SAFETY: per-CPU scratch.
    let s = unsafe { &mut *s };
    // Decimal digits of the relay tgid.
    let mut n = 0usize;
    let mut v = r;
    let mut tmp = [0u8; 10];
    while n < 10 {
        tmp[n] = b'0' + (v % 10) as u8;
        v /= 10;
        n += 1;
        if v == 0 {
            break;
        }
    }
    let mut i = 0;
    while i < 10 {
        if i < n {
            s.digits[i] = tmp[n - 1 - i];
        }
        i += 1;
    }
    let mut d = dentry;
    let mut depth = 0;
    while depth < 4 {
        let len: u32 = field(d, kern::DENTRY_NAME_LEN);
        if len as usize == n {
            let name: u64 = field(d, kern::DENTRY_NAME);
            let got: [u8; 10] = crate::kern::rd(name);
            let mut same = true;
            let mut k = 0;
            while k < 10 {
                if k < n && got[k] != s.digits[k] {
                    same = false;
                }
                k += 1;
            }
            if same {
                return true;
            }
        }
        let parent: u64 = field(d, kern::DENTRY_PARENT);
        if parent == d {
            break;
        }
        d = parent;
        depth += 1;
    }
    false
}

/// Common body: refuse a protected target, else record a watched one.
#[inline(always)]
fn one_path(dentry: u64, mode: u32) -> i32 {
    if protected(dentry) {
        denied_in_call();
        return EPERM;
    }
    file_call(dentry, mode);
    0
}

/// The dentry and mount of a `struct path *`.
#[inline(always)]
fn path_parts(path: u64) -> (u64, u64) {
    (field(path, kern::PATH_DENTRY), field(path, kern::PATH_MNT))
}

#[lsm(hook = "path_unlink")]
pub fn path_unlink(ctx: LsmContext) -> i32 {
    one_path(arg(&ctx, kern::A_UNLINK_DENTRY), 0)
}

#[lsm(hook = "path_rmdir")]
pub fn path_rmdir(ctx: LsmContext) -> i32 {
    one_path(arg(&ctx, kern::A_RMDIR_DENTRY), 0)
}

#[lsm(hook = "path_mkdir")]
pub fn path_mkdir(ctx: LsmContext) -> i32 {
    one_path(
        arg(&ctx, kern::A_MKDIR_DENTRY),
        arg(&ctx, kern::A_MKDIR_MODE) as u32,
    )
}

/// Also every `open(O_CREAT)` of a new file (`may_o_create`).
#[lsm(hook = "path_mknod")]
pub fn path_mknod(ctx: LsmContext) -> i32 {
    one_path(
        arg(&ctx, kern::A_MKNOD_DENTRY),
        arg(&ctx, kern::A_MKNOD_MODE) as u32,
    )
}

#[lsm(hook = "path_truncate")]
pub fn path_truncate(ctx: LsmContext) -> i32 {
    let (d, _) = path_parts(arg(&ctx, kern::A_TRUNCATE_PATH));
    one_path(d, 0)
}

#[lsm(hook = "path_chmod")]
pub fn path_chmod(ctx: LsmContext) -> i32 {
    let (d, _) = path_parts(arg(&ctx, kern::A_CHMOD_PATH));
    one_path(d, arg(&ctx, kern::A_CHMOD_MODE) as u32)
}

#[lsm(hook = "path_chown")]
pub fn path_chown(ctx: LsmContext) -> i32 {
    let (d, _) = path_parts(arg(&ctx, kern::A_CHOWN_PATH));
    one_path(d, 0)
}

#[lsm(hook = "inode_create")]
pub fn inode_create(ctx: LsmContext) -> i32 {
    one_path(
        arg(&ctx, kern::A_CREATE_DENTRY),
        arg(&ctx, kern::A_CREATE_MODE) as u32,
    )
}

#[lsm(hook = "inode_setxattr")]
pub fn inode_setxattr(ctx: LsmContext) -> i32 {
    one_path(arg(&ctx, kern::A_SETXATTR_DENTRY), 0)
}

#[lsm(hook = "inode_removexattr")]
pub fn inode_removexattr(ctx: LsmContext) -> i32 {
    one_path(arg(&ctx, kern::A_REMOVEXATTR_DENTRY), 0)
}

/// `open` with write access (read-only opens return at once).
#[lsm(hook = "file_open")]
pub fn file_open(ctx: LsmContext) -> i32 {
    let file = arg(&ctx, kern::A_OPEN_FILE);
    let fmode: u32 = field(file, kern::FILE_MODE);
    if fmode & FMODE_WRITE == 0 {
        return 0;
    }
    let (d, _) = path_parts(file + off(kern::FILE_PATH));
    let flags_: u32 = field(file, kern::FILE_FLAGS);
    one_path(d, flags_)
}

/// `ftruncate` and `open(O_TRUNC)` (the file-based truncate hook; needed
/// for `ftruncate` parity next to `path_truncate`).
#[lsm(hook = "file_truncate")]
pub fn file_truncate(ctx: LsmContext) -> i32 {
    let file = arg(&ctx, kern::A_FTRUNCATE_FILE);
    let (d, _) = path_parts(file + off(kern::FILE_PATH));
    one_path(d, 0)
}

/// `rename`: old name in `path`, new name in `path2`; recorded when either
/// side is watched.
#[lsm(hook = "path_rename")]
pub fn path_rename(ctx: LsmContext) -> i32 {
    let (old_dir, new_dir) = (
        arg(&ctx, kern::A_RENAME_OLD_DIR),
        arg(&ctx, kern::A_RENAME_NEW_DIR),
    );
    let old = arg(&ctx, kern::A_RENAME_OLD);
    let new = arg(&ctx, kern::A_RENAME_NEW);
    if protected(old) || protected(new) {
        denied_in_call();
        return EPERM;
    }
    two_paths(old, path_parts(old_dir).1, new, path_parts(new_dir).1, 0);
    0
}

/// `link`: existing name in `path`, new name in `path2`.
#[lsm(hook = "path_link")]
pub fn path_link(ctx: LsmContext) -> i32 {
    let old = arg(&ctx, kern::A_LINK_OLD);
    let new = arg(&ctx, kern::A_LINK_NEW);
    let mnt = path_parts(arg(&ctx, kern::A_LINK_DIR)).1;
    if protected(new) {
        denied_in_call();
        return EPERM;
    }
    two_paths(old, mnt, new, mnt, 0);
    0
}

/// `symlink`: the target text in `path`, the new link in `path2`.
#[lsm(hook = "path_symlink")]
pub fn path_symlink(ctx: LsmContext) -> i32 {
    let new = arg(&ctx, kern::A_SYMLINK_DENTRY);
    if protected(new) {
        denied_in_call();
        return EPERM;
    }
    if is_relay() {
        return 0;
    }
    let o = current_op();
    if kind_of(o) != kind::FILE_CHANGE || !is_watched(new) {
        return 0;
    }
    let Some((p, fresh)) = pending(o) else {
        return 0;
    };
    // SAFETY: a pending record of kind FILE_CHANGE.
    let r = unsafe { &mut *(p as *mut FileChange) };
    if !fresh {
        return 0;
    }
    match watched_path(new, core::ptr::addr_of_mut!(r.path2)) {
        Some(b) => {
            r.path2_len = b.len;
            if b.truncated {
                r.hdr.flags |= flags::TRUNC_PATH2;
            }
            let t = kernel_str(
                arg(&ctx, kern::A_SYMLINK_OLD),
                core::ptr::addr_of_mut!(r.path),
            );
            r.path_len = t.len;
            if t.truncated {
                r.hdr.flags |= flags::TRUNC_PATH;
            }
        }
        None => {
            let _ = crate::maps::PENDING.remove(&crate::kern::pid_tgid().0);
        }
    }
    0
}

/// Record a two-name call when either name is under a watched directory.
#[inline(always)]
fn two_paths(old: u64, old_mnt: u64, new: u64, new_mnt: u64, mode: u32) {
    if is_relay() {
        return;
    }
    let o = current_op();
    if kind_of(o) != kind::FILE_CHANGE || !(is_watched(old) || is_watched(new)) {
        return;
    }
    let Some((p, fresh)) = pending(o) else {
        return;
    };
    if !fresh {
        return;
    }
    // SAFETY: a pending record of kind FILE_CHANGE.
    let r = unsafe { &mut *(p as *mut FileChange) };
    let a = watched_path(old, core::ptr::addr_of_mut!(r.path));
    let b = watched_path(new, core::ptr::addr_of_mut!(r.path2));
    if a.is_none() && b.is_none() {
        let _ = crate::maps::PENDING.remove(&crate::kern::pid_tgid().0);
        return;
    }
    let a = match a {
        Some(a) => a,
        None => second(old, old_mnt, core::ptr::addr_of_mut!(r.path)),
    };
    let b = match b {
        Some(b) => b,
        None => second(new, new_mnt, core::ptr::addr_of_mut!(r.path2)),
    };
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
