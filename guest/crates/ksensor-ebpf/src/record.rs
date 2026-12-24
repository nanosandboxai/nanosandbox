//! Records and their results.
//!
//! An LSM hook (or `fentry`) that runs inside a recorded syscall starts or
//! extends the thread's pending record (`PENDING`, keyed by thread id, the
//! operation taken from the syscall number). The `fexit` program on that
//! syscall's wrapper sets the result and sends it, or, when no hook ran
//! (the call failed before reaching one), builds the record from the
//! registers the kernel saved at entry. So every call gives exactly one
//! record with its result, failures included (design §2).

use aya_ebpf::{helpers::generated::bpf_ringbuf_output, programs::FExitContext};
use ksensor_common::{
    decide, flags, kind, kind_of, op, record_size, Chroot, FileChange, Memfd, Ns, Priv, Reboot,
    RecordHeader, Sock, Tamper, COMM_LEN,
};

use crate::{
    kern::{self, arg_at, comm, header, is_relay, regs_arg},
    maps::{Pending, CALL_STATE, EVENTS, EXEC_AT, LOST, PENDING, SCRATCH},
};

const PENDING_LEN: usize = core::mem::size_of::<Pending>();

/// Ring-buffer submit flags: no relay wake-up per record, a forced one once
/// a burst has filled `wake::FORCE_AT` (design §4.3).
#[inline(always)]
pub fn wake_flags() -> u64 {
    // SAFETY: helper on the ring buffer map; BPF_RB_AVAIL_DATA = 0.
    let waiting = unsafe {
        aya_ebpf::helpers::generated::bpf_ringbuf_query(core::ptr::addr_of!(EVENTS) as *mut _, 0)
    };
    ksensor_common::wake::submit_flags(waiting)
}

/// Count one record lost to a full ring buffer.
#[inline(always)]
pub fn lost() {
    if let Some(p) = LOST.get_ptr_mut(0) {
        // SAFETY: per-CPU slot, no concurrent writer on this CPU.
        unsafe { *p += 1 }
    }
}

/// Send `size` bytes at `p` (a map value or stack record).
#[inline(always)]
pub fn emit(p: *const u8, size: usize) {
    let size = if size > PENDING_LEN {
        PENDING_LEN
    } else {
        size
    };
    // SAFETY: `p` points at `size` readable bytes (callers pass a record).
    let r = unsafe {
        bpf_ringbuf_output(
            core::ptr::addr_of!(EVENTS) as *mut _,
            p as *mut _,
            size as u64,
            wake_flags(),
        )
    };
    if r != 0 {
        lost();
    }
}

/// Send a small record built on the stack.
#[inline(always)]
pub fn emit_rec<T>(r: &T) {
    if EVENTS.output(r, wake_flags()).is_err() {
        lost();
    }
}

#[inline(always)]
fn tid() -> u32 {
    kern::pid_tgid().0
}

/// Offset of `op` (u16) in every record kind that has one.
const OP_OFF: usize = 40;

const DECIDED: u32 = 1 << 16;

/// Note that the current file call `o` reached a decision on its resolved
/// object (ruling R11: its failure is then not recorded as undecided).
#[inline(always)]
pub fn mark_decided(o: u16) {
    let t = tid();
    let v = o as u32 | DECIDED;
    if CALL_STATE.get_ptr(&t).is_some_and(|p| unsafe { *p } == v) {
        return;
    }
    let _ = CALL_STATE.insert(&t, &v, 0);
}

/// Whether the current file call `o` reached a decision.
#[inline(always)]
pub fn is_decided(o: u16) -> bool {
    // SAFETY: plain value read.
    CALL_STATE
        .get_ptr(&tid())
        .is_some_and(|p| unsafe { *p } == o as u32 | DECIDED)
}

