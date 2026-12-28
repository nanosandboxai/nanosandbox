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
    kern::{current_task, field, off, rd},
    maps::{SCRATCH, TAGGED, TAGGED_SB, WATCHED, WATCHED_SB},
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
    // `cut` says the walk was already cut (it only sets the result's bit);
    // `stop` is set when the text itself does not fit.
    let cut = cut != 0;
    let mut stop = false;
    let Some(s) = SCRATCH.get_ptr_mut(0) else {
        return NONE;
    };
    // SAFETY: per-CPU scratch, one program at a time on this CPU.
    let s = unsafe { &mut *s };
    let mut i = 0;
    while i < DEPTH {
        if i >= n || stop {
            break;
        }
        if pos >= PATH_LEN - 1 {
            stop = true;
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
            stop = true;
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
    len as u64 | if cut || stop { TRUNC_BIT } else { 0 }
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

/// Most steps of a watched walk (components plus mount crossings) before
/// it gives up and the caller records the call anyway (ruling R8: over-
/// record, never under-record).
const WALK_MAX: usize = 48;
/// Result bit of [`ks_watched_walk`]: the walk could not decide (too deep,
/// or an inode-only hook reached the root of a filesystem other than the
/// task's root); the caller records with `TRUNC_PATH`.
pub const UNDECIDED: u64 = 1 << 32;
/// Result bit: more components than `DEPTH` were passed (path cut).
const CUT: u64 = 1 << 16;

/// Result of [`ks_phys_walk`] when it reached the root of the dentry's
/// filesystem without a watched directory (the root is in `walk_root`).
const FS_ROOT: u64 = 1 << 33;

/// Push `d` onto the collected components (count in map memory, see
/// `ks_full_walk`); past `DEPTH` the count keeps the cut bit.
#[inline(always)]
fn push(s: &mut crate::maps::Scratch, d: u64) {
    let n_ptr = core::ptr::addr_of_mut!(s.walk_n);
    // SAFETY: a field of the per-CPU scratch.
    let n = unsafe { core::ptr::read_volatile(n_ptr) };
    if n < DEPTH as u64 {
        s.dentries[(n as usize) & (DEPTH - 1)] = d;
        // SAFETY: as above.
        unsafe { core::ptr::write_volatile(n_ptr, n + 1) };
    } else {
        // SAFETY: as above.
        unsafe { core::ptr::write_volatile(n_ptr, DEPTH as u64 | 1 << 8) };
    }
}

/// `UNDECIDED` with the components collected so far (path text).
#[inline(always)]
fn undecided(s: &crate::maps::Scratch) -> u64 {
    // SAFETY: a field of the per-CPU scratch.
    let n = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(s.walk_n)) };
    UNDECIDED | (n & 0xff) << 8 | CUT
}

#[inline(always)]
fn found(s: &crate::maps::Scratch, idx: u8) -> u64 {
    // SAFETY: a field of the per-CPU scratch.
    let n = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(s.walk_n)) };
    (idx as u64 & 0xff) | (n & 0xff) << 8 | (n >> 8 & 1) * CUT
}

/// The watched index of `d`, if it is a watched directory.
#[inline(always)]
fn watched_idx(d: u64) -> Option<u8> {
    let key = watch_key(d);
    if key[0] == 0 {
        return None;
    }
    // SAFETY: plain value read.
    unsafe { WATCHED.get(&key) }.copied()
}

