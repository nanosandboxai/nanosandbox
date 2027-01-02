//! Local (same-machine) IPC: listener and stream types.
//!
//! The implementation is selected per OS: Unix domain sockets on Unix,
//! named pipes on Windows (see [`endpoint_name`] for the path mapping).
//!
//! Read timeouts: after [`LocalStream::set_read_timeout`] expires, a read
//! fails with `ErrorKind::WouldBlock` on Unix and `ErrorKind::TimedOut` on
//! Windows. Treat both kinds as "timed out".

#[cfg(unix)]
pub use crate::local_unix::{Incoming, LocalListener, LocalStream};
#[cfg(windows)]
pub use crate::local_windows::{endpoint_name, Incoming, LocalListener, LocalStream};

/// Process id of the server end of `stream`: the process that bound the
/// [`LocalListener`] the stream is connected to.
///
/// On an accepted stream this is the current process. On a connected
/// stream it is the peer: `LOCAL_PEERPID` on macOS, `SO_PEERCRED` on Linux,
/// `GetNamedPipeServerProcessId` on Windows. On Windows the server's user is
/// checked again first (as in [`LocalStream::connect`]), so the pid of an
/// impostor pipe server is never returned (`PermissionDenied`).
///
/// The pid is only meaningful while the connection is live: once the
/// stream is dropped (or the server exits) the pid may be reused by an
/// unrelated process. Read it, and act on it, before dropping the stream.
pub fn server_pid(stream: &LocalStream) -> std::io::Result<u32> {
    #[cfg(unix)]
    return crate::local_unix::server_pid(stream);
    #[cfg(windows)]
    return crate::local_windows::server_pid(stream);
}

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
    fn connect_fails_once_the_endpoint_file_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sock");
        let _l = LocalListener::bind(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let err = match LocalStream::connect(&path) {
            Ok(_) => panic!("connect must fail"),
            Err(e) => e,
        };
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound, "{err}");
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

    #[cfg(windows)]
    #[test]
    fn endpoint_name_is_stable_across_spellings() {
        use std::path::Path;
        let a = endpoint_name(Path::new(r"C:\Users\Me\.nanosandbox\x\control.sock"));
        let b = endpoint_name(Path::new(r"c:\users\me\.nanosandbox\x\control.sock"));
        let c = endpoint_name(Path::new(r"\\?\C:\Users\Me\.nanosandbox\x\control.sock"));
        let d = endpoint_name(Path::new("C:/Users/Me/.nanosandbox/x/control.sock"));
        assert_eq!(a, b);
        assert_eq!(a, c);
        assert_eq!(a, d);
        assert!(a.starts_with(r"\\.\pipe\nanosb-"));
        assert_eq!(a.len(), r"\\.\pipe\nanosb-".len() + 16);
    }

    #[cfg(windows)]
    #[test]
    fn endpoint_name_handles_non_ascii() {
        use std::path::Path;
        let a = endpoint_name(Path::new(r"C:\Users\Mé Ünï\.nanosandbox\x\control.sock"));
        assert!(a.is_ascii());
    }

    #[cfg(windows)]
    #[test]
    fn pipe_dacl_allows_only_current_user() {
        use std::os::windows::io::AsRawHandle;
        use std::ptr::null_mut;
        use windows_sys::Win32::Foundation::{LocalFree, HANDLE};
        use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
        use windows_sys::Win32::Security::{
            EqualSid, GetAce, ACCESS_ALLOWED_ACE, ACL, DACL_SECURITY_INFORMATION,
            PSECURITY_DESCRIPTOR, PSID,
        };
        const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sock");
        let _l = LocalListener::bind(&path).unwrap();
        let c = LocalStream::connect(&path).unwrap();
        let user = crate::local_windows::TokenUser::current().unwrap();
        unsafe {
            let mut dacl: *mut ACL = null_mut();
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            let rc = GetSecurityInfo(
                c.as_raw_handle() as HANDLE,
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut sd,
            );
            assert_eq!(rc, 0, "GetSecurityInfo failed");
            assert!(!dacl.is_null(), "pipe has a NULL DACL (everyone allowed)");
            assert_eq!((*dacl).AceCount, 1, "DACL must hold exactly one ACE");
            let mut ace: *mut core::ffi::c_void = null_mut();
            assert_ne!(GetAce(dacl, 0, &mut ace), 0);
            let ace = ace as *const ACCESS_ALLOWED_ACE;
            assert_eq!((*ace).Header.AceType, ACCESS_ALLOWED_ACE_TYPE);
            let sid = std::ptr::addr_of!((*ace).SidStart) as PSID;
            assert_ne!(
                EqualSid(sid, user.sid()),
                0,
                "ACE SID is not the token user"
            );
            LocalFree(sd as _);
        }
    }

    #[cfg(windows)]
    #[test]
    fn stale_marker_without_server_is_not_connectable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sock");
        std::fs::write(&path, b"").unwrap();
        assert!(LocalStream::connect(&path).is_err());
    }

    const LISTENER_ENV: &str = "NANOSB_PLATFORM_TEST_LISTENER";

    /// Re-entry point: binds the endpoint named by `LISTENER_ENV`, prints
    /// "ready", accepts one client, then exits without cleanup (a crash).
    #[test]
    fn helper_listener() {
        let Some(path) = std::env::var_os(LISTENER_ENV) else {
            return;
        };
        let l = LocalListener::bind(std::path::Path::new(&path)).unwrap();
        println!("ready");
        let _s = l.accept().unwrap();
        std::process::exit(0);
    }

    #[test]
    fn rebind_after_owner_exits_while_client_still_connected() {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sock");
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "local::tests::helper_listener",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(LISTENER_ENV, &path)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let ready = BufReader::new(out)
            .lines()
            .any(|l| l.unwrap().trim().ends_with("ready"));
        assert!(ready, "listener child exited before ready");
        // Process A (the child) accepts this client, then exits.
        let stale = LocalStream::connect(&path).unwrap();
        assert!(child.wait().unwrap().success());

        // Process B (this test) rebinds while the stale client is still open.
        let l = LocalListener::bind(&path).unwrap();
        let t = std::thread::spawn(move || {
            let mut s = l.accept().unwrap();
            s.write_all(b"pong").unwrap();
        });
        let mut c = LocalStream::connect(&path).unwrap();
        let mut buf = [0u8; 4];
        c.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"pong");
        t.join().unwrap();
        drop(stale);
    }

    #[cfg(windows)]
    #[test]
    fn second_bind_while_live_is_addr_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sock");
        let _l = LocalListener::bind(&path).unwrap();
        let err = LocalListener::bind(&path).err().unwrap();
        assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
    }

    #[cfg(windows)]
    #[test]
    fn server_identity_check_rejects_other_user() {
        use crate::local_windows::{ensure_same_user, TokenUser};
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
        use windows_sys::Win32::Security::PSID;

        let me = TokenUser::current().unwrap();
        assert!(ensure_same_user(me.sid(), me.sid(), "p").is_ok());

        // LocalService (S-1-5-19) is never the test's token user.
        let text: Vec<u16> = "S-1-5-19".encode_utf16().chain([0]).collect();
        let mut other: PSID = std::ptr::null_mut();
        assert_ne!(
            unsafe { ConvertStringSidToSidW(text.as_ptr(), &mut other) },
            0
        );
        let err = ensure_same_user(me.sid(), other, "p").unwrap_err();
        unsafe { LocalFree(other as _) };
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    }

    #[cfg(windows)]
    #[test]
    fn pipe_owner_is_token_user() {
        use crate::local_windows::{PipeOwner, TokenUser};
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Security::EqualSid;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sock");
        let _l = LocalListener::bind(&path).unwrap();
        let c = LocalStream::connect(&path).unwrap();
        let owner = PipeOwner::of(c.as_raw_handle() as _).unwrap();
        let me = TokenUser::current().unwrap();
        assert_ne!(unsafe { EqualSid(owner.sid, me.sid()) }, 0);
    }

    #[cfg(windows)]
    #[test]
    fn judge_server_accepts_only_the_current_user() {
        use crate::local_windows::{judge_server, TokenUser};
        use std::io::{Error, ErrorKind};
        use windows_sys::Win32::Foundation::{
            LocalFree, ERROR_ACCESS_DENIED, ERROR_INVALID_HANDLE,
        };
        use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
        use windows_sys::Win32::Security::PSID;

        let me = TokenUser::current().unwrap();
        let text: Vec<u16> = "S-1-5-19".encode_utf16().chain([0]).collect();
        let mut local_service: PSID = std::ptr::null_mut();
        assert_ne!(
            unsafe { ConvertStringSidToSidW(text.as_ptr(), &mut local_service) },
            0
        );
        let denied = || Err(Error::from_raw_os_error(ERROR_ACCESS_DENIED as i32));
        let no_owner = || -> std::io::Result<PSID> { panic!("owner must not be consulted") };
        let kind = |r: std::io::Result<()>| r.map_err(|e| e.kind());

        // Token readable: its user decides; the owner is never consulted.
        assert_eq!(
            kind(judge_server(me.sid(), Ok(me.sid()), no_owner, "p")),
            Ok(())
        );
        assert_eq!(
            kind(judge_server(me.sid(), Ok(local_service), no_owner, "p")),
            Err(ErrorKind::PermissionDenied)
        );
        // Token refused: the pipe owner decides.
        assert_eq!(
            kind(judge_server(me.sid(), denied(), || Ok(me.sid()), "p")),
            Ok(())
        );
        assert_eq!(
            kind(judge_server(me.sid(), denied(), || Ok(local_service), "p")),
            Err(ErrorKind::PermissionDenied)
        );
        assert_eq!(
            kind(judge_server(
                me.sid(),
                denied(),
                || Err(Error::other("x")),
                "p"
            )),
            Err(ErrorKind::PermissionDenied)
        );
        // Any other token failure: rejected without looking at the owner.
        let other = Err(Error::from_raw_os_error(ERROR_INVALID_HANDLE as i32));
        assert_eq!(
            kind(judge_server(me.sid(), other, no_owner, "p")),
            Err(ErrorKind::PermissionDenied)
        );
        unsafe { LocalFree(local_service as _) };
    }

    /// A connected (server, client) pair on a fresh endpoint.
    fn pair() -> (tempfile::TempDir, LocalStream, LocalStream) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sock");
        let l = LocalListener::bind(&path).unwrap();
        let client = LocalStream::connect(&path).unwrap();
        let server = l.accept().unwrap();
        (dir, server, client)
    }

    /// A write on a clone never waits behind a read pending on the original
    /// (Windows: the pipe is opened for overlapped I/O, so I/O on one file
    /// object is not serialised).
    #[test]
    fn a_clone_writes_while_the_original_waits_in_a_read() {
        let (_d, mut server, client) = pair();
        let mut writer = client.try_clone().unwrap();
        let reader = std::thread::spawn(move || {
            let mut c = client;
            let mut buf = [0u8; 4];
            c.read_exact(&mut buf).map(|()| buf)
        });
        std::thread::sleep(Duration::from_millis(200));
        let t = Instant::now();
        writer.write_all(b"kill").unwrap();
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
        let mut got = [0u8; 4];
        server.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"kill");
        server.write_all(b"done").unwrap();
        assert_eq!(&reader.join().unwrap().unwrap(), b"done");
    }

    /// `shutdown` on a clone ends a read pending on the original at once.
    /// The peer reads its end once every clone is dropped (Windows: a named
    /// pipe cannot half-close; Unix: already at the shutdown).
    #[test]
    fn shutdown_of_a_clone_ends_a_pending_read_and_the_peer_ends_once_all_are_dropped() {
        let (_d, mut server, client) = pair();
        let writer = client.try_clone().unwrap();
        let reader = std::thread::spawn(move || {
            let mut c = client;
            // Ok(0) or an error: either ends the wait.
            let _ = c.read(&mut [0u8; 16]);
        });
        std::thread::sleep(Duration::from_millis(200));
        assert!(!reader.is_finished(), "nothing came yet");
        writer.shutdown(std::net::Shutdown::Both).unwrap();
        let t = Instant::now();
        while !reader.is_finished() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(reader.is_finished(), "the read still waits");
        reader.join().unwrap();
        drop(writer);
        let peer = std::thread::spawn(move || server.read(&mut [0u8; 16]).map_err(|e| e.kind()));
        let t = Instant::now();
        while !peer.is_finished() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(peer.is_finished(), "the peer still waits for the end");
        assert!(matches!(peer.join().unwrap(), Ok(0) | Err(_)));
    }

    /// The shutdown comes while the reader is about to wait for more, at a slightly
    /// other moment each time.
    #[test]
    fn a_shutdown_ends_the_read_whenever_it_comes() {
        for round in 0..300u32 {
            let (_d, mut server, client) = pair();
            let closer = client.try_clone().unwrap();
            let (tell, told) = std::sync::mpsc::channel();
            let reader = std::thread::spawn(move || {
                let mut c = client;
                c.read_exact(&mut [0u8; 1]).unwrap();
                tell.send(()).unwrap();
                let _ = c.read(&mut [0u8; 16]);
            });
            server.write_all(b"x").unwrap();
            told.recv().unwrap();
            for _ in 0..round * 10 {
                std::hint::spin_loop();
            }
            closer.shutdown(std::net::Shutdown::Both).unwrap();
            let t = Instant::now();
            while !reader.is_finished() && t.elapsed() < Duration::from_secs(5) {
                std::thread::yield_now();
            }
            assert!(reader.is_finished(), "round {round}: the read still waits");
            reader.join().unwrap();
        }
    }

    /// A client's `shutdown` never waits for a peer that stopped reading:
    /// what it wrote is left unread (Windows: no `FlushFileBuffers` there).
    #[test]
    fn a_clients_shutdown_returns_while_its_peer_reads_nothing() {
        let (_d, server, mut client) = pair();
        client.write_all(&[7u8; 1024]).unwrap();
        let done = std::thread::spawn(move || {
            client
                .shutdown(std::net::Shutdown::Both)
                .map_err(|e| e.kind())
        });
        let t = Instant::now();
        while !done.is_finished() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(done.is_finished(), "shutdown waits for the peer to read");
        assert_eq!(done.join().unwrap(), Ok(()));
        drop(server);
    }

    #[test]
    fn wait_readable_times_out_without_data() {
        let (_d, server, _client) = pair();
        let start = Instant::now();
        assert!(!server
            .wait_readable(start + Duration::from_millis(100))
            .unwrap());
        let waited = start.elapsed();
        assert!(waited >= Duration::from_millis(90), "{waited:?}");
        assert!(waited < Duration::from_secs(2), "{waited:?}");
    }

    #[test]
    fn wait_readable_sees_data_and_keeps_it() {
        let (_d, mut server, client) = pair();
        let mut writer = client.try_clone().unwrap();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            writer.write_all(b"hello").unwrap();
        });
        let start = Instant::now();
        assert!(server
            .wait_readable(start + Duration::from_secs(5))
            .unwrap());
        assert!(start.elapsed() < Duration::from_secs(2));
        // Nothing was consumed, and the read timeout is untouched.
        let mut buf = [0u8; 5];
        server.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"hello");
        t.join().unwrap();
        // Readable again only once more data arrives.
        assert!(!server
            .wait_readable(Instant::now() + Duration::from_millis(50))
            .unwrap());
        drop(client);
    }

    #[test]
    fn wait_readable_reports_eof() {
        let (_d, mut server, client) = pair();
        drop(client);
        assert!(server
            .wait_readable(Instant::now() + Duration::from_secs(5))
            .unwrap());
        assert_eq!(server.read(&mut [0u8; 1]).unwrap(), 0);
    }

    #[test]
    fn wait_readable_wakes_promptly() {
        // Latency guard for the exec channel's deadline reads (TTY-4 #292).
        let (_d, server, mut client) = pair();
        let mut reader = server.try_clone().unwrap();
        let mut samples = Vec::new();
        for _ in 0..50 {
            let t0 = Instant::now();
            client.write_all(b"x").unwrap();
            assert!(server.wait_readable(t0 + Duration::from_secs(5)).unwrap());
            reader.read_exact(&mut [0u8; 1]).unwrap();
            samples.push(t0.elapsed());
        }
        samples.sort();
        assert!(
            samples[47] < Duration::from_millis(5),
            "p95 {:?}",
            samples[47]
        );
    }

    #[test]
    fn peek_does_not_consume() {
        let (_d, mut server, mut client) = pair();
        client.write_all(b"abcdef").unwrap();
        let mut head = [0u8; 2];
        // Peek may return fewer bytes than are in flight; retry until all six.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut all = [0u8; 6];
        loop {
            let n = server.peek(&mut all).unwrap();
            if n == 6 || Instant::now() > deadline {
                assert_eq!(n, 6);
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(&all, b"abcdef");
        assert_eq!(server.peek(&mut head).unwrap(), 2);
        assert_eq!(&head, b"ab");
        let mut got = [0u8; 6];
        server.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"abcdef");
        drop(client);
        assert_eq!(server.peek(&mut head).unwrap(), 0, "EOF");
    }

    /// A peer that has left is noticed though what it wrote is still unread, on
    /// either end, and the look takes nothing of it.
    #[test]
    fn hung_up_shows_behind_unread_data() {
        for server_leaves in [false, true] {
            let (_d, server, client) = pair();
            let (mut leaves, mut stays) = match server_leaves {
                true => (server, client),
                false => (client, server),
            };
            assert!(!stays.hung_up() && !stays.peer_gone());
            leaves.write_all(b"line one\nline two\n").unwrap();
            assert!(!stays.hung_up(), "it only wrote");
            stays.read_exact(&mut [0u8; 9]).unwrap();
            assert!(!stays.hung_up(), "it is still there");
            drop(leaves);
            let t = Instant::now();
            while !stays.hung_up() {
                assert!(t.elapsed() < Duration::from_secs(5), "{server_leaves}");
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(stays.peer_gone(), "{server_leaves}");
            let mut rest = [0u8; 9];
            stays.read_exact(&mut rest).unwrap();
            assert_eq!(&rest, b"line two\n");
            assert!(stays.hung_up());
        }
    }

    /// Nor does one that only ended its writing send anything more.
    #[cfg(unix)]
    #[test]
    fn a_peer_that_ended_its_writing_has_hung_up() {
        let (_d, server, mut client) = pair();
        client.write_all(b"last words").unwrap();
        assert!(!server.hung_up());
        client.shutdown(std::net::Shutdown::Write).unwrap();
        assert!(server.hung_up());
        assert!(!server.peer_gone(), "it still reads");
        assert!(!client.hung_up(), "the server is there");
    }

    #[test]
    fn peer_is_same_user_on_both_ends() {
        let (_d, server, client) = pair();
        assert!(server.peer_is_same_user().unwrap());
        assert!(client.peer_is_same_user().unwrap());
    }

    /// A client that refuses to be identified (anonymous impersonation
    /// level) is never taken for the current user.
    #[cfg(windows)]
    #[test]
    fn anonymous_client_is_not_same_user() {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, OPEN_EXISTING, SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT,
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sock");
        let l = LocalListener::bind(&path).unwrap();
        let name: Vec<u16> = std::ffi::OsStr::new(&endpoint_name(&path))
            .encode_wide()
            .chain([0])
            .collect();
        let h = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
                std::ptr::null_mut(),
            )
        };
        let _client = crate::local_windows::own(h).unwrap();
        let server = l.accept().unwrap();
        assert!(!matches!(server.peer_is_same_user(), Ok(true)));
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
        c.set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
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

    #[test]
    fn server_pid_is_the_listener_process() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sock");
        let l = LocalListener::bind(&path).unwrap();
        let t = std::thread::spawn(move || l.accept().unwrap());
        let client = LocalStream::connect(&path).unwrap();
        let server = t.join().unwrap();
        let me = std::process::id();
        assert_eq!(server_pid(&client).unwrap(), me, "client side");
        assert_eq!(server_pid(&server).unwrap(), me, "server side");
    }

    const LISTEN_ENV: &str = "NANOSB_PLATFORM_TEST_LISTEN";

    /// Re-entry point for [`server_pid_names_another_process`]: binds the
    /// endpoint named by `LISTEN_ENV`, prints "ready", serves one client.
    #[test]
    fn listen_child() {
        let Some(path) = std::env::var_os(LISTEN_ENV) else {
            return;
        };
        let l = LocalListener::bind(std::path::Path::new(&path)).unwrap();
        println!("ready");
        let mut s = l.accept().unwrap();
        let mut buf = [0u8; 1];
        let _ = s.read(&mut buf); // until the parent hangs up
    }

    #[test]
    fn server_pid_names_another_process() {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("child.sock");
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "local::tests::listen_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(LISTEN_ENV, &path)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let ready = BufReader::new(out)
            .lines()
            .any(|l| l.unwrap().trim().ends_with("ready"));
        assert!(ready, "child exited before ready");
        let c = LocalStream::connect(&path).unwrap();
        let pid = server_pid(&c);
        drop(c);
        let _ = child.wait();
        assert_eq!(pid.unwrap(), child.id());
        assert_ne!(child.id(), std::process::id());
    }
}
