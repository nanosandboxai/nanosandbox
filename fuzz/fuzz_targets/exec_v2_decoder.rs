//! Exec channel v2 frames (`[kind u8][flags u8][len u32 LE][payload]`), fed in
//! chunks whose sizes come from the input.
#![no_main]
use libfuzzer_sys::fuzz_target;
use nanosb_protocol::exec_v2::Decoder;

fuzz_target!(|data: &[u8]| {
    let Some((&step, body)) = data.split_first() else {
        return;
    };
    let step = usize::from(step).max(1);
    let mut d = Decoder::new();
    for chunk in body.chunks(step) {
        d.push(chunk);
        loop {
            match d.next_frame() {
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => break,
            }
        }
    }
});
