//! The remaining audit v1 syscalls (design §4.2): `setns`, `memfd_create`,
//! `chroot`, `pivot_root`, `reboot`.
//!
//! `chroot` and `pivot_root` have LSM hooks (`path_chroot`,
//! `sb_pivotroot`), which record the attempt here. `setns`, `memfd_create`
//! and `reboot` have none: their records are built entirely by the
//! `sys_exit_*` `fexit` programs (`record.rs`) from the arguments the kernel
//! saved at syscall entry (`nstype`, memfd `flags`, reboot `cmd`; scalars
//! only), with the result.

use aya_ebpf::{macros::lsm, programs::LsmContext};
use ksensor_common::{kern, op};

use crate::{
    kern::{arg, current_op, is_relay},
    record::pending,
};

/// `lsm/path_chroot` and `lsm/sb_pivotroot`: the attempt (the `fexit`
/// adds the result).
#[lsm(hook = "path_chroot")]
pub fn path_chroot(_ctx: LsmContext) -> i32 {
    root_change(op::CHROOT)
}

/// `pivot_root` also tags the new root when it is (or may be) under a
/// watched directory (ruling R14, `tamper::tag_pivot`).
#[lsm(hook = "sb_pivotroot")]
pub fn sb_pivotroot(ctx: LsmContext) -> i32 {
    crate::tamper::tag_pivot(arg(&ctx, kern::A_PIVOT_NEW));
    root_change(op::PIVOT_ROOT)
}

#[inline(always)]
fn root_change(want: u16) -> i32 {
    if is_relay() {
        return 0;
    }
    if current_op() == want {
        let _ = pending(want);
    }
    0
}
