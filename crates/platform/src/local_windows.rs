//! Windows implementation of local IPC over named pipes.
//!
//! A filesystem endpoint path (e.g. `...\control.sock`) maps to a pipe name
//! via [`endpoint_name`]. The listener also keeps an empty marker file at the
//! path so `path.exists()` checks behave as with Unix sockets.

use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use windows_sys::Wdk::Storage::FileSystem::{
    FilePipeLocalInformation, NtQueryInformationFile, FILE_PIPE_CONNECTED_STATE,
    FILE_PIPE_LOCAL_INFORMATION,
};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA,
    ERROR_OPERATION_ABORTED, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED,
    GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
use windows_sys::Win32::Security::RevertToSelf;
use windows_sys::Win32::Security::{
    AddAccessAllowedAce, GetLengthSid, GetTokenInformation, InitializeAcl,
    InitializeSecurityDescriptor, SetSecurityDescriptorControl, SetSecurityDescriptorDacl,
    TokenUser as TokenUserClass, ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, PSID, SECURITY_ATTRIBUTES,
    SECURITY_DESCRIPTOR, SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Security::{
    EqualSid, SetSecurityDescriptorOwner, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE,
    FILE_FLAG_OVERLAPPED, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId,
    ImpersonateNamedPipeClient, PeekNamedPipe, WaitNamedPipeW, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentThread, OpenProcess, OpenProcessToken,
    OpenThreadToken, WaitForSingleObject, INFINITE, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::System::IO::{
    CancelIoEx, GetOverlappedResult, IO_STATUS_BLOCK, OVERLAPPED,
};

const PIPE_PREFIX: &str = r"\\.\pipe\nanosb-";
const PIPE_BUFFER: u32 = 64 * 1024;
const CONNECT_BUSY_WAIT: Duration = Duration::from_secs(5);
/// How long `bind` keeps retrying a name whose holder cannot be identified
/// (e.g. a stale pipe kept alive by clients of a dead listener).
const BIND_RETRY: Duration = Duration::from_secs(3);
const BIND_RETRY_STEP: Duration = Duration::from_millis(100);
const SECURITY_DESCRIPTOR_REVISION: u32 = 1;

/// Windows pipe name for a filesystem endpoint path.
///
/// `\\.\pipe\nanosb-` + first 16 hex chars of SHA-256 over the normalised
/// path. Normalisation: absolute, `\\?\` prefix stripped, `/` → `\`, lowercased.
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
    let mut name = String::with_capacity(PIPE_PREFIX.len() + 16);
    name.push_str(PIPE_PREFIX);
    for b in &digest[..8] {
        name.push_str(&format!("{b:02x}"));
    }
    name
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn last_error() -> u32 {
    unsafe { GetLastError() }
}

fn handle_of(h: &OwnedHandle) -> HANDLE {
    h.as_raw_handle() as HANDLE
}

/// Takes ownership of a handle returned by a Win32 call; `INVALID_HANDLE_VALUE`
/// or null become the last OS error.
pub(crate) fn own(h: HANDLE) -> io::Result<OwnedHandle> {
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedHandle::from_raw_handle(h as RawHandle) })
    }
}

/// The current process token's user (`TOKEN_USER`), owning its buffer.
pub(crate) struct TokenUser {
    buf: Vec<u64>,
}

impl TokenUser {
    pub(crate) fn current() -> io::Result<Self> {
        Self::of_process(unsafe { GetCurrentProcess() })
    }

    /// The token user of `process` (needs `PROCESS_QUERY_LIMITED_INFORMATION`).
    fn of_process(process: HANDLE) -> io::Result<Self> {
        let mut token: HANDLE = null_mut();
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Self::of_token(&own(token)?)
    }

