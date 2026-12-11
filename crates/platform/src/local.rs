//! Local (same-machine) IPC: listener and stream types.
//!
//! The implementation is selected per OS; only Unix domain sockets exist today.

#[cfg(unix)]
pub use crate::local_unix::{Incoming, LocalListener, LocalStream};

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};

    #[test]
    fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sock");
        let l = LocalListener::bind(&path).unwrap();
        let t = std::thread::spawn(move || {
            let mut s = l.accept().unwrap();
            let mut buf = [0u8; 4];
            s.read_exact(&mut buf).unwrap();
            s.write_all(&buf).unwrap();
        });
        let mut c = LocalStream::connect(&path).unwrap();
        c.write_all(b"ping").unwrap();
        let mut out = [0u8; 4];
        c.read_exact(&mut out).unwrap();
        assert_eq!(&out, b"ping");
        t.join().unwrap();
    }

    #[test]
    fn bind_replaces_stale_endpoint() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sock");
        drop(LocalListener::bind(&path).unwrap());
        std::fs::write(&path, b"").unwrap(); // leftover file
        assert!(LocalListener::bind(&path).is_ok());
    }

    #[test]
    fn connect_fails_when_no_listener() {
        let dir = tempfile::tempdir().unwrap();
        assert!(LocalStream::connect(&dir.path().join("none.sock")).is_err());
    }

    #[test]
    fn endpoint_removed_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sock");
        drop(LocalListener::bind(&path).unwrap());
        assert!(!path.exists());
    }

    #[test]
    fn clone_reads_what_original_peer_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sock");
        let l = LocalListener::bind(&path).unwrap();
        let t = std::thread::spawn(move || {
            let mut s = l.accept().unwrap();
            s.write_all(b"pong").unwrap();
            let mut buf = [0u8; 4];
            s.read_exact(&mut buf).unwrap();
            buf
        });
        let c = LocalStream::connect(&path).unwrap();
        let mut reader = c.try_clone().unwrap();
        let mut writer = c;
        writer.write_all(b"ping").unwrap();
        let mut out = [0u8; 4];
        reader.read_exact(&mut out).unwrap();
        assert_eq!(&out, b"pong");
        assert_eq!(&t.join().unwrap(), b"ping");
    }

    #[test]
    fn read_timeout_fires() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sock");
        let l = LocalListener::bind(&path).unwrap();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let t = std::thread::spawn(move || {
            let _s = l.accept().unwrap(); // silent peer
            let _ = done_rx.recv();
        });
        let mut c = LocalStream::connect(&path).unwrap();
        c.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let start = Instant::now();
        let err = c.read(&mut [0u8; 1]).unwrap_err();
        assert!(matches!(
            err.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        ));
        assert!(start.elapsed() < Duration::from_secs(2));
        done_tx.send(()).unwrap();
        t.join().unwrap();
    }
}
