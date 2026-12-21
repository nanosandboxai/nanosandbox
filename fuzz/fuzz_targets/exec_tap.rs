//! The supervisor's exec tap (v1 JSON frames, the v1 -> v2 switch, v2 frames,
//! PTY output) on both directions of one connection, compiled from its real
//! source and decoded in this thread (`SyncConn`), so a crash points at the
//! input that caused it. Input: `[mode u8]` then `[dir+len u8][bytes]` chunks.
#![no_main]
#[allow(dead_code)]
#[path = "../../src/supervisor/exec_tap.rs"]
mod exec_tap;

use exec_tap::{Dir, SyncConn};
use libfuzzer_sys::fuzz_target;
use nanosb_monitor::{
    ActivityWriter, Recorder, RecorderHandle, RecorderOptions, Redactor, WriterOptions,
};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

/// One recorder for the whole run: building it per input made the target
/// too slow to explore anything. Kept in the static (not leaked), so
/// LeakSanitizer still sees it as reachable.
struct Env {
    handle: RecorderHandle,
    pty_dir: PathBuf,
    _recorder: Recorder,
    _dir: tempfile::TempDir,
}

fn env() -> &'static Env {
    static ENV: OnceLock<Env> = OnceLock::new();
    ENV.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let act = dir.path().join("activity");
        let writer = ActivityWriter::open(
            &act,
            WriterOptions {
                max_total_bytes: 64 << 20,
                ..WriterOptions::default()
            },
        )
        .unwrap();
        let (recorder, handle) = Recorder::start(
            writer,
            Arc::new(Redactor::with_random_key()),
            RecorderOptions::default(),
        );
        Env {
            handle,
            pty_dir: act,
            _recorder: recorder,
            _dir: dir,
        }
    })
}

fuzz_target!(|data: &[u8]| {
    let Some((&mode, mut rest)) = data.split_first() else {
        return;
    };
    let env = env();
    let handle = &env.handle;
    // A few fixed connection ids, so PTY logs append to a bounded set of files.
    let pty = (mode & 1 == 1).then(|| env.pty_dir.clone());
    let mut c = SyncConn::open(u64::from(mode >> 6), handle, pty);
    while let Some((&head, body)) = rest.split_first() {
        let n = usize::from(head & 0x7f).min(body.len());
        let dir = if head & 0x80 == 0 {
            Dir::ToGuest
        } else {
            Dir::ToHost
        };
        c.data(dir, &body[..n], handle);
        rest = &body[n..];
    }
    c.close(handle);
});