    /// The user of an open token (needs `TOKEN_QUERY`).
    fn of_token(token: &OwnedHandle) -> io::Result<Self> {
        unsafe {
            let mut len = 0u32;
            GetTokenInformation(handle_of(token), TokenUserClass, null_mut(), 0, &mut len);
            if len == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut buf = vec![0u64; (len as usize).div_ceil(8)];
            if GetTokenInformation(
                handle_of(token),
                TokenUserClass,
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

    pub(crate) fn sid(&self) -> PSID {
        unsafe { (*(self.buf.as_ptr() as *const TOKEN_USER)).User.Sid }
    }
}

/// `Ok` if `actual` is the same SID as `expected`; otherwise `PermissionDenied`
/// naming `pipe`.
pub(crate) fn ensure_same_user(expected: PSID, actual: PSID, pipe: &str) -> io::Result<()> {
    if unsafe { EqualSid(expected, actual) } != 0 {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("named pipe {pipe} is served by another user"),
        ))
    }
}

/// Verifies that the server end of the connected client pipe `h` runs as the
/// current token user: server PID → process token → `TokenUser`. Anything
/// that cannot be determined is treated as foreign (`PermissionDenied`).
///
/// If the server's token cannot be read because access is denied (a
/// same-user elevated server seen from a medium-IL client), the pipe's
/// owner SID decides instead: our listeners set it to the token user, and
/// another user cannot set it to our SID without take-ownership/restore
/// privilege.
fn verify_server_user(h: HANDLE, pipe: &str) -> io::Result<()> {
    let me = TokenUser::current()?;
    let server = server_token_user(h);
    let mut owner: Option<PipeOwner> = None;
    judge_server(
        me.sid(),
        server.as_ref().map(TokenUser::sid).map_err(clone_error),
        || {
            let o = PipeOwner::of(h)?;
            let sid = o.sid;
            owner = Some(o);
            Ok(sid)
        },
        pipe,
    )
}

fn clone_error(e: &io::Error) -> io::Error {
    match e.raw_os_error() {
        Some(code) => io::Error::from_raw_os_error(code),
        None => io::Error::new(e.kind(), e.to_string()),
    }
}

/// Token user of the process serving the connected client pipe `h`.
fn server_token_user(h: HANDLE) -> io::Result<TokenUser> {
    let mut pid = 0u32;
    if unsafe { GetNamedPipeServerProcessId(h, &mut pid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let process = own(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })?;
    TokenUser::of_process(handle_of(&process))
}

/// The decision behind [`verify_server_user`], free of OS lookups:
/// - token lookup succeeded: accept only if its user is `me`;
/// - token lookup was refused (`ERROR_ACCESS_DENIED`): accept only if the
///   pipe owner from `owner()` is `me`;
/// - anything else, or a failing `owner()`: `PermissionDenied`.
pub(crate) fn judge_server(
    me: PSID,
    token_user: io::Result<PSID>,
    owner: impl FnOnce() -> io::Result<PSID>,
    pipe: &str,
) -> io::Result<()> {
    let denied = |why: io::Error| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("cannot verify the server of named pipe {pipe}: {why}"),
        )
    };
    match token_user {
        Ok(sid) => ensure_same_user(me, sid, pipe),
        Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
            let owner = owner().map_err(denied)?;
            ensure_same_user(me, owner, pipe)
        }
        Err(e) => Err(denied(e)),
    }
}

/// Token user of the client of the connected server pipe `h`, read by
/// impersonating the client on this thread (identification level suffices,
/// which is what [`LocalStream::connect`] grants) and reverting at once.
/// Works for same-user clients at any integrity level; an anonymous client
/// fails with an error.
fn client_token_user(h: HANDLE) -> io::Result<TokenUser> {
    if unsafe { ImpersonateNamedPipeClient(h) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut token: HANDLE = null_mut();
    // OpenAsSelf: the access check uses the process token, not the client's.
    let opened = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) };
    let open_err = io::Error::last_os_error();
    if unsafe { RevertToSelf() } == 0 {
        // Continuing would run with the client's identity.
        std::process::abort();
    }
    if opened == 0 {
        return Err(open_err);
    }
    TokenUser::of_token(&own(token)?)
}

/// Owner SID of a kernel object, read with `GetSecurityInfo`; owns the
/// returned security descriptor.
pub(crate) struct PipeOwner {
    sd: PSECURITY_DESCRIPTOR,
    pub(crate) sid: PSID,
}

impl PipeOwner {
    pub(crate) fn of(h: HANDLE) -> io::Result<Self> {
        let mut sid: PSID = null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        let rc = unsafe {
            GetSecurityInfo(
                h,
                SE_KERNEL_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut sid,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut sd,
            )
        };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        if sid.is_null() {
            unsafe { LocalFree(sd as _) };
            return Err(io::Error::other("object has no owner"));
        }
        Ok(Self { sd, sid })
    }
}

