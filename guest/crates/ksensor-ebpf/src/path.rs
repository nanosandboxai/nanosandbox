//! Paths from dentries by a bounded walk up the tree (design §4.2:
//! `bpf_d_path` is not allowed in `tp_btf`, and the inode-only hooks have
//! no mount to give it).
//!
//! - [`full_path`] walks to the process root, crossing mount points, as
//!   `d_path` relative to the task's root would (audit's `exe` / `cwd`).
//! - [`watched_path`] walks only until it meets a watched directory inode
//!   (the `WATCHED` map) and writes that directory's absolute path followed
//!   by the components below it; no mount is needed, so it also works for
//!   `inode_*` hooks and after the disk-mode root switch.
//!
//! At most [`DEPTH`] components are kept; a longer path, or one longer than
//! `PATH_LEN`, sets the record's `TRUNC_*` flag.
//!
//! The walks are BPF *global* functions (`#[no_mangle] extern "C"`,
//! `#[inline(never)]`): the verifier checks each once on its own instead of
//! once per state of every caller, which keeps the large programs (exec)
//! well under the instruction limit.

use aya_ebpf::helpers::generated::bpf_probe_read_kernel;
use ksensor_common::{decide::WATCHED_DIRS, kern, PATH_LEN};

use crate::{
    kern::{current_task, field, off},
    maps::{SCRATCH, WATCHED},
};

/// Most path components kept (a power of two: indexes are masked).
pub const DEPTH: usize = 16;
/// Mount points a full walk may cross.
const MOUNTS: usize = 8;

/// A record's path field, as a struct so the verifier knows its size when
/// it is passed to a global function.
#[repr(C)]
pub struct PathField {
    pub b: [u8; PATH_LEN],
}

/// A built path: bytes used in the destination and whether it was cut.
#[derive(Clone, Copy)]
pub struct Built {
    pub len: u16,
    pub truncated: bool,
}

const NONE: u64 = u64::MAX;
const TRUNC_BIT: u64 = 1 << 16;

#[inline(always)]
fn unpack(v: u64) -> Built {
    Built {
        len: (v & 0xffff) as u16,
        truncated: v & TRUNC_BIT != 0,
    }
}

/// Watched-directory prefixes, padded to 8 entries of 16 bytes so a masked
/// index always stays inside.
const PREFIX_LEN: usize = 16;
const PREFIXES: usize = 8;
const fn prefixes() -> [[u8; PREFIX_LEN]; PREFIXES] {
    let mut out = [[0u8; PREFIX_LEN]; PREFIXES];
    let mut i = 0;
    while i < WATCHED_DIRS.len() {
        let b = WATCHED_DIRS[i].as_bytes();
        assert!(b.len() < PREFIX_LEN);
        let mut j = 0;
        while j < b.len() {
            out[i][j] = b[j];
            j += 1;
        }
        i += 1;
    }
    out
}
static PREFIX: [[u8; PREFIX_LEN]; PREFIXES] = prefixes();
const _: () = assert!(WATCHED_DIRS.len() <= PREFIXES);

/// The `WATCHED` key of a dentry's inode (`[0, _]` for a negative dentry).
#[inline(always)]
fn watch_key(dentry: u64) -> [u64; 2] {
    let inode: u64 = field(dentry, kern::DENTRY_INODE);
    let sb: u64 = field(dentry, kern::DENTRY_SB);
    let dev: u32 = field(sb, kern::SB_DEV);
    ksensor_common::decide::watch_key(dev, field(inode, kern::INODE_INO))
}

