//! Local (same-machine) IPC: listener and stream types.
//!
//! The implementation is selected per OS: Unix domain sockets on Unix,
//! named pipes on Windows (see [`endpoint_name`] for the path mapping).

#[cfg(unix)]
pub use crate::local_unix::{Incoming, LocalListener, LocalStream};
#[cfg(windows)]
pub use crate::local_windows::{endpoint_name, Incoming, LocalListener, LocalStream};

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

    #[cfg(windows)]
    #[test]
    fn endpoint_name_is_stable_across_spellings() {
        use std::path::Path;
        let a = endpoint_name(Path::new(r"C:\Users\Jan\.nanosandbox\x\control.sock"));
        let b = endpoint_name(Path::new(r"c:\users\jan\.nanosandbox\x\control.sock"));
        let c = endpoint_name(Path::new(r"\\?\C:\Users\Jan\.nanosandbox\x\control.sock"));
        let d = endpoint_name(Path::new("C:/Users/Jan/.nanosandbox/x/control.sock"));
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
        let a = endpoint_name(Path::new(r"C:\Users\Jan Vaća\.nanosandbox\x\control.sock"));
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
}
