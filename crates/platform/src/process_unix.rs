//! Unix process control built on `libc::{kill, setsid, signal}`, plus the
//! process table (`ps`) and the boot time (`sysctl` / `/proc/stat`).

use crate::process::{ProcInfo, StopKind};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

/// Guard returned by [`own_child`]; empty on Unix.
#[derive(Debug)]
pub struct OwnedChildGuard;

pub fn is_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    // kill(pid, 0) sends no signal; EPERM still means the PID exists.
    let rc = unsafe { libc::kill(pid, 0) };
    rc == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn send(pid: i32, sig: libc::c_int) -> io::Result<()> {
    if pid <= 0 {
        return Err(io::Error::from_raw_os_error(libc::ESRCH));
    }
    if unsafe { libc::kill(pid, sig) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn terminate(pid: i32, kind: StopKind) -> io::Result<()> {
    send(
        pid,
        match kind {
            StopKind::Graceful => libc::SIGTERM,
            StopKind::Force => libc::SIGKILL,
        },
    )
}

/// A process held by its pid and creation stamp (see `process.rs`): every
/// act first checks the pid still has that stamp. Unix has no process
/// handle, so this narrows the window between that check and the signal
/// (to the time between two system calls) but does not close it.
#[derive(Debug)]
pub struct ProcessHandle {
    pid: i32,
    /// The kernel's raw start value (macOS: µs since the epoch; Linux: the
    /// `starttime` ticks), compared on every act.
    start: u64,
}

impl ProcessHandle {
    /// `NotFound` when there is no such live process (a zombie counts as
    /// exited).
    pub fn open(pid: i32) -> io::Result<Self> {
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("process creation stamps are not available on this platform (pid {pid})"),
        ));
        #[allow(unreachable_code)]
        let start = start_raw(pid)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no process {pid}")))?;
        Ok(Self { pid, start })
    }

    pub fn pid(&self) -> i32 {
        self.pid
    }

    /// The kernel's own record of when the process started, as an opaque
    /// number: equal for the same process every time it is read, different
    /// for a later process with the same pid, unaffected by clock changes.
    /// The encoding is a contract between runtime versions (`state.json`
    /// `supervisor_created`, `docs/protocol/protocol.md`) and never changes
    /// without a new field name:
    /// - macOS: `pbi_start_tvsec * 1_000_000 + pbi_start_tvusec`
    ///   (`proc_pidinfo`, stamped once);
    /// - Linux: FNV-1a 64 (offset `0xcbf29ce484222325`, prime
    ///   `0x100000001b3`) over the trimmed text of
    ///   `/proc/sys/kernel/random/boot_id`, then the `starttime` ticks of
    ///   `/proc/<pid>/stat` as 8 little-endian bytes ([`stamp_of`]). An
    ///   unreadable boot id is an error: there is no stamp then.
    pub fn creation_stamp(&self) -> io::Result<u64> {
        stamp_from_start(self.start)
    }

    /// When the process was created, in wall-clock time (for display and
    /// rough comparisons only: on Linux it is derived from the boot time,
    /// which moves when the clock is stepped).
    pub fn creation_time(&self) -> io::Result<std::time::SystemTime> {
        start_time(self.pid).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "exited"))
    }

    /// The held process still runs: the pid is live with the same raw
    /// start value (Linux: raw ticks, unaffected by clock steps).
    fn running(&self) -> bool {
        start_raw(self.pid) == Some(self.start)
    }

    /// Wait up to `timeout` for the process to exit; `true` once it has.
    pub fn wait_exit(&self, timeout: std::time::Duration) -> io::Result<bool> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if !self.running() {
                return Ok(true);
            }
            if std::time::Instant::now() >= deadline {
                return Ok(false);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// SIGTERM / SIGKILL to the held process; a process that already exited
    /// (or whose pid now names another process) is `Ok` and gets nothing.
    /// The stamp is checked right before `kill`; see the type's docs for the
    /// window that remains.
    pub fn terminate(&self, kind: StopKind) -> io::Result<()> {
        if !self.running() {
            return Ok(());
        }
        match terminate(self.pid, kind) {
            Err(e) if e.raw_os_error() == Some(libc::ESRCH) => Ok(()),
            other => other,
        }
    }
}

