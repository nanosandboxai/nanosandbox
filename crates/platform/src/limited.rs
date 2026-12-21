//! Running a program on data that someone else made (a sandbox's clone), who
//! may have made it so that the program never ends, takes all memory or
//! crashes: it runs in a process of its own, with limits.

use std::io::{self, Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What a program may use.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// All in all.
    pub time: Duration,
    /// Without using any CPU: it waits for what never comes.
    pub idle: Duration,
    /// Memory of its own, in bytes (files it maps don't count).
    pub memory: u64,
    /// What it prints, in bytes.
    pub output: u64,
    /// Whether what it prints up to there is enough: it is stopped then
    /// ([`Done::cut`]).
    pub cut_output: bool,
}

/// What came of it.
#[derive(Debug)]
pub struct Done {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// It had more to print.
    pub cut: bool,
}

/// Why it did not get to its end.
#[derive(Debug)]
pub enum Stopped {
    /// It could not be started or read.
    Failed(io::Error),
    Time,
    Idle,
    Memory,
    Output,
    /// It was killed by a signal or crashed.
    Crashed,
}

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Stopped::Failed(e) => write!(f, "it could not be started: {e}"),
            Stopped::Time => f.write_str("it took too long"),
            Stopped::Idle => f.write_str("it waited for something that never came"),
            Stopped::Memory => f.write_str("it needed too much memory"),
            Stopped::Output => f.write_str("it had too much to say"),
            Stopped::Crashed => f.write_str("it crashed"),
        }
    }
}

/// How much of stderr is kept.
const STDERR_MAX: u64 = 1 << 20;

/// Run `cmd` with `input` on its stdin, within `limits`. Whatever it started
/// is ended with it.
pub fn run(mut cmd: Command, input: Vec<u8>, limits: Limits) -> Result<Done, Stopped> {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(Stopped::Failed)?;
    // Windows: what it starts ends with this guard.
    let guard = crate::process::own_child(&child);
    let too_much = Arc::new(AtomicBool::new(false));
    if let Some(mut to) = child.stdin.take() {
        std::thread::spawn(move || to.write_all(&input));
    }
    let out = read(child.stdout.take(), limits.output, Some(too_much.clone()));
    let err = read(child.stderr.take(), STDERR_MAX, None);

    let ended = watch(&mut child, &limits, &too_much);
    end_group(&mut child);
    drop(guard);
    let (stdout, stderr) = (out.join(), err.join());
    let cut = too_much.load(Ordering::SeqCst);
    let status = match ended {
        Err(Stopped::Output) if limits.cut_output => ExitStatus::default(),
        ended => ended?,
    };
    if cut && !limits.cut_output {
        return Err(Stopped::Output);
    }
    if status.code().is_none() || crashed(status) {
        return Err(Stopped::Crashed);
    }
    Ok(Done {
        status,
        stdout: stdout.unwrap_or_default(),
        stderr: stderr.unwrap_or_default(),
        cut,
    })
}

/// Windows: an unhandled exception ends a process with its code.
fn crashed(status: ExitStatus) -> bool {
    cfg!(windows) && status.code().is_some_and(|c| (c as u32) >= 0xC000_0000)
}

fn watch(child: &mut Child, limits: &Limits, too_much: &AtomicBool) -> Result<ExitStatus, Stopped> {
    let start = Instant::now();
    let (mut cpu, mut worked) = (None, start);
    let mut nap = Duration::from_millis(2);
    loop {
        if let Some(status) = child.try_wait().map_err(Stopped::Failed)? {
            return Ok(status);
        }
        let now = Instant::now();
        if let Some(used) = usage(child) {
            if used.memory > limits.memory {
                return Err(Stopped::Memory);
            }
            if cpu != Some(used.cpu) {
                (cpu, worked) = (Some(used.cpu), now);
            }
        }
        if too_much.load(Ordering::SeqCst) {
            return Err(Stopped::Output);
        }
        if now.duration_since(start) > limits.time {
            return Err(Stopped::Time);
        }
        if now.duration_since(worked) > limits.idle {
            return Err(Stopped::Idle);
        }
        std::thread::sleep(nap);
        nap = (nap * 3 / 2).min(Duration::from_millis(40));
    }
}

/// Read `from` to its end, keeping `max` bytes; `over` says that there was more.
fn read(
    from: Option<impl Read + Send + 'static>,
    max: u64,
    over: Option<Arc<AtomicBool>>,
) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        let Some(mut from) = from else { return kept };
        let _ = from.by_ref().take(max).read_to_end(&mut kept);
        if from.read(&mut [0]).is_ok_and(|n| n > 0) {
            if let Some(over) = over {
                over.store(true, Ordering::SeqCst);
            }
        }
        // So that it does not block before it is stopped.
        let _ = io::copy(&mut from, &mut io::sink());
        kept
    })
}