impl Drop for PipeOwner {
    fn drop(&mut self) {
        unsafe { LocalFree(self.sd as _) };
    }
}

/// Opens the client end of pipe `name` (no busy-wait, no identity check).
fn open_client(name: &[u16]) -> io::Result<OwnedHandle> {
    own(unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            null_mut(),
        )
    })
}

/// A security descriptor owned by the current token user whose protected DACL
/// holds exactly one allow ACE for that user (`GENERIC_READ | GENERIC_WRITE`
/// for pipes; see [`UserOnlySecurity::with_access`] for other objects).
pub(crate) struct UserOnlySecurity {
    sd: Box<SECURITY_DESCRIPTOR>,
    _acl: Vec<u64>,
    /// Holds the owner SID the descriptor points to.
    _user: TokenUser,
}

// The descriptor only points into its own heap buffers, which never move.
unsafe impl Send for UserOnlySecurity {}
unsafe impl Sync for UserOnlySecurity {}

impl UserOnlySecurity {
    fn new() -> io::Result<Self> {
        Self::with_access(GENERIC_READ | GENERIC_WRITE)
    }

    /// Like `new`, but the user's ACE grants `access` (an object-specific mask).
    pub(crate) fn with_access(access: u32) -> io::Result<Self> {
        let user = TokenUser::current()?;
        unsafe {
            let sid_len = GetLengthSid(user.sid());
            let acl_len = std::mem::size_of::<ACL>() + std::mem::size_of::<ACCESS_ALLOWED_ACE>()
                - std::mem::size_of::<u32>()
                + sid_len as usize;
            let mut acl = vec![0u64; acl_len.div_ceil(8)];
            let pacl = acl.as_mut_ptr() as *mut ACL;
            if InitializeAcl(pacl, acl_len as u32, ACL_REVISION) == 0
                || AddAccessAllowedAce(pacl, ACL_REVISION, access, user.sid()) == 0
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

    pub(crate) fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: &*self.sd as *const SECURITY_DESCRIPTOR as *mut _,
            bInheritHandle: 0,
        }
    }
}

/// Runs one overlapped operation on `h` and waits for it, at most `timeout_ms`
/// (`INFINITE` for no limit). On timeout the operation is cancelled and
/// `TimedOut` is returned. Returns the number of bytes transferred.
///
/// `shut` is the mark that [`LocalStream::shutdown`] sets before it cancels what is
/// pending. One that came before this operation was pending found nothing to cancel, so
/// the mark is looked at again once it is.
fn overlapped(
    h: HANDLE,
    timeout_ms: u32,
    shut: Option<&AtomicBool>,
    start: impl FnOnce(*mut OVERLAPPED) -> i32,
) -> io::Result<u32> {
    unsafe {
        let event = own(CreateEventW(null(), 1, 0, null()))?;
        let mut ov: OVERLAPPED = std::mem::zeroed();
        ov.hEvent = handle_of(&event);
        let mut timed_out = false;
        if start(&mut ov) == 0 {
            let err = last_error();
            if err != ERROR_IO_PENDING {
                return Err(io::Error::from_raw_os_error(err as i32));
            }
            if shut.is_some_and(|s| s.load(Ordering::SeqCst)) {
                CancelIoEx(h, &ov);
            }
            match WaitForSingleObject(handle_of(&event), timeout_ms) {
                WAIT_OBJECT_0 => {}
                WAIT_TIMEOUT => {
                    CancelIoEx(h, &ov);
                    timed_out = true;
                }
                _ => {
                    // Never leave the stack OVERLAPPED in flight.
                    let e = io::Error::last_os_error();
                    CancelIoEx(h, &ov);
                    let mut n = 0;
                    GetOverlappedResult(h, &ov, &mut n, 1);
                    return Err(e);
                }
            }
        }
        // Waits for completion (or cancellation) so `ov` is no longer in use.
        let mut n = 0u32;
        if GetOverlappedResult(h, &ov, &mut n, 1) == 0 {
            let err = last_error();
            if timed_out && err == ERROR_OPERATION_ABORTED {
                // A cancelled write may already have moved some bytes.
                if n > 0 {
                    return Ok(n);
                }
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "named pipe operation timed out",
                ));
            }
            return Err(io::Error::from_raw_os_error(err as i32));
        }
        Ok(n)
    }
}

