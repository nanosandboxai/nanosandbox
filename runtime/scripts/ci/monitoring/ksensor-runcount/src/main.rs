//! Load the kernel sensor object, attach every program the way the relay
//! does (`ksensor_common::programs`), make every recorded syscall once from
//! a child process, and check that each `sys_exit_*` program (and
//! `sys_bpf_exit`) ran (`run_cnt` from `/proc/self/fdinfo`, with
//! `kernel.bpf_stats_enabled=1`). Exit 1 if any did not.
//!
//! Usage (root, in a guest whose `proc` monitoring layer is off, so no
//! relay's tamper rules refuse these loads): `ksensor-runcount <object>`
//!
//! Profile mode (`RC_PROFILE=<workloads file>`, see `../ksensor-profile.sh`):
//! instead of the check, time each workload of the file (lines
//! `name<TAB>shell command`) with every program attached, the watched
//! directories filled and the ring buffer drained every 20 ms as the relay
//! does (`RC_ATTACH=0`: nothing loaded, the baseline; `RC_SKIP=a,b`: those
//! programs not attached). With `RC_STATS=1` it also prints each program's
//! run count and run time per workload (`kernel.bpf_stats_enabled`).
use aya::{
    maps::{Array, HashMap, RingBuf},
    programs::Program,
    Btf, Ebpf, EbpfLoader, Pod,
};
use ksensor_common::{btf, decide, kern, kern::COUNT, op, programs, sysno};
use std::os::fd::{AsFd, AsRawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[repr(transparent)]
#[derive(Clone, Copy)]
struct K(kern::KernelOffsets);
// SAFETY: plain array of u32.
unsafe impl Pod for K {}

#[cfg(target_arch = "aarch64")]
const ARCH: sysno::Arch = sysno::Arch::Aarch64;
#[cfg(target_arch = "x86_64")]
const ARCH: sysno::Arch = sysno::Arch::X86_64;

/// Arguments that make syscall `o` fail at once and harmlessly.
fn args(o: u16) -> [u64; 6] {
    let m1 = u64::MAX;
    let mut a = [m1, 0, 0, 0, 0, 0];
    match o {
        op::OPEN
        | op::CREAT
        | op::TRUNCATE
        | op::RENAME
        | op::UNLINK
        | op::MKDIR
        | op::RMDIR
        | op::LINK
        | op::SYMLINK
        | op::SYMLINKAT
        | op::CHMOD
        | op::CHOWN
        | op::LCHOWN
        | op::SETXATTR
        | op::LSETXATTR
        | op::REMOVEXATTR
        | op::LREMOVEXATTR
        | op::MKNOD
        | op::CHROOT
        | op::PIVOT_ROOT
        | op::MOUNT
        | op::UMOUNT2
        | op::EXECVE
        | op::MEMFD_CREATE
        | op::UNSHARE
        | op::REBOOT
        | op::CAPSET
        | op::IO_URING_SETUP
        | op::PERF_EVENT_OPEN
        | op::INIT_MODULE
        | op::CLONE3 => a[0] = 0,
        op::BPF => a[0] = 99,
        op::KILL | op::TKILL | op::TGKILL | op::PROCESS_VM_WRITEV => a[0] = 0x7fff_fff0,
        op::PTRACE => a[0] = 0xffff,
        op::SETUID
        | op::SETGID
        | op::SETREUID
        | op::SETREGID
        | op::SETRESUID
        | op::SETRESGID
        | op::SETFSUID
        | op::SETFSGID => a = [m1 >> 32, m1 >> 32, m1 >> 32, 0, 0, 0],
        _ => {}
    }
    a
}

fn run_count(p: &Program) -> Option<u64> {
    fdinfo(p, "run_cnt:")
}

/// A numeric field of the program's `/proc/self/fdinfo` entry.
fn fdinfo(p: &Program, key: &str) -> Option<u64> {
    let fd = p.fd().ok()?;
    let info =
        std::fs::read_to_string(format!("/proc/self/fdinfo/{}", fd.as_fd().as_raw_fd())).ok()?;
    info.lines()
        .find_map(|l| l.strip_prefix(key).map(|v| v.trim().parse().ok()))?
}

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("usage: ksensor-runcount <object>");
    if let Ok(workloads) = std::env::var("RC_PROFILE") {
        profile(&path, &workloads);
        return;
    }
    let (ebpf, order, bad) = load_and_attach(&path, &[]);
    if bad > 0 {
        std::process::exit(1);
    }
    selftest(&ebpf, &order);
}

