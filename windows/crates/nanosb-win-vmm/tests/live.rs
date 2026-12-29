//! Tests that boot real WHP VMs (WIN-32..35, WIN-37).
//!
//! Ignored unless the crate is built with `NANOSB_LIVE_VM=1`. At run time:
//! - `NANOSB_DEPS_DIR`: krun.dll, libkrunfw.dll, krun-init, gvproxy.exe;
//! - `NANOSB_ROOT_IMAGE`: ext4 image of Alpine (busybox) with the nanosandbox
//!   exec-agent at `/usr/local/bin/exec-agent` (attached read-only, so the
//!   tests can share it).
//!
//! VMs run one at a time (a lock), each in its own temp run dir.
#![cfg(windows)]

use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use nanosb_win_vmm::{
    ConsoleMode, NetLink, Share, VmCommand, VmError, VmHandle, VmSpec, VsockBridge, EXIT_GRACEFUL,
    EXIT_KILLED,
};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn env_path(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("{name} is not set")))
}

struct Fixture {
    _lock: std::sync::MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    Fixture {
        _lock: ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner()),
        dir: tempfile::Builder::new().prefix("vmm").tempdir().unwrap(),
    }
}

impl Fixture {
    fn spec(&self, script: &str) -> VmSpec {
        let mut s = VmSpec::new(
            env_path("NANOSB_ROOT_IMAGE"),
            vec!["/bin/sh".into(), "-c".into(), script.into()],
            self.dir.path().join("run"),
        );
        s.root_disk.read_only = true;
        s.cpus = 2;
        s.memory_mib = 512;
        s.deps_dir = Some(env_path("NANOSB_DEPS_DIR"));
        s
    }

    fn spawn(&self, spec: VmSpec) -> VmHandle {
        VmCommand::new(spec)
            .boot_exe(env!("CARGO_BIN_EXE_nanosb-vm"))
            .spawn()
            .expect("spawn VM")
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("run").join("vm.log")).unwrap_or_default()
    }
}

/// Reads a whole stream on a thread.
fn collect(mut r: impl Read + Send + 'static) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = r.read_to_end(&mut s);
        String::from_utf8_lossy(&s).into_owned()
    })
}

/// The exit code of `vm`, or `None` for one that did not end within `limit`: it is
/// ended then.
fn wait_at_most(vm: &mut VmHandle, limit: Duration) -> Option<i32> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(code) = vm.try_wait().unwrap() {
            return Some(code);
        }
        if Instant::now() >= deadline {
            vm.kill().unwrap();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Lines of a stream, delivered through a channel.
fn lines(r: impl Read + Send + 'static) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for l in BufReader::new(r).lines() {
            let Ok(l) = l else { break };
            if tx.send(l.trim_end_matches('\r').to_string()).is_err() {
                break;
            }
        }
    });
    rx
}

fn wait_line(rx: &mpsc::Receiver<String>, needle: &str, t: Duration) -> Option<String> {
    let deadline = Instant::now() + t;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(l) if l.contains(needle) => return Some(l),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
}

/// Like [`wait_line`], but panics with the lines seen while waiting.
fn expect_line(rx: &mpsc::Receiver<String>, needle: &str, t: Duration) -> String {
    let deadline = Instant::now() + t;
    let mut seen = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(l) if l.contains(needle) => return l,
            Ok(l) => seen.push(l),
            Err(e) => panic!("no line with {needle:?} ({e:?}); seen: {seen:?}"),
        }
    }
}

// ---- WIN-32 ------------------------------------------------------------------

#[test]
#[cfg_attr(not(nanosb_live), ignore = "boots a VM: build with NANOSB_LIVE_VM=1")]
fn boots_alpine_and_reads_ok_from_the_console() {
    let f = fixture();
    let t = Instant::now();
    let mut vm = f.spawn(f.spec("echo ok; uname -m"));
    let out = collect(vm.take_stdout().unwrap());
    let code = vm.wait().unwrap();
    let out = out.join().unwrap();
    println!("boot+exit {} ms; stdout {out:?}", t.elapsed().as_millis());
    assert_eq!(code, 0, "log:\n{}", f.log());
    assert!(out.lines().any(|l| l.trim() == "ok"), "{out:?}");
    assert!(out.contains("x86_64"), "{out:?}");
}

#[test]
#[cfg_attr(not(nanosb_live), ignore = "boots a VM: build with NANOSB_LIVE_VM=1")]
fn guest_exit_code_is_the_vm_exit_code() {
    let f = fixture();
    for code in [7, 0, 1, 255] {
        let mut vm = f.spawn(f.spec(&format!("exit {code}")));
        let got = vm.wait().unwrap();
        println!("guest exit {code} -> VM exit {got}");
        assert_eq!(got, code, "log:\n{}", f.log());
    }
    // A workload killed by a signal: 128 + signal, as a shell reports it.
    let mut vm = f.spawn(f.spec("kill -9 $$"));
    assert_eq!(vm.wait().unwrap(), 137);
}

#[test]
#[cfg_attr(not(nanosb_live), ignore = "boots a VM: build with NANOSB_LIVE_VM=1")]
fn missing_command_gives_127() {
    let f = fixture();
    let mut s = f.spec("");
    s.command = vec!["/no/such/binary".into()];
    let mut vm = f.spawn(s);
    assert_eq!(vm.wait().unwrap(), 127);
}

