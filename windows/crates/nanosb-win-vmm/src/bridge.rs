//! vsock bridge (WIN-34), run inside the boot subprocess.
//!
//! libkrun can only expose a guest vsock port as an AF_UNIX listener on the
//! host (`VsockDevice::add_unix_port(port, path, listen = true)`). Clients of
//! nanosandbox talk named pipes (`nanosb-platform` `LocalStream`), so each
//! bridge serves the endpoint as a user-only named pipe and, for every pipe
//! client, opens a connection to the AF_UNIX path and copies bytes both ways.
//!
//! End of stream: when the client closes, the AF_UNIX write side is shut
//! down (the guest reads EOF); when the guest closes, the pipe is flushed
//! and disconnected (the client reads EOF). Named pipes have no half-close.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use uds_windows::UnixStream;

use crate::log;
use crate::pipe::{PipeConn, PipeListener};

/// How long a client connection waits for libkrun's AF_UNIX listener.
const UNIX_WAIT: Duration = Duration::from_secs(30);

/// Starts serving `endpoint` for the guest port behind `unix_path`.
/// Binding happens before this returns, so a taken endpoint is an error at
/// boot, not later.
pub fn serve(endpoint: &Path, unix_path: PathBuf) -> io::Result<()> {
    let listener = PipeListener::bind(endpoint)?;
    std::thread::Builder::new()
        .name(format!("vsock-bridge {}", endpoint.display()))
        .spawn(move || loop {
            match listener.accept() {
                Ok(conn) => {
                    let unix_path = unix_path.clone();
                    let _ = std::thread::Builder::new()
                        .name("vsock-conn".into())
                        .spawn(move || connection(conn, &unix_path));
                }
                Err(e) => {
                    log::line(&format!("vsock bridge accept: {e}"));
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        })?;
    Ok(())
}

fn connect_unix(path: &Path) -> io::Result<UnixStream> {
    let deadline = Instant::now() + UNIX_WAIT;
    loop {
        match UnixStream::connect(path) {
            Ok(s) => return Ok(s),
            Err(e) if Instant::now() >= deadline => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn connection(conn: PipeConn, unix_path: &Path) {
    let conn = Arc::new(conn);
    let unix = match connect_unix(unix_path) {
        Ok(s) => s,
        Err(e) => {
            log::line(&format!(
                "vsock bridge: connect {}: {e}",
                unix_path.display()
            ));
            conn.finish();
            return;
        }
    };
    let Ok(mut unix_w) = unix.try_clone() else {
        conn.finish();
        return;
    };
    let up = {
        let conn = Arc::clone(&conn);
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                match conn.read_some(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if unix_w.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = unix_w.shutdown(Shutdown::Write);
        })
    };
    let mut unix_r = unix;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match unix_r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if conn.write_all_bytes(&buf[..n]).is_err() {
                    break;
                }
            }
        }
    }
    conn.finish();
    let _ = up.join();
    let _ = unix_r.shutdown(Shutdown::Both);
}
