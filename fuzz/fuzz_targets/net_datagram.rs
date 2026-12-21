//! Network tap records (libkrun virtio-net frame tap) into the flow tracker.
//! Input: a sequence of `[len u16 LE][record]`.
#![no_main]
use libfuzzer_sys::fuzz_target;
use nanosb_monitor::net::FlowTracker;
use std::time::{Duration, Instant};

fuzz_target!(|data: &[u8]| {
    let mut t = FlowTracker::new(vec!["8.8.8.8".parse().unwrap()]);
    let mut out = Vec::new();
    let t0 = Instant::now();
    let mut rest = data;
    let mut i = 0u64;
    while rest.len() >= 2 {
        let n = (u16::from_le_bytes([rest[0], rest[1]]) as usize).min(rest.len() - 2);
        let now = t0 + Duration::from_millis(i * 250);
        t.datagram(&rest[2..2 + n], now, &mut out);
        rest = &rest[2 + n..];
        i += 1;
        if i.is_multiple_of(8) {
            t.tick(now, &mut out);
        }
    }
    t.finish(t0 + Duration::from_secs(3600), &mut out);
});