#[test]
#[cfg_attr(not(nanosb_live), ignore = "boots a VM: build with NANOSB_LIVE_VM=1")]
fn env_workdir_and_data_disk() {
    let f = fixture();
    let data = f.dir.path().join("data.img");
    std::fs::File::create(&data)
        .unwrap()
        .set_len(1 << 20)
        .unwrap();
    let mut s = f.spec("echo \"$GREETING\"; pwd; dd if=/dev/vdb bs=512 count=1 2>/dev/null | wc -c; echo written > /dev/vdb");
    s.env
        .insert("GREETING".into(), "hello from the host".into());
    s.workdir = Some("/tmp".into());
    s.disks.push(nanosb_win_vmm::Disk::raw(data.clone(), false));
    let mut vm = f.spawn(s);
    let out = collect(vm.take_stdout().unwrap());
    assert_eq!(vm.wait().unwrap(), 0, "log:\n{}", f.log());
    let out = out.join().unwrap();
    assert!(out.contains("hello from the host"), "{out:?}");
    assert!(out.lines().any(|l| l.trim() == "/tmp"), "{out:?}");
    assert!(out.lines().any(|l| l.trim() == "512"), "{out:?}");
    let back = std::fs::read(&data).unwrap();
    assert_eq!(&back[..8], b"written\n");
}

#[test]
fn boot_errors_are_typed() {
    // No VM needed: validation fails before a process starts.
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("root.ext4");
    std::fs::write(&root, b"").unwrap();
    for f in ["krun.dll", "libkrunfw.dll"] {
        std::fs::write(d.path().join(f), b"x").unwrap();
    }
    let mut s = VmSpec::new(&root, vec!["/bin/true".into()], d.path().join("run"));
    s.deps_dir = Some(d.path().to_path_buf());
    let spawn = |s: VmSpec| {
        VmCommand::new(s)
            .boot_exe(env!("CARGO_BIN_EXE_nanosb-vm"))
            .spawn()
            .err()
            .expect("spawn must fail")
    };
    let e = spawn(s.clone());
    assert!(
        matches!(
            e,
            VmError::MissingDependency {
                name: "krun-init",
                ..
            }
        ),
        "{e:?}"
    );
    assert!(
        e.to_string()
            .contains("krun-init not found in the deps dir"),
        "{e}"
    );
    std::fs::write(d.path().join("krun-init"), b"x").unwrap();
    // WIN-37: limits.
    let mut big = s.clone();
    big.cpus = 17;
    assert!(matches!(
        spawn(big),
        VmError::TooManyCpus {
            requested: 17,
            max: 16
        }
    ));
    let mut big = s.clone();
    big.memory_mib = u32::MAX;
    let e = spawn(big);
    assert!(matches!(e, VmError::TooMuchMemory { .. }), "{e:?}");
    println!("{e}");
}

#[test]
fn a_broken_krun_dll_is_a_boot_error() {
    // nanosb-vm.exe itself fails to load a fake krun.dll: the owner gets
    // VmError::Boot with the reason, not an exit code.
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("root.ext4");
    std::fs::write(&root, b"").unwrap();
    for f in ["krun.dll", "libkrunfw.dll", "krun-init"] {
        std::fs::write(d.path().join(f), b"not a dll").unwrap();
    }
    let mut s = VmSpec::new(&root, vec!["/bin/true".into()], d.path().join("run"));
    s.deps_dir = Some(d.path().to_path_buf());
    let e = VmCommand::new(s)
        .boot_exe(env!("CARGO_BIN_EXE_nanosb-vm"))
        .spawn()
        .err()
        .expect("spawn must fail");
    assert!(
        matches!(e, VmError::Boot(ref m) if m.contains("krun.dll")),
        "{e:?}"
    );
}

// ---- WIN-33 ------------------------------------------------------------------

#[test]
#[cfg_attr(not(nanosb_live), ignore = "boots a VM: build with NANOSB_LIVE_VM=1")]
fn console_pipes_stdin_eof_and_separate_stderr() {
    let f = fixture();
    let mut vm =
        f.spawn(f.spec("cat; echo DONE; echo to-stderr >&2; [ -t 0 ] && echo TTY || echo NOTTY"));
    let out = collect(vm.take_stdout().unwrap());
    let err = collect(vm.take_stderr().unwrap());
    let mut stdin = vm.take_stdin().unwrap();
    stdin
        .write_all(b"hello-from-host-pipe\nsecond line\n")
        .unwrap();
    drop(stdin); // EOF must reach the guest's `cat`
    assert_eq!(vm.wait().unwrap(), 0, "log:\n{}", f.log());
    let (out, err) = (out.join().unwrap(), err.join().unwrap());
    assert_eq!(
        out, "hello-from-host-pipe\nsecond line\nDONE\nNOTTY\n",
        "stderr: {err:?}"
    );
    assert!(err.contains("to-stderr"), "{err:?}");
    assert!(!out.contains("to-stderr"));
}

