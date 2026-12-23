//! `proc.exec`, `proc.exit` and fork lineage (design §4.2):
//! `tp_btf/sched_process_exec`, `tp_btf/sched_process_exit`,
//! `tp_btf/sched_process_fork`, and the failed-exec record from the
//! `execve`/`execveat` `fexit`.

use aya_ebpf::{
    helpers::generated::{bpf_probe_read_kernel, bpf_probe_read_user, bpf_probe_read_user_str},
    macros::btf_tracepoint,
    programs::BtfTracePointContext,
};
use ksensor_common::{
    decide::pack_argv, flags, kern, kind, op, Exec, Exit, Fork, ARGV_LEN, COMM_LEN,
};

use crate::{
    kern::{arg_at, comm, current_op, current_task, field, header, is_relay, off, regs_arg},
    maps::{EVENTS, EXEC_AT, SCRATCH},
    path::full_path,
    record::{emit_rec, lost},
};

/// Zero an `Exec` ring-buffer reservation (it holds old bytes): one copy
/// from the all-zero scratch, no loop.
#[inline(always)]
fn zero(p: *mut Exec) {
    let Some(s) = SCRATCH.get_ptr(0) else {
        return;
    };
    // SAFETY: `p` is a reservation of size_of::<Exec>() bytes and
    // `zero_exec` has the same size.
    unsafe {
        bpf_probe_read_kernel(
            p as *mut _,
            core::mem::size_of::<Exec>() as u32,
            core::ptr::addr_of!((*s).zero_exec) as *const _,
        );
    }
}

/// The current task's working directory into `r.cwd`.
#[inline(always)]
fn cwd(r: &mut Exec) {
    let fs: u64 = field(current_task(), kern::TASK_FS);
    if fs == 0 {
        return;
    }
    let pwd = fs + off(kern::FS_PWD);
    let b = full_path(
        field(pwd, kern::PATH_DENTRY),
        field(pwd, kern::PATH_MNT),
        core::ptr::addr_of_mut!(r.cwd),
    );
    r.cwd_len = b.len;
    if b.truncated {
        r.hdr.flags |= flags::TRUNC_CWD;
    }
}

/// `Exec::argv` as a struct, so a global function knows its size.
#[repr(C)]
pub struct ArgvField {
    pub b: [u8; ARGV_LEN],
}

/// Global function (verified once): pack the copied argument area in
/// place (`ksensor_common::decide::pack_argv`). Returns `argc | len << 16 |
/// truncated << 32`.
#[inline(never)]
#[unsafe(no_mangle)]
pub extern "C" fn ks_argv(buf: *mut ArgvField, copied: u64, full: u64) -> u64 {
    if buf.is_null() {
        return 0;
    }
    // SAFETY: `buf` points at ARGV_LEN bytes (its type, checked by the
    // verifier at the call).
    let b = unsafe { &mut (*buf).b };
    let a = pack_argv(b, copied as usize, full);
    a.argc as u64 | (a.len as u64) << 16 | (a.truncated as u64) << 32
}

/// A successful exec: the new image, its argv from the new mm (before the
/// new program runs, so it cannot have rewritten them), cwd, and the
/// credentials after the exec. Result 0: past `sched_process_exec` the
/// exec cannot fail any more.
#[btf_tracepoint(function = "sched_process_exec")]
pub fn sched_process_exec(ctx: BtfTracePointContext) -> i32 {
    if is_relay() {
        return 0;
    }
    let bprm = arg_at(&ctx, 2);
    let Some(mut e) = EVENTS.reserve::<Exec>(0) else {
        lost();
        return 0;
    };
    let p = e.as_mut_ptr();
    zero(p as *mut Exec);
    // SAFETY: zeroed reservation of an `Exec`.
    let r = unsafe { &mut *p };
    r.hdr = header(kind::EXEC, 0);
    // The thread id the exec started under (`old_pid`: a non-leader
    // thread's exec takes the leader's id).
    let tid = arg_at(&ctx, 1) as u32;
    let at = EXEC_AT.get_ptr(&tid).is_some();
    if at {
        let _ = EXEC_AT.remove(&tid);
    }
    r.op = if at || current_op() == op::EXECVEAT {
        op::EXECVEAT
    } else {
        op::EXECVE
    };
    r.comm = comm();

    let file: u64 = field(bprm, kern::BPRM_FILE);
    let fpath = if file == 0 {
        0
    } else {
        file + off(kern::FILE_PATH)
    };
    let b = full_path(
        field(fpath, kern::PATH_DENTRY),
        field(fpath, kern::PATH_MNT),
        core::ptr::addr_of_mut!(r.exe),
    );
    r.exe_len = b.len;
    if b.truncated {
        r.hdr.flags |= flags::TRUNC_EXE;
    }
    cwd(r);

    let mm: u64 = field(current_task(), kern::TASK_MM);
    let start: u64 = field(mm, kern::MM_ARG_START);
    let end: u64 = field(mm, kern::MM_ARG_END);
    let full = end.saturating_sub(start);
    let n = if full > ARGV_LEN as u64 {
        ARGV_LEN
    } else {
        full as usize
    };
    let mut copied = 0;
    if n > 0 && start != 0 {
        // SAFETY: `argv` is ARGV_LEN bytes and `n` ≤ ARGV_LEN.
        let rc =
            unsafe { bpf_probe_read_user(r.argv.as_mut_ptr().cast(), n as u32, start as *const _) };
        if rc == 0 {
            copied = n;
        }
    }
    let a = ks_argv(
        core::ptr::addr_of_mut!(r.argv) as *mut ArgvField,
        copied as u64,
        full,
    );
    r.argc = (a & 0xffff) as u16;
    r.argv_len = ((a >> 16) & 0xffff) as u16;
    if a & (1 << 32) != 0 {
        r.hdr.flags |= flags::TRUNC_ARGV;
    }
    e.submit(crate::record::wake_flags());
    0
}

