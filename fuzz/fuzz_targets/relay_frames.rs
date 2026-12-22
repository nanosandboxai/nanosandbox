//! Kernel-sensor relay frames (`[kind u8][len u32 LE][payload]`) at fuzzer-chosen
//! chunk boundaries.
#![no_main]
use libfuzzer_sys::fuzz_target;
use nanosb_protocol::activity_relay::Decoder;

fuzz_target!(|data: &[u8]| {
    let Some((&step, body)) = data.split_first() else {
        return;
    };
    let mut d = Decoder::new();
    for chunk in body.chunks(usize::from(step).max(1)) {
        d.push(chunk);
        while let Ok(Some(_)) = d.next_frame() {}
    }
});