#[test]
#[cfg_attr(not(nanosb_live), ignore = "boots a VM: build with NANOSB_LIVE_VM=1")]
fn console_tty_mode() {
    let f = fixture();
    let mut s = f.spec("[ -t 0 ] && [ -t 1 ] && echo TTY_YES; stty size; tty; echo to-stderr >&2; read line; echo \"GOT:$line\"");
    s.console = ConsoleMode::Tty {
        cols: 100,
        rows: 30,
    };
    let mut vm = f.spawn(s);
    let rx = lines(vm.take_stdout().unwrap());
    let mut stdin = vm.take_stdin().unwrap();
    assert!(
        wait_line(&rx, "TTY_YES", Duration::from_secs(60)).is_some(),
        "log:\n{}",
        f.log()
    );
    expect_line(&rx, "30 100", Duration::from_secs(10));
    // `tty` resolves the terminal by name (ttyname), not just isatty():
    // needs patch 0005 (console reopened on the final /dev).
    assert_eq!(
        expect_line(&rx, "/dev/", Duration::from_secs(10)),
        "/dev/console"
    );
    // stderr is merged into the terminal.
    expect_line(&rx, "to-stderr", Duration::from_secs(10));
    stdin.write_all(b"typed\r").unwrap();
    stdin.flush().unwrap();
    expect_line(&rx, "GOT:typed", Duration::from_secs(10));
    assert_eq!(vm.wait().unwrap(), 0);
}

/// The guest adds the console's ports while it boots, on a busy host after its init has
/// looked for them: without patch 0026 the workload's output is lost then.
#[test]
#[cfg_attr(not(nanosb_live), ignore = "boots a VM: build with NANOSB_LIVE_VM=1")]
fn the_first_output_is_there_on_a_busy_host() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    const VMS: usize = 40;
    let f = fixture();
    let over = AtomicBool::new(false);
    let (next, names) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let wrong = std::thread::scope(|scope| {
        for _ in 0..2 * cores {
            scope.spawn(|| {
                while !over.load(Ordering::Relaxed) {
                    std::hint::spin_loop();
                }
            });
        }
        let starters: Vec<_> = (0..cores.max(4))
            .map(|_| {
                scope.spawn(|| {
                    let mut wrong = Vec::new();
                    while next.fetch_add(1, Ordering::SeqCst) < VMS {
                        let n = names.fetch_add(1, Ordering::SeqCst);
                        let mut spec = f.spec("echo out; echo err >&2; exit 7");
                        spec.run_dir = f.dir.path().join(format!("run{n}"));
                        let mut vm = f.spawn(spec);
                        let out = collect(vm.take_stdout().unwrap());
                        let err = collect(vm.take_stderr().unwrap());
                        // (Its init waits ten seconds at most.)
                        let code = wait_at_most(&mut vm, Duration::from_secs(120));
                        let (out, err) = (out.join().unwrap(), err.join().unwrap());
                        if (code, out.as_str(), err.as_str()) != (Some(7), "out\n", "err\n") {
                            let how = code.map_or("did not end".into(), |c| format!("exit {c}"));
                            wrong.push(format!("VM {n}: {how}, {out:?}, {err:?}"));
                        }
                    }
                    wrong
                })
            })
            .collect();
        let ended: Vec<_> = starters.into_iter().map(|t| t.join()).collect();
        over.store(true, Ordering::Relaxed);
        ended
            .into_iter()
            .flat_map(|w| w.unwrap())
            .collect::<Vec<_>>()
    });
    assert!(wrong.is_empty(), "{} of {VMS}: {wrong:#?}", wrong.len());
}

// ---- WIN-34 ------------------------------------------------------------------

/// A client like `nanosb_platform::local::LocalStream::connect` on Windows:
/// opens the endpoint's pipe and checks who serves it.
fn connect_endpoint(endpoint: &std::path::Path, vm_pid: u32) -> std::fs::File {
    use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
    let name = nanosb_win_vmm::endpoint_name(endpoint);
    let f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&name)
        .unwrap_or_else(|e| panic!("open {name}: {e}"));
    let mut pid = 0;
    assert_ne!(
        unsafe { GetNamedPipeServerProcessId(f.as_raw_handle() as _, &mut pid) },
        0
    );
    assert_eq!(pid, vm_pid, "the endpoint is served by the VM process");
    f
}

fn frame(f: &mut impl Write, v: &serde_json::Value) {
    let b = v.to_string();
    f.write_all(&(b.len() as u32).to_le_bytes()).unwrap();
    f.write_all(b.as_bytes()).unwrap();
}

/// One exec-agent request; `None` if the connection ended before `exit`
/// (agent not listening yet).
fn agent_exec(
    endpoint: &std::path::Path,
    pid: u32,
    cmd: &str,
    args: &[&str],
) -> Option<(i64, String)> {
    let mut s = connect_endpoint(endpoint, pid);
    frame(&mut s, &serde_json::json!({"command": cmd, "args": args}));
    agent_answer(s)
}

fn agent_answer(mut s: impl Read) -> Option<(i64, String)> {
    let mut out = String::new();
    loop {
        let mut len = [0u8; 4];
        s.read_exact(&mut len).ok()?;
        let mut buf = vec![0u8; u32::from_le_bytes(len) as usize];
        s.read_exact(&mut buf).ok()?;
        let v: serde_json::Value = serde_json::from_slice(&buf).unwrap();
        match v["type"].as_str() {
            Some("stdout") => out.push_str(v["data"].as_str().unwrap_or("")),
            Some("exit") => return Some((v["code"].as_i64().unwrap(), out)),
            Some("error") => panic!("agent error: {v}"),
            _ => {}
        }
    }
}

