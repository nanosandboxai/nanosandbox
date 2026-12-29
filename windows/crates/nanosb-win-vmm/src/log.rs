//! Diagnostics of the boot subprocess. They go to `<run_dir>\vm.log`, never
//! to stdout or stderr: those carry the guest console. Every line carries the
//! milliseconds since the log was opened (`[nanosb-vm +12ms]`), so the phases
//! of a boot can be timed.

use std::io::Write;
use std::sync::Mutex;
use std::time::Instant;

static LOG: Mutex<Option<(std::fs::File, Instant)>> = Mutex::new(None);

pub fn set(f: std::fs::File) {
    *LOG.lock().unwrap_or_else(|e| e.into_inner()) = Some((f, Instant::now()));
}

pub fn line(msg: &str) {
    if let Some((f, t0)) = LOG.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        let _ = writeln!(f, "[nanosb-vm +{}ms] {msg}", t0.elapsed().as_millis());
    }
}
