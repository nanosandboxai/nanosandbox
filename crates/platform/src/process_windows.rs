//! Windows process control: named stop events, `TerminateProcess`,
//! `SuspendThread`/`NtResumeProcess` and kill-on-close Job Objects, plus
//! the process table (Toolhelp32) and the boot time (`GetTickCount64`).

use crate::process::{ProcInfo, StopKind, EXIT_KILLED};
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{
    GetLastError, SetHandleInformation, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS,
    ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, HANDLE,
    HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
};
use windows_sys::Win32::Foundation::{FILETIME, WAIT_OBJECT_0};
use windows_sys::Win32::System::Console::{
    GetStdHandle, SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_C_EVENT, STD_ERROR_HANDLE,
    STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
    JobObjectBasicAndIoAccountingInformation, JobObjectBasicProcessIdList,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentProcessId, GetProcessIdOfThread, GetProcessTimes,
    OpenEventW, OpenProcess, OpenThread, QueryFullProcessImageNameW, ResumeThread, SetEvent,
    SuspendThread, TerminateProcess, WaitForSingleObject, CREATE_BREAKAWAY_FROM_JOB,
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, DETACHED_PROCESS, EVENT_MODIFY_STATE, INFINITE,
    PROCESS_ACCESS_RIGHTS, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SUSPEND_RESUME, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, SYNCHRONIZATION_SYNCHRONIZE,
    THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME,
};

#[link(name = "ntdll")]
extern "system" {
    fn NtResumeProcess(process: HANDLE) -> i32;
}

/// Guard returned by [`own_child`]: owns a kill-on-close Job Object holding
/// the child, so dropping it (or the owner dying) kills the child tree.
#[derive(Debug)]
pub struct OwnedChildGuard {
    job: OwnedHandle,
}

impl OwnedChildGuard {
    /// The CPU time all processes of the job used so far (100 ns) and the bytes
    /// they read and wrote, as one number that grows, and the memory committed by
    /// those that run.
    pub fn usage(&self) -> io::Result<(u64, u64)> {
        let query = |class, to: *mut core::ffi::c_void, size: usize| {
            // SAFETY: the job is held; the buffer is of the size given.
            let ok = unsafe {
                QueryInformationJobObject(
                    raw(&self.job),
                    class,
                    to,
                    size as u32,
                    std::ptr::null_mut(),
                )
            };
            match ok {
                0 => Err(io::Error::last_os_error()),
                _ => Ok(()),
            }
        };
        // SAFETY: plain data; all-zero is a valid value.
        let mut used: JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        query(
            JobObjectBasicAndIoAccountingInformation,
            (&mut used as *mut JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION).cast(),
            std::mem::size_of_val(&used),
        )?;
        // SAFETY: as above.
        let mut ids: JobPids = unsafe { std::mem::zeroed() };
        query(
            JobObjectBasicProcessIdList,
            (&mut ids as *mut JobPids).cast(),
            std::mem::size_of_val(&ids),
        )?;
        let n = (ids.listed as usize).min(ids.pids.len());
        let memory = ids.pids[..n].iter().filter_map(|pid| {
            let handle = open_process(*pid as i32, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
            // SAFETY: plain data; all-zero is a valid value.
            let mut memory: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
            let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            // SAFETY: the handle is held; the buffer is of the size given.
            let ok = unsafe { K32GetProcessMemoryInfo(raw(&handle), &mut memory, size) };
            (ok != 0).then_some(memory.PagefileUsage as u64)
        });
        let times = used.BasicInfo;
        let cpu = (times.TotalUserTime.wrapping_add(times.TotalKernelTime) as u64)
            .wrapping_add(used.IoInfo.ReadTransferCount)
            .wrapping_add(used.IoInfo.WriteTransferCount);
        Ok((cpu, memory.sum()))
    }
}

/// `JOBOBJECT_BASIC_PROCESS_ID_LIST` with room for more than one.
#[repr(C)]
struct JobPids {
    assigned: u32,
    listed: u32,
    pids: [usize; 256],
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

/// How long a forced stop waits for the process to finish exiting.
const FORCE_EXIT_WAIT_MS: u32 = 5_000;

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
            let h = open_process(pid, PROCESS_TERMINATE | PROCESS_SYNCHRONIZE)?;
            if unsafe { TerminateProcess(raw(&h), EXIT_KILLED as u32) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // TerminateProcess only starts the termination; wait (bounded)
            // until the process is gone, so the caller acts on a dead process
            // as after SIGKILL is delivered.
            unsafe { WaitForSingleObject(raw(&h), FORCE_EXIT_WAIT_MS) };
            Ok(())
        }
    }
}