/// Global function: the *physical* walk, `d_parent` up to the root of the
/// dentry's own filesystem, ignoring mounts. It finds a watched directory
/// that holds the object even when the task sees it elsewhere (a chroot or
/// `pivot_root` into a directory under `/tmp`, a bind mount of one).
/// Returns a found result, `FS_ROOT` (root in `walk_root`) or `UNDECIDED`.
#[inline(never)]
#[unsafe(no_mangle)]
pub extern "C" fn ks_phys_walk(dentry: u64) -> u64 {
    let Some(s) = SCRATCH.get_ptr_mut(0) else {
        return NONE;
    };
    // SAFETY: per-CPU scratch.
    let s = unsafe { &mut *s };
    // SAFETY: a field of the per-CPU scratch.
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(s.walk_n), 0) };
    let mut d = dentry;
    // A walk stays on one filesystem: one lookup says whether any of its
    // inodes is the tagged root of a bind (R15).
    let sb: u64 = field(dentry, kern::DENTRY_SB);
    // SAFETY: plain value read.
    let subtree_tags = sb != 0 && unsafe { TAGGED_SB.get(&sb) }.is_some();
    let mut step = 0;
    while step < WALK_MAX {
        step += 1;
        if d == 0 {
            break;
        }
        if let Some(idx) = watched_idx(d) {
            return found(s, idx);
        }
        if subtree_tags {
            // The root of a bind tagged at start-up or at a pivot_root
            // (R14, R15): the object is under it however the task reached
            // it (the bind's source path included).
            let inode: u64 = field(d, kern::DENTRY_INODE);
            // SAFETY: plain value read.
            if let Some(t) = (inode != 0)
                .then(|| unsafe { TAGGED.get(&inode) }.copied())
                .flatten()
            {
                return tagged(s, t);
            }
        }
        let parent: u64 = field(d, kern::DENTRY_PARENT);
        if parent == d {
            // The root of a filesystem that became a namespace root by a
            // pivot_root from under a watched directory (R14): under it,
            // wherever the task sees it now (where below the watched
            // directory is not known: cut).
            if let Some(t) = root_tag(d, true) {
                return tagged(s, t);
            }
            s.walk_root = d;
            return FS_ROOT;
        }
        push(s, d);
        d = parent;
    }
    undecided(s)
}

/// Global function: the walk the task sees, crossing mount points up to
/// the root of its mount namespace (past the task's own root: a chroot
/// does not hide a watched directory above it). Returns a found result,
/// `NONE` (the root of a real mount namespace reached, R14) or
/// `UNDECIDED`.
#[inline(never)]
#[unsafe(no_mangle)]
pub extern "C" fn ks_mount_walk(dentry: u64, vfsmnt: u64) -> u64 {
    let Some(s) = SCRATCH.get_ptr_mut(0) else {
        return NONE;
    };
    // SAFETY: per-CPU scratch.
    let s = unsafe { &mut *s };
    // SAFETY: a field of the per-CPU scratch.
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(s.walk_n), 0) };
    let mnt_off = off(kern::MOUNT_MNT);
    let (mut d, mut m) = (dentry, vfsmnt);
    let mut step = 0;
    while step < WALK_MAX {
        step += 1;
        if d == 0 || m == 0 {
            break;
        }
        if let Some(idx) = watched_idx(d) {
            return found(s, idx);
        }
        let mroot: u64 = field(m, kern::VFSMOUNT_ROOT);
        if d == mroot {
            // A root tagged at a pivot_root (R14): the ancestry above it
            // was lost there.
            let dparent: u64 = field(d, kern::DENTRY_PARENT);
            if let Some(t) = root_tag(d, dparent == d) {
                return tagged(s, t);
            }
            let mount = m.wrapping_sub(mnt_off);
            let parent: u64 = field(mount, kern::MOUNT_PARENT);
            if parent == mount {
                // Decided "not watched" only at the root of a real mount
                // namespace; a detached tree (`umount -l`) or an anonymous
                // one (`open_tree` clone, `fsmount`) has lost where it was
                // (R14).
                if real_ns_root(mount) {
                    return NONE;
                }
                return undecided(s);
            }
            d = field(mount, kern::MOUNT_MOUNTPOINT);
            m = parent.wrapping_add(mnt_off);
            continue;
        }
        let parent: u64 = field(d, kern::DENTRY_PARENT);
        if parent == d {
            break;
        }
        push(s, d);
        d = parent;
    }
    undecided(s)
}

/// The R14 tag of the mount root `d`: by superblock when `d` is the root
/// of its filesystem (`WATCHED_SB`), else by inode address (`TAGGED`).
#[inline(always)]
fn root_tag(d: u64, fs_root: bool) -> Option<u8> {
    if fs_root {
        let sb: u64 = field(d, kern::DENTRY_SB);
        // SAFETY: plain value read.
        return unsafe { WATCHED_SB.get(&sb) }.copied();
    }
    let inode: u64 = field(d, kern::DENTRY_INODE);
    if inode == 0 {
        return None;
    }
    // SAFETY: plain value read.
    unsafe { TAGGED.get(&inode) }.copied()
}

/// A walk result for a tag: under the tagged watched directory (cut), or
/// undecided when the tag itself was undecided.
#[inline(always)]
fn tagged(s: &crate::maps::Scratch, t: u8) -> u64 {
    if t == ksensor_common::decide::TAG_UNDECIDED {
        return undecided(s);
    }
    found(s, t) | CUT
}