/// Load the object and attach every program as the relay does, except
/// those named in `skip`. Returns the loaded object, the (program, attach
/// point) list in attach order, and how many attaches failed.
fn load_and_attach(path: &str, skip: &[String]) -> (Ebpf, Vec<(String, String)>, usize) {
    let obj = std::fs::read(path).expect("object");
    let raw = std::fs::read("/sys/kernel/btf/vmlinux").expect("kernel BTF");
    let mut scratch = vec![0u32; btf::type_count(&raw).expect("BTF") + 1];
    let mut failed = [None; COUNT];
    let koff = btf::resolve_all(&raw, &mut scratch, &mut failed).expect("BTF");
    let missing: Vec<_> = (0..COUNT)
        .filter(|i| failed[*i].is_some())
        .map(|i| kern::SPECS[i])
        .collect();
    if !missing.is_empty() {
        eprintln!("FAIL: unresolved relocation entries: {missing:?}");
        std::process::exit(1);
    }
    let mut ebpf = EbpfLoader::new()
        .override_global("KOFF", &K(koff), true)
        .load(&obj)
        .expect("load");
    let me = std::process::id();
    Array::<_, u32>::try_from(ebpf.map_mut("RELAY_TGID").unwrap())
        .unwrap()
        .set(0, &me, 0)
        .unwrap();
    let kbtf = Btf::from_sys_fs().unwrap();
    // sys_exit_* first, then the hooks.
    let mut order: Vec<(String, String)> = Vec::new();
    for (o, name) in programs::sys_exits(ARCH) {
        if sysno::nr_of(ARCH, *o).is_none() {
            continue;
        }
        order.push((
            name.to_string(),
            format!(
                "{}{}",
                ARCH.wrapper_prefix(),
                programs::syscall_fn(*o).unwrap()
            ),
        ));
    }
    for (name, a) in programs::hooks(ARCH) {
        let t = match a {
            programs::Attach::Lsm(t)
            | programs::Attach::TpBtf(t)
            | programs::Attach::FEntry(t)
            | programs::Attach::FExit(t) => t,
        };
        order.push((name.to_string(), t.to_string()));
    }
    // Experiments: RC_REMAP=prog=target,... attaches a program elsewhere.
    let remap = std::env::var("RC_REMAP").unwrap_or_default();
    for kv in remap.split(',').filter(|x| !x.is_empty()) {
        let (n, t) = kv.split_once('=').unwrap();
        for e in order.iter_mut().filter(|e| e.0 == n) {
            e.1 = t.to_string();
        }
    }
    let mut bad = 0;
    for (name, target) in order.iter().filter(|(n, _)| !skip.contains(n)) {
        let p = ebpf
            .program_mut(name)
            .unwrap_or_else(|| panic!("no program {name}"));
        let r = match p {
            Program::Lsm(l) => l.load(target, &kbtf).and_then(|_| l.attach().map(|_| ())),
            Program::BtfTracePoint(t) => t.load(target, &kbtf).and_then(|_| t.attach().map(|_| ())),
            Program::FEntry(f) => f.load(target, &kbtf).and_then(|_| f.attach().map(|_| ())),
            Program::FExit(f) => f.load(target, &kbtf).and_then(|_| f.attach().map(|_| ())),
            _ => panic!("unexpected program type for {name}"),
        };
        if let Err(e) = r {
            eprintln!("FAIL: {name} -> {target}: {e}");
            bad += 1;
        }
    }
    (ebpf, order, bad)
}

/// Make every recorded syscall once and check that each exit program ran.
fn selftest(ebpf: &Ebpf, order: &[(String, String)]) {
    std::fs::write("/proc/sys/kernel/bpf_stats_enabled", "1").expect("bpf_stats_enabled");
    // Every recorded syscall once, from a child (not the "relay").
    // SAFETY: fork, then only raw syscalls and _exit in the child.
    unsafe {
        let pid = libc::fork();
        if pid == 0 {
            for (nr, o) in ARCH.table() {
                let a = args(*o);
                libc::syscall(*nr as libc::c_long, a[0], a[1], a[2], a[3], a[4], a[5]);
            }
            libc::_exit(0);
        }
        let mut st = 0;
        libc::waitpid(pid, &mut st, 0);
    }
    let mut zero = Vec::new();
    println!("{:<32} {:>8}", "program", "run_cnt");
    for (name, target) in order {
        let n = run_count(ebpf.program(name).unwrap());
        println!(
            "{name:<32} {:>8}  ({target})",
            n.map(|v| v.to_string()).unwrap_or("?".into())
        );
        let exit_prog =
            name.starts_with("sys_exit_") || programs::exit_elsewhere(ARCH).any(|(_, p)| p == name);
        if exit_prog && n.unwrap_or(0) == 0 {
            zero.push(name.clone());
        }
    }
    if let Ok(secs) = std::env::var("RC_HOLD") {
        std::thread::sleep(std::time::Duration::from_secs(secs.parse().unwrap_or(5)));
    }
    if zero.is_empty() {
        println!("PASS: every syscall-exit program ran");
    } else {
        println!("FAIL: syscall-exit programs that never ran: {zero:?}");
        std::process::exit(1);
    }
}