/// `is_decided`, and forget the state (at the call's exit).
#[inline(always)]
fn take_decided(o: u16) -> bool {
    let t = tid();
    let Some(p) = CALL_STATE.get_ptr(&t) else {
        return false;
    };
    // SAFETY: plain value read.
    let d = unsafe { *p } == o as u32 | DECIDED;
    let _ = CALL_STATE.remove(&t);
    d
}

/// `O_WRONLY | O_RDWR | O_CREAT | O_TRUNC`.
const O_WRITE_MASK: u64 = 0o1 | 0o2 | 0o100 | 0o1000;

/// Whether call `o` may modify a file (open: write intent from the saved
/// flags; `openat2` keeps its flags in user memory: assumed).
#[inline(always)]
fn modifying(o: u16, regs: u64) -> bool {
    match o {
        op::OPEN => regs_arg(regs, 1) & O_WRITE_MASK != 0,
        op::OPENAT => regs_arg(regs, 2) & O_WRITE_MASK != 0,
        _ => true,
    }
}

/// The current thread's pending record for `o`, if one exists.
#[inline(always)]
pub fn existing(o: u16) -> Option<*mut u8> {
    let p = PENDING.get_ptr_mut(&tid())? as *mut u8;
    // SAFETY: map value of PENDING_LEN bytes.
    let (pk, po) = unsafe { (*(p as *const u16), *(p.add(OP_OFF) as *const u16)) };
    (pk == kind_of(o) && po == o).then_some(p)
}

/// The current thread's pending record for `o`, starting a fresh one (new
/// header, `op`, `comm`) when there is none or the one there belongs to
/// another call. Returns the record and whether it is fresh.
#[inline(always)]
pub fn pending(o: u16) -> Option<(*mut u8, bool)> {
    let t = tid();
    let k = kind_of(o);
    if let Some(p) = PENDING.get_ptr_mut(&t) {
        let p = p as *mut u8;
        // SAFETY: map value of PENDING_LEN bytes.
        let (pk, po) = unsafe { (*(p as *const u16), *(p.add(OP_OFF) as *const u16)) };
        if pk == k && po == o {
            // Refresh the header (ids, parent, time) but keep the flags:
            // the entry may be left from an earlier call whose exit was
            // not seen (a program attached between its entry and exit).
            // The credentials are still the pre-call ones: every hook runs
            // before the call commits new ones.
            // SAFETY: as above.
            unsafe {
                let h = p as *mut RecordHeader;
                let f = (*h).flags;
                *h = header(k, ksensor_common::RESULT_PENDING);
                (*h).flags = f;
            }
            return Some((p, false));
        }
    }
    let s = SCRATCH.get_ptr_mut(0)?;
    // SAFETY: per-CPU scratch; `zero` stays all-zero (only read here).
    let zero = unsafe { &(*s).zero };
    PENDING.insert(&t, zero, 0).ok()?;
    let p = PENDING.get_ptr_mut(&t)? as *mut u8;
    // SAFETY: fresh map value of PENDING_LEN bytes; every kind starts with
    // the header and has `op` at 40.
    unsafe {
        *(p as *mut RecordHeader) = header(k, ksensor_common::RESULT_PENDING);
        *(p.add(OP_OFF) as *mut u16) = o;
        *(p.add(comm_off(k)) as *mut [u8; COMM_LEN]) = comm();
    }
    Some((p, true))
}

/// Mark the thread's pending record (if any) as refused by the sensor.
#[inline(always)]
pub fn set_flag(p: *mut u8, f: u16) {
    // SAFETY: `p` is a pending record (header first).
    unsafe { (*(p as *mut RecordHeader)).flags |= f }
}