/// `proc_bsdinfo` of live process `pid`; `None` when there is none or it is
/// a zombie.
#[cfg(target_os = "macos")]
fn bsdinfo(pid: i32) -> Option<libc::proc_bsdinfo> {
    // `SZOMB` from <sys/proc.h>; not exported by the libc crate.
    const SZOMB: u32 = 5;
    if pid <= 0 {
        return None;
    }
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: a writable proc_bsdinfo of the size passed.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            &mut info as *mut _ as *mut libc::c_void,
            size,
        )
    };
    (n == size && info.pbi_status != SZOMB).then_some(info)
}

/// The start time in µs since the epoch, as the kernel stamped it.
#[cfg(target_os = "macos")]
fn start_raw(pid: i32) -> Option<u64> {
    let info = bsdinfo(pid)?;
    Some(
        info.pbi_start_tvsec
            .saturating_mul(1_000_000)
            .saturating_add(info.pbi_start_tvusec),
    )
}

#[cfg(target_os = "macos")]
fn start_time(pid: i32) -> Option<std::time::SystemTime> {
    Some(std::time::UNIX_EPOCH + std::time::Duration::from_micros(start_raw(pid)?))
}

/// macOS: the stamp is the raw start in µs.
#[cfg(target_os = "macos")]
fn stamp_from_start(start: u64) -> io::Result<u64> {
    Ok(start)
}

/// The raw `starttime` ticks of live process `pid` (`None`: none, or a zombie).
#[cfg(target_os = "linux")]
fn start_raw(pid: i32) -> Option<u64> {
    if pid <= 0 {
        return None;
    }
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (state, ticks) = parse_stat_start(&stat)?;
    (state != 'Z' && state != 'X').then_some(ticks)
}

/// The raw ticks mixed with this boot's id ([`stamp_of`]), so equal only
/// for the same process: the ticks never change, and they restart at each
/// boot. No boot id: no stamp (never a hash of an empty id).
#[cfg(target_os = "linux")]
fn stamp_from_start(ticks: u64) -> io::Result<u64> {
    static BOOT_ID: OnceLock<Option<String>> = OnceLock::new();
    let boot = BOOT_ID.get_or_init(|| {
        std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .ok()
            .map(|b| b.trim().to_string())
            .filter(|b| !b.is_empty())
    });
    match boot {
        Some(boot) => Ok(stamp_of(boot, ticks)),
        None => Err(io::Error::other(
            "the boot id (/proc/sys/kernel/random/boot_id) cannot be read, so there is no creation stamp",
        )),
    }
}

/// The Linux stamp encoding (pinned, see [`ProcessHandle::creation_stamp`]):
/// FNV-1a 64 over the trimmed boot id text, then the ticks as 8
/// little-endian bytes.
#[cfg(any(target_os = "linux", test))]
fn stamp_of(boot_id: &str, ticks: u64) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in boot_id.bytes().chain(ticks.to_le_bytes()) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Wall-clock creation time: the boot time plus the start ticks (moves
/// with the boot time when the clock is stepped; display only).
#[cfg(target_os = "linux")]
fn start_time(pid: i32) -> Option<std::time::SystemTime> {
    let ticks = start_raw(pid)?;
    // SAFETY: sysconf has no preconditions.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let hz = u64::try_from(hz).ok().filter(|h| *h > 0)?;
    let boot_ms = boot_time_ms().ok()?;
    Some(
        std::time::UNIX_EPOCH
            + std::time::Duration::from_millis(boot_ms)
            + std::time::Duration::from_nanos(ticks.saturating_mul(1_000_000_000) / hz),
    )
}

/// The state letter and field 22 (`starttime`) of `/proc/<pid>/stat` text,
/// after the `comm` field (which may hold spaces and parentheses).
#[cfg(any(target_os = "linux", test))]
fn parse_stat_start(stat: &str) -> Option<(char, u64)> {
    let (_, rest) = stat.rsplit_once(')')?;
    let mut fields = rest.split_whitespace();
    let state = fields.next()?.chars().next()?;
    // After the state (field 3), starttime is field 22: 18 fields further.
    let ticks = fields.nth(18)?.parse().ok()?;
    Some((state, ticks))
}

/// Not wired up for this Unix: no process is ever found.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn start_raw(_pid: i32) -> Option<u64> {
    None
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn stamp_from_start(_start: u64) -> io::Result<u64> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "process creation stamps are not available on this platform",
    ))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn start_time(_pid: i32) -> Option<std::time::SystemTime> {
    None
}

pub fn suspend(pid: i32) -> io::Result<()> {
    send(pid, libc::SIGSTOP)
}

pub fn resume(pid: i32) -> io::Result<()> {
    send(pid, libc::SIGCONT)
}

