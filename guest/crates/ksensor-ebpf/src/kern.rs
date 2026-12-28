//! Reading the kernel: the load-time relocation table, task and credential
//! fields, hook arguments and the current syscall.

use aya_ebpf::{
    helpers::{
        bpf_get_current_comm, bpf_get_current_pid_tgid,
        generated::{
            bpf_get_current_task, bpf_get_current_task_btf, bpf_ktime_get_ns,
            bpf_probe_read_kernel, bpf_task_pt_regs,
        },
    },
    EbpfContext,
};
use ksensor_common::{
    kern::{self, KernelOffsets},
    sysno, RecordHeader, COMM_LEN,
};

use crate::maps::RELAY_TGID;

/// The relocation table, written by the relay from the running kernel's BTF
/// before the object is loaded (`EbpfLoader::set_global("KOFF", ..)`).
#[unsafe(no_mangle)]
static KOFF: KernelOffsets = KernelOffsets::ZERO;

/// Entry `i` of the relocation table (a constant to the verifier: `.rodata`
/// is frozen before the programs load).
#[inline(always)]
pub fn off(i: usize) -> u64 {
    // SAFETY: a read of an immutable static; volatile so the compiler does
    // not fold the zero initialiser.
    unsafe { core::ptr::read_volatile(core::ptr::addr_of!(KOFF.v[i])) as u64 }
}

#[cfg(bpf_target_arch = "aarch64")]
pub const ARCH: sysno::Arch = sysno::Arch::Aarch64;
#[cfg(bpf_target_arch = "x86_64")]
pub const ARCH: sysno::Arch = sysno::Arch::X86_64;
#[cfg(not(any(bpf_target_arch = "aarch64", bpf_target_arch = "x86_64")))]
compile_error!("build with --cfg bpf_target_arch=\"aarch64\" or \"x86_64\"");

#[cfg(bpf_target_arch = "aarch64")]
static SYS_OPS: [u16; sysno::TABLE_LEN] = sysno::OPS_AARCH64;
#[cfg(bpf_target_arch = "x86_64")]
static SYS_OPS: [u16; sysno::TABLE_LEN] = sysno::OPS_X86_64;

/// Read a `T` at kernel address `addr` (0 on failure, e.g. a NULL
/// pointer: the helper zero-fills). No branch on `addr`: every branch here
/// would double the states the verifier explores in each caller.
#[inline(always)]
pub fn rd<T: Copy + Default>(addr: u64) -> T {
    let mut v = T::default();
    // SAFETY: the helper checks the address; `v` is a valid destination.
    unsafe {
        bpf_probe_read_kernel(
            core::ptr::addr_of_mut!(v).cast(),
            core::mem::size_of::<T>() as u32,
            addr as *const _,
        );
    }
    v
}

/// Read `N` bytes at kernel address `addr` into `dst` (zeroes on failure).
#[inline(always)]
pub fn rd_bytes<const N: usize>(dst: &mut [u8; N], addr: u64) {
    // SAFETY: the helper checks the address and zero-fills `dst` on error.
    unsafe {
        bpf_probe_read_kernel(dst.as_mut_ptr().cast(), N as u32, addr as *const _);
    }
}

/// Read field `i` (a [`kern`] field index) of the struct at `base`.
#[inline(always)]
pub fn field<T: Copy + Default>(base: u64, i: usize) -> T {
    // A NULL `base` reads from a low address, which fails and gives 0.
    rd(base.wrapping_add(off(i)))
}

/// Hook argument at the position the relocation table gives for entry `i`
/// (a load-time constant). Read with a helper, so the value is a plain
/// scalar to the verifier (it can be passed to the global functions of
/// `path`), never a typed kernel pointer.
#[inline(always)]
pub fn arg<C: EbpfContext>(ctx: &C, i: usize) -> u64 {
    let n = off(i) & 7;
    rd::<u64>(ctx.as_ptr() as u64 + n * 8)
}

/// Fixed-position argument (tracepoints, `fentry`/`fexit`), as a scalar.
#[inline(always)]
pub fn arg_at<C: EbpfContext>(ctx: &C, n: usize) -> u64 {
    rd::<u64>(ctx.as_ptr() as u64 + (n as u64 & 7) * 8)
}

#[inline(always)]
pub fn current_task() -> u64 {
    // SAFETY: helper without arguments.
    unsafe { bpf_get_current_task() }
}

#[inline(always)]
pub fn pid_tgid() -> (u32, u32) {
    let v = bpf_get_current_pid_tgid();
    (v as u32, (v >> 32) as u32)
}

#[inline(always)]
pub fn relay_tgid() -> u32 {
    RELAY_TGID.get(0).copied().unwrap_or(0)
}

/// Whether the current process is the relay.
#[inline(always)]
pub fn is_relay() -> bool {
    let r = relay_tgid();
    r != 0 && pid_tgid().1 == r
}

/// tgid of a task.
#[inline(always)]
pub fn task_tgid(task: u64) -> u32 {
    field(task, kern::TASK_TGID)
}

