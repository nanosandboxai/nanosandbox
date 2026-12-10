//! Waiting for an exec session's child process.

use std::process::{Child, ExitStatus};
use std::time::{Duration, Instant};

/// Wait for `child`, killing it (SIGKILL) once `timeout` elapses; `None` waits
/// without a limit. Returns as soon as the child exits: a command that
/// finishes early must not hold its session open until the deadline.
pub fn wait_with_timeout(
    child: &mut Child,
    timeout: Option<Duration>,
) -> std::io::Result<ExitStatus> {
    let Some(timeout) = timeout else {
        return child.wait();
    };
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            // Ignore the error: the child may have exited just now.
            let _ = child.kill();
            return child.wait();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn returns_as_soon_as_the_child_exits() {
        let mut child = Command::new("true").spawn().unwrap();
        let start = Instant::now();
        let status = wait_with_timeout(&mut child, Some(Duration::from_secs(20))).unwrap();
        assert!(status.success());
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn kills_the_child_at_the_deadline() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let start = Instant::now();
        let status = wait_with_timeout(&mut child, Some(Duration::from_millis(300))).unwrap();
        assert!(!status.success());
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn no_timeout_waits_for_exit() {
        let mut child = Command::new("sh").args(["-c", "exit 3"]).spawn().unwrap();
        assert_eq!(wait_with_timeout(&mut child, None).unwrap().code(), Some(3));
    }
}
