//! `proc.priv`: `lsm/task_fix_setuid`, `lsm/task_fix_setgid`, `lsm/capset`
//! (design §4.2). The header carries the ids before the call (the current
//! credentials when the hook runs); `new_*` and the capabilities are the
//! kernel's new credentials.

use aya_ebpf::{macros::lsm, programs::LsmContext};
use ksensor_common::{decide::requested_ids, kern, kind, kind_of, op, Priv};

use crate::{
    kern::{arg, current_op, current_task, field, is_relay, regs_arg},
    record::pending,
};

/// Copy ids and capabilities of `cred` into `r`.
#[inline(always)]
fn from_cred(r: &mut Priv, cred: u64) {
    r.new_uid = field(cred, kern::CRED_UID);
    r.new_euid = field(cred, kern::CRED_EUID);
    r.new_suid = field(cred, kern::CRED_SUID);
    r.new_fsuid = field(cred, kern::CRED_FSUID);
    r.new_gid = field(cred, kern::CRED_GID);
    r.new_egid = field(cred, kern::CRED_EGID);
    r.new_sgid = field(cred, kern::CRED_SGID);
    r.new_fsgid = field(cred, kern::CRED_FSGID);
    r.cap_effective = field(cred, kern::CRED_CAP_EFFECTIVE);
    r.cap_permitted = field(cred, kern::CRED_CAP_PERMITTED);
    r.cap_inheritable = field(cred, kern::CRED_CAP_INHERITABLE);
}

/// The pending `Priv` record of the current set*id/capset call, if the
/// thread is in one.
#[inline(always)]
fn priv_call() -> Option<&'static mut Priv> {
    if is_relay() {
        return None;
    }
    let o = current_op();
    if kind_of(o) != kind::PRIV {
        return None;
    }
    let (p, _) = pending(o)?;
    // SAFETY: a pending record of kind PRIV.
    Some(unsafe { &mut *(p as *mut Priv) })
}

#[lsm(hook = "task_fix_setuid")]
pub fn task_fix_setuid(ctx: LsmContext) -> i32 {
    if let Some(r) = priv_call() {
        from_cred(r, arg(&ctx, kern::A_SETUID_NEW));
    }
    0
}

#[lsm(hook = "task_fix_setgid")]
pub fn task_fix_setgid(ctx: LsmContext) -> i32 {
    if let Some(r) = priv_call() {
        from_cred(r, arg(&ctx, kern::A_SETGID_NEW));
    }
    0
}

/// `capset`: the ids stay, the capability sets are the ones asked for
/// (kernel copies, passed by pointer).
#[lsm(hook = "capset")]
pub fn capset(ctx: LsmContext) -> i32 {
    if let Some(r) = priv_call() {
        from_cred(r, arg(&ctx, kern::A_CAPSET_OLD));
        r.cap_effective = crate::kern::rd(arg(&ctx, kern::A_CAPSET_EFFECTIVE));
        r.cap_inheritable = crate::kern::rd(arg(&ctx, kern::A_CAPSET_INHERITABLE));
        r.cap_permitted = crate::kern::rd(arg(&ctx, kern::A_CAPSET_PERMITTED));
    }
    0
}

/// A failed call that never reached the hook: the current credentials,
/// with the ids the call asked for as `new_*`.
///
/// # Safety
/// `r` is a fresh pending `Priv` record for `o`.
#[inline(always)]
pub unsafe fn requested(r: *mut Priv, o: u16, regs: u64) {
    let r = &mut *r;
    let cred: u64 = field(current_task(), kern::TASK_CRED);
    from_cred(r, cred);
    let args = [regs_arg(regs, 0), regs_arg(regs, 1), regs_arg(regs, 2)];
    match o {
        op::SETUID | op::SETREUID | op::SETRESUID | op::SETFSUID => {
            let [a, b, c, d] =
                requested_ids(o, args, [r.new_uid, r.new_euid, r.new_suid, r.new_fsuid]);
            (r.new_uid, r.new_euid, r.new_suid, r.new_fsuid) = (a, b, c, d);
        }
        op::SETGID | op::SETREGID | op::SETRESGID | op::SETFSGID => {
            let [a, b, c, d] =
                requested_ids(o, args, [r.new_gid, r.new_egid, r.new_sgid, r.new_fsgid]);
            (r.new_gid, r.new_egid, r.new_sgid, r.new_fsgid) = (a, b, c, d);
        }
        _ => {}
    }
}