/// `MNT_NS_INTERNAL` (`ERR_PTR(-EINVAL)`, 6.12 and 7.x): the `mnt_ns` of
/// a kernel-internal mount (`kern_mount`, and the private layer clones of
/// overlayfs from `clone_private_mount`).
const MNT_NS_INTERNAL: u64 = -22i64 as u64;

/// Whether `mount` (a `struct mount *` whose parent is itself) is the root
/// of a real mount namespace: attached (`mnt_ns` set), that namespace's
/// root, and the namespace not anonymous. A kernel-internal mount also
/// ends a walk decided: no task's tree contains it, and a call that reaches
/// it (overlayfs opening or creating the upper-layer file of a write) was
/// already decided on the path the task used (the overlay's).
#[inline(always)]
fn real_ns_root(mount: u64) -> bool {
    let ns: u64 = field(mount, kern::MOUNT_NS);
    if ns == MNT_NS_INTERNAL {
        return true;
    }
    if ns == 0 {
        return false;
    }
    let root: u64 = field(ns, kern::MNT_NS_ROOT);
    if root != mount {
        return false;
    }
    let missing = u32::MAX as u64;
    let a = off(kern::MNT_NS_IS_ANON);
    if a != missing {
        let v: u8 = rd(ns.wrapping_add(a));
        return v == 0;
    }
    let q = off(kern::MNT_NS_SEQ);
    if q != missing {
        let v: u64 = rd(ns.wrapping_add(q));
        return v != 0;
    }
    false
}

/// The root dentry of the current task's mount namespace.
#[inline(always)]
fn ns_root_dentry() -> u64 {
    let ns: u64 = field(current_task(), kern::TASK_NSPROXY);
    let mnt_ns: u64 = field(ns, kern::NSPROXY_MNT_NS);
    let root_mount: u64 = field(mnt_ns, kern::MNT_NS_ROOT);
    if root_mount == 0 {
        return 0;
    }
    field(root_mount + off(kern::MOUNT_MNT), kern::VFSMOUNT_ROOT)
}

/// Global function: whether `dentry` (on `vfsmnt`, 0 when the hook has no
/// mount) is under a watched directory, physically or as the task sees it.
/// Returns the watched index (bits 0..8), the component count (8..16) and
/// `CUT`; `NONE` when decided not watched; `UNDECIDED` (with the components
/// collected) when it cannot decide (R8: the caller records anyway).
#[inline(never)]
#[unsafe(no_mangle)]
pub extern "C" fn ks_watched_walk(dentry: u64, vfsmnt: u64) -> u64 {
    let w = watched_walk(dentry, vfsmnt);
    // A tag could not be stored (R12 table full): no "not watched" answer
    // can be trusted any more.
    if w == NONE && crate::maps::OVERFLOW.get(0).copied().unwrap_or(0) != 0 {
        let Some(s) = SCRATCH.get_ptr(0) else {
            return NONE;
        };
        // SAFETY: a field of the per-CPU scratch (the last walk's components).
        let n = unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*s).walk_n)) };
        return UNDECIDED | 0xff | (n & 0xff) << 8 | CUT;
    }
    w
}

#[inline(always)]
fn watched_walk(dentry: u64, vfsmnt: u64) -> u64 {
    let p = ks_phys_walk(dentry);
    if p & (FS_ROOT | UNDECIDED) == 0 && p != NONE {
        return p;
    }
    if vfsmnt != 0 {
        let q = ks_mount_walk(dentry, vfsmnt);
        if q & UNDECIDED != 0 {
            return q | 0xff;
        }
        if q == NONE && p & UNDECIDED != 0 {
            // The object's own filesystem was too deep to decide: the
            // mount view alone cannot prove it outside (e.g. a deep /tmp
            // directory bind-mounted elsewhere). Path text: the components
            // the mount walk collected (the task's view).
            let Some(s) = SCRATCH.get_ptr(0) else {
                return NONE;
            };
            // SAFETY: a field of the per-CPU scratch.
            let n = unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*s).walk_n)) };
            return UNDECIDED | 0xff | (n & 0xff) << 8 | CUT;
        }
        return q;
    }
    // Inode-only: decided only when the filesystem root reached is the
    // namespace root (the object is on the root filesystem).
    if p & FS_ROOT != 0 {
        let Some(s) = SCRATCH.get_ptr(0) else {
            return NONE;
        };
        // SAFETY: per-CPU scratch.
        let root = unsafe { (*s).walk_root };
        let ns_root = ns_root_dentry();
        if ns_root != 0 && root == ns_root {
            return NONE;
        }
    }
    let Some(s) = SCRATCH.get_ptr(0) else {
        return NONE;
    };
    // SAFETY: a field of the per-CPU scratch.
    let n = unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*s).walk_n)) };
    UNDECIDED | 0xff | (n & 0xff) << 8 | CUT
}

