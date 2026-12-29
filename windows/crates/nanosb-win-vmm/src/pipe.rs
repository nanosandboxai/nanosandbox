//! Named-pipe server endpoints compatible with `nanosb-platform`'s
//! `LocalStream` on Windows.
//!
//! This repository must not depend on the `nanosandbox` workspace, so the
//! small part of `nanosb_platform::local` (Windows) needed to *serve* an
//! endpoint is replicated here, with the same contract:
//!
//! - name: `\\.\pipe\nanosb-` + first 16 hex chars of SHA-256 over the
//!   normalised endpoint path (absolute, `\\?\` stripped, `/` → `\`,
//!   lowercased) — [`endpoint_name`];
//! - byte-mode, overlapped, `PIPE_REJECT_REMOTE_CLIENTS`;
//! - security descriptor owned by the current token user with a protected
//!   DACL holding one allow ACE for that user only (the client's
//!   server-identity check accepts the owner SID as a fallback);
//! - an empty marker file at the endpoint path while the listener lives.

use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Mutex;

use sha2::{Digest, Sha256};
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_CONNECTED,
    ERROR_PIPE_NOT_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::{
    AddAccessAllowedAce, GetLengthSid, GetTokenInformation, InitializeAcl,
    InitializeSecurityDescriptor, SetSecurityDescriptorControl, SetSecurityDescriptorDacl,
    SetSecurityDescriptorOwner, TokenUser, ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, PSID,
    SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    FlushFileBuffers, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
    PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, OpenProcessToken, WaitForSingleObject, INFINITE,
};
use windows_sys::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};

const PIPE_PREFIX: &str = r"\\.\pipe\nanosb-";
const PIPE_BUFFER: u32 = 64 * 1024;
const SECURITY_DESCRIPTOR_REVISION: u32 = 1;

/// Pipe name of a filesystem endpoint path; identical to
/// `nanosb_platform::local::endpoint_name` on Windows.
pub fn endpoint_name(path: &Path) -> String {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
    };
    let mut s = abs.to_string_lossy().replace('/', "\\");
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        s = format!(r"\\{rest}");
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        s = rest.to_string();
    }
    let digest = Sha256::digest(s.to_lowercase().as_bytes());
    let mut name = String::from(PIPE_PREFIX);
    for b in &digest[..8] {
        name.push_str(&format!("{b:02x}"));
    }
    name
}

pub(crate) fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

pub(crate) fn own(h: HANDLE) -> io::Result<OwnedHandle> {
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedHandle::from_raw_handle(h as RawHandle) })
    }
}

fn raw(h: &OwnedHandle) -> HANDLE {
    h.as_raw_handle() as HANDLE
}

/// `TOKEN_USER` of the current process token.
struct CurrentUser {
    buf: Vec<u64>,
}

impl CurrentUser {
    fn get() -> io::Result<Self> {
        unsafe {
            let mut token: HANDLE = null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let token = own(token)?;
            let mut len = 0u32;
            GetTokenInformation(raw(&token), TokenUser, null_mut(), 0, &mut len);
            if len == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut buf = vec![0u64; (len as usize).div_ceil(8)];
            if GetTokenInformation(
                raw(&token),
                TokenUser,
                buf.as_mut_ptr().cast(),
                len,
                &mut len,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { buf })
        }
    }

    fn sid(&self) -> PSID {
        unsafe { (*(self.buf.as_ptr() as *const TOKEN_USER)).User.Sid }
    }
}

/// Owner = current user; protected DACL with one ACE for that user.
struct UserOnlySecurity {
    sd: Box<SECURITY_DESCRIPTOR>,
    _acl: Vec<u64>,
    _user: CurrentUser,
}

// Points only into its own heap buffers.
unsafe impl Send for UserOnlySecurity {}
unsafe impl Sync for UserOnlySecurity {}