/// A failed `execve`/`execveat` (the `fexit` of the wrapper; a successful
/// one was recorded by `sched_process_exec`). `exe` stays empty (the host
/// keeps the caller's), `argv[0]` is the path the caller asked for. That
/// string is read from user memory after the call; the call failed, so
/// nothing ran under it.
#[inline(always)]
pub fn exec_exit(o: u16, regs: u64, ret: i64) {
    if ret >= 0 {
        return;
    }
    let Some(mut e) = EVENTS.reserve::<Exec>(0) else {
        lost();
        return;
    };
    let p = e.as_mut_ptr();
    zero(p as *mut Exec);
    // SAFETY: zeroed reservation of an `Exec`.
    let r = unsafe { &mut *p };
    r.hdr = header(kind::EXEC, ret);
    r.op = o;
    r.comm = comm();
    let name = regs_arg(regs, if o == op::EXECVEAT { 1 } else { 0 });
    // SAFETY: `argv` is ARGV_LEN bytes; the helper NUL-terminates.
    let n = unsafe { bpf_probe_read_user_str(r.argv.as_mut_ptr().cast(), 4096, name as *const _) };
    if n > 0 {
        r.argc = 1;
        r.argv_len = if n as usize > ARGV_LEN {
            ARGV_LEN as u16
        } else {
            n as u16
        };
        if n as usize >= ARGV_LEN {
            r.hdr.flags |= flags::TRUNC_ARGV;
        }
    }
    cwd(r);
    e.submit(crate::record::wake_flags());
}

/// `PF_KTHREAD` (`linux/sched.h`): kernel threads are not workload
/// processes (audit recorded only syscalls, which they do not make).
const PF_KTHREAD: u32 = 0x0020_0000;

#[inline(always)]
fn is_kthread(task: u64) -> bool {
    field::<u32>(task, kern::TASK_FLAGS) & PF_KTHREAD != 0
}

/// `proc.exit`: once per process, when its last thread exits.
#[btf_tracepoint(function = "sched_process_exit")]
pub fn sched_process_exit(_ctx: BtfTracePointContext) -> i32 {
    if is_relay() {
        return 0;
    }
    let task = current_task();
    if is_kthread(task) {
        return 0;
    }
    let signal: u64 = field(task, kern::TASK_SIGNAL);
    let live: i32 = field(signal, kern::SIGNAL_LIVE);
    if live != 0 {
        return 0;
    }
    let r = Exit {
        hdr: header(kind::EXIT, 0),
        exit_code: field(task, kern::TASK_EXIT_CODE),
        _pad0: 0,
        comm: comm(),
    };
    emit_rec(&r);
    0
}

/// Fork lineage (no event): a new process (not a thread).
#[btf_tracepoint(function = "sched_process_fork")]
pub fn sched_process_fork(ctx: BtfTracePointContext) -> i32 {
    if is_relay() {
        return 0;
    }
    if is_kthread(current_task()) {
        return 0;
    }
    let child = arg_at(&ctx, 1);
    let child_pid: u32 = field(child, kern::TASK_PID);
    let child_tgid: u32 = field(child, kern::TASK_TGID);
    if child_pid != child_tgid {
        return 0;
    }
    let r = Fork {
        hdr: header(kind::FORK, 0),
        child_pid,
        child_tgid,
        clone_flags: 0,
        comm: comm(),
    };
    emit_rec(&r);
    0
}

const _: () = assert!(COMM_LEN == 16);