/// Profile mode (see the module comment).
fn profile(path: &str, workloads: &str) {
    let list: Vec<(String, String)> = std::fs::read_to_string(workloads)
        .expect("workloads file")
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(n, c)| (n.to_string(), c.to_string()))
        .collect();
    let attach = std::env::var("RC_ATTACH").map_or(true, |v| v != "0");
    let stats = std::env::var("RC_STATS").is_ok_and(|v| v == "1");
    let skip: Vec<String> = std::env::var("RC_SKIP")
        .unwrap_or_default()
        .split(',')
        .filter(|x| !x.is_empty())
        .map(str::to_string)
        .collect();
    let stop = Arc::new(AtomicBool::new(false));
    let mut loaded = None;
    let mut drain = None;
    if attach {
        let (mut ebpf, order, bad) = load_and_attach(path, &skip);
        if bad > 0 {
            std::process::exit(1);
        }
        // The watched directories, as the relay fills them.
        let mut watched =
            HashMap::<_, [u64; 2], u8>::try_from(ebpf.map_mut("WATCHED").unwrap()).unwrap();
        for (i, d) in decide::WATCHED_DIRS.iter().enumerate() {
            let Ok(md) = std::fs::metadata(d) else {
                continue;
            };
            use std::os::unix::fs::MetadataExt;
            let key = decide::watch_key(decide::kernel_dev(md.dev()), md.ino());
            watched.insert(&key, &(i as u8), 0).unwrap();
        }
        // Drain the ring buffer every 20 ms, as the relay's forward loop.
        let mut rb = RingBuf::try_from(ebpf.take_map("EVENTS").unwrap()).unwrap();
        let s = stop.clone();
        drain = Some(std::thread::spawn(move || {
            let mut n = 0u64;
            while !s.load(Ordering::Relaxed) {
                while rb.next().is_some() {
                    n += 1;
                }
                let mut fd = libc::pollfd {
                    fd: rb.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: one valid pollfd.
                unsafe { libc::poll(&mut fd, 1, 20) };
            }
            n
        }));
        loaded = Some((ebpf, order));
    }
    if stats {
        std::fs::write("/proc/sys/kernel/bpf_stats_enabled", "1").expect("bpf_stats_enabled");
    }
    let snapshot = |l: &Option<(Ebpf, Vec<(String, String)>)>| -> Vec<(String, u64, u64)> {
        let Some((ebpf, order)) = l else {
            return Vec::new();
        };
        order
            .iter()
            .filter(|(n, _)| !skip.contains(n))
            .map(|(n, _)| {
                let p = ebpf.program(n).unwrap();
                (
                    n.clone(),
                    fdinfo(p, "run_cnt:").unwrap_or(0),
                    fdinfo(p, "run_time_ns:").unwrap_or(0),
                )
            })
            .collect()
    };
    for (name, cmd) in &list {
        let before = snapshot(&loaded);
        let t = Instant::now();
        let st = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(cmd)
            .status()
            .expect("spawn /bin/sh");
        let ms = t.elapsed().as_millis();
        println!(
            "time\t{name}\t{}",
            if st.success() { ms as i64 } else { -1 }
        );
        if stats {
            let after = snapshot(&loaded);
            for ((p, c0, t0), (_, c1, t1)) in before.iter().zip(after.iter()) {
                if c1 > c0 {
                    println!("stat\t{name}\t{p}\t{}\t{}", c1 - c0, t1 - t0);
                }
            }
        }
    }
    if stats {
        let _ = std::fs::write("/proc/sys/kernel/bpf_stats_enabled", "0");
    }
    stop.store(true, Ordering::Relaxed);
    if let Some(h) = drain {
        let n = h.join().unwrap_or(0);
        println!("records\t{n}");
        std::thread::sleep(Duration::from_millis(1));
    }
}