/// A process held by a handle (see `process.rs`): its pid cannot be reused
/// while this is open.
#[derive(Debug)]
pub struct ProcessHandle {
    pid: i32,
    h: OwnedHandle,
}

impl ProcessHandle {
    /// Open `pid` for query, wait and terminate. `NotFound` when there is no
    /// such process, or it has exited.
    pub fn open(pid: i32) -> io::Result<Self> {
        let h = open_process(
            pid,
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE,
        )
        .map_err(|e| {
            // OpenProcess on a pid nobody has: ERROR_INVALID_PARAMETER.
            if e.raw_os_error() == Some(87) {
                io::Error::new(io::ErrorKind::NotFound, format!("no process {pid}"))
            } else {
                e
            }
        })?;
        // One that has exited can be opened as long as anybody holds it, such as
        // the process that started it.
        // SAFETY: a valid process handle opened with SYNCHRONIZE.
        if unsafe { WaitForSingleObject(raw(&h), 0) } == WAIT_OBJECT_0 {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("process {pid} has exited"),
            ));
        }
        Ok(Self { pid, h })
    }

    pub fn pid(&self) -> i32 {
        self.pid
    }

    /// The kernel's record of when the process was created, as an opaque
    /// number: the raw `GetProcessTimes` creation FILETIME (100 ns ticks
    /// since 1601-01-01 UTC) as `(dwHighDateTime << 32) | dwLowDateTime`.
    /// The encoding is a contract between runtime versions (`state.json`
    /// `supervisor_created`, `docs/protocol/protocol.md`) and never changes
    /// without a new field name.
    /// Stamped once at creation, so later clock changes never alter it:
    /// equal for the same process every time it is read, different for a
    /// later process with the same pid.
    pub fn creation_stamp(&self) -> io::Result<u64> {
        let created = self.times()?;
        Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }

    fn times(&self) -> io::Result<FILETIME> {
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: a valid process handle and four writable FILETIMEs.
        let ok = unsafe {
            GetProcessTimes(
                raw(&self.h),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(created)
    }

    /// When the process was created (`GetProcessTimes`), in wall-clock time.
    pub fn creation_time(&self) -> io::Result<std::time::SystemTime> {
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: a valid process handle and four writable FILETIMEs.
        let ok = unsafe {
            GetProcessTimes(
                raw(&self.h),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let ticks = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        // FILETIME: 100 ns since 1601-01-01; the Unix epoch is 11644473600 s later.
        const EPOCH_DIFF_TICKS: u64 = 11_644_473_600 * 10_000_000;
        let since_epoch = ticks
            .checked_sub(EPOCH_DIFF_TICKS)
            .ok_or_else(|| io::Error::other("creation time before 1970"))?;
        Ok(std::time::UNIX_EPOCH
            + std::time::Duration::from_secs(since_epoch / 10_000_000)
            + std::time::Duration::from_nanos((since_epoch % 10_000_000) * 100))
    }

    /// The CPU time (user and system) the process has used since it started.
    pub fn cpu_time(&self) -> io::Result<std::time::Duration> {
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: a valid process handle and four writable FILETIMEs.
        let ok = unsafe {
            GetProcessTimes(
                raw(&self.h),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
        // 100 ns each.
        let ticks = ticks(kernel).saturating_add(ticks(user));
        Ok(std::time::Duration::from_nanos(ticks.saturating_mul(100)))
    }

    /// Wait up to `timeout` for the process to exit; `true` once it has.
    pub fn wait_exit(&self, timeout: std::time::Duration) -> io::Result<bool> {
        let ms = timeout.as_millis().min(u128::from(INFINITE - 1)) as u32;
        // SAFETY: a valid process handle opened with SYNCHRONIZE.
        match unsafe { WaitForSingleObject(raw(&self.h), ms) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(io::Error::last_os_error()),
        }
    }

    /// Stop the held process: its stop event (graceful; `NotFound` when it
    /// installed no stop handler; the event is named by the pid, which the
    /// open handle keeps from being reused) or `TerminateProcess` on the
    /// handle (force). A process that already exited is `Ok`.
    pub fn terminate(&self, kind: StopKind) -> io::Result<()> {
        if self.wait_exit(std::time::Duration::ZERO)? {
            return Ok(());
        }
        match kind {
            StopKind::Graceful => terminate(self.pid, StopKind::Graceful),
            StopKind::Force => {
                // SAFETY: a valid handle opened with PROCESS_TERMINATE.
                if unsafe { TerminateProcess(raw(&self.h), EXIT_KILLED as u32) } == 0 {
                    if self.wait_exit(std::time::Duration::ZERO)? {
                        return Ok(());
                    }
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            }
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

/// How long [`suspend`] waits for the threads to stand still.
const SUSPEND_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Suspend every thread of `pid`, each once: one [`resume`] is enough, however
/// often this was called.
///
/// Not `NtSuspendProcess`: it goes through the threads once, and one that a
/// thread is just creating (a process that starts, a thread pool that grows) can
/// come after that and runs on. So the threads are looked at until all stand
/// still. One that is in the kernel only does so on its way out of there; if that
/// takes longer than [`SUSPEND_WAIT`], that it will is enough.
///
/// `Err`: the process goes on as before, a pause that was there before included.
pub fn suspend(pid: i32) -> io::Result<()> {
    // Held, so the pid stays this process's.
    let _process = open_process(pid, PROCESS_SUSPEND_RESUME)?;
    let until = std::time::Instant::now() + SUSPEND_WAIT;
    // The threads that were suspended here.
    let mut ours: Vec<OwnedHandle> = Vec::new();
    let undone = |ours: &[OwnedHandle], e: io::Error| {
        for thread in ours {
            // SAFETY: a valid thread handle.
            unsafe { ResumeThread(raw(thread)) };
        }
        e
    };
    loop {
        let threads = threads_of(&[pid]).map_err(|e| undone(&ours, e))?;
        let threads = threads.into_iter().next().map(|(_, threads)| threads);
        let Some(threads) = threads.filter(|t| !t.is_empty()) else {
            let gone = format!("process {pid} has ended");
            return Err(io::Error::new(io::ErrorKind::NotFound, gone));
        };
        let before = ours.len();
        let (mut still, mut failed) = (true, None);
        for (tid, _) in threads.iter().filter(|(_, suspended)| !suspended) {
            still = false;
            match suspend_thread(pid, *tid) {
                Ok(thread) => ours.extend(thread),
                // One that is ending can't be suspended, and is gone in a moment.
                Err(e) => failed = Some(e),
            }
        }
        if still {
            return Ok(());
        }
        if std::time::Instant::now() >= until {
            let why = match failed {
                Some(e) => e,
                None if ours.len() == before => return Ok(()),
                None => io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("process {pid} starts threads faster than they can be suspended"),
                ),
            };
            return Err(undone(&ours, why));
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// Suspend the thread `tid` of `pid`, which is returned; `None` when it was
/// suspended already, or has ended.
fn suspend_thread(pid: i32, tid: u32) -> io::Result<Option<OwnedHandle>> {
    let access = THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION;
    // SAFETY: no pointers; the handle is owned below.
    let thread = match own(unsafe { OpenThread(access, 0, tid) }) {
        Ok(thread) => thread,
        Err(e) if e.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => return Ok(None),
        Err(e) => return Err(e),
    };
    // SAFETY: a valid thread handle, here and below.
    if unsafe { GetProcessIdOfThread(raw(&thread)) } != pid as u32 {
        return Ok(None);
    }
    match unsafe { SuspendThread(raw(&thread)) } {
        u32::MAX => Err(io::Error::last_os_error()),
        0 => Ok(Some(thread)),
        _ => {
            // It was, and has not come to stand still yet: once is enough.
            unsafe { ResumeThread(raw(&thread)) };
            Ok(None)
        }
    }
}

pub fn resume(pid: i32) -> io::Result<()> {
    nt_call(pid, NtResumeProcess, "NtResumeProcess")
}

/// Whether `pid` is suspended (e.g. after [`suspend`]): it has threads and every
/// one of them is waiting with the `Suspended` wait reason, read from
/// `NtQuerySystemInformation(SystemProcessInformation)`.
/// A pid with no such process is not suspended.
pub fn is_suspended(pid: i32) -> io::Result<bool> {
    Ok(suspended_among(&[pid])?.contains(&pid))
}

/// Which of `pids` are suspended ([`is_suspended`]), from one snapshot of
/// the process table.
pub fn suspended_among(pids: &[i32]) -> io::Result<Vec<i32>> {
    let all = |threads: &[(u32, bool)]| !threads.is_empty() && threads.iter().all(|(_, s)| *s);
    let mut found = threads_of(pids)?;
    found.retain(|(_, threads)| all(threads));
    Ok(found.into_iter().map(|(pid, _)| pid).collect())
}

/// The ids of a process's threads, and whether each stands still suspended.
type Threads = Vec<(u32, bool)>;

/// The threads of those of `pids` that are there, from one snapshot of the process
/// table. Threads that have ended are left out.
fn threads_of(pids: &[i32]) -> io::Result<Vec<(i32, Threads)>> {
    if !pids.iter().any(|p| *p > 0) {
        return Ok(Vec::new());
    }
    let mut found = Vec::new();
    let buf = system_process_information()?;
    let bytes = buf.len() * 8;
    let base = buf.as_ptr() as *const u8;
    let read_u32 = |off: usize| -> io::Result<u32> {
        if off + 4 > bytes {
            return Err(io::Error::other("SystemProcessInformation truncated"));
        }
        Ok(unsafe { std::ptr::read_unaligned(base.add(off) as *const u32) })
    };
    let read_usize = |off: usize| -> io::Result<usize> {
        if off + 8 > bytes {
            return Err(io::Error::other("SystemProcessInformation truncated"));
        }
        Ok(unsafe { std::ptr::read_unaligned(base.add(off) as *const usize) })
    };
    let mut off = 0usize;
    loop {
        let next = read_u32(off + SPI_NEXT_ENTRY_OFFSET)? as usize;
        let pid = read_usize(off + SPI_UNIQUE_PROCESS_ID)? as i32;
        if pid > 0 && pids.contains(&pid) {
            let mut threads = Vec::new();
            for i in 0..read_u32(off + SPI_NUMBER_OF_THREADS)? as usize {
                let t = off + SPI_SIZE + i * STI_SIZE;
                let state = read_u32(t + STI_THREAD_STATE)?;
                if state == THREAD_STATE_TERMINATED {
                    continue;
                }
                let suspended = state == THREAD_STATE_WAITING
                    && read_u32(t + STI_WAIT_REASON)? == WAIT_REASON_SUSPENDED;
                threads.push((read_usize(t + STI_UNIQUE_THREAD_ID)? as u32, suspended));
            }
            found.push((pid, threads));
        }
        if next == 0 {
            return Ok(found);
        }
        off += next;
    }
}

// x64 layouts of SYSTEM_PROCESS_INFORMATION / SYSTEM_THREAD_INFORMATION
// (winternl.h / ntexapi.h); the thread array follows each process entry.
const SYSTEM_PROCESS_INFORMATION_CLASS: u32 = 5;
const SPI_NEXT_ENTRY_OFFSET: usize = 0x00;
const SPI_NUMBER_OF_THREADS: usize = 0x04;
const SPI_UNIQUE_PROCESS_ID: usize = 0x50;
const SPI_SIZE: usize = 0x100;
const STI_UNIQUE_THREAD_ID: usize = 0x30;
const STI_THREAD_STATE: usize = 0x44;
const STI_WAIT_REASON: usize = 0x48;
const STI_SIZE: usize = 0x50;
/// `KTHREAD_STATE::Terminated`.
const THREAD_STATE_TERMINATED: u32 = 4;
/// `KTHREAD_STATE::Waiting`.
const THREAD_STATE_WAITING: u32 = 5;
/// `KWAIT_REASON::Suspended`.
const WAIT_REASON_SUSPENDED: u32 = 5;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

#[link(name = "ntdll")]
extern "system" {
    fn NtQuerySystemInformation(class: u32, info: *mut u8, len: u32, ret_len: *mut u32) -> i32;
}

/// The `SystemProcessInformation` snapshot, in an 8-byte aligned buffer.
fn system_process_information() -> io::Result<Vec<u64>> {
    let mut words = 64 * 1024;
    loop {
        let mut buf = vec![0u64; words];
        let mut needed = 0u32;
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PROCESS_INFORMATION_CLASS,
                buf.as_mut_ptr() as *mut u8,
                (words * 8) as u32,
                &mut needed,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH && words < 64 * 1024 * 1024 {
            // Processes can appear between calls: leave headroom.
            words = (needed as usize / 8 + 1).max(words) * 2;
            continue;
        }
        if status < 0 {
            return Err(io::Error::other(format!(
                "NtQuerySystemInformation failed: NTSTATUS {:#010x}",
                status as u32
            )));
        }
        return Ok(buf);
    }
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

/// Creates the manual-reset stop event `Local\nanosb-stop-<pid>`.
///
/// The event is not squattable: its protected DACL grants only the current
/// token user (`SYNCHRONIZE | EVENT_MODIFY_STATE`), and if an object with the
/// name already exists — someone created it first, possibly with their own
/// DACL — this fails with `AlreadyExists` instead of adopting it.
///
/// `Local\` names are per logon session. Stopping from another session uses
/// the supervisor's control-pipe `stop` message (named pipes are global, with
/// their own per-user DACL and server identity check); this event is the
/// same-session fallback behind [`terminate`] with [`StopKind::Graceful`].
fn create_stop_event(pid: u32) -> io::Result<OwnedHandle> {
    let security = crate::local_windows::UserOnlySecurity::with_access(
        SYNCHRONIZATION_SYNCHRONIZE | EVENT_MODIFY_STATE,
    )?;
    let sa = security.attributes();
    let name = stop_event_name(pid);
    // Manual reset: stays signalled, so a stop is never missed.
    let h = unsafe { CreateEventW(&sa, 1, 0, name.as_ptr()) };
    let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let event = own(h)?;
    if already {
        drop(event);
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(r"stop event Local\nanosb-stop-{pid} already exists (squatted?); not using it"),
        ));
    }
    Ok(event)
}

/// Creates the stop event for this process (see [`create_stop_event`]; a later
/// [`terminate`] with [`StopKind::Graceful`] signals it), watches it on a
/// background thread, and installs a Ctrl-C / Ctrl-Break handler. Only the
/// first call has effect.
pub fn install_stop_handler(flag: &'static AtomicBool) {
    if STOP_FLAG.set(flag).is_err() {
        return;
    }
    match create_stop_event(unsafe { GetCurrentProcessId() }) {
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

/// Let other programs go first: for work that nobody waits for.
pub fn lower_priority() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, SetPriorityClass, BELOW_NORMAL_PRIORITY_CLASS,
    };
    // SAFETY: about this process only.
    unsafe {
        SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS);
    }
}

/// `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW`, plus
/// `CREATE_BREAKAWAY_FROM_JOB` unless the caller sits in a Job Object that
/// forbids breakaway: there that flag makes `CreateProcess` fail with
/// access denied, so the child is spawned inside the caller's job instead.
///
/// Also stops the caller's own standard handles from being inherited.
/// `std::process::Command` spawns with handle inheritance on, so a detached
/// child would otherwise keep the caller's stdout pipe open for its whole
/// life, and whoever reads that pipe (a shell capturing `nanosb run -d`, an
/// SDK) would block until the sandbox ends, as `setsid` plus redirected
/// stdio prevent on Unix. Children spawned with `Stdio::inherit` are not
/// affected: std hands them inheritable duplicates.
///
/// This is the combined path for a GUI that spawns a detached child: the
/// child never gets a console window. (`DETACHED_PROCESS` alone already
/// gives it none, and Windows ignores `CREATE_NO_WINDOW` next to it; the
/// flag is set so the "no console" promise does not rest on that.) Do not
/// call [`command_no_window`] as well: it would replace these flags.
pub fn configure_detached(cmd: &mut std::process::Command) {
    stop_inheriting_std_handles();
    let mut flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW;
    if breakaway_allowed() {
        flags |= CREATE_BREAKAWAY_FROM_JOB;
    }
    cmd.creation_flags(flags);
}

/// Clears `HANDLE_FLAG_INHERIT` on this process's stdin, stdout and stderr.
fn stop_inheriting_std_handles() {
    for id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: GetStdHandle has no preconditions; SetHandleInformation
        // only changes a flag on a handle this process owns.
        unsafe {
            let h = GetStdHandle(id);
            if !h.is_null() && h != INVALID_HANDLE_VALUE {
                SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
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
        Ok(OwnedChildGuard { job })
    }
}

/// Windows has no signal deaths: the exit code is the contract code
/// (`terminate(Force)` exits with 137 itself).
pub fn contract_exit_code(status: std::process::ExitStatus) -> i32 {
    status.code().unwrap_or(-1)
}

/// The host's processes from one Toolhelp32 snapshot (a consistent view: a
/// process that exits meanwhile is either listed or absent, never an
/// error). `exe` is the full image path when the process can be opened
/// (`PROCESS_QUERY_LIMITED_INFORMATION`), else the bare image name.
pub fn list_processes() -> io::Result<Vec<ProcInfo>> {
    // SAFETY: plain call; the result is checked before use.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let snap = own(snap)?;
    // SAFETY: PROCESSENTRY32W is plain data; all-zero is a valid value.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut path_buf = vec![0u16; 32 * 1024];
    let mut procs = Vec::new();
    // SAFETY: valid snapshot handle and a sized entry.
    let mut ok = unsafe { Process32FirstW(raw(&snap), &mut entry) };
    while ok != 0 {
        let name_len = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        let name = OsString::from_wide(&entry.szExeFile[..name_len]);
        let pid = entry.th32ProcessID;
        procs.push(ProcInfo {
            pid,
            ppid: entry.th32ParentProcessID,
            exe: image_path(pid, &mut path_buf).unwrap_or_else(|| PathBuf::from(name)),
            cmdline: None,
        });
        // SAFETY: as above.
        ok = unsafe { Process32NextW(raw(&snap), &mut entry) };
    }
    let err = unsafe { GetLastError() };
    if err != ERROR_NO_MORE_FILES {
        return Err(io::Error::from_raw_os_error(err as i32));
    }
    Ok(procs)
}

/// Full Win32 path of `pid`'s image, or `None` if the process cannot be
/// opened (exited, protected, or another user's).
fn image_path(pid: u32, buf: &mut [u16]) -> Option<PathBuf> {
    if pid == 0 {
        return None; // the idle process
    }
    let h = own(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) }).ok()?;
    let mut len = buf.len() as u32;
    // SAFETY: `buf` is writable for `len` u16s; `len` is updated in place.
    let ok = unsafe {
        QueryFullProcessImageNameW(raw(&h), PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len)
    };
    (ok != 0).then(|| PathBuf::from(OsString::from_wide(&buf[..len as usize])))
}

/// Host boot time in milliseconds since the Unix epoch: now minus
/// `GetTickCount64` (milliseconds since boot, sleep included).
pub fn boot_time_ms() -> io::Result<u64> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| io::Error::other(format!("system clock before 1970: {e}")))?
        .as_millis() as u64;
    // SAFETY: no preconditions.
    let up = unsafe { GetTickCount64() };
    now.checked_sub(up)
        .ok_or_else(|| io::Error::other("uptime is longer than the system clock"))
}

/// Starts `cmd` without a console window (`CREATE_NO_WINDOW`), so a GUI
/// app's `git` / `gh` call shows no console flash.
///
/// This **sets** the creation flags, replacing any set earlier. A caller
/// that also detaches the child must use [`configure_detached`] instead
/// (it includes `CREATE_NO_WINDOW`), not both.
pub fn command_no_window(cmd: &mut std::process::Command) {
    cmd.creation_flags(CREATE_NO_WINDOW);
}

/// No-op on Windows: std creates every handle non-inheritable, so a child
/// gets only the stdio handles it is given (see the Unix version).
pub fn no_inherited_fds(_cmd: &mut std::process::Command) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
        SE_KERNEL_OBJECT,
    };
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};

    /// A pid-shaped number no live process uses, unique per test.
    fn fake_pid() -> u32 {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        // Positive as i32 (terminate rejects pid <= 0); far above real pids.
        0x7000_0000
            | ((std::process::id() << 8) & 0x0FFF_FF00)
            | (NEXT.fetch_add(1, Ordering::SeqCst) & 0xFF)
    }

    fn dacl_sddl(h: &OwnedHandle) -> String {
        unsafe {
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            let rc = GetSecurityInfo(
                raw(h),
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut sd,
            );
            assert_eq!(rc, 0, "GetSecurityInfo");
            let mut s: *mut u16 = null_mut();
            let ok = ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut s,
                null_mut(),
            );
            assert_ne!(
                ok, 0,
                "ConvertSecurityDescriptorToStringSecurityDescriptorW"
            );
            let len = (0..).take_while(|&i| *s.add(i) != 0).count();
            let out = String::from_utf16_lossy(std::slice::from_raw_parts(s, len));
            LocalFree(s as _);
            LocalFree(sd as _);
            out
        }
    }

    const DETACH_ENV: &str = "NANOSB_TEST_DETACH_CHILD";

    /// Child half of the next test: spawns a long-lived detached process
    /// (stdio all null) and exits at once, printing its pid.
    #[test]
    fn detach_helper_child() {
        if std::env::var_os(DETACH_ENV).is_none() {
            return;
        }
        let mut cmd = std::process::Command::new("ping.exe");
        cmd.args(["-n", "120", "127.0.0.1"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        configure_detached(&mut cmd);
        let child = cmd.spawn().expect("spawn detached");
        println!("detached-pid={}", child.id());
        std::process::exit(0);
    }

    /// A shell capturing `nanosb run -d` reads the CLI's stdout to EOF; a
    /// detached supervisor that inherited that pipe kept it open for the
    /// sandbox's whole life.
    #[test]
    fn a_detached_child_does_not_hold_the_callers_stdout() {
        use std::time::{Duration, Instant};
        let start = Instant::now();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "process_windows::tests::detach_helper_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(DETACH_ENV, "1")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .output()
            .expect("run helper");
        let elapsed = start.elapsed();
        let text = String::from_utf8_lossy(&out.stdout);
        let pid: i32 = text
            .lines()
            .find_map(|l| l.split("detached-pid=").nth(1))
            .unwrap_or_else(|| {
                panic!(
                    "no pid in helper output: {text} / stderr: {}",
                    String::from_utf8_lossy(&out.stderr)
                )
            })
            .trim()
            .parse()
            .unwrap();
        let alive = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid as u32) };
        let _ = terminate(pid, StopKind::Force);
        assert!(!alive.is_null(), "the detached child is running");
        unsafe { windows_sys::Win32::Foundation::CloseHandle(alive) };
        assert!(
            elapsed < Duration::from_secs(30),
            "reading the caller's stdout blocked {elapsed:?}: the detached child held the pipe"
        );
    }

    #[test]
    fn stop_event_dacl_is_protected_and_user_only() {
        let ev = create_stop_event(fake_pid()).expect("create stop event");
        let sddl = dacl_sddl(&ev);
        // Protected DACL with exactly one ACE for the current user:
        // SYNCHRONIZE | EVENT_MODIFY_STATE.
        let sid = crate::sys::win_acl::user_sid_string().unwrap();
        assert!(sddl.starts_with("D:P"), "{sddl}");
        assert_eq!(
            crate::sys::tests::aces(&sddl),
            crate::sys::tests::canonical_aces(&format!("D:P(A;;0x100002;;;{sid})")),
            "{sddl}"
        );
    }

    #[test]
    fn stop_event_refuses_a_squatted_name() {
        let pid = fake_pid();
        let name = stop_event_name(pid);
        // A squatter creates the name first, with a default (permissive) DACL.
        let squat = own(unsafe { CreateEventW(null(), 1, 0, name.as_ptr()) }).unwrap();
        let err = create_stop_event(pid).expect_err("must not adopt a squatted event");
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{err}");
        drop(squat);
        // Once the name is free again it can be created normally.
        create_stop_event(pid).expect("create after squatter left");
    }

    #[test]
    fn graceful_terminate_signals_the_stop_event() {
        let pid = fake_pid();
        let ev = create_stop_event(pid).unwrap();
        terminate(pid as i32, StopKind::Graceful).expect("signal stop event");
        assert_eq!(
            unsafe { WaitForSingleObject(raw(&ev), 0) },
            0,
            "event signalled"
        );
    }
}
