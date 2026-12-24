//! Test support: a control endpoint served the way a running supervisor
//! serves it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use nanosb_platform::local::{LocalListener, LocalStream};

/// A bound endpoint whose every connect succeeds, as a supervisor's accept
/// loop makes it. A Unix socket queues connects without an accept; a Windows
/// pipe instance serves one client, so without accepts only the first
/// connect would get through. Dropping it stops the loop and the listener.
pub(crate) struct Served {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

pub(crate) fn serve(path: &Path) -> Served {
    let listener = LocalListener::bind(path).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let thread = std::thread::spawn(move || {
        for conn in listener.incoming() {
            if flag.load(Ordering::SeqCst) || conn.is_err() {
                break;
            }
        }
    });
    Served {
        path: path.to_path_buf(),
        stop,
        thread: Some(thread),
    }
}

impl Drop for Served {
    /// Never blocks: the loop is joined only once a wake-up connect got
    /// through (it then ends at that accept). When no connect can (the test
    /// removed the endpoint file), the thread is left blocked in `accept`
    /// with the listener until the test process exits; it holds nothing
    /// else.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let woke = (0..3).any(|i| {
            if i > 0 {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            LocalStream::connect(&self.path).is_ok()
        });
        if let Some(t) = self.thread.take() {
            if woke {
                let _ = t.join();
            }
        }
    }
}