#[cfg(unix)]
fn end_group(child: &mut Child) {
    // SAFETY: a plain call; the group is the child's own, and a group whose
    // leader ended keeps its number while any member lives.
    unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
    let _ = child.wait();
}

#[cfg(windows)]
fn end_group(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

struct Used {
    /// CPU time, in some unit that only grows.
    cpu: u64,
    memory: u64,
}

#[cfg(target_os = "macos")]
fn usage(child: &Child) -> Option<Used> {
    // SAFETY: plain data; all-zero is a valid value.
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    // SAFETY: the buffer is of the flavour asked for.
    let got = unsafe {
        libc::proc_pid_rusage(
            child.id() as i32,
            libc::RUSAGE_INFO_V2,
            (&mut info as *mut libc::rusage_info_v2).cast(),
        )
    };
    (got == 0).then(|| Used {
        cpu: info.ri_user_time.wrapping_add(info.ri_system_time),
        memory: info.ri_phys_footprint,
    })
}

#[cfg(target_os = "linux")]
fn usage(child: &Child) -> Option<Used> {
    let read = |file: &str| std::fs::read_to_string(format!("/proc/{}/{file}", child.id())).ok();
    let stat = read("stat")?;
    // After the name, which may have anything in it.
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    let cpu = fields.get(11)?.parse::<u64>().ok()? + fields.get(12)?.parse::<u64>().ok()?;
    let memory = read("status")?
        .lines()
        .filter(|l| {
            l.starts_with("RssAnon:") || l.starts_with("RssShmem:") || l.starts_with("VmSwap:")
        })
        .filter_map(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
        .sum::<u64>()
        * 1024;
    Some(Used { cpu, memory })
}

#[cfg(windows)]
fn usage(child: &Child) -> Option<Used> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetProcessTimes;
    let handle = child.as_raw_handle() as _;
    // SAFETY: plain data; all-zero is a valid value.
    let mut memory: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut ended, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: the child's own handle and writable buffers of the sizes given.
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            handle,
            &mut memory,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ) != 0
            && GetProcessTimes(handle, &mut created, &mut ended, &mut kernel, &mut user) != 0
    };
    let time = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    ok.then(|| Used {
        cpu: time(kernel).wrapping_add(time(user)),
        memory: memory.PagefileUsage as u64,
    })
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn usage(_: &Child) -> Option<Used> {
    None
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str, change: impl FnOnce(&mut Limits)) -> Result<Done, Stopped> {
        let mut limits = Limits {
            time: Duration::from_secs(20),
            idle: Duration::from_secs(10),
            memory: 1 << 30,
            output: 1 << 20,
            cut_output: false,
        };
        change(&mut limits);
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        run(cmd, b"in".to_vec(), limits)
    }

    #[test]
    fn it_runs_and_answers() {
        let done = sh("cat; echo err >&2; exit 3", |_| {}).unwrap();
        assert_eq!(done.status.code(), Some(3));
        assert_eq!((&*done.stdout, &*done.stderr), (&b"in"[..], &b"err\n"[..]));
        assert!(matches!(
            run(
                Command::new("/no/such"),
                Vec::new(),
                Limits {
                    time: Duration::from_secs(1),
                    idle: Duration::from_secs(1),
                    memory: 1,
                    output: 1,
                    cut_output: false,
                }
            ),
            Err(Stopped::Failed(_))
        ));
    }

    #[test]
    fn every_limit_ends_it() {
        let ms = Duration::from_millis;
        let t = Instant::now();
        let r = sh("while :; do :; done", |l| l.time = ms(500));
        assert!(matches!(r, Err(Stopped::Time)), "{r:?}");
        let r = sh("sleep 30", |l| l.idle = ms(500));
        assert!(matches!(r, Err(Stopped::Idle)), "{r:?}");
        let r = sh("yes", |l| l.output = 100_000);
        assert!(matches!(r, Err(Stopped::Output)), "{r:?}");
        let r = sh("yes", |l| (l.output, l.cut_output) = (100_000, true)).unwrap();
        assert!(r.cut && r.stdout.len() == 100_000);
        let r = sh("kill -BUS $$", |_| {});
        assert!(matches!(r, Err(Stopped::Crashed)), "{r:?}");
        let eat = "a=aaaaaaaaaaaaaaaa; while :; do a=$a$a; done";
        let r = sh(eat, |l| l.memory = 100 << 20);
        assert!(matches!(r, Err(Stopped::Memory)), "{r:?}");
        assert!(t.elapsed() < Duration::from_secs(15), "{:?}", t.elapsed());
    }

    /// What it started and left behind neither lives on nor holds its caller.
    #[test]
    fn what_it_started_ends_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let told = dir.path().join("pid");
        let t = Instant::now();
        sh(
            &format!("sleep 60 & echo $! > '{}'", told.display()),
            |_| {},
        )
        .unwrap();
        assert!(t.elapsed() < Duration::from_secs(10));
        let pid = std::fs::read_to_string(told)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while crate::process::is_alive(pid) {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