/// Global function: write `n` collected dentries (leaf first in the
/// scratch `dentries`) after the `pos` bytes already in the scratch `buf`,
/// as `/name` each, root first, then copy the result to `dst`. Returns the
/// packed result.
#[inline(never)]
#[unsafe(no_mangle)]
pub extern "C" fn ks_path_finish(dst: *mut PathField, n: u64, pos: u64, cut: u64) -> u64 {
    if dst.is_null() {
        return NONE;
    }
    let n = (n as usize) & (DEPTH * 2 - 1);
    let mut pos = (pos as usize) & (PATH_LEN - 1);
    let mut cut = cut != 0;
    let Some(s) = SCRATCH.get_ptr_mut(0) else {
        return NONE;
    };
    // SAFETY: per-CPU scratch, one program at a time on this CPU.
    let s = unsafe { &mut *s };
    let mut i = 0;
    while i < DEPTH {
        if i >= n || cut {
            break;
        }
        if pos >= PATH_LEN - 1 {
            cut = true;
            break;
        }
        let d = s.dentries[(n - 1 - i) & (DEPTH - 1)];
        let len: u32 = field(d, kern::DENTRY_NAME_LEN);
        let name: u64 = field(d, kern::DENTRY_NAME);
        let p = pos & (PATH_LEN - 1);
        s.buf[p] = b'/';
        let room = PATH_LEN - 1 - p;
        let mut take = len as usize;
        if take > room {
            take = room;
            cut = true;
        }
        let take = take & (PATH_LEN - 1);
        if take > 0 {
            // SAFETY: `p + 1 + take` ≤ 2 * PATH_LEN (buf's size).
            unsafe {
                bpf_probe_read_kernel(
                    s.buf.as_mut_ptr().add(p + 1).cast(),
                    take as u32,
                    name as *const _,
                );
            }
        }
        pos = p + 1 + take;
        i += 1;
    }
    let len = if pos > PATH_LEN { PATH_LEN } else { pos };
    if len > 0 {
        // SAFETY: `dst` is a PATH_LEN field (checked non-null by callers)
        // and `len` ≤ PATH_LEN.
        unsafe {
            bpf_probe_read_kernel(dst as *mut _, len as u32, s.buf.as_ptr() as *const _);
        }
    }
    len as u64 | if cut { TRUNC_BIT } else { 0 }
}

/// Global function: walk from `dentry` on `vfsmnt` up to the task's root,
/// collecting the components in the scratch `dentries`. Returns the
/// component count, with bit 8 set when the walk was cut.
#[inline(never)]
#[unsafe(no_mangle)]
pub extern "C" fn ks_full_walk(dentry: u64, vfsmnt: u64) -> u64 {
    let Some(s) = SCRATCH.get_ptr_mut(0) else {
        return NONE;
    };
    // SAFETY: per-CPU scratch.
    let s = unsafe { &mut *s };
    let fs: u64 = field(current_task(), kern::TASK_FS);
    // `fs->root` is an embedded `struct path`.
    let root = if fs == 0 { 0 } else { fs + off(kern::FS_ROOT) };
    let root_dentry: u64 = field(root, kern::PATH_DENTRY);
    let root_mnt: u64 = field(root, kern::PATH_MNT);
    let mnt_off = off(kern::MOUNT_MNT);

    // The component count lives in map memory, not in a register: the
    // verifier then sees it as an unknown (masked) value, and the states
    // at the loop head differ only by `step` instead of by every (count,
    // step) pair the two kinds of step produce.
    let n_ptr = core::ptr::addr_of_mut!(s.walk_n);
    // SAFETY: a field of the per-CPU scratch.
    unsafe { core::ptr::write_volatile(n_ptr, 0) };
    let (mut d, mut m) = (dentry, vfsmnt);
    let mut step = 0;
    while step < DEPTH + MOUNTS {
        step += 1;
        if d == 0 || (d == root_dentry && m == root_mnt) {
            break;
        }
        let mroot: u64 = field(m, kern::VFSMOUNT_ROOT);
        if d == mroot {
            // Top of this mount: continue at its mount point (the global
            // root mount is its own parent).
            let mount = m.wrapping_sub(mnt_off);
            let parent: u64 = field(mount, kern::MOUNT_PARENT);
            if parent == mount {
                break;
            }
            d = field(mount, kern::MOUNT_MOUNTPOINT);
            m = parent.wrapping_add(mnt_off);
            continue;
        }
        let parent: u64 = field(d, kern::DENTRY_PARENT);
        if parent == d {
            break;
        }
        // SAFETY: as above.
        let n = unsafe { core::ptr::read_volatile(n_ptr) };
        if n >= DEPTH as u64 {
            // SAFETY: as above.
            unsafe { core::ptr::write_volatile(n_ptr, n | 1 << 8) };
            break;
        }
        s.dentries[(n as usize) & (DEPTH - 1)] = d;
        // SAFETY: as above.
        unsafe { core::ptr::write_volatile(n_ptr, n + 1) };
        d = parent;
    }
    // SAFETY: as above.
    let mut v = unsafe { core::ptr::read_volatile(n_ptr) };
    if step >= DEPTH + MOUNTS {
        v |= 1 << 8;
    }
    v
}