/// Whether `pid` is stopped by a signal (e.g. after [`suspend`], SIGSTOP).
#[cfg(target_os = "macos")]
pub fn is_suspended(pid: i32) -> io::Result<bool> {
    // `SSTOP` from <sys/proc.h>; not exported by the libc crate.
    const SSTOP: u32 = 4;
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            &mut info as *mut _ as *mut libc::c_void,
            size,
        )
    };
    Ok(n == size && info.pbi_status == SSTOP)
}

/// Whether `pid` is stopped by a signal (e.g. after [`suspend`], SIGSTOP).
#[cfg(not(target_os = "macos"))]
pub fn is_suspended(pid: i32) -> io::Result<bool> {
    // /proc/<pid>/stat: "pid (comm) S ..."; comm may contain spaces/parens.
    Ok(std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|s| {
            s.rsplit_once(')')
                .and_then(|(_, rest)| rest.trim_start().chars().next())
        })
        .is_some_and(|c| c == 'T' || c == 't'))
}

/// Which of `pids` are stopped ([`is_suspended`]).
pub fn suspended_among(pids: &[i32]) -> io::Result<Vec<i32>> {
    let mut suspended = Vec::new();
    for pid in pids {
        if *pid > 0 && is_suspended(*pid)? {
            suspended.push(*pid);
        }
    }
    Ok(suspended)
}

static STOP_FLAG: OnceLock<&'static AtomicBool> = OnceLock::new();

extern "C" fn handle_stop_signal(_sig: libc::c_int) {
    // OnceLock::get is a lock-free atomic load once initialised.
    if let Some(flag) = STOP_FLAG.get() {
        flag.store(true, Ordering::SeqCst);
    }
}

pub fn install_stop_handler(flag: &'static AtomicBool) {
    let _ = STOP_FLAG.set(flag);
    unsafe {
        let handler = handle_stop_signal as extern "C" fn(libc::c_int);
        libc::signal(libc::SIGTERM, handler as libc::sighandler_t);
        libc::signal(libc::SIGINT, handler as libc::sighandler_t);
    }
}

pub fn detach_current_process() {
    unsafe {
        libc::setsid();
    }
}

/// Let other programs go first: for work that nobody waits for.
pub fn lower_priority() {
    // SAFETY: plain syscall about this process. (The type of the first argument
    // differs between systems.)
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS as _, 0, 10);
    }
}

/// No-op on Unix (the child calls [`detach_current_process`]). On Windows
/// this also suppresses the child's console window.
pub fn configure_detached(_cmd: &mut std::process::Command) {}

/// Start `cmd` holding none of this process's descriptors but its stdio:
/// in the child, between fork and exec, every fd above 2 is marked
/// close-on-exec.
///
/// macOS has no `SOCK_CLOEXEC` / `pipe2`: std and mio make a socket or a
/// pipe close-on-exec with a second call after creating it, so a spawn on
/// another thread in between hands the descriptor to the child (a
/// listener then stays bound, and accepts, until that child exits; a
/// long-lived one keeps the port). Linux creates every descriptor
/// close-on-exec atomically: a no-op there, which keeps std's
/// `posix_spawn` path.
#[cfg(target_os = "macos")]
pub fn no_inherited_fds(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    // Everything the child uses is made before the fork: there only
    // async-signal-safe system calls run (`proc_pidinfo` is the
    // `proc_info` system call, `fcntl`), nothing allocates.
    // SAFETY: `getdtablesize` has no preconditions.
    let table = unsafe { libc::getdtablesize() }.max(3);
    let mut fds: Vec<libc::proc_fdinfo> = Vec::with_capacity(table as usize);
    let bytes = (fds.capacity() * std::mem::size_of::<libc::proc_fdinfo>())
        .min(libc::c_int::MAX as usize) as libc::c_int;
    // SAFETY: the closure makes only async-signal-safe system calls and
    // writes only into the buffer made above.
    unsafe {
        cmd.pre_exec(move || {
            let n = libc::proc_pidinfo(
                libc::getpid(),
                libc::PROC_PIDLISTFDS,
                0,
                fds.as_mut_ptr().cast(),
                bytes,
            );
            if n > 0 {
                let count = n as usize / std::mem::size_of::<libc::proc_fdinfo>();
                for i in 0..count.min(fds.capacity()) {
                    mark_cloexec((*fds.as_ptr().add(i)).proc_fd);
                }
            } else {
                // The list could not be read: every slot of the table.
                for fd in 3..table {
                    mark_cloexec(fd);
                }
            }
            Ok(())
        });
    }
}

