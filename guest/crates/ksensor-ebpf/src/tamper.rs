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
    maps::{MOUNT_TAG, RELAY_CRED, WATCHED_SB},
    record::{emit_denied_tamper, pending},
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
        // Note the relay's credentials for `task_prlimit`.
        let cred: u64 = field(crate::kern::current_task(), kern::TASK_CRED);
        let _ = RELAY_CRED.set(0, &cred, 0);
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
    tag_mount_target(dentry, field(path, kern::PATH_MNT));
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
    let from_path = arg(&ctx, kern::A_MOVE_FROM);
    let to_path = arg(&ctx, kern::A_MOVE_TO);
    let from: u64 = field(from_path, kern::PATH_DENTRY);
    let to: u64 = field(to_path, kern::PATH_DENTRY);
    // A mount (e.g. from fsmount) moved into a watched directory: tag its
    // filesystem (R12).
    if let Some(idx) = watched_index(to, field(to_path, kern::PATH_MNT)) {
        let mnt: u64 = field(from_path, kern::PATH_MNT);
        let sb: u64 = field(mnt, kern::VFSMOUNT_SB);
        let dev: u32 = field(sb, kern::SB_DEV);
        let _ = WATCHED_SB.insert(&(dev as u64), &idx, 0);
    }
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

/// Whether `task` belongs to the relay.
#[inline(always)]
fn is_relay_task(task: u64) -> bool {
    let r = relay_tgid();
    r != 0 && task_tgid(task) == r
}

/// Refuse an action against the relay and record it (`proc.tamper`,
/// `denied`), unless the caller is the relay.
#[inline(always)]
fn deny_against_relay(o: u16, a: u64) -> i32 {
    emit_denied_tamper(o, relay_tgid(), a);
    EPERM
}

/// `lsm/file_send_sigiotask`: a SIGIO/SIGURG owner signal
/// (`fcntl(F_SETOWN, F_SETSIG)`) to the relay is not delivered.
#[lsm(hook = "file_send_sigiotask")]
pub fn file_send_sigiotask(ctx: LsmContext) -> i32 {
    if is_relay() || !is_relay_task(arg(&ctx, kern::A_SIGIO_TASK)) {
        return 0;
    }
    deny_against_relay(op::FCNTL, arg(&ctx, kern::A_SIGIO_SIG) as u32 as u64)
}

/// `lsm/task_prlimit`: resource limits of the relay (`RLIMIT_CPU` would kill
/// it). The hook names the target by credentials: the relay's (noted by
/// `lsm/bpf`), or the pid `prlimit64` was given.
#[lsm(hook = "task_prlimit")]
pub fn task_prlimit(ctx: LsmContext) -> i32 {
    if is_relay() {
        return 0;
    }
    let r = relay_tgid();
    if r == 0 {
        return 0;
    }
    let tcred = arg(&ctx, kern::A_PRLIMIT_TCRED);
    let relay_cred = RELAY_CRED.get(0).copied().unwrap_or(0);
    let by_cred = relay_cred != 0 && tcred == relay_cred;
    let by_pid = current_op_is_prlimit_on(r);
    if !(by_cred || by_pid) {
        return 0;
    }
    deny_against_relay(op::PRLIMIT64, 0)
}

/// Whether the current syscall is `prlimit64(relay, ...)`.
#[inline(always)]
fn current_op_is_prlimit_on(relay: u32) -> bool {
    // SAFETY: helper on the BTF task pointer.
    let regs = unsafe {
        aya_ebpf::helpers::generated::bpf_task_pt_regs(
            aya_ebpf::helpers::generated::bpf_get_current_task_btf(),
        )
    } as u64;
    let nr = crate::kern::regs_nr(regs);
    let prlimit = match crate::kern::ARCH {
        ksensor_common::sysno::Arch::X86_64 => 302,
        ksensor_common::sysno::Arch::Aarch64 => 261,
    };
    nr == prlimit && crate::kern::regs_arg(regs, 0) as i32 as i64 == relay as i64
}

/// `lsm/task_setscheduler`: scheduling policy, priority or affinity of the
/// relay (`arg` = the syscall number).
#[lsm(hook = "task_setscheduler")]
pub fn task_setscheduler(ctx: LsmContext) -> i32 {
    if is_relay() || !is_relay_task(arg(&ctx, kern::A_SETSCHED_TASK)) {
        return 0;
    }
    deny_against_relay(op::SCHED_SETSCHEDULER, crate::kern::syscall_nr())
}

/// `lsm/task_setnice`: the relay's nice value.
#[lsm(hook = "task_setnice")]
pub fn task_setnice(ctx: LsmContext) -> i32 {
    if is_relay() || !is_relay_task(arg(&ctx, kern::A_SETNICE_TASK)) {
        return 0;
    }
    deny_against_relay(op::SETPRIORITY, 0)
}

/// `lsm/task_setioprio`: the relay's I/O priority.
#[lsm(hook = "task_setioprio")]
pub fn task_setioprio(ctx: LsmContext) -> i32 {
    if is_relay() || !is_relay_task(arg(&ctx, kern::A_SETIOPRIO_TASK)) {
        return 0;
    }
    deny_against_relay(op::IOPRIO_SET, 0)
}

/// The watched index a mount point is (or may be, R8) under.
#[inline(always)]
fn watched_index(dentry: u64, mnt: u64) -> Option<u8> {
    let w = crate::path::ks_watched_walk(dentry, mnt);
    if w == u64::MAX {
        return None;
    }
    let idx = (w & 0xff) as usize;
    Some(if idx < decide::WATCHED_DIRS.len() {
        idx as u8
    } else {
        0
    })
}

/// `sb_mount`: remember whether this `mount()` targets a watched
/// directory, for `sb_kern_mount` to tag the new filesystem (R12).
#[inline(always)]
fn tag_mount_target(dentry: u64, mnt: u64) {
    let t = crate::kern::pid_tgid().0;
    match watched_index(dentry, mnt) {
        Some(idx) => {
            let _ = MOUNT_TAG.insert(&t, &(idx + 1), 0);
        }
        None => {
            let _ = MOUNT_TAG.remove(&t);
        }
    }
}

/// `lsm/sb_kern_mount`: the superblock of a new mount; tag it when the
/// thread's `mount()` targets a watched directory (R12). Never denies.
#[lsm(hook = "sb_kern_mount")]
pub fn sb_kern_mount(ctx: LsmContext) -> i32 {
    let t = crate::kern::pid_tgid().0;
    // SAFETY: plain value read.
    let Some(tag) = (unsafe { MOUNT_TAG.get(&t) }).copied() else {
        return 0;
    };
    let _ = MOUNT_TAG.remove(&t);
    if tag == 0 {
        return 0;
    }
    let sb = arg(&ctx, kern::A_KERN_MOUNT_SB);
    let dev: u32 = field(sb, kern::SB_DEV);
    let _ = WATCHED_SB.insert(&(dev as u64), &(tag - 1), 0);
    0
}