/// Listens for local connections on a filesystem endpoint (a named pipe).
pub struct LocalListener {
    path: PathBuf,
    name: Vec<u16>,
    security: UserOnlySecurity,
    /// The instance the next client connects to.
    pending: Mutex<Option<OwnedHandle>>,
}

impl LocalListener {
    /// Creates the pipe, restricted to the current user, and writes the
    /// marker file at `path`.
    ///
    /// If the pipe name already exists, the holder is probed with a client
    /// connection: a live listener of the current user gives `AddrInUse`, a
    /// listener of another user gives `PermissionDenied`. A holder that
    /// cannot be identified (typically a stale pipe kept alive by clients of
    /// a dead listener) is retried for up to 3 seconds, then reported as
    /// `AddrInUse`.
    pub fn bind(path: &Path) -> io::Result<Self> {
        let pipe = endpoint_name(path);
        let name = wide(OsStr::new(&pipe));
        let security = UserOnlySecurity::new()?;
        let deadline = Instant::now() + BIND_RETRY;
        let first = loop {
            match create_instance(&name, &security, true) {
                Ok(h) => break h,
                Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {}
                Err(e) => return Err(e),
            }
            if let Ok(client) = open_client(&name) {
                verify_server_user(handle_of(&client), &pipe)?;
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("endpoint {} is already served ({pipe})", path.display()),
                ));
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!(
                        "endpoint {} is in use ({pipe}); it may be held by another process or user",
                        path.display()
                    ),
                ));
            }
            std::thread::sleep(BIND_RETRY_STEP);
        };
        std::fs::write(path, b"")?;
        Ok(Self {
            path: path.to_path_buf(),
            name,
            security,
            pending: Mutex::new(Some(first)),
        })
    }

    pub fn accept(&self) -> io::Result<LocalStream> {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let pipe = match pending.take() {
            Some(p) => p,
            None => create_instance(&self.name, &self.security, false)?,
        };
        let h = handle_of(&pipe);
        let connected = overlapped(h, INFINITE, None, |ov| unsafe { ConnectNamedPipe(h, ov) });
        match connected {
            Ok(_) => {}
            // Client connected between CreateNamedPipe and ConnectNamedPipe,
            // or connected and already left (it then reads as EOF).
            Err(e)
                if e.raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32)
                    || e.raw_os_error() == Some(ERROR_NO_DATA as i32) => {}
            Err(e) => {
                *pending = create_instance(&self.name, &self.security, false).ok();
                return Err(e);
            }
        }
        // Next instance for the following client; retried on the next accept
        // if it fails (clients see ERROR_PIPE_BUSY and wait meanwhile).
        *pending = create_instance(&self.name, &self.security, false).ok();
        Ok(LocalStream::new(pipe, true))
    }

    pub fn incoming(&self) -> Incoming<'_> {
        Incoming { listener: self }
    }
}

fn create_instance(
    name: &[u16],
    security: &UserOnlySecurity,
    first: bool,
) -> io::Result<OwnedHandle> {
    let attrs = security.attributes();
    let mut open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    own(unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            open_mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            PIPE_BUFFER,
            PIPE_BUFFER,
            0,
            &attrs,
        )
    })
}

impl Drop for LocalListener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Iterator over incoming connections; never ends.
pub struct Incoming<'a> {
    listener: &'a LocalListener,
}

impl Iterator for Incoming<'_> {
    type Item = io::Result<LocalStream>;

    fn next(&mut self) -> Option<Self::Item> {
        Some(self.listener.accept())
    }
}

/// State shared by a stream and its clones (like socket options on Unix).
#[derive(Debug)]
struct Shared {
    read_ms: AtomicU32,
    write_ms: AtomicU32,
    /// Set by a client-side `shutdown`: further I/O on any clone fails/EOFs.
    shut: AtomicBool,
    /// Bytes already taken off the pipe by `wait_readable`/`peek`; reads
    /// on any clone return these first.
    ahead: Mutex<Vec<u8>>,
}

