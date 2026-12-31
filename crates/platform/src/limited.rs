//! Running a program on data that someone else made (a sandbox's clone), who
//! may have made it so that the program never ends, takes all memory or
//! crashes: it runs in a process of its own, with limits.

use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::process::OwnedChildGuard;

/// What a program may use.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// All in all.
    pub time: Duration,
    /// Without it or what it started using any CPU, reading or writing: it waits
    /// for what never comes.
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
    /// Its caller had it stopped.
    Asked,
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
            Stopped::Asked => f.write_str("it was stopped on request"),
            Stopped::Crashed => f.write_str("it crashed"),
        }
    }
}

/// How long the rest of its output may take once it has ended.
const OUTPUT_REST: Duration = Duration::from_secs(5);

/// How much of stderr is kept.
const STDERR_MAX: u64 = 1 << 20;

/// How much of its end [`run_told`] keeps.
const STDERR_END: usize = 64 << 10;

/// Run `cmd` with `input` on its stdin, within `limits`. Whatever it started
/// is ended with it.
pub fn run(cmd: Command, input: Vec<u8>, limits: Limits) -> Result<Done, Stopped> {
    run_in(cmd, input, limits, None, &AtomicBool::new(false))
}

/// [`run`], until `stop` is set. It does not outlive this process, and then the
/// folder `scratch`, where it works, goes with it.
pub fn run_in(
    cmd: Command,
    input: Vec<u8>,
    limits: Limits,
    scratch: Option<&Path>,
    stop: &AtomicBool,
) -> Result<Done, Stopped> {
    let kept = |err| read(err, STDERR_MAX, None);
    run_with(cmd, input, limits, scratch, stop, kept)
}

/// [`run_in`], where `told` gets what it writes to stderr as it comes (its
/// progress). [`Done::stderr`] has the end of it.
pub fn run_told(
    cmd: Command,
    limits: Limits,
    scratch: Option<&Path>,
    stop: &AtomicBool,
    mut told: impl FnMut(&[u8]) + Send + 'static,
) -> Result<Done, Stopped> {
    let tell = move |err: Option<std::process::ChildStderr>| {
        std::thread::spawn(move || {
            let mut kept = Vec::new();
            let Some(mut from) = err else { return kept };
            let mut buf = [0; 4096];
            while let Ok(n @ 1..) = from.read(&mut buf) {
                told(&buf[..n]);
                kept.extend_from_slice(&buf[..n]);
                let over = kept.len().saturating_sub(STDERR_END);
                kept.drain(..over);
            }
            kept
        })
    };
    run_with(cmd, Vec::new(), limits, scratch, stop, tell)
}