#[test]
#[cfg_attr(not(nanosb_live), ignore = "boots a VM: build with NANOSB_LIVE_VM=1")]
fn vsock_bridge_round_trip_with_the_exec_agent() {
    let f = fixture();
    let endpoint = f.dir.path().join("agent.sock");
    let mut s = f.spec("exec /usr/local/bin/exec-agent 1024");
    s.vsock.push(VsockBridge {
        guest_port: 1024,
        endpoint: endpoint.clone(),
    });
    let mut vm = f.spawn(s);
    let err = lines(vm.take_stderr().unwrap());
    assert!(
        wait_line(
            &err,
            "listening on vsock port 1024",
            Duration::from_secs(60)
        )
        .is_some(),
        "log:\n{}",
        f.log()
    );
    assert!(endpoint.exists(), "marker file at the endpoint path");
    let pid = vm.pid();
    let t = Instant::now();
    let (code, out) = agent_exec(&endpoint, pid, "/bin/uname", &["-a"]).expect("agent round trip");
    println!(
        "AGENT exit={code} rtt_ms={} stdout={}",
        t.elapsed().as_millis(),
        out.trim()
    );
    assert_eq!(code, 0);
    assert!(out.contains("Linux") && out.contains("x86_64"), "{out:?}");
    // Larger payload both ways (~200 KB request and response), several
    // connections in a row. Split into 4 arguments: Linux caps a single
    // argv string at 128 KiB (MAX_ARG_STRLEN).
    let chunk = "x".repeat(50_000);
    let args = [chunk.as_str(); 4];
    for i in 0..5 {
        let (code, out) = agent_exec(&endpoint, pid, "/bin/echo", &args).expect("agent round trip");
        assert_eq!(code, 0, "round {i}");
        assert_eq!(out.trim_end(), args.join(" "), "round {i}");
    }
    // More output than all the buffers on the way hold, for a client that reads
    // only after a while: the guest waits, and nothing of it is lost.
    let numbers = "i=0; while [ $i -lt 300000 ]; do echo $i; i=$((i+1)); done";
    let mut s = connect_endpoint(&endpoint, pid);
    frame(
        &mut s,
        &serde_json::json!({"command": "/bin/sh", "args": ["-c", numbers]}),
    );
    std::thread::sleep(Duration::from_secs(2));
    // (Others are answered meanwhile.)
    let (code, _) = agent_exec(&endpoint, pid, "/bin/true", &[]).expect("agent round trip");
    assert_eq!(code, 0);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || drop(tx.send(agent_answer(s))));
    let answer = rx.recv_timeout(Duration::from_secs(120));
    let (code, out) = answer.expect("the output has no end").expect("whole");
    assert_eq!(code, 0);
    let whole: String = (0..300_000).map(|i| format!("{i}\n")).collect();
    assert!(out == whole, "{} of {} bytes", out.len(), whole.len());
    let (code, _) = agent_exec(&endpoint, pid, "/bin/sh", &["-c", "exit 3"]).unwrap();
    assert_eq!(code, 3);
    assert_eq!(vm.stop(false, Duration::ZERO).unwrap(), EXIT_KILLED);
    let gone = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(nanosb_win_vmm::endpoint_name(&endpoint));
    assert!(
        gone.is_err(),
        "endpoint still served after the VM was killed"
    );
}

// ---- WIN-35 ------------------------------------------------------------------

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

/// NTP-style probe through the console: (guest - host midpoint, rtt/2).
fn probe(
    stdin: &mut impl Write,
    rx: &mpsc::Receiver<String>,
    wait: Duration,
) -> Option<(f64, f64)> {
    while rx.try_recv().is_ok() {}
    let t0 = now();
    stdin.write_all(b"p\n").ok()?;
    stdin.flush().ok()?;
    let l = wait_line(rx, "PROBE ", wait)?;
    let t1 = now();
    let g: f64 = l.trim().strip_prefix("PROBE ")?.parse().ok()?;
    Some((g - (t0 + t1) / 2.0, (t1 - t0) / 2.0))
}

const PROBE_SH: &str = r#"echo "CLOCKSOURCE: $(cat /sys/devices/system/clocksource/clocksource0/current_clocksource)"
while read -r _; do
  echo "PROBE $(adjtimex | awk '/tv_sec/{s=$NF} /tv_usec/{u=$NF} END{printf "%d.%06d", s, u}')"
done"#;