/// See the macOS version: a no-op where descriptors are created
/// close-on-exec atomically.
#[cfg(not(target_os = "macos"))]
pub fn no_inherited_fds(_cmd: &mut std::process::Command) {}

#[cfg(target_os = "macos")]
fn mark_cloexec(fd: libc::c_int) {
    if fd <= 2 {
        return;
    }
    // SAFETY: `fcntl` on a descriptor number; a closed one fails harmlessly.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        if flags != -1 && flags & libc::FD_CLOEXEC == 0 {
            libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
        }
    }
}

pub fn own_child(_child: &std::process::Child) -> io::Result<OwnedChildGuard> {
    Ok(OwnedChildGuard)
}

pub fn contract_exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    match status.signal() {
        Some(sig) => 128 + sig,
        None => status.code().unwrap_or(-1),
    }
}

/// The host's live processes (zombies left out), from
/// `ps -A -ww -o pid=,ppid=,stat=,command=`. Processes that exit during the
/// scan are simply absent.
pub fn list_processes() -> io::Result<Vec<ProcInfo>> {
    let out = std::process::Command::new("ps")
        .args(["-A", "-ww", "-o", "pid=,ppid=,stat=,command="])
        .stdin(std::process::Stdio::null())
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "ps failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let mut procs = parse_ps(&String::from_utf8_lossy(&out.stdout));
    for p in &mut procs {
        p.exe = exe_of(p.pid);
    }
    Ok(procs)
}

/// `ps -o pid=,ppid=,stat=,command=` lines; zombies (`Z…`) and lines that
/// do not parse are left out. `exe` is left empty.
fn parse_ps(text: &str) -> Vec<ProcInfo> {
    text.lines()
        .filter_map(|line| {
            let mut rest = line.trim_start();
            let mut field = || {
                let end = rest.find(char::is_whitespace)?;
                let (f, r) = rest.split_at(end);
                rest = r.trim_start();
                Some(f)
            };
            let pid = field()?.parse().ok()?;
            let ppid = field()?.parse().ok()?;
            let stat = field()?;
            (!stat.starts_with('Z')).then(|| ProcInfo {
                pid,
                ppid,
                exe: PathBuf::new(),
                cmdline: Some(rest.trim_end().to_string()),
            })
        })
        .collect()
}

/// Executable path of `pid` (`proc_pidpath`); empty if it cannot be read.
#[cfg(target_os = "macos")]
fn exe_of(pid: u32) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    let Ok(pid) = libc::c_int::try_from(pid) else {
        return PathBuf::new();
    };
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `buf` is writable for the length passed.
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return PathBuf::new();
    }
    buf.truncate(n as usize);
    PathBuf::from(std::ffi::OsStr::from_bytes(&buf))
}

/// Executable path of `pid` (`/proc/<pid>/exe`); empty if it cannot be read.
#[cfg(not(target_os = "macos"))]
fn exe_of(pid: u32) -> PathBuf {
    std::fs::read_link(format!("/proc/{pid}/exe")).unwrap_or_default()
}

/// Host boot time in milliseconds since the Unix epoch (`kern.boottime`).
#[cfg(target_os = "macos")]
pub fn boot_time_ms() -> io::Result<u64> {
    let mut tv = libc::timeval {
        tv_sec: 0,
        tv_usec: 0,
    };
    let mut len = std::mem::size_of::<libc::timeval>();
    // SAFETY: `tv`/`len` describe a writable timeval-sized buffer.
    let rc = unsafe {
        libc::sysctlbyname(
            c"kern.boottime".as_ptr(),
            (&mut tv as *mut libc::timeval).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    if tv.tv_sec <= 0 {
        return Err(io::Error::other("kern.boottime is not set"));
    }
    Ok(tv.tv_sec as u64 * 1000 + tv.tv_usec.max(0) as u64 / 1000)
}

/// Host boot time in milliseconds since the Unix epoch (`btime` in
/// `/proc/stat`).
#[cfg(target_os = "linux")]
pub fn boot_time_ms() -> io::Result<u64> {
    parse_btime(&std::fs::read_to_string("/proc/stat")?)
        .ok_or_else(|| io::Error::other("no btime line in /proc/stat"))
}

/// Host boot time (not wired up for this Unix).
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn boot_time_ms() -> io::Result<u64> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "the boot time is not available on this platform",
    ))
}

/// `btime <secs>` from `/proc/stat` text, in milliseconds.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_btime(stat: &str) -> Option<u64> {
    let secs: u64 = stat
        .lines()
        .find_map(|l| l.strip_prefix("btime "))?
        .trim()
        .parse()
        .ok()?;
    secs.checked_mul(1000)
}