fn run_with(
    mut cmd: Command,
    input: Vec<u8>,
    limits: Limits,
    scratch: Option<&Path>,
    stop: &AtomicBool,
    read_err: impl FnOnce(Option<std::process::ChildStderr>) -> std::thread::JoinHandle<Vec<u8>>,
) -> Result<Done, Stopped> {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(Stopped::Failed)?;
    // Windows: what it starts ends with this guard, or this process.
    let guard = crate::process::own_child(&child);
    let heir = scratch.and_then(|dir| Heir::new(child.id(), &[dir]));
    let too_much = Arc::new(AtomicBool::new(false));
    if let Some(mut to) = child.stdin.take() {
        std::thread::spawn(move || to.write_all(&input));
    }
    let out = read(child.stdout.take(), limits.output, Some(too_much.clone()));
    let err = read_err(child.stderr.take());

    let ended = watch(&mut child, guard.as_ref().ok(), &limits, &too_much, stop);
    end_group(&mut child);
    // Ended here (Unix: it ends the group and removes the folder); Windows has none.
    #[cfg(unix)]
    drop(heir);
    #[cfg(windows)]
    let _ = heir;
    drop(guard);
    // Something that it started and that left its group may hold its output open.
    let until = Instant::now() + OUTPUT_REST;
    while !(out.is_finished() && err.is_finished()) {
        if Instant::now() >= until {
            return Err(ended.err().unwrap_or(Stopped::Idle));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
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

/// How often all that it started is looked at, which costs more than a look at
/// it alone.
const GROUP_EVERY: Duration = Duration::from_millis(500);

fn watch(
    child: &mut Child,
    guard: Option<&OwnedChildGuard>,
    limits: &Limits,
    too_much: &AtomicBool,
    stop: &AtomicBool,
) -> Result<ExitStatus, Stopped> {
    let start = Instant::now();
    let (mut cpu, mut worked) = (None, start);
    let (mut group_cpu, mut group_seen) = (None, start);
    let mut nap = Duration::from_millis(2);
    loop {
        if let Some(status) = child.try_wait().map_err(Stopped::Failed)? {
            return Ok(status);
        }
        let now = Instant::now();
        if now.duration_since(group_seen) > GROUP_EVERY {
            group_seen = now;
            if let Some(used) = group_usage(child, guard) {
                if used.memory > limits.memory {
                    return Err(Stopped::Memory);
                }
                if group_cpu != Some(used.cpu) {
                    (group_cpu, worked) = (Some(used.cpu), now);
                }
            }
        }
        if let Some(used) = usage(child.id()) {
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
        if stop.load(Ordering::SeqCst) {
            return Err(Stopped::Asked);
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

/// A small process that waits for the end of this one, however that comes, and
/// then ends a process group and removes its files: no system but Windows does
/// that by itself. Dropped, it does nothing any more.
#[cfg(unix)]
pub struct Heir(Child);

#[cfg(unix)]
impl Heir {
    /// For the process group `group`, whose first process runs, and its `files`.
    pub fn new(group: u32, files: &[&Path]) -> Option<Self> {
        // Its stdin is open for as long as this process lives.
        // Only while the group's first process is the one it was, or gone: a
        // number can be another process's later.
        // `kill -9 -<group>`, never `kill -9 -- -<group>`: dash (Linux's
        // /bin/sh) takes `--` for a pid and kills nothing.
        // (In UTC: the time zone may change while it waits.)
        const WAIT: &str = "export TZ=UTC0; g=$1; shift; s=$(ps -o lstart= -p \"$g\"); read -r _; \
                            n=$(ps -o lstart= -p \"$g\"); \
                            if [ -z \"$n\" ] || [ \"$n\" = \"$s\" ]; then kill -9 \"-$g\" 2>/dev/null; fi; \
                            rm -rf -- \"$@\"; sleep 1; rm -rf -- \"$@\"";
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", WAIT, "nanosb-heir"])
            .arg(group.to_string())
            .args(files)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        crate::process::no_inherited_fds(&mut cmd);
        cmd.spawn().ok().map(Self)
    }
}

#[cfg(unix)]
impl Drop for Heir {
    fn drop(&mut self) {
        // Before its stdin ends, which is when the child is dropped.
        end_group(&mut self.0);
    }
}

#[cfg(windows)]
struct Heir;

#[cfg(windows)]
impl Heir {
    fn new(_: u32, _: &[&Path]) -> Option<Self> {
        None
    }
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
    /// CPU time, and bytes read and written, in some unit: another number means
    /// that it works.
    cpu: u64,
    memory: u64,
}

/// All that the child started and that still runs, itself included.
#[cfg(unix)]
fn group_usage(child: &Child, _: Option<&OwnedChildGuard>) -> Option<Used> {
    let all = members(child.id())?;
    let all = all.into_iter().filter_map(usage);
    Some(all.fold(Used { cpu: 0, memory: 0 }, |sum, one| Used {
        cpu: sum.cpu.wrapping_add(one.cpu),
        memory: sum.memory.saturating_add(one.memory),
    }))
}

/// The processes of a process group.
#[cfg(target_os = "macos")]
fn members(group: u32) -> Option<Vec<u32>> {
    const PROC_PGRP_ONLY: u32 = 2;
    let mut pids = vec![0 as libc::pid_t; 1024];
    // SAFETY: a writable buffer of the size given.
    let got = unsafe {
        libc::proc_listpids(
            PROC_PGRP_ONLY,
            group,
            pids.as_mut_ptr().cast(),
            std::mem::size_of_val(&*pids) as i32,
        )
    };
    let n = usize::try_from(got).ok()? / std::mem::size_of::<libc::pid_t>();
    pids.truncate(n);
    Some(
        pids.into_iter()
            .filter(|p| *p > 0)
            .map(|p| p as u32)
            .collect(),
    )
}

#[cfg(target_os = "linux")]
fn members(group: u32) -> Option<Vec<u32>> {
    let all = std::fs::read_dir("/proc").ok()?.flatten();
    let pids = all.filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok());
    Some(
        pids.filter(|pid| {
            // State, parent, group.
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            let fields = stat.rsplit_once(')').map_or("", |s| s.1);
            fields.split_whitespace().nth(2) == Some(&*group.to_string())
        })
        .collect(),
    )
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn members(_: u32) -> Option<Vec<u32>> {
    None
}

/// Those in its job, the ones that ended included.
#[cfg(windows)]
fn group_usage(_: &Child, guard: Option<&OwnedChildGuard>) -> Option<Used> {
    let (cpu, memory) = guard?.usage().ok()?;
    Some(Used { cpu, memory })
}

#[cfg(target_os = "macos")]
fn usage(pid: u32) -> Option<Used> {
    // SAFETY: plain data; all-zero is a valid value.
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    // SAFETY: the buffer is of the flavour asked for.
    let got = unsafe {
        libc::proc_pid_rusage(
            pid as i32,
            libc::RUSAGE_INFO_V2,
            (&mut info as *mut libc::rusage_info_v2).cast(),
        )
    };
    (got == 0).then(|| Used {
        cpu: info
            .ri_user_time
            .wrapping_add(info.ri_system_time)
            .wrapping_add(info.ri_diskio_bytesread)
            .wrapping_add(info.ri_diskio_byteswritten),
        memory: info.ri_phys_footprint,
    })
}

#[cfg(target_os = "linux")]
fn usage(pid: u32) -> Option<Used> {
    let read = |file: &str| std::fs::read_to_string(format!("/proc/{pid}/{file}")).ok();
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
    let bytes = read("io").unwrap_or_default();
    let bytes = bytes
        .lines()
        .filter_map(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok());
    let cpu = bytes.fold(cpu, u64::wrapping_add);
    Some(Used { cpu, memory })
}

#[cfg(windows)]
fn usage(_: u32) -> Option<Used> {
    // Its job says it (`group_usage`).
    None
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn usage(_: u32) -> Option<Used> {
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
    fn its_stderr_is_told_as_it_comes_and_its_end_kept() {
        let limits = Limits {
            time: Duration::from_secs(20),
            idle: Duration::from_secs(10),
            memory: 1 << 30,
            output: 1 << 20,
            cut_output: false,
        };
        let (tell, told) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let ends = stop.clone();
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo 40% >&2; exec sleep 15"]);
        // Told while it still runs: that is what stops it.
        let done = run_told(cmd, limits, None, &stop, move |b| {
            tell.send(b.to_vec()).unwrap();
            ends.store(true, Ordering::Relaxed);
        });
        assert!(matches!(done, Err(Stopped::Asked)), "{done:?}");
        assert_eq!(told.iter().flatten().collect::<Vec<_>>(), b"40%\n");

        let mut cmd = Command::new("sh");
        cmd.args(["-c", "head -c 100000 /dev/zero >&2; echo end >&2"]);
        let done = run_told(cmd, limits, None, &AtomicBool::new(false), |_| {}).unwrap();
        assert_eq!(done.stderr.len(), STDERR_END);
        assert!(done.stderr.ends_with(b"end\n"));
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

    /// Its answer is not whole while something holds its output open, and that is not
    /// waited for either.
    #[cfg(unix)]
    #[test]
    fn a_program_that_leaves_and_holds_the_output_holds_nothing_up() {
        // (`perl` is on macOS and on the CI's Linux; `setsid` is not on macOS.)
        // The first one waits until the other has left, or that ends with it.
        let leaves = "perl -e 'use POSIX; pipe(R, W); if (fork) { close W; <R>; exit } \
                      POSIX::setsid(); close W; sleep 60' ; echo done";
        let start = Instant::now();
        let done = sh(leaves, |_| {});
        assert!(matches!(done, Err(Stopped::Idle)), "{done:?}");
        assert!(start.elapsed() < Duration::from_secs(30));
    }

    /// It waits for what it started, which works: it is not idle.
    #[test]
    fn what_it_started_counts() {
        let ms = Duration::from_millis;
        let busy = "end=$(($(date +%s) + 4)); while [ $(date +%s) -lt $end ]; do :; done";
        let quiet = "sleep 60";
        let run = |inner: &str| sh(&format!("sh -c '{inner}'; true"), |l| l.idle = ms(1500));
        assert!(run(busy).is_ok());
        assert!(matches!(run(quiet), Err(Stopped::Idle)));
        let eat = "a=aaaaaaaaaaaaaaaa; while :; do a=$a$a; done";
        let r = sh(&format!("sh -c '{eat}'; true"), |l| l.memory = 100 << 20);
        assert!(matches!(r, Err(Stopped::Memory)), "{r:?}");
    }

    /// It ends when it is asked to, and neither it nor its folder is left when
    /// its caller is killed.
    #[test]
    fn it_ends_with_its_caller() {
        const ME: &str = "NANOSB_TEST_LIMITED_CALLER";
        let limits = Limits {
            time: Duration::from_secs(60),
            idle: Duration::from_secs(60),
            memory: 1 << 30,
            output: 1 << 20,
            cut_output: false,
        };
        let sleeper = |dir: &Path| {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", "echo $$ > pid; sleep 60"]).current_dir(dir);
            cmd
        };
        if let Some(dir) = std::env::var_os(ME) {
            let dir = Path::new(&dir);
            let _ = run_in(
                sleeper(dir),
                Vec::new(),
                limits,
                Some(dir),
                &AtomicBool::new(false),
            );
            return;
        }
        let started = |dir: &Path| loop {
            let pid = std::fs::read_to_string(dir.join("pid")).unwrap_or_default();
            if let Ok(pid) = pid.trim().parse::<i32>() {
                break pid;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let gone = |pid: i32| {
            let until = Instant::now() + Duration::from_secs(20);
            while crate::process::is_alive(pid) {
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(20));
            }
        };

        let tmp = tempfile::tempdir().unwrap();
        let stop = AtomicBool::new(false);
        std::thread::scope(|s| {
            let dir = tmp.path();
            let run = s.spawn(|| run_in(sleeper(dir), Vec::new(), limits, Some(dir), &stop));
            let pid = started(dir);
            stop.store(true, Ordering::SeqCst);
            assert!(matches!(run.join().unwrap(), Err(Stopped::Asked)));
            gone(pid);
        });
        assert!(tmp.path().exists(), "its caller's to remove");

        let dir = tmp.path().join("scratch");
        std::fs::create_dir(&dir).unwrap();
        let mut caller = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "limited::tests::it_ends_with_its_caller"])
            .env(ME, &dir)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let pid = started(&dir);
        caller.kill().unwrap();
        caller.wait().unwrap();
        gone(pid);
        let until = Instant::now() + Duration::from_secs(20);
        while dir.exists() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(20));
        }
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