#[test]
#[cfg_attr(not(nanosb_live), ignore = "boots a VM: build with NANOSB_LIVE_VM=1")]
fn pause_freezes_the_guest_and_its_clock_follows_the_host() {
    let f = fixture();
    let mut vm = f.spawn(f.spec(PROBE_SH));
    let rx = lines(vm.take_stdout().unwrap());
    let mut stdin = vm.take_stdin().unwrap();
    let cs = wait_line(&rx, "CLOCKSOURCE", Duration::from_secs(60)).expect("guest booted");
    println!("{cs}");
    // Let timesync correct the boot-time RTC offset.
    let boot = Instant::now();
    let mut before = loop {
        if let Some(r) = probe(&mut stdin, &rx, Duration::from_secs(2)) {
            if r.0.abs() + r.1 < 0.5 || boot.elapsed() > Duration::from_secs(20) {
                break r;
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    let pause = Duration::from_secs(10);
    for cycle in 1..=3 {
        vm.pause().unwrap();
        assert!(vm.is_paused());
        // Frozen: a probe gets no answer while paused.
        assert!(
            probe(&mut stdin, &rx, Duration::from_secs(2)).is_none(),
            "guest answered while paused"
        );
        std::thread::sleep(pause - Duration::from_secs(2));
        vm.resume().unwrap();
        assert!(vm.try_wait().unwrap().is_none(), "VM survived the pause");
        // The probe sent while paused is answered now; consume that answer
        // so the next probe is timed on its own.
        assert!(
            wait_line(&rx, "PROBE ", Duration::from_secs(10)).is_some(),
            "no answer to the probe sent while paused"
        );
        let first = probe(&mut stdin, &rx, Duration::from_secs(10)).expect("answer after resume");
        std::thread::sleep(Duration::from_secs(3));
        let after =
            probe(&mut stdin, &rx, Duration::from_secs(10)).expect("answer 3 s after resume");
        println!(
            "PAUSE_CYCLE {cycle} before={:+.3} first={:+.3}(rtt/2 {:.3}) after_3s={:+.3}(rtt/2 {:.3})",
            before.0, first.0, first.1, after.0, after.1
        );
        assert!(
            first.0.abs() + first.1 < 1.0,
            "cycle {cycle}: guest clock off by {:+.3} s after resume",
            first.0
        );
        assert!(
            after.0.abs() + after.1 < 1.0,
            "cycle {cycle}: guest clock off by {:+.3} s 3 s after resume",
            after.0
        );
        before = after;
    }
    // Stop while paused: still graceful.
    vm.pause().unwrap();
    assert_eq!(
        vm.stop(true, Duration::from_secs(10)).unwrap(),
        EXIT_GRACEFUL
    );
}

#[test]
#[cfg_attr(not(nanosb_live), ignore = "boots a VM: build with NANOSB_LIVE_VM=1")]
fn graceful_stop_exits_143_and_kill_exits_137() {
    let f = fixture();
    let mut vm = f.spawn(f.spec("echo READY; sleep 600"));
    let rx = lines(vm.take_stdout().unwrap());
    assert!(
        wait_line(&rx, "READY", Duration::from_secs(60)).is_some(),
        "log:\n{}",
        f.log()
    );
    vm.ping().unwrap();
    let t = Instant::now();
    assert_eq!(
        vm.stop(true, Duration::from_secs(10)).unwrap(),
        EXIT_GRACEFUL
    );
    println!("graceful stop {} ms", t.elapsed().as_millis());
    assert!(matches!(vm.pause(), Err(VmError::Exited)));

    let mut vm = f.spawn(f.spec("echo READY; sleep 600"));
    let rx = lines(vm.take_stdout().unwrap());
    assert!(wait_line(&rx, "READY", Duration::from_secs(60)).is_some());
    assert_eq!(vm.kill().unwrap(), EXIT_KILLED);
    // Stop after exit returns the recorded code.
    assert_eq!(vm.stop(true, Duration::from_secs(1)).unwrap(), EXIT_KILLED);
}

/// Helper process for the next test: spawns a VM, prints its pid, waits.
#[test]
#[ignore = "helper, started by vm_dies_with_its_owner"]
fn owner_helper() {
    if std::env::var_os("NANOSB_OWNER_HELPER").is_none() {
        return;
    }
    let d = env_path("NANOSB_OWNER_HELPER");
    let mut s = VmSpec::new(
        env_path("NANOSB_ROOT_IMAGE"),
        vec!["/bin/sleep".into(), "600".into()],
        d.join("run"),
    );
    s.root_disk.read_only = true;
    s.memory_mib = 256;
    s.cpus = 1;
    s.deps_dir = Some(env_path("NANOSB_DEPS_DIR"));
    let vm = VmCommand::new(s)
        .boot_exe(env!("CARGO_BIN_EXE_nanosb-vm"))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    println!("VM_PID {}", vm.pid());
    std::io::stdout().flush().unwrap();
    std::thread::sleep(Duration::from_secs(600));
    drop(vm);
}

#[test]
#[cfg_attr(not(nanosb_live), ignore = "boots a VM: build with NANOSB_LIVE_VM=1")]
fn vm_dies_with_its_owner() {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    let f = fixture();
    let mut owner = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "owner_helper",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("NANOSB_OWNER_HELPER", f.dir.path())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let rx = lines(owner.stdout.take().unwrap());
    let l = wait_line(&rx, "VM_PID ", Duration::from_secs(60)).expect("helper started a VM");
    let pid: u32 = l.trim().rsplit(' ').next().unwrap().parse().unwrap();
    let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    assert!(!h.is_null(), "VM process {pid} is running");
    std::thread::sleep(Duration::from_secs(3));
    owner.kill().unwrap(); // TerminateProcess: no cleanup code runs in the owner
    let _ = owner.wait();
    let r = unsafe { WaitForSingleObject(h, 10_000) };
    unsafe { CloseHandle(h) };
    assert_eq!(r, WAIT_OBJECT_0, "VM process {pid} outlived its owner");
}

// ---- WIN-37 ------------------------------------------------------------------

#[test]
#[cfg_attr(not(nanosb_live), ignore = "boots a VM: build with NANOSB_LIVE_VM=1")]
fn vcpu_cap_and_memory_reach_the_guest() {
    let f = fixture();
    for (cpus, mem) in [(1u8, 256u32), (4, 1024), (16, 2048)] {
        let mut s = f.spec("nproc; awk '/MemTotal/{print $2}' /proc/meminfo");
        s.cpus = cpus;
        s.memory_mib = mem;
        let mut vm = f.spawn(s);
        let out = collect(vm.take_stdout().unwrap());
        assert_eq!(vm.wait().unwrap(), 0, "log:\n{}", f.log());
        let out = out.join().unwrap();
        let mut it = out.lines();
        let nproc: u32 = it.next().unwrap().trim().parse().unwrap();
        let kb: u64 = it.next().unwrap().trim().parse().unwrap();
        println!("cpus={cpus} mem={mem} MiB -> nproc={nproc} MemTotal={kb} kB");
        assert_eq!(nproc, u32::from(cpus));
        assert!(
            kb > u64::from(mem) * 1024 * 8 / 10 && kb <= u64::from(mem) * 1024,
            "{kb} kB for {mem} MiB"
        );
    }
}

// ---- virtio-net (spec accepts gvproxy's socket; sidecar is WIN-36) -------------

#[test]
#[cfg_attr(not(nanosb_live), ignore = "boots a VM: build with NANOSB_LIVE_VM=1")]
fn virtio_net_to_gvproxy() {
    let f = fixture();
    let gv = nanosb_win_net::Gvproxy::start(&nanosb_win_net::GvproxyConfig::new(
        env_path("NANOSB_DEPS_DIR").join("gvproxy.exe"),
        f.dir.path().join("net"),
    ))
    .unwrap();
    let mut s = f.spec("ip -4 addr show eth0 | grep -o 'inet [0-9.]*'; ip route | grep default");
    s.net = Some(NetLink {
        socket: gv.vm_link().to_path_buf(),
        mac: nanosb_win_vmm::spec::DEFAULT_MAC,
    });
    let mut vm = f.spawn(s);
    let out = collect(vm.take_stdout().unwrap());
    assert_eq!(vm.wait().unwrap(), 0, "log:\n{}", f.log());
    let out = out.join().unwrap();
    assert!(out.contains("inet 192.168.127.2"), "{out:?}");
    assert!(out.contains("default via 192.168.127.1"), "{out:?}");
}

/// WIN-36 end to end: the guest reaches the internet through gvproxy (DNS
/// via the gateway, then HTTP), and a host port exposed on 127.0.0.1 reaches
/// a guest listener; after `unexpose` the host port is closed.
#[test]
#[cfg_attr(not(nanosb_live), ignore = "boots a VM: build with NANOSB_LIVE_VM=1")]
fn guest_internet_and_port_forward() {
    use std::io::Read as _;
    use std::net::TcpStream;
    use std::time::{Duration, Instant};

    let f = fixture();
    let gv = nanosb_win_net::Gvproxy::start(&nanosb_win_net::GvproxyConfig::new(
        env_path("NANOSB_DEPS_DIR").join("gvproxy.exe"),
        f.dir.path().join("net"),
    ))
    .unwrap();
    // Internet first, then serve one line on :8080 until the host has read it.
    let mut s = f.spec(
        "echo RESOLV_BEGIN; ls -la /etc/resolv.conf 2>&1; cat /etc/resolv.conf 2>&1; echo RESOLV_END; \
         nslookup example.com 2>&1 | tail -3; \
         wget -T 20 -O /tmp/page http://example.com/ 2>&1; echo wget_exit=$?; \
         grep -o 'Example Domain' /tmp/page | head -1; \
         echo forwarded-hello | nc -l -p 8080; echo nc_exit=$?; sleep 120",
    );
    // A sandbox's own writable root, as in production: krun-init writes the
    // DHCP nameserver (gvproxy's gateway) to /etc/resolv.conf, which the
    // shared read-only fixture root cannot take.
    let root = f.dir.path().join("root.ext4");
    std::fs::copy(env_path("NANOSB_ROOT_IMAGE"), &root).unwrap();
    s.root_disk.path = root;
    s.root_disk.read_only = false;
    s.net = Some(NetLink {
        socket: gv.vm_link().to_path_buf(),
        mac: nanosb_win_vmm::spec::DEFAULT_MAC,
    });
    let mut vm = f.spawn(s);
    let out = collect(vm.take_stdout().unwrap());

    let host = gv
        .expose(0, 8080, nanosb_win_net::Protocol::Tcp)
        .expect("expose");
    assert!(host.ip().is_loopback(), "{host}");
    let deadline = Instant::now() + Duration::from_secs(60);
    let got = loop {
        if let Ok(mut c) = TcpStream::connect_timeout(&host, Duration::from_secs(2)) {
            c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut buf = String::new();
            let _ = c.read_to_string(&mut buf);
            if buf.contains("forwarded-hello") {
                break buf;
            }
        }
        assert!(
            Instant::now() < deadline,
            "no data through {host}; log:\n{}",
            f.log()
        );
        std::thread::sleep(Duration::from_millis(300));
    };
    assert_eq!(got.trim(), "forwarded-hello");

    // Remove the forward while the VM (and so gvproxy) is still running.
    gv.unexpose(host, nanosb_win_net::Protocol::Tcp)
        .expect("unexpose");
    assert!(
        gv.forwards()
            .unwrap()
            .iter()
            .all(|fw| fw.local != host.to_string()),
        "forward still listed after unexpose"
    );
    assert!(
        TcpStream::connect_timeout(&host, Duration::from_secs(2)).is_err(),
        "{host} still accepts connections after unexpose"
    );

    assert_eq!(
        vm.stop(true, Duration::from_secs(10)).unwrap(),
        143,
        "log:\n{}",
        f.log()
    );
    let out = out.join().unwrap();
    assert!(
        out.contains("wget_exit=0") && out.contains("Example Domain"),
        "guest did not reach the internet: {out:?}\nlog:\n{}",
        f.log()
    );
    assert!(out.contains("nc_exit=0"), "{out:?}");
}

// ---- virtio-fs shares ----------------------------------------------------------

/// A directory every user can read and none can modify without admin:
/// `%SystemRoot%\System32\drivers\etc` (owned by TrustedInstaller/SYSTEM;
/// Users have read and execute).
fn system_read_only_dir() -> PathBuf {
    env_path("SystemRoot")
        .join("System32")
        .join("drivers")
        .join("etc")
}

/// Whether NTFS treats names in `dir` case-sensitively.
fn is_case_sensitive(dir: &std::path::Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FileCaseSensitiveInfo, GetFileInformationByHandleEx, FILE_CASE_SENSITIVE_INFO,
        FILE_FLAG_BACKUP_SEMANTICS,
    };
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(dir)
        .unwrap();
    let mut info = FILE_CASE_SENSITIVE_INFO { Flags: 0 };
    let ok = unsafe {
        GetFileInformationByHandleEx(
            f.as_raw_handle(),
            FileCaseSensitiveInfo,
            (&raw mut info).cast(),
            std::mem::size_of::<FILE_CASE_SENSITIVE_INFO>() as u32,
        )
    };
    assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
    info.Flags & 1 != 0
}

/// A read-only share needs only read access: a directory the user can read
/// but not modify boots and is readable in the guest; changes are refused
/// (EROFS), and a user-owned read-only share is left as it is (not made
/// case-sensitive).
#[test]
#[cfg_attr(not(nanosb_live), ignore = "boots a VM: build with NANOSB_LIVE_VM=1")]
fn read_only_share_of_a_directory_the_user_cannot_modify() {
    let f = fixture();
    let sys = system_read_only_dir();
    // The premise: this user cannot change the directory.
    let probe = sys.join(format!("nanosb-probe-{}", std::process::id()));
    let e = std::fs::write(&probe, b"x").expect_err("the test user must not be able to write");
    assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied, "{e}");
    let hosts_len = std::fs::metadata(sys.join("hosts")).unwrap().len();

    let own = f.dir.path().join("own ro Vaća");
    std::fs::create_dir(&own).unwrap();
    std::fs::write(own.join("Hello.txt"), b"from the host\n").unwrap();
    assert!(
        !is_case_sensitive(&own),
        "premise: a new dir is not case-sensitive"
    );

    let mut s = f.spec(
        "mount -t tmpfs tmp /mnt && mkdir /mnt/sys /mnt/own || exit 8; \
         mount -t virtiofs sysro /mnt/sys && mount -t virtiofs ownro /mnt/own || exit 9; \
         ls /mnt/sys | grep -x hosts; echo HOSTS_BYTES=$(wc -c < /mnt/sys/hosts | tr -d ' '); \
         cat /mnt/own/Hello.txt; \
         touch /mnt/own/new 2>&1; echo TOUCH=$?; \
         echo changed > /mnt/own/Hello.txt 2>&1; echo WRITE=$?",
    );
    s.shares = vec![
        Share::read_only("sysro", &sys),
        Share::read_only("ownro", &own),
    ];
    let t = Instant::now();
    let mut vm = f.spawn(s);
    println!("spawn returned after {} ms", t.elapsed().as_millis());
    let out = collect(vm.take_stdout().unwrap());
    let code = vm.wait().unwrap();
    let out = out.join().unwrap();
    println!("guest: {out:?}");
    assert_eq!(code, 0, "out {out:?}\nlog:\n{}", f.log());
    assert!(out.lines().any(|l| l.trim() == "hosts"), "{out:?}");
    assert!(
        out.contains(&format!("HOSTS_BYTES={hosts_len}")),
        "{out:?} (host: {hosts_len} bytes)"
    );
    assert!(out.contains("from the host"), "{out:?}");
    assert!(out.contains("Read-only file system"), "{out:?}");
    assert!(
        !out.contains("TOUCH=0") && !out.contains("WRITE=0"),
        "{out:?}"
    );
    assert_eq!(
        std::fs::read(own.join("Hello.txt")).unwrap(),
        b"from the host\n"
    );
    assert!(!own.join("new").exists());
    assert!(!is_case_sensitive(&own), "a read-only share was changed");
    let log = f.log();
    assert!(!log.contains("delete-child"), "log:\n{log}");
    assert!(log.contains("share sysro: read-only"), "log:\n{log}");
}

/// A writable share is the user's directory as it is: nothing in it is made
/// case-sensitive, a file that a program on Windows holds open stops no start,
/// and the guest sees names as Windows does, as a guest on macOS on its
/// case-insensitive disk: `A` is `a`.
#[test]
#[cfg_attr(not(nanosb_live), ignore = "boots a VM: build with NANOSB_LIVE_VM=1")]
fn a_writable_share_leaves_the_directory_as_it_is() {
    use std::os::windows::fs::OpenOptionsExt;
    let f = fixture();
    let own = f.dir.path().join("own rw Vaća");
    std::fs::create_dir_all(own.join("Sub")).unwrap();
    for (file, text) in [
        ("a", "host a\n"),
        ("b", "host b\n"),
        ("c", "c"),
        ("Sub/inner", "inner\n"),
        ("held", "h\n"),
    ] {
        std::fs::write(own.join(file), text).unwrap();
    }
    // Can't be moved while it is open: FILE_SHARE_READ only.
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(own.join("held"))
        .unwrap();
    let mut s = f.spec(
        "mount -t tmpfs tmp /mnt && mkdir /mnt/s && mount -t virtiofs own /mnt/s || exit 9; \
         cd /mnt/s; echo LOOKUP=$(cat A) $(cat sub/INNER); \
         echo more >> A; echo CREATE=$(ls | tr '\\n' ' '); \
         mkdir sub 2>/dev/null; echo MKDIR=$?; \
         mv b y && mv y B; echo RENAMED=$(ls | tr '\\n' ' ') $(cat b); \
         mv c C; echo DIRECT=$? $(ls | grep -i '^c$') $(cat c)$(cat C); \
         mkdir New && echo n > New/File; echo NEW=$(cat new/file); \
         rm a; echo REMOVED=$(ls | tr '\\n' ' ')",
    );
    s.shares = vec![Share::new("own", &own)];
    let mut vm = f.spawn(s);
    let out = collect(vm.take_stdout().unwrap());
    let code = vm.wait().unwrap();
    let out = out.join().unwrap();
    println!("guest: {out:?}");
    assert_eq!(code, 0, "out {out:?}\nlog:\n{}", f.log());
    for line in [
        "LOOKUP=host a inner",
        "CREATE=Sub a b c held",
        "MKDIR=1",
        "RENAMED=B Sub a c held host b",
        // As in a guest on macOS (tried there): it succeeds, and the name stays, since
        // Linux takes both names for the same file.
        "DIRECT=0 c cc",
        "NEW=n",
        "REMOVED=B New Sub c held",
    ] {
        assert!(out.lines().any(|l| l.trim() == line), "{line}: {out:?}");
    }
    drop(held);
    for dir in ["", "Sub", "New"] {
        assert!(!is_case_sensitive(&own.join(dir)), "{dir:?} was changed");
    }
    assert!(f.log().contains("share own: left as it is"), "{}", f.log());
    assert!(vm.notices().is_empty(), "{:?}", vm.notices());
}

/// A share of nanosandbox's own keeps names that differ only in case apart.
#[test]
#[cfg_attr(not(nanosb_live), ignore = "boots a VM: build with NANOSB_LIVE_VM=1")]
fn a_share_made_case_sensitive_keeps_names_apart() {
    let f = fixture();
    let ours = f.dir.path().join("ours");
    std::fs::create_dir_all(ours.join("Sub")).unwrap();
    std::fs::write(ours.join("a"), "a\n").unwrap();
    let mut s = f.spec(
        "mount -t tmpfs tmp /mnt && mkdir /mnt/s && mount -t virtiofs ours /mnt/s || exit 9; \
         cd /mnt/s; echo big > A; mkdir sub; echo NAMES=$(ls | tr '\\n' ' ') $(cat a A)",
    );
    s.shares = vec![Share::new("ours", &ours).made_case_sensitive()];
    let mut vm = f.spawn(s);
    let out = collect(vm.take_stdout().unwrap());
    let code = vm.wait().unwrap();
    let out = out.join().unwrap();
    assert_eq!(code, 0, "out {out:?}\nlog:\n{}", f.log());
    assert!(
        out.lines().any(|l| l.trim() == "NAMES=A Sub a sub a big"),
        "{out:?}"
    );
    assert!(is_case_sensitive(&ours) && is_case_sensitive(&ours.join("Sub")));
}

/// A failure preparing the VM (here a share to be made case-sensitive, of a
/// directory the user cannot modify) is `spawn`'s error, at once and with the reason; no
/// VM is left running to exit later.
#[test]
#[cfg_attr(not(nanosb_live), ignore = "boots a VM: build with NANOSB_LIVE_VM=1")]
fn share_preparation_failure_fails_spawn_promptly() {
    let f = fixture();
    let mut s = f.spec("echo SHOULD-NOT-RUN; sleep 600");
    s.shares = vec![Share::new("sysrw", system_read_only_dir()).made_case_sensitive()];
    let t = Instant::now();
    let r = VmCommand::new(s)
        .boot_exe(env!("CARGO_BIN_EXE_nanosb-vm"))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    let took = t.elapsed();
    println!("spawn failed after {} ms", took.as_millis());
    let e = r.err().expect("spawn must fail");
    println!("{e}");
    assert!(
        matches!(e, VmError::Boot(ref m) if m.contains("prepare share sysrw")),
        "{e:?}\nlog:\n{}",
        f.log()
    );
    assert!(!e.to_string().contains("failed: VM boot failed"), "{e}");
    assert!(took < Duration::from_secs(15), "took {took:?}");
}

/// `spawn` returns a VM that is ready: its control channel answers at once.
#[test]
#[cfg_attr(not(nanosb_live), ignore = "boots a VM: build with NANOSB_LIVE_VM=1")]
fn spawn_returns_a_ready_vm() {
    let f = fixture();
    let mut vm = f.spawn(f.spec("sleep 600"));
    let t = Instant::now();
    vm.ping().unwrap();
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    assert!(f.log().contains("running"), "log:\n{}", f.log());
    assert_eq!(vm.kill().unwrap(), EXIT_KILLED);
}