/// Global function: the index of the nearest watched directory at or above
/// `dentry` (collecting the dentries below it), or `NONE`.
#[inline(never)]
#[unsafe(no_mangle)]
pub extern "C" fn ks_watched_walk(dentry: u64) -> u64 {
    let Some(s) = SCRATCH.get_ptr_mut(0) else {
        return NONE;
    };
    // SAFETY: per-CPU scratch.
    let s = unsafe { &mut *s };
    let mut d = dentry;
    let mut n = 0u64;
    while n < DEPTH as u64 {
        if d == 0 {
            return NONE;
        }
        let key = watch_key(d);
        if key[0] != 0 {
            // SAFETY: plain value read.
            if let Some(idx) = unsafe { WATCHED.get(&key) } {
                // index in bits 0..8, component count in 8..16
                return (*idx as u64 & 0xff) | (n << 8);
            }
        }
        s.dentries[(n as usize) & (DEPTH - 1)] = d;
        n += 1;
        let parent: u64 = field(d, kern::DENTRY_PARENT);
        if parent == d {
            return NONE;
        }
        d = parent;
    }
    NONE
}

/// Global function: the watched-relative path of `dentry` into `dst`, or
/// `NONE` when no watched directory is above it.
#[inline(never)]
#[unsafe(no_mangle)]
pub extern "C" fn ks_watched_path(dentry: u64, dst: *mut PathField) -> u64 {
    if dst.is_null() {
        return NONE;
    }
    let w = ks_watched_walk(dentry);
    if w == NONE {
        return NONE;
    }
    let idx = (w & 0xff) as usize;
    if idx >= WATCHED_DIRS.len() {
        return NONE;
    }
    let n = ((w >> 8) & 0xff) as usize;
    let Some(s) = SCRATCH.get_ptr_mut(0) else {
        return NONE;
    };
    // SAFETY: per-CPU scratch.
    let s = unsafe { &mut *s };
    let pre = &PREFIX[idx & (PREFIXES - 1)];
    s.buf[..PREFIX_LEN].copy_from_slice(pre);
    let mut plen = 0;
    while plen < PREFIX_LEN - 1 {
        if pre[plen] == 0 {
            break;
        }
        plen += 1;
    }
    ks_path_finish(dst, n as u64, plen as u64, 0)
}

/// Absolute path (relative to the current task's root) of `dentry` on the
/// mount `vfsmnt` into `dst`.
#[inline(always)]
pub fn full_path(dentry: u64, vfsmnt: u64, dst: *mut [u8; PATH_LEN]) -> Built {
    let w = ks_full_walk(dentry, vfsmnt);
    let failed = Built {
        len: 0,
        truncated: true,
    };
    if w == NONE {
        return failed;
    }
    let (n, cut) = (w & 0xff, (w >> 8) & 1);
    let v = if n == 0 {
        let Some(s) = SCRATCH.get_ptr_mut(0) else {
            return failed;
        };
        // SAFETY: per-CPU scratch.
        unsafe { (*s).buf[0] = b'/' };
        ks_path_finish(dst as *mut PathField, 0, 1, cut)
    } else {
        ks_path_finish(dst as *mut PathField, n, 0, cut)
    };
    if v == NONE {
        return failed;
    }
    unpack(v)
}

/// Whether `dentry` is a watched directory or below one (within `DEPTH`).
#[inline(always)]
pub fn is_watched(dentry: u64) -> bool {
    ks_watched_walk(dentry) != NONE
}

/// Path of `dentry` if it is in (or is) a watched directory, into `dst`.
#[inline(always)]
pub fn watched_path(dentry: u64, dst: *mut [u8; PATH_LEN]) -> Option<Built> {
    let v = ks_watched_path(dentry, dst as *mut PathField);
    (v != NONE).then(|| unpack(v))
}

/// Copy a kernel C string (at most `PATH_LEN - 1` bytes) into `dst`.
#[inline(always)]
pub fn kernel_str(src: u64, dst: *mut [u8; PATH_LEN]) -> Built {
    // SAFETY: `dst` is PATH_LEN bytes; the helper NUL-terminates.
    let n = unsafe {
        aya_ebpf::helpers::generated::bpf_probe_read_kernel_str(
            dst as *mut _,
            PATH_LEN as u32,
            src as *const _,
        )
    };
    if n <= 0 {
        return Built {
            len: 0,
            truncated: false,
        };
    }
    let len = (n as usize - 1) & (PATH_LEN - 1);
    Built {
        len: len as u16,
        truncated: n as usize >= PATH_LEN,
    }
}
