//! Nothing but this agent runs any more, before the last save of the sandbox's
//! work: what a program would write after that save would stay in the sandbox
//! alone, while it counts as saved. The VM ends after it, so nothing is ever let
//! go on.

use std::sync::{RwLock, RwLockReadGuard};

use nanosb_protocol::exec_v2::{Quiesce, Quiesced};

/// The word a command has to say to run, once the guest is quiet.
static GATE: RwLock<Option<String>> = RwLock::new(None);

/// Whether something that says `word` may start or write now. Held until it has
/// started, so that none slips through while the guest is made quiet.
pub fn may(word: &str) -> Result<RwLockReadGuard<'static, Option<String>>, String> {
    let gate = GATE.read().unwrap_or_else(|p| p.into_inner());
    match gate.as_deref() {
        Some(set) if set != word => {
            Err("the sandbox is stopping: nothing new starts or writes in it".into())
        }
        _ => Ok(gate),
    }
}

/// Whether the process that started this one became the workload.
#[cfg(target_os = "linux")]
static PARENT_WORKS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The process that started this one becomes the workload: it can't be ended here, as
/// the VM ends with it, and so counts as running.
#[cfg(target_os = "linux")]
pub fn parent_is_the_workload() {
    PARENT_WORKS.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// End every program but this agent and what it was started by: the VM's first process
/// (`init`) and the boot, which waits for the workload and then for the host. The VM ends
/// with either of them, and neither writes anything. Returns what is left.
#[cfg(target_os = "linux")]
pub fn run(ask: &Quiesce) -> Quiesced {
    use std::time::{Duration, Instant};
    *GATE.write().unwrap_or_else(|p| p.into_inner()) = Some(ask.word.clone());
    // One by one: a signal to all would end the boot as well.
    let all = |signals: &[i32]| {
        for p in others().iter().filter(|p| !p.above) {
            for signal in signals {
                unsafe { libc::kill(p.pid, *signal) };
            }
        }
    };
    let until = Instant::now() + Duration::from_secs(ask.grace_secs.min(60));
    // Nothing else to a program that may save its work now, from here or from the kernel.
    // (A stopped one gets it only once it goes on.)
    let had_terminals = part_from_terminals(&others());
    all(&[libc::SIGTERM, libc::SIGCONT]);
    let mut hung_up = Vec::new();
    loop {
        let mut left = others();
        for p in &mut left {
            p.tty = p.tty.max(had_terminals.contains(&p.session).into());
        }
        if left.iter().all(|p| p.above) || Instant::now() >= until {
            break;
        }
        for pid in idle_shells(&left, &ignores_term) {
            // Once: the shell may be saving its history.
            if !hung_up.contains(&pid) {
                unsafe { libc::kill(pid, libc::SIGHUP) };
                hung_up.push(pid);
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // Again until none is there: one may have started another meanwhile.
    let until = Instant::now() + KILL_WITHIN;
    loop {
        let left = others();
        if left.iter().all(|p| p.above) || Instant::now() >= until {
            let named = left.iter().take(20);
            let left = named.map(|p| format!("{} ({})", p.name, p.pid)).collect();
            return Quiesced { left };
        }
        all(&[libc::SIGKILL]);
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Take the terminals from the sessions that have one: the kernel sends SIGHUP to those in
/// a terminal's foreground when the session's first program ends, and to that one when the
/// terminal's holder does (tmux, `script`). All of them end now, in any order, and one that
/// saves its work must not be ended by the end of another. They go on reading and writing
/// there. Returns the sessions. Where it can't be done it stays as it was.
#[cfg(target_os = "linux")]
fn part_from_terminals(all: &[Program]) -> Vec<i32> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
    // (Not the boot's own: that ends with the VM.)
    let leads = |p: &&Program| p.tty != 0 && p.pid == p.session && !p.above;
    let leaders: Vec<&Program> = all.iter().filter(leads).collect();
    let open = |leader: &&Program| {
        // As the kernel writes a device's number in `stat`.
        let tty = leader.tty as u32;
        let device = libc::makedev((tty >> 8) & 0xfff, (tty & 0xff) | ((tty >> 12) & 0xfff00));
        let of = all.iter().filter(|p| p.session == leader.session);
        let files = of.filter_map(|p| std::fs::read_dir(format!("/proc/{}/fd", p.pid)).ok());
        let mut files = files.flatten().flatten().map(|f| f.path());
        // By a file they have open: its name can be one of another mount namespace.
        files.find_map(|path| {
            let is = std::fs::metadata(&path).ok()?;
            let is = is.file_type().is_char_device() && is.rdev() == device as u64;
            let mut how = std::fs::File::options();
            let how = how.read(true).write(true);
            is.then(|| how.custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK).open(&path).ok())?
        })
    };
    let terminals: Vec<std::fs::File> = leaders.iter().filter_map(open).collect();
    let files: Vec<i32> = terminals.iter().map(|t| t.as_raw_fd()).collect();
    // Only the first program of a session without a terminal can take one from another
    // session (as root), and it gives it up again. SIGHUP comes to it then.
    let taker = unsafe { libc::fork() };
    if taker == 0 {
        unsafe {
            libc::setsid();
            libc::signal(libc::SIGHUP, libc::SIG_IGN);
            for file in &files {
                if libc::ioctl(*file, libc::TIOCSCTTY as _, 1) == 0 {
                    libc::ioctl(*file, libc::TIOCNOTTY as _, 0);
                }
            }
            libc::_exit(0);
        }
    }
    if taker > 0 {
        unsafe { libc::waitpid(taker, std::ptr::null_mut(), 0) };
    }
    leaders.iter().map(|p| p.session).collect()
}

/// Whether `pid` ignores SIGTERM, as interactive shells do.
#[cfg(target_os = "linux")]
fn ignores_term(pid: i32) -> bool {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status"));
    status.is_ok_and(|s| ignored(&s, libc::SIGTERM))
}

/// Whether the program of a `/proc/<pid>/status` ignores `signal`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn ignored(status: &str, signal: i32) -> bool {
    let mask = status.lines().find_map(|l| l.strip_prefix("SigIgn:"));
    let mask = mask.and_then(|m| u64::from_str_radix(m.trim(), 16).ok());
    mask.is_some_and(|m| m & (1 << (signal - 1)) != 0)
}

/// The shells that wait at their terminals for a user, and would to the end of time: only
/// SIGHUP, as when a terminal closes, ends them. Not while anything else runs in the
/// terminal's session: the shell passes it on to its jobs, which may be saving their work.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn idle_shells(all: &[Program], ignores_term: &dyn Fn(i32) -> bool) -> Vec<i32> {
    let mut shells: Vec<&Program> = all.iter().filter(|p| !p.above && p.tty != 0).collect();
    shells.retain(|p| ignores_term(p.pid));
    let busy = |session: i32| {
        let mut there = all.iter().filter(|p| p.session == session);
        there.any(|p| !shells.iter().any(|s| s.pid == p.pid))
    };
    let idle = shells.iter().filter(|s| !busy(s.session));
    idle.map(|s| s.pid).collect()
}

/// How long the killed may take to go: one can be waiting for a disk.
#[cfg(target_os = "linux")]
const KILL_WITHIN: std::time::Duration = std::time::Duration::from_secs(3);

#[cfg(not(target_os = "linux"))]
pub fn run(ask: &Quiesce) -> Quiesced {
    *GATE.write().unwrap_or_else(|p| p.into_inner()) = Some(ask.word.clone());
    Quiesced {
        left: vec!["programs that only Linux can list".into()],
    }
}

/// A program in the guest.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct Program {
    pid: i32,
    parent: i32,
    name: String,
    session: i32,
    /// The terminal of its session, by its number; 0: none.
    tty: i32,
    /// The agent was started by it.
    above: bool,
}

/// The programs that run besides the agent and those above it. One above it that is
/// the workload is among them ([`parent_is_the_workload`]).
#[cfg(target_os = "linux")]
fn others() -> Vec<Program> {
    let mut all = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return vec![Program {
            pid: 0,
            parent: 0,
            name: "programs that could not be listed".into(),
            session: 0,
            tty: 0,
            above: true,
        }];
    };
    for entry in dir.flatten() {
        let name = entry.file_name();
        if name.to_str().is_none_or(|n| n.parse::<i32>().is_err()) {
            continue;
        }
        let stat = std::fs::read_to_string(entry.path().join("stat"));
        all.extend(stat.ok().and_then(|s| runs(&s)));
    }
    let works = PARENT_WORKS.load(std::sync::atomic::Ordering::SeqCst);
    besides(all, std::process::id() as i32, works)
}

