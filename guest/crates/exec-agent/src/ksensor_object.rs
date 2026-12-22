//! The eBPF kernel sensor object (`guest/crates/ksensor-ebpf`), built for
//! this target's arch by `build.rs` and embedded here for the relay
//! (`exec-agent monitor`) to load. Empty when the target is not Linux (a
//! host `cargo test`): the sensor only runs in a Linux guest.

/// 8-byte alignment for the ELF parser (the object's sections hold u64s).
#[repr(C, align(8))]
struct Aligned<B: ?Sized>(B);

static OBJECT: &Aligned<[u8]> =
    &Aligned(*include_bytes!(concat!(env!("OUT_DIR"), "/ksensor-ebpf.o")));

/// The object's bytes.
pub fn object() -> &'static [u8] {
    &OBJECT.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_is_an_ebpf_elf_on_linux_and_empty_elsewhere() {
        let o = object();
        assert_eq!(o.as_ptr() as usize % 8, 0, "aligned");
        if cfg!(target_os = "linux") {
            // ELF, 64-bit, little-endian, machine EM_BPF (247).
            assert_eq!(&o[..4], b"\x7fELF");
            assert_eq!(o[4], 2);
            assert_eq!(o[5], 1);
            assert_eq!(u16::from_le_bytes([o[18], o[19]]), 247);
        } else {
            assert!(o.is_empty());
        }
    }
}