/// Offset of `comm` in a record of kind `k` (not Exec/Exit/Fork).
#[inline(always)]
pub const fn comm_off(k: u16) -> usize {
    match k {
        kind::CONNECT | kind::BIND | kind::ACCEPT => core::mem::offset_of!(Sock, comm),
        kind::PRIV => core::mem::offset_of!(Priv, comm),
        kind::TAMPER => core::mem::offset_of!(Tamper, comm),
        kind::FILE_CHANGE => core::mem::offset_of!(FileChange, comm),
        kind::NS => core::mem::offset_of!(Ns, comm),
        kind::MEMFD => core::mem::offset_of!(Memfd, comm),
        kind::CHROOT => core::mem::offset_of!(Chroot, comm),
        _ => core::mem::offset_of!(Reboot, comm),
    }
}

/// Send a record built in a zeroed scratch value right away (a denial
/// outside a recorded syscall, design §4.4), result `-EPERM`.
#[inline(always)]
pub fn emit_tamper_notice(o: u16, target: u32, a: u64) {
    let r = Tamper {
        hdr: header(kind::TAMPER, 0),
        op: o,
        _pad0: 0,
        target_pid: target,
        comm: comm(),
        arg: a,
    };
    emit_rec(&r);
}

/// A refused action against the sensor, recorded as `proc.tamper` with
/// `denied`.
#[inline(always)]
pub fn emit_denied_tamper(o: u16, target: u32, a: u64) {
    let mut r = Tamper {
        hdr: header(kind::TAMPER, -1),
        op: o,
        _pad0: 0,
        target_pid: target,
        comm: comm(),
        arg: a,
    };
    r.hdr.flags |= flags::DENIED;
    emit_rec(&r);
}

/// Body of every `sys_exit_<name>` program: finish the call's record.
#[inline(always)]
pub fn sys_exit(ctx: &FExitContext, o: u16) -> i32 {
    if is_relay() {
        return 0;
    }
    sys_exit_with(o, arg_at(ctx, 0), arg_at(ctx, 1) as i64)
}

/// `bpf()`'s exit, from `fexit/__sys_bpf` (`ksensor_common::programs::
/// EXIT_ELSEWHERE`): no saved registers there (the hook supplied `arg`).
#[aya_ebpf::macros::fexit(function = "__sys_bpf")]
pub fn sys_bpf_exit(ctx: FExitContext) -> i32 {
    if is_relay() {
        return 0;
    }
    let ret = crate::kern::arg(&ctx, ksensor_common::kern::SYS_BPF_RET) as i32 as i64;
    let cmd = crate::kern::arg(&ctx, ksensor_common::kern::SYS_BPF_CMD) as u32 as u64;
    if let Some(p) = existing(op::BPF) {
        // A `bpf()` made by a BPF_PROG_TYPE_SYSCALL program inside the
        // outer call (`bpf_sys_bpf`, never with the outer PROG_TEST_RUN
        // cmd): the outer call's exit finishes the record.
        // SAFETY: a pending Tamper record.
        if unsafe { (*(p as *const Tamper)).arg } != cmd {
            return 0;
        }
    } else if let Some((p, _)) = pending(op::BPF) {
        // Failed before `lsm/bpf` (e.g. a bad attr size): the cmd from here.
        // SAFETY: a fresh pending Tamper record.
        unsafe { (*(p as *mut Tamper)).arg = cmd };
    }
    sys_exit_with(op::BPF, 0, ret)
}

/// `finit_module()` / `delete_module()`'s exit, from the raw `sys_exit`
/// tracepoint (`ksensor_common::programs::EXIT_ELSEWHERE`): runs at every
/// syscall exit, returns at once for any other number.
/// aarch64 only: on x86_64 the wrapper `fexit` programs
/// `sys_exit_finit_module` / `sys_exit_delete_module` finish these calls
/// (D2 amendment, user decision 2026-12-23).
#[cfg(bpf_target_arch = "aarch64")]
#[aya_ebpf::macros::btf_tracepoint(function = "sys_exit")]
pub fn sys_exit_modules(ctx: aya_ebpf::programs::BtfTracePointContext) -> i32 {
    let regs = arg_at(&ctx, 0);
    let o = kern::op_of_nr(kern::regs_nr(regs));
    if o != op::FINIT_MODULE && o != op::DELETE_MODULE {
        return 0;
    }
    if is_relay() {
        return 0;
    }
    sys_exit_with(o, regs, arg_at(&ctx, 1) as i64)
}