/// `all` without `me` and what is above it; its parent stays where that is the workload
/// (`parent_works`).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn besides(mut all: Vec<Program>, me: i32, parent_works: bool) -> Vec<Program> {
    let parent_of = |pid: i32| all.iter().find(|p| p.pid == pid).map(|p| p.parent);
    let mut above = Vec::new();
    let mut at = parent_of(me);
    while let Some(pid) = at.filter(|p| *p > 0 && !above.contains(p)) {
        above.push(pid);
        at = parent_of(pid);
    }
    let parent = above.first().copied().filter(|_| parent_works);
    all.retain(|p| p.pid != me && (!above.contains(&p.pid) || Some(p.pid) == parent));
    for p in &mut all {
        p.above = Some(p.pid) == parent;
    }
    all
}

/// The program in a `/proc/<pid>/stat`, if it runs: not one that ended and is only not
/// reaped, nor a thread of the kernel's. A program whose first thread has ended says
/// that it has ended too, while its other threads go on.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn runs(stat: &str) -> Option<Program> {
    const PF_KTHREAD: u64 = 0x0020_0000;
    // The name is in brackets and may hold any character.
    let (left, right) = stat.rsplit_once(')')?;
    let (pid, name) = left.split_once('(')?;
    let mut fields = right.split_whitespace();
    let state = fields.next()?;
    let parent = fields.next()?.parse().ok()?;
    // pgrp, session, tty, tpgid, flags
    let session = fields.nth(1)?.parse().ok()?;
    let tty = fields.next()?.parse().ok()?;
    let flags: u64 = fields.nth(1)?.parse().ok()?;
    // minflt, cminflt, majflt, cmajflt, utime, stime, cutime, cstime, priority, nice,
    // num_threads
    let threads: u64 = fields.nth(10)?.parse().ok()?;
    let ended = matches!(state, "Z" | "X" | "x") && threads <= 1;
    let lives = !ended && flags & PF_KTHREAD == 0;
    lives.then(|| Program {
        pid: pid.trim().parse().unwrap_or(0),
        parent,
        name: name.to_string(),
        session,
        tty,
        above: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dead_and_the_kernels_own_do_not_run() {
        let stat = |name: &str, state: &str, flags: u64| {
            format!("7 ({name}) {state} 1 7 7 0 -1 {flags} 0 0 0 0 0 0 0 0 20 0 1 0 5")
        };
        let name = |stat: String| runs(&stat).map(|p| p.name);
        assert_eq!(name(stat("sh", "S", 0x40_0000)).unwrap(), "sh");
        assert_eq!(name(stat("a) R (b", "D", 0)).unwrap(), "a) R (b");
        assert_eq!(runs(&stat("sh", "Z", 0)), None);
        // Its first thread ended, and another one goes on.
        let goes_on = stat("sh", "Z", 0).replace(" 20 0 1 0 5", " 20 0 2 0 5");
        assert_eq!(runs(&goes_on).map(|p| p.name).unwrap(), "sh");
        assert_eq!(runs(&stat("kworker/0", "I", 0x0420_8060)), None);
    }

    /// A shell is told that its terminal is gone once nothing else runs there.
    #[test]
    fn a_shell_is_idle_once_it_is_alone_in_its_terminal() {
        let stat = |pid: i32, session: i32, tty: i32| {
            let stat = format!("{pid} (p) S 1 {pid} {session} {tty} -1 0 0 0 0 0 0 0 0 0 20 0 1 0 5");
            runs(&stat).unwrap()
        };
        // A shell in a shell, one with a job, and one without a terminal.
        let mut all = vec![stat(10, 10, 34816), stat(11, 10, 34816)];
        all.extend([stat(20, 20, 34817), stat(21, 20, 34817), stat(30, 30, 0)]);
        assert_eq!((all[1].session, all[1].tty), (10, 34816));
        let shell = |pid: i32| pid != 21;
        assert_eq!(idle_shells(&all, &shell), [10, 11]);
        all.remove(3);
        assert_eq!(idle_shells(&all, &shell), [10, 11, 20]);
        assert!(idle_shells(&all, &|_| false).is_empty());

        let status = |mask: &str| format!("Name:\tsh\nSigBlk:\t0\nSigIgn:\t{mask}\nSigCgt:\t0\n");
        assert!(ignored(&status("0000000000384004"), 15));
        assert!(!ignored(&status("0000000000380004"), 15) && !ignored("", 15));
    }

    /// As on Windows: `init` started the boot, and that the agent and the workload.
    #[test]
    fn what_the_agent_was_started_by_is_not_another_program() {
        let p = |pid, parent, name: &str| Program {
            pid,
            parent,
            name: name.into(),
            session: 0,
            tty: 0,
            above: false,
        };
        let all = || {
            vec![
                p(1, 0, "init.nanosb"),
                p(7, 1, "exec-agent"),
                p(8, 7, "exec-agent"),
                p(9, 7, "claude"),
                p(10, 1, "orphan"),
            ]
        };
        let named = |all: Vec<Program>| -> Vec<(i32, bool)> {
            all.iter().map(|p| (p.pid, p.above)).collect()
        };
        assert_eq!(named(besides(all(), 8, false)), [(9, false), (10, false)]);
        // The boot became the workload: it counts, and is not to be ended.
        assert_eq!(
            named(besides(all(), 8, true)),
            [(7, true), (9, false), (10, false)]
        );
        // An agent that is the first process, or that `init` started itself.
        assert_eq!(named(besides(vec![p(1, 0, "exec-agent")], 1, false)), []);
        assert_eq!(named(besides(all(), 7, false)).len(), 3);
    }

    /// In a PID namespace of its own, with the agent's server as the child of the
    /// first process, as at a boot: programs that ignore TERM, that have a session of
    /// their own, that are stopped, and that start others go; the first process stays.
    #[cfg(target_os = "linux")]
    #[test]
    fn everything_but_the_agent_ends() {
        use std::process::{Command, Stdio};
        if !exec_agent::root_test("everything_but_the_agent_ends") {
            return;
        }
        let server = || -> i32 {
            for script in [
                "trap '' TERM HUP; while :; do sleep 0.01; done",
                "kill -STOP $$",
                "while :; do (sleep 5 &) ; sleep 0.05; done",
            ] {
                let mut c = Command::new("setsid");
                c.args(["sh", "-c", script]).stdin(Stdio::null());
                if c.spawn().is_err() {
                    return 10;
                }
            }
            // One whose first thread has ended, and whose second one goes on writing.
            let grows = std::env::temp_dir().join(format!("nsb-grows-{}", std::process::id()));
            let headless = unsafe { libc::fork() };
            if headless == 0 {
                let to = grows.clone();
                std::thread::spawn(move || loop {
                    use std::io::Write;
                    let f = std::fs::File::options().create(true).append(true).open(&to);
                    let _ = f.and_then(|mut f| f.write_all(b"x"));
                    std::thread::sleep(std::time::Duration::from_millis(5));
                });
                unsafe { libc::syscall(libc::SYS_exit, 0) };
            }
            let size = || std::fs::metadata(&grows).map_or(0, |m| m.len());
            std::thread::sleep(std::time::Duration::from_millis(300));
            if others().len() < 4 || !others().iter().any(|p| p.pid == headless) || size() == 0 {
                return 11;
            }
            let ask = Quiesce {
                word: "w".into(),
                grace_secs: 1,
            };
            let done = run(&ask);
            if !done.left.is_empty() {
                // Past the test harness's capture, which this process only copied.
                let states = done.left.iter().map(|l| {
                    let pid = l.rsplit(['(', ')']).nth(1).unwrap_or_default();
                    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"));
                    format!("{l}: {}", stat.unwrap_or_default())
                });
                let line = format!("\nleft: {:?}\n", states.collect::<Vec<_>>());
                unsafe { libc::write(2, line.as_ptr().cast(), line.len()) };
                return 12;
            }
            let then = size();
            std::thread::sleep(std::time::Duration::from_millis(200));
            let still = size() != then;
            let _ = std::fs::remove_file(&grows);
            if still {
                return 20;
            }
            // An interactive shell alone does not take the whole time.
            let _shell = shell_in_a_terminal();
            let start = std::time::Instant::now();
            let ask = Quiesce {
                word: "w".into(),
                grace_secs: 5,
            };
            if !run(&ask).left.is_empty() || start.elapsed().as_secs() >= 3 {
                return 17;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
            // Nor does the agent itself start Docker or a pull.
            let docker = serde_json::from_str("{}").unwrap();
            let daemon = crate::docker::spawn_dockerd(&docker);
            let pull = crate::docker::spawn_unless_quiet(&mut Command::new("true"));
            for started in [daemon, pull] {
                if !started.is_err_and(|e| e.to_string().contains("is stopping")) {
                    return 19;
                }
            }
            match (others().is_empty(), may(""), may("w")) {
                (false, ..) => 13,
                (_, Ok(_), _) => 14,
                (_, _, Err(_)) => 15,
                _ => 0,
            }
        };
        assert_eq!(in_a_vm(server), 0);
    }

    #[cfg(target_os = "linux")]
    fn wait(pid: i32) -> i32 {
        let mut status = 0;
        unsafe { libc::waitpid(pid, &mut status, 0) };
        match libc::WIFEXITED(status) {
            true => libc::WEXITSTATUS(status),
            false => 128 + libc::WTERMSIG(status),
        }
    }

    /// What `server` returns as the agent of a VM: in a PID namespace of its own, as the
    /// child of the first process.
    #[cfg(target_os = "linux")]
    fn in_a_vm(server: impl FnOnce() -> i32) -> i32 {
        let outer = unsafe { libc::fork() };
        if outer == 0 {
            let code = unsafe {
                if libc::unshare(libc::CLONE_NEWPID | libc::CLONE_NEWNS) != 0 {
                    std::process::exit(20);
                }
                let first = libc::fork();
                if first != 0 {
                    std::process::exit(wait(first));
                }
                let none = std::ptr::null();
                let private = libc::MS_REC | libc::MS_PRIVATE;
                libc::mount(none, c"/".as_ptr(), none, private, none.cast());
                let proc = c"proc".as_ptr();
                if libc::mount(proc, c"/proc".as_ptr(), proc, 0, none.cast()) != 0 {
                    std::process::exit(21);
                }
                let agent = libc::fork();
                if agent == 0 {
                    libc::setsid();
                    std::process::exit(server());
                }
                wait(agent)
            };
            std::process::exit(code);
        }
        wait(outer)
    }

    #[cfg(target_os = "linux")]
    fn ask(grace_secs: u64) -> Quiesce {
        Quiesce {
            word: "w".into(),
            grace_secs,
        }
    }

    /// Past the test harness's capture, which the processes of [`in_a_vm`] only copied.
    #[cfg(target_os = "linux")]
    fn say(what: &str) {
        let line = format!("\n{what}\n");
        unsafe { libc::write(2, line.as_ptr().cast(), line.len()) };
    }

    /// `sh -i` with a terminal of its own, and that terminal's other end.
    #[cfg(target_os = "linux")]
    fn shell_in_a_terminal() -> (std::process::Child, std::fs::File) {
        use std::os::fd::FromRawFd;
        use std::os::unix::process::CommandExt;
        let (mut master, mut slave) = (0, 0);
        let none = std::ptr::null_mut::<libc::c_void>();
        let made = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                none.cast(),
                none.cast(),
                none.cast(),
            )
        };
        assert_eq!(made, 0);
        let end = || unsafe { std::fs::File::from_raw_fd(libc::dup(slave)) };
        let mut c = std::process::Command::new("sh");
        c.arg("-i").stdin(end()).stdout(end()).stderr(end());
        unsafe {
            c.pre_exec(move || {
                libc::setsid();
                libc::close(master);
                match libc::ioctl(0, libc::TIOCSCTTY as _, 0) {
                    0 => Ok(()),
                    _ => Err(std::io::Error::last_os_error()),
                }
            })
        };
        let shell = c.spawn().unwrap();
        unsafe { libc::close(slave) };
        std::thread::sleep(std::time::Duration::from_millis(300));
        (shell, unsafe { std::fs::File::from_raw_fd(master) })
    }

    /// A program that is told to end is told only that: it ends with 143, also one that
    /// was stopped, to which every signal comes at once when it goes on.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_that_is_ended_ends_by_term() {
        use std::process::Command;
        if !exec_agent::root_test("a_program_that_is_ended_ends_by_term") {
            return;
        }
        let server = || -> i32 {
            for n in 0..100 {
                let busy = Command::new("sh")
                    .args(["-c", "while :; do :; done"])
                    .spawn();
                let stopped = Command::new("sleep").arg("60").spawn();
                let (Ok(busy), Ok(stopped)) = (busy, stopped) else {
                    return 10;
                };
                unsafe { libc::kill(stopped.id() as i32, libc::SIGSTOP) };
                if !run(&ask(5)).left.is_empty() {
                    return 11;
                }
                let codes = [&busy, &stopped].map(|c| wait(c.id() as i32));
                if codes != [143, 143] {
                    say(&format!("{n}: {codes:?}"));
                    return 12;
                }
            }
            0
        };
        assert_eq!(in_a_vm(server), 0);
    }

    /// One that saves its work when it is told to end has the time for it: started by
    /// itself, in the foreground of a terminal, or in a shell that runs there, also when the
    /// terminal's first program or its holder ends before. The shell ends once it is
    /// alone.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_that_saves_its_work_has_the_time() {
        use std::io::Write;
        use std::process::Command;
        use std::time::{Duration, Instant};
        if !exec_agent::root_test("a_program_that_saves_its_work_has_the_time") {
            return;
        }
        let server = || -> i32 {
            let dir = std::env::temp_dir().join(format!("nsb-saves-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let saves = |name: &str| {
                let at = dir.join(name);
                let at = at.display();
                format!("trap 'sleep 1; echo x > {at}; exit 0' TERM; echo > {at}.runs; while :; do sleep 0.02; done")
            };
            let Ok(_own) = Command::new("sh").args(["-c", &saves("own")]).spawn() else {
                return 10;
            };
            // In the terminal's foreground, below the shell; and in place of the shell.
            let (_shell, mut keys) = shell_in_a_terminal();
            let script = dir.join("script");
            std::fs::write(&script, saves("below")).unwrap();
            writeln!(keys, "sh {}", script.display()).unwrap();
            let (_other, mut others_keys) = shell_in_a_terminal();
            let script = dir.join("script2");
            std::fs::write(&script, saves("instead")).unwrap();
            writeln!(others_keys, "exec sh {}", script.display()).unwrap();
            // Started beside the terminal's first program, which ends at once; and in a
            // terminal whose holder does, as tmux.
            let (_third, mut thirds_keys) = shell_in_a_terminal();
            let script = dir.join("script3");
            std::fs::write(&script, saves("beside")).unwrap();
            writeln!(thirds_keys, "exec sh -c 'sh {} & wait'", script.display()).unwrap();
            let script = dir.join("script4");
            std::fs::write(&script, saves("held")).unwrap();
            if unsafe { libc::fork() } == 0 {
                let (_shell, mut keys) = shell_in_a_terminal();
                writeln!(keys, "exec sh {}", script.display()).unwrap();
                loop {
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
            // A shell in a shell, both alone.
            let (_outer, mut inner_keys) = shell_in_a_terminal();
            writeln!(inner_keys, "sh -i").unwrap();
            let names = ["own", "below", "instead", "beside", "held"];
            let until = Instant::now() + Duration::from_secs(10);
            while !names.iter().all(|n| dir.join(format!("{n}.runs")).exists()) {
                if Instant::now() > until {
                    return 11;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            std::thread::sleep(Duration::from_millis(300));
            let start = Instant::now();
            let left = run(&ask(20)).left;
            let took = start.elapsed();
            let saved = names.map(|n| dir.join(n).exists());
            let _ = std::fs::remove_dir_all(&dir);
            say(&format!("left {left:?}, saved {saved:?}, {took:?}"));
            match (left.is_empty(), saved == [true; 5], took.as_secs() < 10) {
                (false, ..) => 12,
                (_, false, _) => 13,
                (_, _, false) => 14,
                _ => 0,
            }
        };
        assert_eq!(in_a_vm(server), 0);
    }
}