/// A bidirectional local connection.
#[derive(Debug)]
pub struct LocalStream {
    handle: OwnedHandle,
    server: bool,
    shared: Arc<Shared>,
}

impl LocalStream {
    fn new(handle: OwnedHandle, server: bool) -> Self {
        Self {
            handle,
            server,
            shared: Arc::new(Shared {
                read_ms: AtomicU32::new(INFINITE),
                write_ms: AtomicU32::new(INFINITE),
                shut: AtomicBool::new(false),
                ahead: Mutex::new(Vec::new()),
            }),
        }
    }

    /// Opens the pipe for `path`; if every instance is busy, waits up to
    /// 5 seconds for one to become free.
    ///
    /// The server must run as the current user; otherwise (or if that cannot
    /// be established) the connection is dropped with `PermissionDenied`, so
    /// a pipe squatted by another user is never talked to.
    ///
    /// As with a Unix socket, an endpoint whose file was removed is gone: the
    /// connect fails with `NotFound` even while a pipe instance lingers (an
    /// owner shutting down removes the marker before its last instance).
    pub fn connect(path: &Path) -> io::Result<Self> {
        if !path.exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no local endpoint at {}", path.display()),
            ));
        }
        let pipe = endpoint_name(path);
        let name = wide(OsStr::new(&pipe));
        let deadline = Instant::now() + CONNECT_BUSY_WAIT;
        loop {
            match open_client(&name) {
                Ok(handle) => {
                    verify_server_user(handle_of(&handle), &pipe)?;
                    return Ok(Self::new(handle, false));
                }
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "all pipe instances stayed busy",
                        ));
                    }
                    // Returns early when an instance frees up; failure here
                    // (timeout or pipe gone) is re-evaluated by the next CreateFileW.
                    unsafe { WaitNamedPipeW(name.as_ptr(), left.as_millis().max(1) as u32) };
                }
                Err(e) => return Err(e),
            }
        }
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            handle: self.handle.try_clone()?, // DuplicateHandle(DUPLICATE_SAME_ACCESS)
            server: self.server,
            shared: Arc::clone(&self.shared),
        })
    }

    /// Sets the read timeout (`None` blocks indefinitely). An expired
    /// timeout fails the read with `ErrorKind::WouldBlock` on Unix and
    /// `ErrorKind::TimedOut` on Windows; callers must accept both.
    pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.shared.read_ms.store(timeout_ms(t)?, Ordering::SeqCst);
        Ok(())
    }

    pub fn set_write_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.shared.write_ms.store(timeout_ms(t)?, Ordering::SeqCst);
        Ok(())
    }

    /// Named pipes cannot half-close. `Read` is a no-op. `Write`/`Both`:
    /// server side, flush pending data to the peer, then disconnect (which
    /// would discard what the client has not read); client side, mark this
    /// stream and its clones closed and cancel their pending I/O, so a read
    /// waiting in another thread ends at once (the peer sees EOF once every
    /// clone is dropped). The client side never waits for its peer: what it
    /// wrote is in the pipe already and stays readable after it closes,
    /// while `FlushFileBuffers` would block until the peer has read it all,
    /// for ever if the peer stopped reading (a silent guest).
    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        if how == Shutdown::Read {
            return Ok(());
        }
        let h = handle_of(&self.handle);
        unsafe {
            if self.server {
                FlushFileBuffers(h);
                if DisconnectNamedPipe(h) == 0 {
                    return Err(io::Error::last_os_error());
                }
            } else {
                self.shared.shut.store(true, Ordering::SeqCst);
                CancelIoEx(h, null());
            }
        }
        Ok(())
    }

    fn read_raw(&self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.shared.shut.load(Ordering::SeqCst) {
            return Ok(0);
        }
        {
            let mut ahead = self.ahead();
            if !ahead.is_empty() {
                let n = buf.len().min(ahead.len());
                buf[..n].copy_from_slice(&ahead[..n]);
                ahead.drain(..n);
                return Ok(n);
            }
        }
        self.read_pipe(buf, self.shared.read_ms.load(Ordering::SeqCst))
    }

    fn ahead(&self) -> std::sync::MutexGuard<'_, Vec<u8>> {
        self.shared.ahead.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// One overlapped read from the pipe itself, at most `timeout` ms;
    /// `Ok(0)` at end of stream.
    fn read_pipe(&self, buf: &mut [u8], timeout: u32) -> io::Result<usize> {
        let h = handle_of(&self.handle);
        let len = buf.len().min(u32::MAX as usize) as u32;
        let ptr = buf.as_mut_ptr();
        match overlapped(h, timeout, Some(&self.shared.shut), |ov| unsafe {
            ReadFile(h, ptr, len, null_mut(), ov)
        }) {
            Ok(n) => Ok(n as usize),
            // Peer closed / disconnected: end of stream.
            Err(e)
                if e.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32)
                    || e.raw_os_error() == Some(ERROR_PIPE_NOT_CONNECTED as i32) =>
            {
                Ok(0)
            }
            Err(e) => Err(e),
        }
    }

    /// Waits until the stream is readable (data pending or EOF) or
    /// `deadline` passes; `Ok(false)` on timeout. The read timeout is not
    /// touched. Data that arrives is moved to a buffer shared by all clones
    /// and returned by the next read, so a timeout never loses bytes (a read
    /// cancelled at the deadline that still completed keeps its data).
    pub fn wait_readable(&self, deadline: Instant) -> io::Result<bool> {
        if self.shared.shut.load(Ordering::SeqCst) || !self.ahead().is_empty() {
            return Ok(true);
        }
        let mut scratch = vec![0u8; PIPE_BUFFER as usize];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(false);
            }
            let ms = left.as_millis().clamp(1, (INFINITE - 1) as u128) as u32;
            match self.read_pipe(&mut scratch, ms) {
                Ok(n) => {
                    self.ahead().extend_from_slice(&scratch[..n]);
                    // n == 0: end of stream, which the next read reports.
                    return Ok(true);
                }
                Err(e) if e.kind() == io::ErrorKind::TimedOut => continue,
                Err(e) => return Err(e),
            }
        }
    }

    /// Copies pending bytes into `buf` without consuming them. Blocks like
    /// a read (honouring the read timeout) until at least one byte or EOF
    /// (`Ok(0)`) is available.
    pub fn peek(&self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.shared.shut.load(Ordering::SeqCst) {
            return Ok(0);
        }
        let mut ahead = self.ahead();
        if ahead.is_empty() {
            let mut scratch = vec![0u8; buf.len().min(PIPE_BUFFER as usize)];
            let n = self.read_pipe(&mut scratch, self.shared.read_ms.load(Ordering::SeqCst))?;
            if n == 0 {
                return Ok(0);
            }
            ahead.extend_from_slice(&scratch[..n]);
        }
        let n = buf.len().min(ahead.len());
        buf[..n].copy_from_slice(&ahead[..n]);
        if n == buf.len() {
            return Ok(n);
        }
        // More requested than buffered: add what the pipe holds, unconsumed.
        let rest = &mut buf[n..];
        let mut got = 0u32;
        let ok = unsafe {
            PeekNamedPipe(
                handle_of(&self.handle),
                rest.as_mut_ptr().cast(),
                rest.len().min(u32::MAX as usize) as u32,
                &mut got,
                null_mut(),
                null_mut(),
            )
        };
        if ok == 0 {
            // Broken pipe etc.: the buffered bytes are still valid.
            return Ok(n);
        }
        Ok(n + got as usize)
    }

    /// Whether the peer has hung up, also behind data that is still unread. Never
    /// blocks and takes nothing, so any clone may ask while another reads.
    pub fn hung_up(&self) -> bool {
        if self.shared.shut.load(Ordering::SeqCst) {
            return true;
        }
        let h = handle_of(&self.handle);
        // The pipe's own state: a peek succeeds as long as there is data.
        let mut about = FILE_PIPE_LOCAL_INFORMATION::default();
        let mut done = IO_STATUS_BLOCK::default();
        let status = unsafe {
            NtQueryInformationFile(
                h,
                &mut done,
                (&mut about as *mut FILE_PIPE_LOCAL_INFORMATION).cast(),
                std::mem::size_of::<FILE_PIPE_LOCAL_INFORMATION>() as u32,
                FilePipeLocalInformation,
            )
        };
        if status >= 0 {
            return about.NamedPipeState != FILE_PIPE_CONNECTED_STATE;
        }
        // Could not be asked: at least a pipe that is broken and empty.
        unsafe { PeekNamedPipe(h, null_mut(), 0, null_mut(), null_mut(), null_mut()) == 0 }
    }

    /// Whether the peer is gone for good. A pipe has no half that ends alone.
    pub fn peer_gone(&self) -> bool {
        self.hung_up()
    }

    /// Whether the peer runs as the current token user.
    ///
    /// Server side (an accepted stream): the client's token user, read by
    /// impersonating it. Client side: the server check that
    /// [`LocalStream::connect`] already performs (token user, with the pipe
    /// owner as fallback). Errors mean the identity could not be read; treat
    /// them as "not the same user".
    pub fn peer_is_same_user(&self) -> io::Result<bool> {
        let h = handle_of(&self.handle);
        let me = TokenUser::current()?;
        if self.server {
            let peer = client_token_user(h)?;
            Ok(unsafe { EqualSid(me.sid(), peer.sid()) } != 0)
        } else {
            match verify_server_user(h, "peer") {
                Ok(()) => Ok(true),
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Ok(false),
                Err(e) => Err(e),
            }
        }
    }

    fn write_raw(&self, buf: &[u8]) -> io::Result<usize> {
        if self.shared.shut.load(Ordering::SeqCst) {
            return Err(io::Error::from(io::ErrorKind::BrokenPipe));
        }
        if buf.is_empty() {
            return Ok(0);
        }
        let h = handle_of(&self.handle);
        let len = buf.len().min(u32::MAX as usize) as u32;
        let timeout = self.shared.write_ms.load(Ordering::SeqCst);
        overlapped(h, timeout, Some(&self.shared.shut), |ov| unsafe {
            WriteFile(h, buf.as_ptr(), len, null_mut(), ov)
        })
        .map(|n| n as usize)
    }
}