/// Finish the record of call `o` (`regs`: the saved user registers, 0 if
/// unknown).
#[inline(always)]
pub fn sys_exit_with(o: u16, regs: u64, ret: i64) -> i32 {
    let k = kind_of(o);
    let t = tid();
    if k == kind::EXEC {
        let _ = PENDING.remove(&t);
        let _ = EXEC_AT.remove(&t);
        crate::exec::exec_exit(o, regs, ret);
        return 0;
    }
    // A file call: whether it was decided on its resolved object (R11).
    // Read-only opens never are, and never record: skip the state.
    let file_mod = k == kind::FILE_CHANGE && modifying(o, regs);
    let decided = file_mod && take_decided(o);
    if let Some(p) = PENDING.get_ptr_mut(&t) {
        let p = p as *mut u8;
        // SAFETY: map value of PENDING_LEN bytes, header first.
        let (pk, po) = unsafe { (*(p as *const u16), *(p.add(OP_OFF) as *const u16)) };
        if pk == k && po == o {
            finish(p, k, o, regs, ret);
            let _ = PENDING.remove(&t);
            return 0;
        }
        // Left over from a call whose exit we do not watch.
        let _ = PENDING.remove(&t);
    }
    if k == kind::FILE_CHANGE {
        if file_mod && ret < 0 && !decided {
            file_failure(o, regs, ret);
        }
        return 0;
    }
    fallback(k, o, regs, ret);
    0
}

/// Complete a pending record and send it.
#[inline(always)]
fn finish(p: *mut u8, k: u16, o: u16, regs: u64, ret: i64) {
    // SAFETY: `p` is a PENDING value of kind `k` (checked by the caller).
    unsafe {
        (*(p as *mut RecordHeader)).result = ret;
        scalars(p, k, o, regs);
        match k {
            kind::ACCEPT => crate::net::accept_peer(p as *mut Sock, ret),
            kind::TAMPER => {
                let r = p as *mut Tamper;
                if matches!(o, op::KILL | op::TGKILL | op::TKILL)
                    && (*r).hdr.flags & flags::DENIED == 0
                    && !decide::kill_is_tamper((*r).target_pid as i64, kern::relay_tgid())
                {
                    return;
                }
            }
            _ => {}
        }
    }
    emit(p, record_size(k).unwrap_or(0));
}

/// Scalar syscall arguments a hook did not supply, from the saved registers.
///
/// # Safety
/// `p` is a pending record of kind `k`.
#[inline(always)]
unsafe fn scalars(p: *mut u8, k: u16, o: u16, regs: u64) {
    match k {
        kind::TAMPER => {
            let r = p as *mut Tamper;
            if (*r).arg == 0 {
                (*r).arg = match o {
                    op::BPF | op::PTRACE | op::IO_URING_SETUP => regs_arg(regs, 0),
                    op::KILL | op::TKILL => regs_arg(regs, 1),
                    op::TGKILL => regs_arg(regs, 2),
                    op::MOUNT => regs_arg(regs, 3),
                    op::UMOUNT2 | op::DELETE_MODULE => regs_arg(regs, 1),
                    op::MOVE_MOUNT => regs_arg(regs, 4),
                    op::INIT_MODULE | op::FINIT_MODULE => regs_arg(regs, 2),
                    _ => 0,
                };
            }
            if (*r).target_pid == 0 {
                let t = match o {
                    op::KILL | op::TKILL | op::TGKILL | op::PROCESS_VM_WRITEV => regs_arg(regs, 0),
                    op::PTRACE | op::PERF_EVENT_OPEN => regs_arg(regs, 1),
                    _ => 0,
                } as i64;
                if t > 0 && t <= u32::MAX as i64 {
                    (*r).target_pid = t as u32;
                }
            }
        }
        kind::NS => {
            let r = p as *mut Ns;
            match o {
                op::SETNS => (*r).nstype = regs_arg(regs, 1) as u32,
                op::UNSHARE if (*r).flags == 0 => (*r).flags = decide::ns_flags(regs_arg(regs, 0)),
                _ => {}
            }
        }
        kind::MEMFD => (*(p as *mut Memfd)).flags = regs_arg(regs, 1) as u32,
        kind::REBOOT => (*(p as *mut Reboot)).cmd = regs_arg(regs, 2) as u32,
        _ => {}
    }
}

