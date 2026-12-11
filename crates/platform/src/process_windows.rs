//! Windows process control: named stop events, `TerminateProcess`,
//! `NtSuspendProcess`/`NtResumeProcess` and kill-on-close Job Objects.

use crate::process::{StopKind, EXIT_KILLED};
use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::os::windows::process::CommandExt;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, HANDLE, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Console::{SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_C_EVENT};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentProcessId, OpenEventW, OpenProcess, SetEvent,
    TerminateProcess, WaitForSingleObject, CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP,
    DETACHED_PROCESS, EVENT_MODIFY_STATE, INFINITE, PROCESS_ACCESS_RIGHTS, PROCESS_SUSPEND_RESUME,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};

#[link(name = "ntdll")]
extern "system" {
    fn NtSuspendProcess(process: HANDLE) -> i32;
    fn NtResumeProcess(process: HANDLE) -> i32;
}

/// Guard returned by [`own_child`]: owns a kill-on-close Job Object holding
/// the child, so dropping it (or the owner dying) kills the child tree.
#[derive(Debug)]
pub struct OwnedChildGuard {
    _job: OwnedHandle,
}

fn own(h: HANDLE) -> io::Result<OwnedHandle> {
    if h.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedHandle::from_raw_handle(h as RawHandle) })
    }
}

fn raw(h: &OwnedHandle) -> HANDLE {
    h.as_raw_handle() as HANDLE
}

fn open_process(pid: i32, access: PROCESS_ACCESS_RIGHTS) -> io::Result<OwnedHandle> {
    if pid <= 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid pid"));
    }
    own(unsafe { OpenProcess(access, 0, pid as u32) })
}

fn stop_event_name(pid: u32) -> Vec<u16> {
    OsStr::new(&format!(r"Local\nanosb-stop-{pid}"))
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub fn is_alive(pid: i32) -> bool {
    match open_process(pid, PROCESS_SYNCHRONIZE) {
        Ok(h) => unsafe { WaitForSingleObject(raw(&h), 0) == WAIT_TIMEOUT },
        // Like EPERM from kill(pid, 0): the process exists but is not ours.
        Err(e) => e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32),
    }
}

pub fn terminate(pid: i32, kind: StopKind) -> io::Result<()> {
    match kind {
        StopKind::Graceful => {
            if pid <= 0 {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid pid"));
            }
            let name = stop_event_name(pid as u32);
            let event = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
            if event.is_null() {
                let err = unsafe { GetLastError() };
                if err == ERROR_FILE_NOT_FOUND {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("process {pid} has no stop handler installed"),
                    ));
                }
                return Err(io::Error::from_raw_os_error(err as i32));
            }
            let event = own(event)?;
            if unsafe { SetEvent(raw(&event)) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
        StopKind::Force => {
            let h = open_process(pid, PROCESS_TERMINATE)?;
            if unsafe { TerminateProcess(raw(&h), EXIT_KILLED as u32) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }
}

fn nt_call(pid: i32, f: unsafe extern "system" fn(HANDLE) -> i32, what: &str) -> io::Result<()> {
    let h = open_process(pid, PROCESS_SUSPEND_RESUME)?;
    let status = unsafe { f(raw(&h)) };
    if status < 0 {
        return Err(io::Error::other(format!(
            "{what} failed: NTSTATUS {:#010x}",
            status as u32
        )));
    }
    Ok(())
}

pub fn suspend(pid: i32) -> io::Result<()> {
    nt_call(pid, NtSuspendProcess, "NtSuspendProcess")
}

pub fn resume(pid: i32) -> io::Result<()> {
    nt_call(pid, NtResumeProcess, "NtResumeProcess")
}

static STOP_FLAG: OnceLock<&'static AtomicBool> = OnceLock::new();

unsafe extern "system" fn console_ctrl(ctrl: u32) -> BOOL {
    if ctrl == CTRL_C_EVENT || ctrl == CTRL_BREAK_EVENT {
        if let Some(flag) = STOP_FLAG.get() {
            flag.store(true, Ordering::SeqCst);
        }
        return 1;
    }
    0
}

/// Creates `Local\nanosb-stop-<own pid>` (a later [`terminate`] with
/// [`StopKind::Graceful`] signals it), watches it on a background thread,
/// and installs a Ctrl-C / Ctrl-Break handler. Only the first call has effect.
pub fn install_stop_handler(flag: &'static AtomicBool) {
    if STOP_FLAG.set(flag).is_err() {
        return;
    }
    let name = stop_event_name(unsafe { GetCurrentProcessId() });
    // Manual reset: stays signalled, so a stop is never missed.
    match own(unsafe { CreateEventW(null(), 1, 0, name.as_ptr()) }) {
        Ok(event) => {
            std::thread::Builder::new()
                .name("nanosb-stop".into())
                .spawn(move || {
                    if unsafe { WaitForSingleObject(raw(&event), INFINITE) } == 0 {
                        flag.store(true, Ordering::SeqCst);
                    }
                    // Keep the event (and its name) alive for the process lifetime.
                    std::mem::forget(event);
                })
                .ok();
        }
        Err(e) => eprintln!("nanosb-platform: cannot create stop event: {e}"),
    }
    unsafe {
        SetConsoleCtrlHandler(Some(console_ctrl), 1);
    }
}

/// No-op on Windows: detachment is configured at spawn time
/// (see [`configure_detached`]).
pub fn detach_current_process() {}

/// `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP`, plus
/// `CREATE_BREAKAWAY_FROM_JOB` unless the caller sits in a Job Object that
/// forbids breakaway: there that flag makes `CreateProcess` fail with
/// access denied, so the child is spawned inside the caller's job instead.
pub fn configure_detached(cmd: &mut std::process::Command) {
    let mut flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    if breakaway_allowed() {
        flags |= CREATE_BREAKAWAY_FROM_JOB;
    }
    cmd.creation_flags(flags);
}

/// True unless the current process is in a job without `BREAKAWAY_OK`.
fn breakaway_allowed() -> bool {
    unsafe {
        let mut in_job: BOOL = 0;
        if IsProcessInJob(GetCurrentProcess(), null_mut(), &mut in_job) == 0 || in_job == 0 {
            return true;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        // A null job handle queries the job of the calling process.
        if QueryInformationJobObject(
            null_mut(),
            JobObjectExtendedLimitInformation,
            &mut info as *mut _ as *mut core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            null_mut(),
        ) == 0
        {
            return false;
        }
        info.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_BREAKAWAY_OK != 0
    }
}

pub fn own_child(child: &std::process::Child) -> io::Result<OwnedChildGuard> {
    unsafe {
        let job = own(CreateJobObjectW(null(), null()))?;
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            raw(&job),
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        if AssignProcessToJobObject(raw(&job), child.as_raw_handle() as HANDLE) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedChildGuard { _job: job })
    }
}

/// Windows has no signal deaths: the exit code is the contract code
/// (`terminate(Force)` exits with 137 itself).
pub fn contract_exit_code(status: std::process::ExitStatus) -> i32 {
    status.code().unwrap_or(-1)
}