/// Nothing to do on Unix: spawned tools never open a console window. On
/// Windows this sets `CREATE_NO_WINDOW`, replacing other creation flags; a
/// caller that also detaches uses [`configure_detached`] instead.
pub fn command_no_window(_cmd: &mut std::process::Command) {}

#[cfg(test)]
mod tests {

    #[test]
    fn stat_start_ticks_are_read_after_the_comm_field() {
        // comm with spaces and a parenthesis; state R; starttime = 4242.
        let stat =
            "123 (my (odd) prog) R 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 4242 23 24";
        assert_eq!(parse_stat_start(stat), Some(('R', 4242)));
        assert_eq!(parse_stat_start("no parens"), None);
        assert_eq!(parse_stat_start("1 (x) Z 1"), None);
    }

    /// P2: the Linux stamp is the raw ticks (with the boot id), so two
    /// reads of one process compare equal whatever the boot time reads;
    /// another start tick or another boot differs.
    /// Q1: the pinned encoding, as `protocol.md` states it, on fixed
    /// values (computed independently: FNV-1a 64 over the id text, then
    /// the ticks as 8 little-endian bytes).
    #[test]
    fn the_linux_stamp_encoding_is_pinned() {
        assert_eq!(stamp_of("", 0), 0xa8c7_f832_281a_39c5);
        assert_eq!(stamp_of("abc", 4242), 0x1cd7_a329_f12a_df49);
    }

    #[test]
    fn the_stamp_depends_on_the_ticks_and_the_boot_only() {
        let boot = "6f2b1c3e-0000-4000-8000-000000000001";
        assert_eq!(stamp_of(boot, 4242), stamp_of(boot, 4242));
        assert_ne!(stamp_of(boot, 4242), stamp_of(boot, 4243));
        assert_ne!(
            stamp_of(boot, 4242),
            stamp_of("6f2b1c3e-0000-4000-8000-000000000002", 4242)
        );
    }
    use super::*;

    #[test]
    fn parse_ps_skips_zombies_and_garbage() {
        let text = "  1     0 Ss   /sbin/launchd\n\
                    42     1 S+   /usr/bin/nanosb  __supervise  my box --x \n\
                    43    42 Z    (gvproxy)\n\
                    not a line\n\
                    44\n";
        let procs = parse_ps(text);
        assert_eq!(procs.len(), 2, "{procs:?}");
        assert_eq!(procs[0].pid, 1);
        assert_eq!(procs[0].ppid, 0);
        assert_eq!(procs[0].cmdline.as_deref(), Some("/sbin/launchd"));
        assert_eq!(procs[1].pid, 42);
        assert_eq!(
            procs[1].cmdline.as_deref(),
            Some("/usr/bin/nanosb  __supervise  my box --x")
        );
        assert!(procs.iter().all(|p| p.exe.as_os_str().is_empty()));
    }

    #[test]
    fn parse_btime_reads_the_line() {
        assert_eq!(
            parse_btime("cpu 1 2 3\nbtime 1700000000\nprocesses 9\n"),
            Some(1_700_000_000_000)
        );
        assert_eq!(parse_btime("cpu 1\n"), None);
        assert_eq!(parse_btime("btime x\n"), None);
    }

    #[test]
    fn exe_of_unknown_pid_is_empty() {
        assert!(exe_of(u32::MAX - 7).as_os_str().is_empty());
    }

    /// A socket of the parent that is not close-on-exec (what a macOS
    /// socket is between `socket` and `fcntl`, while another thread
    /// spawns): a child started with `no_inherited_fds` does not hold it,
    /// one started without does.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_spawned_child_holds_no_parent_socket() {
        use std::os::fd::AsRawFd;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let fd = listener.as_raw_fd();
        // SAFETY: flags of a descriptor this test owns.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            assert_ne!(flags, -1);
            assert_eq!(libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC), 0);
        }
        let held = |guard: bool| {
            let mut cmd = std::process::Command::new("/bin/sh");
            cmd.args([
                "-c",
                &format!("if [ -e /dev/fd/{fd} ]; then echo held; else echo none; fi"),
            ]);
            if guard {
                super::no_inherited_fds(&mut cmd);
            }
            let out = cmd.output().unwrap();
            assert!(out.status.success());
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        assert_eq!(held(true), "none", "fd {fd} was handed to the child");
        assert_eq!(held(false), "held", "the check sees an inherited fd");
        drop(listener);
    }
}