/// No hook ran for this call (it failed early, or the kind has no hook):
/// build the record from the registers alone.
#[inline(always)]
fn fallback(k: u16, o: u16, regs: u64, ret: i64) {
    match k {
        // Without a watched path, or without a destination (sendto on a
        // connected socket), or without namespace flags (clone), there is
        // nothing to record. Fd-based file calls that failed before any
        // hook are recorded when the fd's file is watched.
        kind::FILE_CHANGE => return,
        kind::CONNECT if o != op::CONNECT => return,
        kind::NS if matches!(o, op::CLONE | op::CLONE3) => return,
        _ => {}
    }
    if matches!(o, op::KILL | op::TKILL | op::TGKILL) {
        let target = regs_arg(regs, 0) as i64;
        if !decide::kill_is_tamper(target, kern::relay_tgid()) {
            return;
        }
    }
    let Some((p, _)) = pending(o) else {
        return;
    };
    // SAFETY: `p` is a fresh pending record of kind `k`.
    unsafe {
        match k {
            kind::CONNECT | kind::BIND | kind::ACCEPT => set_flag(p, flags::NO_ADDR),
            kind::PRIV => crate::priv_::requested(p as *mut Priv, o, regs),
            _ => {}
        }
        (*(p as *mut RecordHeader)).result = ret;
        scalars(p, k, o, regs);
    }
    emit(p, record_size(k).unwrap_or(0));
    let _ = PENDING.remove(&tid());
}

/// A modifying file call that failed without a decision on a resolved
/// object and without a record from a name helper (ruling R11): an
/// fd-based call is decided on the fd's file when there is one; anything
/// else is recorded as undecided (`TRUNC_PATH`, no path).
#[inline(always)]
fn file_failure(o: u16, regs: u64, ret: i64) {
    let Some((p, _)) = pending(o) else {
        return;
    };
    let fd_call = matches!(
        o,
        op::FTRUNCATE | op::FCHMOD | op::FCHOWN | op::FSETXATTR | op::FREMOVEXATTR
    );
    let fd = regs_arg(regs, 0) as i32 as i64;
    let record = if fd_call && crate::files::fd_file(fd) != 0 {
        // SAFETY: a fresh pending FileChange record.
        unsafe { crate::files::fd_target(p as *mut FileChange, fd) }
    } else {
        set_flag(p, flags::TRUNC_PATH);
        true
    };
    if record {
        // SAFETY: as above.
        unsafe { (*(p as *mut RecordHeader)).result = ret };
        emit(p, record_size(kind::FILE_CHANGE).unwrap_or(0));
    }
    let _ = PENDING.remove(&tid());
}

/// One `fexit` program per recorded syscall: `sys_exit_<name>`, attached by
/// the relay to `<arch wrapper prefix><name>` (ksensor_common::programs).
macro_rules! sys_exit_programs {
    ($($name:ident => $op:ident,)*) => {$(
        #[aya_ebpf::macros::fexit]
        pub fn $name(ctx: aya_ebpf::programs::FExitContext) -> i32 {
            crate::record::sys_exit(&ctx, ksensor_common::op::$op)
        }
    )*};
}