impl UserOnlySecurity {
    fn new() -> io::Result<Self> {
        let user = CurrentUser::get()?;
        unsafe {
            let sid_len = GetLengthSid(user.sid());
            let acl_len = std::mem::size_of::<ACL>() + std::mem::size_of::<ACCESS_ALLOWED_ACE>()
                - std::mem::size_of::<u32>()
                + sid_len as usize;
            let mut acl = vec![0u64; acl_len.div_ceil(8)];
            let pacl = acl.as_mut_ptr() as *mut ACL;
            if InitializeAcl(pacl, acl_len as u32, ACL_REVISION) == 0
                || AddAccessAllowedAce(pacl, ACL_REVISION, GENERIC_READ | GENERIC_WRITE, user.sid())
                    == 0
            {
                return Err(io::Error::last_os_error());
            }
            let mut sd: Box<SECURITY_DESCRIPTOR> = Box::new(std::mem::zeroed());
            let psd = &mut *sd as *mut SECURITY_DESCRIPTOR as *mut core::ffi::c_void;
            if InitializeSecurityDescriptor(psd, SECURITY_DESCRIPTOR_REVISION) == 0
                || SetSecurityDescriptorOwner(psd, user.sid(), 0) == 0
                || SetSecurityDescriptorDacl(psd, 1, pacl, 0) == 0
                || SetSecurityDescriptorControl(psd, SE_DACL_PROTECTED, SE_DACL_PROTECTED) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self {
                sd,
                _acl: acl,
                _user: user,
            })
        }
    }

    fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: &*self.sd as *const SECURITY_DESCRIPTOR as *mut _,
            bInheritHandle: 0,
        }
    }
}

/// One overlapped operation on `h`, waited for to completion.
fn overlapped(h: HANDLE, start: impl FnOnce(*mut OVERLAPPED) -> i32) -> io::Result<u32> {
    unsafe {
        let event = own(CreateEventW(null(), 1, 0, null()))?;
        let mut ov: OVERLAPPED = std::mem::zeroed();
        ov.hEvent = raw(&event);
        if start(&mut ov) == 0 {
            let err = GetLastError();
            if err != ERROR_IO_PENDING {
                return Err(io::Error::from_raw_os_error(err as i32));
            }
            WaitForSingleObject(raw(&event), INFINITE);
        }
        let mut n = 0u32;
        if GetOverlappedResult(h, &ov, &mut n, 1) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(n)
    }
}

/// Serves an endpoint path as a user-only named pipe.
pub struct PipeListener {
    path: PathBuf,
    name: Vec<u16>,
    security: UserOnlySecurity,
    pending: Mutex<Option<OwnedHandle>>,
}

impl PipeListener {
    /// Creates the first pipe instance (fails if the name is taken) and the
    /// marker file at `path`.
    pub fn bind(path: &Path) -> io::Result<Self> {
        let name = wide(OsStr::new(&endpoint_name(path)));
        let security = UserOnlySecurity::new()?;
        let first = create_instance(&name, &security, true).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("serve {} ({}): {e}", path.display(), endpoint_name(path)),
            )
        })?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, b"")?;
        Ok(Self {
            path: path.to_path_buf(),
            name,
            security,
            pending: Mutex::new(Some(first)),
        })
    }

    /// Waits for the next client.
    pub fn accept(&self) -> io::Result<PipeConn> {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let pipe = match pending.take() {
            Some(p) => p,
            None => create_instance(&self.name, &self.security, false)?,
        };
        let h = raw(&pipe);
        match overlapped(h, |ov| unsafe { ConnectNamedPipe(h, ov) }) {
            Ok(_) => {}
            Err(e)
                if e.raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32)
                    || e.raw_os_error() == Some(ERROR_NO_DATA as i32) => {}
            Err(e) => return Err(e),
        }
        *pending = create_instance(&self.name, &self.security, false).ok();
        Ok(PipeConn(pipe))
    }
}

impl Drop for PipeListener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn create_instance(
    name: &[u16],
    security: &UserOnlySecurity,
    first: bool,
) -> io::Result<OwnedHandle> {
    let attrs = security.attributes();
    let mut mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    own(unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            PIPE_BUFFER,
            PIPE_BUFFER,
            0,
            &attrs,
        )
    })
}

