//! `proc.tamper` and tamper protection (design §4.2, §4.4).
//!
//! Every hook here records the attempt; the tamper rules refuse, for every
//! process but the relay, a `bpf()` call against the sensor or loading a
//! tracing/LSM/EXT/perf program, kernel-tracing perf events, signals and
//! ptrace access to the relay, and mounts over `/sys/fs/bpf`. A refusal
//! returns `-EPERM` and sets `DENIED`.

use aya_ebpf::{
    macros::{fentry, lsm},
    programs::{FEntryContext, LsmContext},
};
use ksensor_common::{
    bpf::{self, bpf_cmd_allowed, perf_open_allowed},
    decide::{self, ns_flags},
    flags, kern, kind, kind_of, op, Ns, Tamper,
};

use crate::{
    kern::{arg, arg_at, current_op, field, is_bpffs_target, is_relay, rd, relay_tgid, task_tgid},
    maps::SENSOR_IDS,
    record::{emit_denied_tamper, pending, set_flag},
};

const EPERM: i32 = -1;

/// The pending tamper record of the current call when it is one of `want`.
#[inline(always)]
fn tamper_call(want: &[u16]) -> Option<&'static mut Tamper> {
    let o = current_op();
    if !want.contains(&o) {
        return None;
    }
    let (p, _) = pending(o)?;
    // SAFETY: a pending record of kind TAMPER.
    Some(unsafe { &mut *(p as *mut Tamper) })
}

#[inline(always)]
fn deny(r: &mut Tamper) -> i32 {
    r.hdr.flags |= flags::DENIED;
    EPERM
}

/// `lsm/bpf`: the decision of `ksensor_common::bpf::bpf_cmd_allowed`.
#[lsm(hook = "bpf")]
pub fn bpf(ctx: LsmContext) -> i32 {
    if is_relay() {
        return 0;
    }
    let cmd = arg(&ctx, kern::A_BPF_CMD) as u32;
    let attr = arg(&ctx, kern::A_BPF_ATTR);
    // `prog_type` and the `*_id` of the commands that name an object are
    // both the first u32 of `union bpf_attr`.
    let first: u32 = rd(attr);
    let id_kind = bpf::id_kind_of(cmd);
    // SAFETY: plain value read.
    let target_is_sensor =
        id_kind != 0 && unsafe { SENSOR_IDS.get(&first) }.is_some_and(|k| *k & id_kind != 0);
    let prog_type = if cmd == bpf::cmd::PROG_LOAD { first } else { 0 };
    let allowed = bpf_cmd_allowed(cmd, prog_type, target_is_sensor, false);
    let Some(r) = tamper_call(&[op::BPF]) else {
        // `bpf()` reached from elsewhere (a BPF_PROG_TYPE_SYSCALL program).
        if !allowed {
            emit_denied_tamper(op::BPF, 0, cmd as u64);
            return EPERM;
        }
        return 0;
    };
    if r.arg == 0 {
        r.arg = cmd as u64;
    }
    if allowed {
        0
    } else {
        deny(r)
    }
}

/// `lsm/perf_event_open`: perf events that trace the kernel are refused.
#[lsm(hook = "perf_event_open")]
pub fn perf_event_open(ctx: LsmContext) -> i32 {
    if is_relay() {
        return 0;
    }
    let kind_ = arg(&ctx, kern::A_PERF_TYPE) as u32;
    let allowed = perf_open_allowed(kind_, false);
    match tamper_call(&[op::PERF_EVENT_OPEN]) {
        Some(r) if !allowed => deny(r),
        Some(_) => 0,
        None if !allowed => {
            emit_denied_tamper(op::PERF_EVENT_OPEN, 0, kind_ as u64);
            EPERM
        }
        None => 0,
    }
}

/// `PTRACE_MODE_ATTACH` and `PTRACE_MODE_NOAUDIT` (`linux/ptrace.h`).
const PTRACE_MODE_NOAUDIT: u64 = 0x04;

/// `lsm/ptrace_access_check`: nobody but the relay may ptrace it, read or
/// write its memory, or reach its fds through `/proc` or `pidfd_getfd`.
#[lsm(hook = "ptrace_access_check")]
pub fn ptrace_access_check(ctx: LsmContext) -> i32 {
    if is_relay() {
        return 0;
    }
    let child = arg(&ctx, kern::A_PTRACE_CHILD);
    let mode = arg(&ctx, kern::A_PTRACE_MODE);
    let target = task_tgid(child);
    let r = relay_tgid();
    let denied = r != 0 && target == r;
    match tamper_call(&[op::PTRACE, op::PROCESS_VM_WRITEV]) {
        Some(t) => {
            if t.target_pid == 0 {
                t.target_pid = target;
            }
            if denied {
                t.target_pid = target;
                return deny(t);
            }
            0
        }
        None if denied => {
            // A `/proc/<relay>/...` access or similar. Quiet probes
            // (`NOAUDIT`, e.g. `ps` reading wchan) are refused unrecorded.
            if mode & PTRACE_MODE_NOAUDIT == 0 {
                emit_denied_tamper(op::PTRACE, target, mode);
            }
            EPERM
        }
        None => 0,
    }
}