// The module calls: an `fexit` on the x86_64 wrappers runs (on aarch64 it
// does not, see `sys_exit_modules`).
#[cfg(bpf_target_arch = "x86_64")]
sys_exit_programs! {
    sys_exit_finit_module => FINIT_MODULE,
    sys_exit_delete_module => DELETE_MODULE,
}

sys_exit_programs! {
    sys_exit_execve => EXECVE,
    sys_exit_execveat => EXECVEAT,
    sys_exit_connect => CONNECT,
    sys_exit_bind => BIND,
    sys_exit_accept => ACCEPT,
    sys_exit_accept4 => ACCEPT4,
    sys_exit_sendto => SENDTO,
    sys_exit_sendmsg => SENDMSG,
    sys_exit_sendmmsg => SENDMMSG,
    sys_exit_setuid => SETUID,
    sys_exit_setgid => SETGID,
    sys_exit_setreuid => SETREUID,
    sys_exit_setregid => SETREGID,
    sys_exit_setresuid => SETRESUID,
    sys_exit_setresgid => SETRESGID,
    sys_exit_setfsuid => SETFSUID,
    sys_exit_setfsgid => SETFSGID,
    sys_exit_capset => CAPSET,
    sys_exit_unshare => UNSHARE,
    sys_exit_setns => SETNS,
    sys_exit_clone => CLONE,
    sys_exit_clone3 => CLONE3,
    sys_exit_ptrace => PTRACE,
    sys_exit_process_vm_writev => PROCESS_VM_WRITEV,
    sys_exit_kill => KILL,
    sys_exit_tgkill => TGKILL,
    sys_exit_tkill => TKILL,
    sys_exit_mount => MOUNT,
    sys_exit_umount2 => UMOUNT2,
    sys_exit_move_mount => MOVE_MOUNT,
    sys_exit_perf_event_open => PERF_EVENT_OPEN,
    sys_exit_io_uring_setup => IO_URING_SETUP,
    sys_exit_init_module => INIT_MODULE,
    sys_exit_memfd_create => MEMFD_CREATE,
    sys_exit_chroot => CHROOT,
    sys_exit_pivot_root => PIVOT_ROOT,
    sys_exit_reboot => REBOOT,
    sys_exit_open => OPEN,
    sys_exit_openat => OPENAT,
    sys_exit_openat2 => OPENAT2,
    sys_exit_creat => CREAT,
    sys_exit_truncate => TRUNCATE,
    sys_exit_ftruncate => FTRUNCATE,
    sys_exit_rename => RENAME,
    sys_exit_renameat => RENAMEAT,
    sys_exit_renameat2 => RENAMEAT2,
    sys_exit_unlink => UNLINK,
    sys_exit_unlinkat => UNLINKAT,
    sys_exit_mkdir => MKDIR,
    sys_exit_mkdirat => MKDIRAT,
    sys_exit_rmdir => RMDIR,
    sys_exit_link => LINK,
    sys_exit_linkat => LINKAT,
    sys_exit_symlink => SYMLINK,
    sys_exit_symlinkat => SYMLINKAT,
    sys_exit_chmod => CHMOD,
    sys_exit_fchmod => FCHMOD,
    sys_exit_fchmodat => FCHMODAT,
    sys_exit_chown => CHOWN,
    sys_exit_fchown => FCHOWN,
    sys_exit_lchown => LCHOWN,
    sys_exit_fchownat => FCHOWNAT,
    sys_exit_setxattr => SETXATTR,
    sys_exit_lsetxattr => LSETXATTR,
    sys_exit_fsetxattr => FSETXATTR,
    sys_exit_removexattr => REMOVEXATTR,
    sys_exit_lremovexattr => LREMOVEXATTR,
    sys_exit_fremovexattr => FREMOVEXATTR,
    sys_exit_mknod => MKNOD,
    sys_exit_mknodat => MKNODAT,
    sys_exit_fchmodat2 => FCHMODAT2,
}
