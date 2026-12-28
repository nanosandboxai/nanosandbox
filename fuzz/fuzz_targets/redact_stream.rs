//! Guest output through the streaming redactor (chunk boundaries from the
//! input) and the event redactor; both must never panic.
#![no_main]
use libfuzzer_sys::fuzz_target;
use nanosb_monitor::{RawEvent, Redactor, Source};
use std::sync::{Arc, OnceLock};

/// Built once: compiling the redactor per input made the target too slow.
fn redactor() -> &'static Arc<Redactor> {
    static R: OnceLock<Arc<Redactor>> = OnceLock::new();
    R.get_or_init(|| {
        let r = Arc::new(Redactor::with_random_key());
        let _ = r.add_secret("fuzz-seeded-secret-value");
        r
    })
}

fuzz_target!(|data: &[u8]| {
    let Some((&step, body)) = data.split_first() else {
        return;
    };
    let r = redactor();
    let mut s = r.stream();
    for chunk in body.chunks(usize::from(step).max(1)) {
        let _ = s.push(chunk);
    }
    let _ = s.finish();
    let text = String::from_utf8_lossy(body);
    let _ = r.apply(RawEvent::new(Source::Pty, "pty.chunk").field("text", text.as_ref()));
});
