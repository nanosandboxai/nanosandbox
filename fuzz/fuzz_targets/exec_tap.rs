//! The supervisor's exec tap (v1 JSON frames, the v1 -> v2 switch, v2 frames,
//! PTY output) on both directions of one connection, compiled from its real
//! source. Input: `[mode u8]` then `[dir+len u8][bytes]` chunks.
#![no_main]
#[allow(dead_code)]
#[path = "../../src/supervisor/exec_tap.rs"]
mod exec_tap;

use exec_tap::Dir;
use libfuzzer_sys::fuzz_target;
use nanosb_monitor::{ActivityWriter, Recorder, RecorderOptions, Redactor, WriterOptions};
use std::sync::Arc;

fuzz_target!(|data: &[u8]| {
    let Some((&mode, mut rest)) = data.split_first() else {
        return;
    };
    let d = tempfile::tempdir().unwrap();
    let writer = ActivityWriter::open(&d.path().join("activity"), WriterOptions::default()).unwrap();
    let (recorder, handle) = Recorder::start(
        writer,
        Arc::new(Redactor::with_random_key()),
        RecorderOptions::default(),
    );
    let pty = (mode & 1 == 1).then(|| d.path().join("activity"));
    let (tap, thread) = exec_tap::start(handle, pty);
    tap.open(1, None);
    while let Some((&head, body)) = rest.split_first() {
        let n = usize::from(head & 0x7f).min(body.len());
        let dir = if head & 0x80 == 0 { Dir::ToGuest } else { Dir::ToHost };
        tap.data(1, dir, &body[..n]);
        rest = &body[n..];
    }
    tap.close(1);
    drop(tap);
    thread.join().unwrap();
    recorder.shutdown().unwrap();
});