/// The server end of one connected client. Reads and writes may run on
/// different threads at the same time (overlapped handle).
pub struct PipeConn(OwnedHandle);

// The handle is used with overlapped I/O, one OVERLAPPED per call.
unsafe impl Sync for PipeConn {}

impl PipeConn {
    pub fn read_some(&self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let h = raw(&self.0);
        let len = buf.len().min(u32::MAX as usize) as u32;
        let ptr = buf.as_mut_ptr();
        match overlapped(h, |ov| unsafe { ReadFile(h, ptr, len, null_mut(), ov) }) {
            Ok(n) => Ok(n as usize),
            Err(e) if is_closed(&e) => Ok(0),
            Err(e) => Err(e),
        }
    }

    pub fn write_some(&self, buf: &[u8]) -> io::Result<usize> {
        let h = raw(&self.0);
        let len = buf.len().min(u32::MAX as usize) as u32;
        let ptr = buf.as_ptr();
        overlapped(h, |ov| unsafe { WriteFile(h, ptr, len, null_mut(), ov) }).map(|n| n as usize)
    }

    pub fn write_all_bytes(&self, mut buf: &[u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let n = self.write_some(buf)?;
            if n == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            buf = &buf[n..];
        }
        Ok(())
    }

    /// Waits until the client has read everything, then disconnects: the
    /// client sees end of stream (named pipes have no half-close).
    pub fn finish(&self) {
        unsafe {
            FlushFileBuffers(raw(&self.0));
            DisconnectNamedPipe(raw(&self.0));
        }
    }
}

impl Read for &PipeConn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read_some(buf)
    }
}

impl Write for &PipeConn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.write_some(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn is_closed(e: &io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(c) if c == ERROR_BROKEN_PIPE as i32
            || c == ERROR_PIPE_NOT_CONNECTED as i32
            || c == ERROR_NO_DATA as i32
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_name_matches_the_platform_scheme() {
        // sha256("c:\users\jan\.nanosandbox\x\control.sock")[..8], the
        // nanosb-platform algorithm.
        let want = r"\\.\pipe\nanosb-157b61457cd9f87d";
        for p in [
            r"C:\Users\Jan\.nanosandbox\x\control.sock",
            r"c:\users\jan\.nanosandbox\x\control.sock",
            r"\\?\C:\Users\Jan\.nanosandbox\x\control.sock",
            "C:/Users/Jan/.nanosandbox/x/control.sock",
        ] {
            assert_eq!(endpoint_name(Path::new(p)), want, "{p}");
        }
        let long = format!(r"C:\{}\Vaća dir\e.sock", "x".repeat(300));
        let n = endpoint_name(Path::new(&long));
        assert!(n.is_ascii() && n.len() == PIPE_PREFIX.len() + 16);
    }

    #[test]
    fn serve_and_round_trip() {
        use std::fs::OpenOptions;
        let d = tempfile::tempdir().unwrap();
        let ep = d.path().join("ep");
        let l = PipeListener::bind(&ep).unwrap();
        assert!(ep.exists());
        assert!(PipeListener::bind(&ep).is_err(), "second bind must fail");
        let t = std::thread::spawn(move || {
            let c = l.accept().unwrap();
            let mut b = [0u8; 4];
            (&c).read_exact(&mut b).unwrap();
            c.write_all_bytes(&b).unwrap();
            c.finish();
            l
        });
        let name = endpoint_name(&ep);
        let mut f = loop {
            match OpenOptions::new().read(true).write(true).open(&name) {
                Ok(f) => break f,
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
            }
        };
        f.write_all(b"ping").unwrap();
        let mut out = [0u8; 4];
        f.read_exact(&mut out).unwrap();
        assert_eq!(&out, b"ping");
        drop(t.join().unwrap());
        assert!(!ep.exists(), "marker removed with the listener");
    }
}
