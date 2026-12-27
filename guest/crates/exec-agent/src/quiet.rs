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

/// Whether the VM's first process is the agent's own, not the workload.
#[cfg(target_os = "linux")]
static FIRST_WAITS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The VM's first process only waits for its workload and then for the host: it stays
/// (no signal ends it anyway), and writes nothing.
#[cfg(target_os = "linux")]
pub fn first_waits_for_host() {
    FIRST_WAITS.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// End everything but this agent and a first process that waits for the host
/// ([`first_waits_for_host`]). Returns what is left.
#[cfg(target_os = "linux")]
pub fn run(ask: &Quiesce) -> Quiesced {
    use std::time::{Duration, Instant};
    *GATE.write().unwrap_or_else(|p| p.into_inner()) = Some(ask.word.clone());
    let all = |signal: i32| unsafe { libc::kill(-1, signal) };
    let until = Instant::now() + Duration::from_secs(ask.grace_secs.min(60));
    all(libc::SIGTERM);
    // As when a terminal closes: interactive shells ignore the other one.
    all(libc::SIGHUP);
    // A stopped program gets it only once it goes on.
    all(libc::SIGCONT);
    while !others().is_empty() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    // Again until none is there: one may have started another meanwhile.
    let until = Instant::now() + KILL_WITHIN;
    loop {
        let left = others();
        if left.is_empty() || Instant::now() >= until {
            return Quiesced { left };
        }
        all(libc::SIGKILL);
        std::thread::sleep(Duration::from_millis(20));
    }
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

/// The programs that run besides the agent, by name, at most twenty.
#[cfg(target_os = "linux")]
fn others() -> Vec<String> {
    let first_waits = FIRST_WAITS.load(std::sync::atomic::Ordering::SeqCst);
    let me = std::process::id().to_string();
    let Ok(all) = std::fs::read_dir("/proc") else {
        return vec!["programs that could not be listed".into()];
    };
    let mut out = Vec::new();
    for entry in all.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().filter(|n| n.parse::<u32>().is_ok()) else {
            continue;
        };
        if pid == me || (pid == "1" && first_waits) {
            continue;
        }
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        if let Some(what) = runs(&stat) {
            out.push(format!("{what} ({pid})"));
        }
        if out.len() == 20 {
            break;
        }
    }
    out
}

/// The name in `/proc/<pid>/stat` of a program that runs: not one that ended and
/// is only not reaped, nor a thread of the kernel's.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn runs(stat: &str) -> Option<&str> {
    const PF_KTHREAD: u64 = 0x0020_0000;
    // The name is in brackets and may hold any character.
    let (left, right) = stat.rsplit_once(')')?;
    let name = left.split_once('(')?.1;
    let mut fields = right.split_whitespace();
    let state = fields.next()?;
    // ppid, pgrp, session, tty, tpgid, flags
    let flags: u64 = fields.nth(5)?.parse().ok()?;
    (!matches!(state, "Z" | "X" | "x") && flags & PF_KTHREAD == 0).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dead_and_the_kernels_own_do_not_run() {
        let stat = |name: &str, state: &str, flags: u64| {
            format!("7 ({name}) {state} 1 7 7 0 -1 {flags} 0 0")
        };
        assert_eq!(runs(&stat("sh", "S", 0x40_0000)), Some("sh"));
        assert_eq!(runs(&stat("a) R (b", "D", 0)), Some("a) R (b"));
        assert_eq!(runs(&stat("sh", "Z", 0)), None);
        assert_eq!(runs(&stat("kworker/0", "I", 0x0420_8060)), None);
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
        let wait = |pid: i32| {
            let mut status = 0;
            unsafe { libc::waitpid(pid, &mut status, 0) };
            match libc::WIFEXITED(status) {
                true => libc::WEXITSTATUS(status),
                false => 128 + libc::WTERMSIG(status),
            }
        };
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
            std::thread::sleep(std::time::Duration::from_millis(300));
            // A workload that is the first process would count as running.
            if !others().iter().any(|p| p.ends_with("(1)")) {
                return 18;
            }
            first_waits_for_host();
            if others().len() < 3 || others().iter().any(|p| p.ends_with("(1)")) {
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
            // An interactive shell alone does not take the whole time.
            let mut c = Command::new("setsid");
            c.args(["sh", "-i"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null());
            let Ok(_shell) = c.stderr(Stdio::null()).spawn() else {
                return 16;
            };
            std::thread::sleep(std::time::Duration::from_millis(300));
            let start = std::time::Instant::now();
            let ask = Quiesce {
                word: "w".into(),
                grace_secs: 5,
            };
            if !run(&ask).left.is_empty() || start.elapsed().as_secs() >= 3 {
                return 17;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
            match (others().is_empty(), may(""), may("w")) {
                (false, ..) => 13,
                (_, Ok(_), _) => 14,
                (_, _, Err(_)) => 15,
                _ => 0,
            }
        };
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
        assert_eq!(wait(outer), 0);
    }
}
