//! Spike only. A `libkrunfw.dll` with the libkrunfw ABI 6 exports, carrying
//! the kernel bundle of the official x86_64 Linux libkrunfw release (built
//! from config-libkrunfw_x86_64, not the -windows config). See spike/README.md.
use std::ffi::{c_char, c_int};
use std::sync::OnceLock;

include!(concat!(env!("OUT_DIR"), "/consts.rs"));
static KERNEL: &[u8; KERNEL_SIZE] = include_bytes!(concat!(env!("OUT_DIR"), "/kernel.bin"));

struct Buf(*mut u8);
unsafe impl Send for Buf {}
unsafe impl Sync for Buf {}
static ALIGNED: OnceLock<Buf> = OnceLock::new();

#[no_mangle]
pub extern "C" fn krunfw_get_version() -> c_int {
    6
}

/// Returns a 4 KiB-aligned, writable copy of the kernel bundle (the C
/// libkrunfw returns a page-aligned static array).
#[no_mangle]
pub unsafe extern "C" fn krunfw_get_kernel(load: *mut u64, entry: *mut u64, size: *mut usize) -> *mut c_char {
    let p = ALIGNED.get_or_init(|| {
        let layout = std::alloc::Layout::from_size_align(KERNEL_SIZE, 4096).unwrap();
        let p = std::alloc::alloc(layout);
        assert!(!p.is_null());
        std::ptr::copy_nonoverlapping(KERNEL.as_ptr(), p, KERNEL_SIZE);
        Buf(p)
    });
    if !load.is_null() { *load = LOAD_ADDR; }
    if !entry.is_null() { *entry = ENTRY_ADDR; }
    if !size.is_null() { *size = KERNEL_SIZE; }
    p.0 as *mut c_char
}
