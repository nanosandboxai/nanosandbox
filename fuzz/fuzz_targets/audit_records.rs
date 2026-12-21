//! Kernel audit records from the guest relay into the host's parser.
//! Input: a sequence of `[type u16 LE][len u8][text]` records.
#![no_main]
use libfuzzer_sys::fuzz_target;
use nanosb_monitor::audit::AuditParser;

fuzz_target!(|data: &[u8]| {
    let Some((&flags, mut rest)) = data.split_first() else {
        return;
    };
    let arch = if flags & 1 == 0 {
        0xC000_003E
    } else {
        0xC000_00B7
    };
    let mut p = AuditParser::new(arch, Some(50), flags & 2 != 0);
    let mut out = Vec::new();
    while rest.len() >= 3 {
        let t = 1300 + (u16::from_le_bytes([rest[0], rest[1]]) % 40);
        let n = usize::from(rest[2]).min(rest.len() - 3);
        p.push(t, &rest[3..3 + n], &mut out);
        rest = &rest[3 + n..];
    }
    p.flush(&mut out);
});