/// Global function: the path of `dentry` (on `vfsmnt`, 0 if unknown) into
/// `dst` when it is under a watched directory (prefix + components), or the
/// components it collected with the cut bit when the walk could not decide;
/// `NONE` when it is not under a watched directory.
#[inline(never)]
#[unsafe(no_mangle)]
pub extern "C" fn ks_watched_path(dentry: u64, vfsmnt: u64, dst: *mut PathField) -> u64 {
    if dst.is_null() {
        return NONE;
    }
    let w = ks_watched_walk(dentry, vfsmnt);
    ks_watched_path_of(w, dst)
}

/// Global function: [`ks_watched_path`] from the result `w` of the walk
/// just made on this CPU ([`ks_watched_walk`]; its components are still in
/// the scratch), so a hook that first needs the answer walks once.
#[inline(never)]
#[unsafe(no_mangle)]
pub extern "C" fn ks_watched_path_of(w: u64, dst: *mut PathField) -> u64 {
    if dst.is_null() || w == NONE {
        return NONE;
    }
    let n = ((w >> 8) & 0xff) as u64;
    let cut = (w & CUT != 0) as u64;
    let Some(s) = SCRATCH.get_ptr_mut(0) else {
        return NONE;
    };
    // SAFETY: per-CPU scratch.
    let s = unsafe { &mut *s };
    if w & UNDECIDED != 0 {
        if n == 0 {
            s.buf[0] = b'/';
            return ks_path_finish(dst, 0, 1, 1);
        }
        return ks_path_finish(dst, n, 0, 1);
    }
    let idx = (w & 0xff) as usize;
    if idx >= WATCHED_DIRS.len() {
        return NONE;
    }
    let pre = &PREFIX[idx & (PREFIXES - 1)];
    s.buf[..PREFIX_LEN].copy_from_slice(pre);
    let mut plen = 0;
    while plen < PREFIX_LEN - 1 {
        if pre[plen] == 0 {
            break;
        }
        plen += 1;
    }
    ks_path_finish(dst, n, plen as u64, cut)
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

/// What a watched walk decided.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Watch {
    Yes,
    No,
    /// Could not decide: record anyway, path cut (ruling R8).
    Unknown,
}

/// Whether `dentry` (on `vfsmnt`, 0 if unknown) is under a watched
/// directory.
#[inline(always)]
pub fn watched(dentry: u64, vfsmnt: u64) -> Watch {
    let w = ks_watched_walk(dentry, vfsmnt);
    if w == NONE {
        Watch::No
    } else if w & UNDECIDED != 0 {
        Watch::Unknown
    } else {
        Watch::Yes
    }
}

/// The walk behind [`watched`]: pass its result to [`watch_of`] and
/// [`watched_path_of`] (same CPU, same program, nothing walked in between).
#[inline(always)]
pub fn watched_walk_result(dentry: u64, vfsmnt: u64) -> u64 {
    ks_watched_walk(dentry, vfsmnt)
}

/// [`watched`] of a walk's result.
#[inline(always)]
pub fn watch_of(w: u64) -> Watch {
    if w == NONE {
        Watch::No
    } else if w & UNDECIDED != 0 {
        Watch::Unknown
    } else {
        Watch::Yes
    }
}

/// [`watched_path`] of a walk's result (see [`watched_walk_result`]).
#[inline(always)]
pub fn watched_path_of(w: u64, dst: *mut [u8; PATH_LEN]) -> Option<Built> {
    let v = ks_watched_path_of(w, dst as *mut PathField);
    (v != NONE).then(|| unpack(v))
}

/// Path of `dentry` if it is (or may be) under a watched directory, into
/// `dst` (`truncated` when cut or undecided).
#[inline(always)]
pub fn watched_path(dentry: u64, vfsmnt: u64, dst: *mut [u8; PATH_LEN]) -> Option<Built> {
    let v = ks_watched_path(dentry, vfsmnt, dst as *mut PathField);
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