/// The current syscall's number from the saved user registers (`u64::MAX`
/// outside a syscall).
#[inline(always)]
pub fn syscall_nr() -> u64 {
    // SAFETY: `bpf_task_pt_regs` takes the BTF task pointer of the helper.
    let regs = unsafe { bpf_task_pt_regs(bpf_get_current_task_btf()) } as u64;
    regs_nr(regs)
}

/// The syscall number saved in `regs`.
#[inline(always)]
pub fn regs_nr(regs: u64) -> u64 {
    let at = regs + ARCH.pt_regs_syscall_nr() as u64;
    match ARCH {
        // `s32 syscallno`, -1 outside a syscall.
        sysno::Arch::Aarch64 => rd::<i32>(at) as i64 as u64,
        sysno::Arch::X86_64 => rd::<u64>(at),
    }
}

/// Syscall argument `n` (0..=5) saved in `regs` (a copy the kernel took at
/// entry: scalars only, never user memory).
#[inline(always)]
pub fn regs_arg(regs: u64, n: usize) -> u64 {
    let offs = ARCH.pt_regs_args();
    rd::<u64>(regs + offs[n % 6] as u64)
}

/// The operation of a syscall number (0: not recorded).
#[inline(always)]
pub fn op_of_nr(nr: u64) -> u16 {
    if nr >= sysno::TABLE_LEN as u64 {
        return 0;
    }
    // SAFETY: bounded index into an immutable static.
    unsafe {
        core::ptr::read_volatile(core::ptr::addr_of!(
            SYS_OPS[(nr as usize) & (sysno::TABLE_LEN - 1)]
        ))
    }
}

/// The operation of the syscall the current thread is in (0: none of ours).
#[inline(always)]
pub fn current_op() -> u16 {
    op_of_nr(syscall_nr())
}

#[inline(always)]
pub fn comm() -> [u8; COMM_LEN] {
    bpf_get_current_comm().unwrap_or([0; COMM_LEN])
}

/// A header for the current task: ids, parent, real and effective uid.
#[inline(always)]
pub fn header(kind: u16, result: i64) -> RecordHeader {
    let task = current_task();
    let (pid, tgid) = pid_tgid();
    let parent: u64 = field(task, kern::TASK_REAL_PARENT);
    let cred: u64 = field(task, kern::TASK_CRED);
    RecordHeader {
        kind,
        flags: 0,
        pid,
        tgid,
        ppid: task_tgid(parent),
        uid: field(cred, kern::CRED_UID),
        euid: field(cred, kern::CRED_EUID),
        // SAFETY: helper without arguments.
        ktime_ns: unsafe { bpf_ktime_get_ns() },
        result,
    }
}

/// Superblock magic of the filesystem holding `dentry`.
#[inline(always)]
pub fn dentry_magic(dentry: u64) -> u64 {
    let sb: u64 = field(dentry, kern::DENTRY_SB);
    field(sb, kern::SB_MAGIC)
}

pub const BPF_FS_MAGIC: u64 = 0xcafe_4a11;
pub const SYSFS_MAGIC: u64 = 0x6265_6572;
pub const PROC_SUPER_MAGIC: u64 = 0x9fa0;
pub const CGROUP_SUPER_MAGIC: u64 = 0x27e0eb;
pub const CGROUP2_SUPER_MAGIC: u64 = 0x6367_7270;

/// Whether `dentry`'s name is exactly `want` (at most 16 bytes).
#[inline(always)]
pub fn name_is16(dentry: u64, want: &[u8]) -> bool {
    let len: u32 = field(dentry, kern::DENTRY_NAME_LEN);
    if len as usize != want.len() || want.len() > 16 {
        return false;
    }
    let name: u64 = field(dentry, kern::DENTRY_NAME);
    let got: [u8; 16] = rd(name);
    let mut i = 0;
    while i < 16 {
        if i < want.len() && got[i] != want[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Whether `dentry`'s name is exactly `want` (at most 8 bytes).
#[inline(always)]
pub fn name_is(dentry: u64, want: &[u8]) -> bool {
    let len: u32 = field(dentry, kern::DENTRY_NAME_LEN);
    if len as usize != want.len() || want.len() > 8 {
        return false;
    }
    let name: u64 = field(dentry, kern::DENTRY_NAME);
    let got: [u8; 8] = rd(name);
    let mut i = 0;
    while i < 8 {
        if i < want.len() && got[i] != want[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Whether a mount operation's target is the BPF filesystem or
/// `/sys/fs/bpf` (design §4.4).
#[inline(always)]
pub fn is_bpffs_target(dentry: u64) -> bool {
    match dentry_magic(dentry) {
        BPF_FS_MAGIC => true,
        SYSFS_MAGIC => {
            let parent: u64 = field(dentry, kern::DENTRY_PARENT);
            name_is(dentry, b"bpf") && name_is(parent, b"fs")
        }
        _ => false,
    }
}