/// `lsm/task_kill`: signals to the relay are refused; signals to init or
/// the relay are recorded.
#[lsm(hook = "task_kill")]
pub fn task_kill(ctx: LsmContext) -> i32 {
    if is_relay() {
        return 0;
    }
    let target = task_tgid(arg(&ctx, kern::A_KILL_TASK));
    let sig = arg(&ctx, kern::A_KILL_SIG) as u32;
    let r = relay_tgid();
    let denied = r != 0 && target == r;
    let hit = decide::kill_is_tamper(target as i64, r);
    match tamper_call(&[op::KILL, op::TKILL, op::TGKILL]) {
        Some(t) => {
            if hit && (t.target_pid == 0 || denied) {
                t.target_pid = target;
                t.arg = sig as u64;
            }
            if denied {
                return deny(t);
            }
            0
        }
        None if denied => {
            emit_denied_tamper(op::KILL, target, sig as u64);
            EPERM
        }
        None => 0,
    }
}

/// `lsm/sb_mount`: recorded; a mount on `/sys/fs/bpf` is refused.
#[lsm(hook = "sb_mount")]
pub fn sb_mount(ctx: LsmContext) -> i32 {
    if is_relay() {
        return 0;
    }
    let path = arg(&ctx, kern::A_MOUNT_PATH);
    let dentry: u64 = field(path, kern::PATH_DENTRY);
    let denied = is_bpffs_target(dentry);
    let flags_ = arg(&ctx, kern::A_MOUNT_FLAGS);
    match tamper_call(&[op::MOUNT]) {
        Some(t) => {
            t.arg = flags_;
            if denied {
                deny(t)
            } else {
                0
            }
        }
        None if denied => {
            emit_denied_tamper(op::MOUNT, 0, flags_);
            EPERM
        }
        None => 0,
    }
}

/// `lsm/move_mount`: recorded; moving a mount onto `/sys/fs/bpf`, or the
/// BPF filesystem away, is refused.
#[lsm(hook = "move_mount")]
pub fn move_mount(ctx: LsmContext) -> i32 {
    if is_relay() {
        return 0;
    }
    let from: u64 = field(arg(&ctx, kern::A_MOVE_FROM), kern::PATH_DENTRY);
    let to: u64 = field(arg(&ctx, kern::A_MOVE_TO), kern::PATH_DENTRY);
    let denied =
        is_bpffs_target(to) || crate::kern::dentry_magic(from) == crate::kern::BPF_FS_MAGIC;
    match tamper_call(&[op::MOVE_MOUNT, op::MOUNT]) {
        Some(t) if denied => deny(t),
        Some(_) => 0,
        None if denied => {
            emit_denied_tamper(op::MOVE_MOUNT, 0, 0);
            EPERM
        }
        None => 0,
    }
}

/// `lsm/sb_umount`: recorded; unmounting the BPF filesystem is refused.
#[lsm(hook = "sb_umount")]
pub fn sb_umount(ctx: LsmContext) -> i32 {
    if is_relay() {
        return 0;
    }
    let mnt = arg(&ctx, kern::A_UMOUNT_MNT);
    let root: u64 = field(mnt, kern::VFSMOUNT_ROOT);
    let denied = is_bpffs_target(root);
    let flags_ = arg(&ctx, kern::A_UMOUNT_FLAGS);
    match tamper_call(&[op::UMOUNT2]) {
        Some(t) => {
            t.arg = flags_;
            if denied {
                deny(t)
            } else {
                0
            }
        }
        None if denied => {
            emit_denied_tamper(op::UMOUNT2, 0, flags_);
            EPERM
        }
        None => 0,
    }
}

/// The pending `Ns` record of the current unshare/clone/clone3/setns call.
#[inline(always)]
fn ns_call() -> Option<&'static mut Ns> {
    let o = current_op();
    if kind_of(o) != kind::NS {
        return None;
    }
    let (p, _) = pending(o)?;
    // SAFETY: a pending record of kind NS.
    Some(unsafe { &mut *(p as *mut Ns) })
}

/// `lsm/task_alloc`: the namespace flags of `clone`/`clone3` (kernel copy;
/// `clone3` passes them in user memory). Only namespace clones are recorded.
#[lsm(hook = "task_alloc")]
pub fn task_alloc(ctx: LsmContext) -> i32 {
    if is_relay() {
        return 0;
    }
    let ns = ns_flags(arg(&ctx, kern::A_ALLOC_FLAGS));
    if ns == 0 {
        return 0;
    }
    let o = current_op();
    if o != op::CLONE && o != op::CLONE3 {
        return 0;
    }
    if let Some(r) = ns_call() {
        r.flags |= ns;
    }
    0
}

/// `lsm/userns_create`: a new user namespace (from unshare or clone).
#[lsm(hook = "userns_create")]
pub fn userns_create(_ctx: LsmContext) -> i32 {
    if is_relay() {
        return 0;
    }
    if let Some(r) = ns_call() {
        r.flags |= decide::CLONE_NEWUSER;
    }
    0
}

/// `fentry/ksys_unshare`: the attempt and its flags (every unshare call,
/// as audit recorded them).
#[fentry(function = "ksys_unshare")]
pub fn ksys_unshare(ctx: FEntryContext) -> i32 {
    if is_relay() {
        return 0;
    }
    if current_op() != op::UNSHARE {
        return 0;
    }
    let f = ns_flags(arg_at(&ctx, 0));
    if let Some(r) = ns_call() {
        r.flags |= f;
    }
    0
}

/// Mark a denial on the current call's pending record (used by the file
/// hooks for writes into `/sys/fs/bpf` and the relay's `/proc` files).
#[inline(always)]
pub fn denied_in_call() {
    let o = current_op();
    if kind_of(o) == 0 {
        return;
    }
    if let Some((p, _)) = pending(o) {
        set_flag(p, flags::DENIED);
    }
}
