//! The nanosandbox eBPF kernel sensor (design
//! `docs/plans/2026-12-21-ebpf-kernel-sensor-design.md` §4.2–4.4).
//!
//! Programs by hook group: `exec` (tp_btf exec/exit/fork), `net`, `priv_`,
//! `tamper`, `files`, `misc`; the shared pieces are `maps`, `kern` (the
//! load-time relocation table `KOFF` and kernel reads), `path` (bounded
//! dentry walk) and `record` (pending records and the `sys_exit_*` `fexit`
//! programs that add each syscall's result). The program list and attach
//! points are `ksensor_common::programs`.
#![no_std]
#![no_main]
// `atomic_xchg` for the one-time overflow record (no atomic types with
// compare-and-swap on the bpf target).
#![allow(internal_features)]
#![feature(core_intrinsics)]

mod exec;
mod files;
mod kern;
mod maps;
mod misc;
mod net;
mod path;
mod priv_;
mod record;
mod tamper;

#[cfg(not(test))]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    // eBPF programs cannot panic; every path above is panic-free by
    // construction (bounded indexes), so this is unreachable.
    loop {}
}

#[unsafe(link_section = "license")]
#[unsafe(no_mangle)]
static LICENSE: [u8; 4] = *b"GPL\0";