/// See [`crate::local::server_pid`]. Only meaningful while the connection
/// is live; use it before dropping the stream.
pub fn server_pid(stream: &LocalStream) -> io::Result<u32> {
    let h = handle_of(&stream.handle);
    if !stream.server {
        // Same check as `connect`: never name an impostor server.
        verify_server_user(h, "server")?;
    }
    let mut pid = 0u32;
    if unsafe { GetNamedPipeServerProcessId(h, &mut pid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(pid)
}

fn timeout_ms(t: Option<Duration>) -> io::Result<u32> {
    match t {
        None => Ok(INFINITE),
        Some(d) if d.is_zero() => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot set a 0 duration timeout",
        )),
        // Round up sub-millisecond timeouts; INFINITE is reserved for `None`.
        Some(d) => Ok(d.as_millis().clamp(1, (INFINITE - 1) as u128) as u32),
    }
}

/// Windows escape hatch for handle-level operations the seam does not wrap.
impl AsRawHandle for LocalStream {
    fn as_raw_handle(&self) -> RawHandle {
        self.handle.as_raw_handle()
    }
}

impl Read for LocalStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read_raw(buf)
    }
}

impl Write for LocalStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.write_raw(buf)
    }
    /// Pipe writes are handed to the kernel immediately; like a socket,
    /// there is nothing to flush (`FlushFileBuffers` would block until the
    /// peer has read everything).
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Read for &LocalStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read_raw(buf)
    }
}

impl Write for &LocalStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.write_raw(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stream is closed right after its reader looked whether it is, and before the
    /// read starts: `shutdown` then finds nothing to cancel, and the read must not wait.
    #[test]
    fn a_read_that_starts_after_the_shutdown_does_not_wait() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sock");
        let listener = LocalListener::bind(&path).unwrap();
        let client = LocalStream::connect(&path).unwrap();
        // It stays open and silent, so that only the shutdown can end the read.
        let _server = listener.accept().unwrap();
        client.shutdown(Shutdown::Both).unwrap();
        let read = std::thread::spawn(move || {
            // `read_raw` without its look at `shut`.
            let _ = client.read_pipe(&mut [0u8; 16], INFINITE);
        });
        let t = Instant::now();
        while !read.is_finished() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(read.is_finished(), "the read waits for ever");
    }
}
