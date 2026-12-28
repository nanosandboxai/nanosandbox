//! Binary kernel-sensor records (`ksensor-common`) into the host's parser.
//! Input: `[flags u8]` then records `[type u16 LE][len u16 LE][bytes]`. With
//! flag bit 1 set each record is padded or cut to its kind's exact size and
//! its header kind is set to the type, so the fuzzer reaches the field checks.
#![no_main]
use ksensor_common::record_size;
use libfuzzer_sys::fuzz_target;
use nanosb_monitor::ksensor::{Arch, KsensorParser};

fuzz_target!(|data: &[u8]| {
    let Some((&flags, mut rest)) = data.split_first() else {
        return;
    };
    let arch = if flags & 1 == 0 {
        Arch::X86_64
    } else {
        Arch::Aarch64
    };
    let mut p = KsensorParser::new(arch, Some(50));
    let mut out = Vec::new();
    while rest.len() >= 4 {
        let t = u16::from_le_bytes([rest[0], rest[1]]) % 16;
        let n = usize::from(u16::from_le_bytes([rest[2], rest[3]])).min(rest.len() - 4);
        let mut rec = rest[4..4 + n].to_vec();
        rest = &rest[4 + n..];
        if flags & 2 != 0 {
            if let Some(size) = record_size(t) {
                rec.resize(size, 0);
                rec[..2].copy_from_slice(&t.to_le_bytes());
            }
        }
        p.push(t, &rec, &mut out);
        if out.len() > 4096 {
            out.clear();
            p.flush(&mut out);
        }
    }
    p.flush(&mut out);
});
