//! `nanosb supervise --foreground` of a sandbox whose root is a folder, as the
//! containerd shim starts it: it passes on the exit code of the program, tells a
//! program that ran from a start that failed, and writes `supervisor.pid`.
//!
//! Then `nanosb run` of an image, and what the shim asks its sandbox's own
//! control socket for: `hello`, a terminal with input and a resize, `wait` and
//! `kill`.
//!
//!   cargo build -p nanosb-cli
//!   (macOS: codesign target/debug/nanosb with runtime/entitlements.plist)
//!   NANOSB_CLI=target/debug/nanosb \
//!     cargo test -p nanosb-client --test supervise_live -- --ignored --nocapture
//!
//! `NANOSB_CLI` is `nanosb` (default: beside `NANOSB_RUNTIME_BIN`, else above the
//! test binary). Needs libkrun + libkrunfw, gvproxy and the exec agent
//! (`<NANOSB_HOME>/guest-bin`), and KVM or Hypervisor.framework: without them
//! every test fails, none is skipped. The folder sandboxes need no image and no
//! network; the others run `NANOSB_TEST_IMAGE` (default `library/alpine:latest`).
//!
//! Every sandbox asks for one vCPU: the tests run beside each other, one for each
//! core, and the host admits two vCPUs for each core.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use nanosb_client::connection::Connection;
use nanosb_client::{sandbox_control_socket, SandboxClient};
use nanosb_protocol::{
    Capability, ErrorCode, ExecRequest, GuestEvent, HelloRequest, Request, Response, SandboxState,
};

mod live_common;
use live_common::{pid_alive, read_logs, read_state, reset_state};

fn nanosb() -> PathBuf {
    if let Some(p) = std::env::var_os("NANOSB_CLI") {
        return p.into();
    }
    if let Some(p) = std::env::var_os("NANOSB_RUNTIME_BIN") {
        return Path::new(&p).with_file_name("nanosb");
    }
    let exe = std::env::current_exe().unwrap();
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join("nanosb"))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("nanosb not found above {}", exe.display()))
}

/// Fails the test on a machine that can't run a sandbox, and says what is
/// missing: `nanosb doctor` checks KVM or Hypervisor.framework and the runtime's
/// files.
#[track_caller]
fn needs_a_working_host() {
    static DOCTOR: OnceLock<(bool, String)> = OnceLock::new();
    let (ok, said) =
        DOCTOR.get_or_init(
            || match output(Command::new(nanosb()).arg("doctor"), ANSWER) {
                Ok(out) => (out.status.success(), said(&out)),
                Err(e) => (false, e.to_string()),
            },
        );
    assert!(ok, "no sandbox can run here, `nanosb doctor` says:\n{said}");
}

fn said(out: &Output) -> String {
    let text = |bytes| String::from_utf8_lossy(bytes);
    format!("{}{}", text(&out.stdout), text(&out.stderr))
}

/// `Command::output` with a limit: a program that is still there after it is
/// killed, and the error has what it said. Its output goes to files, so it can
/// say any amount, and what it leaves running holds nothing up.
fn output(cmd: &mut Command, within: Duration) -> std::io::Result<Output> {
    let (out, err) = (
        tempfile::NamedTempFile::new()?,
        tempfile::NamedTempFile::new()?,
    );
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(out.reopen()?)
        .stderr(err.reopen()?)
        .spawn()?;
    let deadline = Instant::now() + within;
    let (status, late) = loop {
        if let Some(status) = child.try_wait()? {
            break (status, false);
        }
        if Instant::now() > deadline {
            child.kill()?;
            break (child.wait()?, true);
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let out = Output {
        status,
        stdout: std::fs::read(out.path())?,
        stderr: std::fs::read(err.path())?,
    };
    if late {
        let what = format!("no end after {within:?}: {cmd:?}\n{}", said(&out));
        return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, what));
    }
    Ok(out)
}

/// `nanosb rm -f`, for a drop: it never panics.
fn remove(name: &str) {
    if let Err(e) = output(Command::new(nanosb()).args(["rm", "-f", name]), ANSWER) {
        eprintln!("{name} is not removed: {e}");
    }
}

/// A static program for the guest, which has this machine's architecture: an ELF
/// header, one segment, and the code. No compiler for Linux is needed.
fn program(code: &[u8]) -> Vec<u8> {
    const AT: u64 = 0x40_0000;
    let machine: u16 = if cfg!(target_arch = "x86_64") {
        62
    } else {
        183
    };
    let size = (64 + 56 + code.len()) as u64;
    let mut elf = b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0".to_vec();
    let mut put = |bytes: &[u8]| elf.extend_from_slice(bytes);
    // An executable of this machine, its entry, and where the segment's header is.
    put(&2u16.to_le_bytes());
    put(&machine.to_le_bytes());
    put(&1u32.to_le_bytes());
    for v in [AT + 64 + 56, 64, 0] {
        put(&v.to_le_bytes());
    }
    put(&0u32.to_le_bytes());
    for v in [64u16, 56, 1, 0, 0, 0] {
        put(&v.to_le_bytes());
    }
    // PT_LOAD, readable and executable: the whole file.
    put(&1u32.to_le_bytes());
    put(&5u32.to_le_bytes());
    for v in [0, AT, AT, size, size, 0x1_0000] {
        put(&v.to_le_bytes());
    }
    put(code);
    elf
}

/// `exit(code)`.
fn exits(code: u8) -> Vec<u8> {
    if cfg!(target_arch = "x86_64") {
        // mov edi, code; mov eax, 60; syscall
        program(&[0xbf, code, 0, 0, 0, 0xb8, 60, 0, 0, 0, 0x0f, 0x05])
    } else {
        // mov x0, code; mov x8, 93; svc 0
        let mov = 0xd280_0000u32;
        let code = [mov | u32::from(code) << 5, mov | 93 << 5 | 8, 0xd400_0001];
        program(&code.map(u32::to_le_bytes).concat())
    }
}

/// Runs for ever.
fn runs_on() -> Vec<u8> {
    if cfg!(target_arch = "x86_64") {
        // pause: mov eax, 34; syscall; jmp pause
        program(&[0xb8, 34, 0, 0, 0, 0x0f, 0x05, 0xeb, 0xf7])
    } else {
        // ppoll(0, 0, 0, 0): mov x0..x3, 0; mov x8, 73; svc 0; b to the start
        let mov = 0xd280_0000u32;
        let code = [
            mov,
            mov | 1,
            mov | 2,
            mov | 3,
            mov | 73 << 5 | 8,
            0xd400_0001,
            0x17ff_fffa,
        ];
        program(&code.map(u32::to_le_bytes).concat())
    }
}

/// A sandbox with a folder of the user's as its root, removed on drop.
struct Folder {
    name: String,
    dir: tempfile::TempDir,
}

impl Drop for Folder {
    fn drop(&mut self) {
        remove(&self.name);
    }
}

impl Folder {
    fn new(tag: &str) -> Self {
        needs_a_working_host();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("root")).unwrap();
        // An agent that can't run, so that it never answers.
        std::fs::create_dir(dir.path().join("no-agent")).unwrap();
        std::fs::write(dir.path().join("no-agent/exec-agent"), "no program").unwrap();
        let name = format!("sup-{tag}-{}", std::process::id());
        Self { name, dir }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("root")
    }

    fn sandbox_dir(&self) -> PathBuf {
        nanosb_client::sandbox_dir(&self.name)
    }

    fn put(&self, program: &[u8]) {
        use std::os::unix::fs::PermissionsExt;
        let at = self.root().join("program");
        std::fs::write(&at, program).unwrap();
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// `nanosb supervise --foreground`, whose program is `/program`. As
    /// `nanosb restart`, without the state of the run before.
    fn supervise(&self, root: &Path) -> Command {
        reset_state(&self.name);
        let spec = self.dir.path().join("spec.json");
        let body = serde_json::json!({
            "image": "none",
            "rootfs": { "kind": "local_dir", "path": root },
            "command": "/program",
            "cpus": 1,
            "memory_mb": 512,
        });
        std::fs::write(&spec, body.to_string()).unwrap();
        let mut cmd = Command::new(nanosb());
        cmd.args(["supervise", "--foreground", "--name", &self.name, "--spec"])
            .arg(spec)
            .stdin(Stdio::null());
        cmd
    }

    /// Its exit code, with everything said shown when a check fails.
    fn run(&self, mut cmd: Command) -> i32 {
        // Longer than the 90 s a start waits for the guest's agent.
        let out = output(&mut cmd, Duration::from_secs(180))
            .unwrap_or_else(|e| panic!("{e}\n{}", read_logs(&self.name)));
        eprintln!("{}: {}\n{}", self.name, out.status, said(&out));
        out.status.code().expect("an exit code")
    }

    fn state(&self) -> serde_json::Value {
        read_state(&self.name).expect("state.json")
    }

    #[track_caller]
    fn failed_to_start(&self, cmd: Command) {
        let code = self.run(cmd);
        let state = self.state();
        let logs = || read_logs(&self.name);
        assert_eq!(code, 1, "{state:#}\n{}", logs());
        assert_eq!(state["state"], "error", "{state:#}\n{}", logs());
        assert_ne!(state["workload_ended"], true, "{state:#}");
        assert!(!self.sandbox_dir().join("supervisor.pid").exists());
    }
}

/// Also the codes that the init has for a program that can't be executed: here
/// they are the program's own.
#[test]
#[ignore = "boots microVMs"]
fn a_folder_sandbox_passes_on_its_exit_code() {
    for own in [42, 0, 1, 125, 126, 127] {
        let sb = Folder::new(&format!("exit{own}"));
        sb.put(&exits(own));
        let code = sb.run(sb.supervise(&sb.root()));
        let state = sb.state();
        let logs = || read_logs(&sb.name);
        assert_eq!(code, i32::from(own), "{state:#}\n{}", logs());
        assert_eq!(state["state"], "stopped", "{state:#}\n{}", logs());
        assert_eq!(state["exit_code"], own, "{state:#}");
        assert_eq!(state["workload_ended"], true, "{state:#}");
        assert!(state["failure"].is_null(), "{state:#}");
        // The supervisor is gone, and with it the file that names it.
        assert!(!sb.sandbox_dir().join("supervisor.pid").exists());
        // The sign is the sandbox's, not in the user's folder.
        let sign = sb.sandbox_dir().join("workload-ran");
        assert_eq!(std::fs::read(sign).unwrap(), b"1");
        assert!(!sb.root().join("workload-ran").exists());
    }
}

/// The guest's agent can't run here (`no-agent`). A real one may answer before
/// the VM ends, and then the sandbox did run: it is `stopped` with 127, not a
/// failed start. This test does not cover that.
#[test]
#[ignore = "boots microVMs"]
fn a_missing_program_is_a_failed_start() {
    let sb = Folder::new("missing");
    let start = || {
        let mut cmd = sb.supervise(&sb.root());
        cmd.env("NANOSB_GUEST_BIN_DIR", sb.dir.path().join("no-agent"));
        cmd
    };
    sb.failed_to_start(start());
    // It is there but can't be executed.
    sb.put(b"\x7fELF no program");
    sb.failed_to_start(start());
    // A run before it that did run says nothing about this one.
    sb.put(&exits(42));
    assert_eq!(sb.run(start()), 42, "{}", read_logs(&sb.name));
    std::fs::remove_file(sb.root().join("program")).unwrap();
    sb.failed_to_start(start());
}

#[test]
#[ignore = "boots microVMs"]
fn an_unusable_root_is_a_failed_start() {
    let sb = Folder::new("root");
    let start = |root: &Path| {
        let mut cmd = sb.supervise(root);
        cmd.env("NANOSB_GUEST_BIN_DIR", sb.dir.path().join("no-agent"));
        cmd
    };
    sb.failed_to_start(start(&sb.dir.path().join("not-there")));
    // The init can't set it up: it has no place for /dev.
    sb.put(&exits(42));
    std::fs::write(sb.root().join("dev"), "a file").unwrap();
    sb.failed_to_start(start(&sb.root()));
}

/// A disk image of the user's can't be the root on macOS and Linux: no kernel is
/// told of it. Without a workdir to make, the VM boots, and ends with exit code 0.
#[test]
#[ignore = "boots microVMs"]
fn a_disk_image_root_is_a_failed_start() {
    let sb = Folder::new("disk");
    let image = sb.dir.path().join("root.raw");
    std::fs::File::create(&image)
        .and_then(|f| f.set_len(32 << 20))
        .unwrap();
    for workdir in [None, Some(".")] {
        let mut cmd = sb.supervise(&sb.root());
        let mut spec = serde_json::json!({
            "image": "none",
            "rootfs": { "kind": "disk_image", "path": image, "format": "raw" },
            "command": "/program",
            "cpus": 1,
            "memory_mb": 512,
        });
        if let Some(workdir) = workdir {
            spec["workdir"] = workdir.into();
        }
        std::fs::write(sb.dir.path().join("spec.json"), spec.to_string()).unwrap();
        cmd.env("NANOSB_GUEST_BIN_DIR", sb.dir.path().join("no-agent"));
        sb.failed_to_start(cmd);
        let state = sb.state();
        let why = state["failure"]["reason"].as_str().unwrap();
        assert!(
            why.starts_with("a disk image can't be the sandbox's root"),
            "{why}"
        );
        assert_ne!(state["exit_code"], 0, "{state:#}");
    }
}

#[test]
#[ignore = "boots microVMs"]
fn a_foreground_sandbox_writes_its_pid() {
    let sb = Folder::new("pid");
    sb.put(&runs_on());
    let out = tempfile::NamedTempFile::new().unwrap();
    let mut child = sb
        .supervise(&sb.root())
        .stdout(out.reopen().unwrap())
        .spawn()
        .unwrap();
    let logs = || read_logs(&sb.name);
    let deadline = Instant::now() + Duration::from_secs(180);
    let said = loop {
        let said = std::fs::read_to_string(out.path()).unwrap();
        if said.ends_with('\n') {
            break said;
        }
        if Instant::now() > deadline || child.try_wait().unwrap().is_some() {
            let _ = child.kill();
            panic!("no pid, but {said:?}\n{}", logs());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let pid: i32 = said
        .trim()
        .parse()
        .unwrap_or_else(|e| panic!("{said:?}: {e}\n{}", logs()));
    let file = sb.sandbox_dir().join("supervisor.pid");
    let recorded = std::fs::read_to_string(&file).unwrap();
    assert_eq!(recorded.trim(), said.trim());
    assert!(pid_alive(pid));
    let state = sb.state();
    assert_eq!(state["state"], "running", "{state:#}\n{}", logs());
    assert_eq!(state["supervisor_pid"], pid, "{state:#}");

    let stop = output(Command::new(nanosb()).args(["stop", &sb.name]), ANSWER)
        .unwrap_or_else(|e| panic!("{e}\n{}", logs()));
    assert!(stop.status.success(), "{}", logs());
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("still there after its stop\n{}", logs());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(status.code(), Some(0), "{}", logs());
    assert!(!file.exists());
    assert_eq!(sb.state()["state"], "stopped");
}

/// How long a slow machine may take for one answer of a running sandbox.
const ANSWER: Duration = Duration::from_secs(60);

/// A sandbox of the test image, started with `nanosb run` and removed on drop.
struct Run {
    name: String,
    /// What `nanosb run` says.
    said: tempfile::NamedTempFile,
    child: Child,
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        remove(&self.name);
    }
}

impl Run {
    /// `nanosb run <flags> <image> <command>`, which stays until the sandbox ends.
    fn start(tag: &str, flags: &[&str], command: &[&str]) -> Self {
        needs_a_working_host();
        let name = format!("sup-{tag}-{}", std::process::id());
        let image =
            std::env::var("NANOSB_TEST_IMAGE").unwrap_or_else(|_| "library/alpine:latest".into());
        live_common::images::pull_once(&image, |i| {
            let out = Command::new(nanosb()).args(["pull", i]).output().unwrap();
            out.status.success().then_some(()).ok_or(said(&out))
        });
        let said = tempfile::NamedTempFile::new().unwrap();
        let to = said.reopen().unwrap();
        let child = Command::new(nanosb())
            .args(["run", "--name", &name, "--cpus", "1", "--memory", "512"])
            .args(flags)
            .arg(image)
            .args(command)
            .stdin(Stdio::null())
            .stdout(to.try_clone().unwrap())
            .stderr(to)
            .spawn()
            .unwrap();
        Self { name, said, child }
    }

    /// The same, once the sandbox runs (its first start pulls the image).
    fn running(tag: &str, flags: &[&str], command: &[&str]) -> Self {
        let mut run = Self::start(tag, flags, command);
        let deadline = Instant::now() + Duration::from_secs(300);
        while read_state(&run.name).is_none_or(|s| s["state"] != "running") {
            let ended = run.child.try_wait().unwrap();
            assert!(ended.is_none(), "{ended:?}\n{}", run.all());
            assert!(Instant::now() < deadline, "not running\n{}", run.all());
            std::thread::sleep(Duration::from_millis(50));
        }
        run
    }

    /// Everything known about it, for a check that fails.
    fn all(&self) -> String {
        let said = std::fs::read_to_string(self.said.path()).unwrap();
        let state = read_state(&self.name);
        format!("{said}\n{state:#?}\n{}", read_logs(&self.name))
    }

    #[track_caller]
    fn ended(&mut self, within: Duration) -> ExitStatus {
        let deadline = Instant::now() + within;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "still there\n{}", self.all());
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Whether the program wrote this line to the sandbox's console.
    fn wrote(&self, line: &str) -> bool {
        let log = nanosb_client::sandbox_dir(&self.name).join("logs/console.log");
        let log = std::fs::read(log).unwrap_or_default();
        String::from_utf8_lossy(&log)
            .lines()
            .any(|l| l.trim() == line)
    }

    /// Its own control socket, as the shim uses it.
    #[track_caller]
    fn dial(&self) -> Connection {
        Connection::dial_with_timeout(&sandbox_control_socket(&self.name), ANSWER)
            .unwrap_or_else(|e| panic!("{e}\n{}", self.all()))
    }
}

/// A sandbox without an exec channel is not waited for when it starts. One whose
/// program can't be run, or whose VM crashes at boot, failed to start all the same, and
/// its state says why.
#[test]
#[ignore = "boots a microVM"]
fn a_boot_that_fails_without_an_exec_channel_is_a_failed_start() {
    let failed = |name: &str, why: &str| {
        let state = read_state(name).expect("state.json");
        let logs = read_logs(name);
        assert_eq!(state["state"], "error", "{state:#}\n{logs}");
        assert_ne!(state["exit_code"], 0, "{state:#}");
        assert_ne!(state["workload_ended"], true, "{state:#}");
        assert_eq!(state["failure"]["phase"], "guest", "{state:#}");
        let reason = state["failure"]["reason"].as_str().unwrap();
        assert!(reason.contains(why), "{state:#}\n{logs}");
    };
    let mut none = Run::start("no-program", &[], &["/no/such"]);
    let ended = none.ended(Duration::from_secs(300));
    assert_eq!(ended.code(), Some(127), "{}", none.all());
    let told = std::fs::read_to_string(none.said.path()).unwrap();
    let why = "\"/no/such\" was not found in the sandbox";
    assert!(told.contains(why), "{told}");
    failed(&none.name, "/no/such");

    // In JSON the same is said, with an exec channel and without one.
    for exec in [&["--format", "json"][..], &["--format", "json", "--exec"]] {
        let mut run = Run::start("json", exec, &["/no/such"]);
        let ended = run.ended(Duration::from_secs(300));
        assert_eq!(ended.code(), Some(127), "{}", run.all());
        let told = std::fs::read_to_string(run.said.path()).unwrap();
        let json = &told[told.find('{').unwrap_or_else(|| panic!("{told}"))..];
        let json: serde_json::Value = serde_json::from_str(json).unwrap();
        assert_eq!(json["exit_code"], 127, "{json:#}");
        assert!(json["error"].as_str().unwrap().contains(why), "{json:#}");
        // (With an exec channel the console is recorded once a start succeeded.)
        let said = json["output"].as_str().unwrap();
        assert_eq!(said.contains("/no/such"), exec.len() == 2, "{json:#}");
    }

    let mut run = Run::start("crash", &[], &["true"]);
    let ended = run.ended(Duration::from_secs(300));
    assert!(ended.success(), "{ended:?}\n{}", run.all());
    // Its VM crashes long before the guest comes to the program. (A device that can't be
    // set up does that on macOS, but not on Linux.)
    let deploy = nanosb_client::sandbox_dir(&run.name).join("deploy.json");
    let deploy: serde_json::Value =
        serde_json::from_slice(&std::fs::read(deploy).unwrap()).unwrap();
    reset_state(&run.name);
    let mut again = Command::new(nanosb());
    again
        .args(["__supervise", &run.name])
        .arg(deploy["config_json"].as_str().unwrap())
        .args(["--extra-mounts-json", "[]", "--foreground"]);
    let name = run.name.clone();
    let crash = std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(120);
        while Instant::now() < until {
            let state = read_state(&name).filter(|s| s["state"] == "running");
            if let Some(vm) = state.and_then(|s| s["pid"].as_i64()) {
                let force = nanosb_platform::process::StopKind::Force;
                return nanosb_platform::process::terminate(vm as i32, force).is_ok();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        false
    });
    let out = output(&mut again, Duration::from_secs(180)).unwrap();
    assert!(crash.join().unwrap(), "no VM to end\n{}", said(&out));
    let state = read_state(&run.name);
    assert!(!out.status.success(), "{state:#?}\n{}", said(&out));
    failed(&run.name, "(code 137) before the sandbox's program ran");
}

#[test]
#[ignore = "boots microVMs"]
fn run_passes_on_output_and_exit_code() {
    for own in [0, 7] {
        let marker = format!("ran-with-{own}");
        let script = format!("echo {marker}; exit {own}");
        let tag = format!("run{own}");
        let mut run = Run::start(&tag, &["--follow"], &["/bin/sh", "-c", &script]);
        let status = run.ended(Duration::from_secs(300));
        assert_eq!(status.code(), Some(own), "{}", run.all());
        let said = std::fs::read_to_string(run.said.path()).unwrap();
        assert!(said.lines().any(|l| l.trim() == marker), "{}", run.all());
        assert!(run.wrote(&marker), "{}", run.all());
        let state = read_state(&run.name).expect("state.json");
        assert_eq!(state["state"], "stopped", "{state:#}");
        assert_eq!(state["exit_code"], own, "{state:#}");
    }
}

#[test]
#[ignore = "boots microVMs"]
fn exec_works_beside_a_workload() {
    let run = Run::running("beside", &["--exec"], &["/bin/sleep", "600"]);
    let nanosb = |args: &[&str]| {
        let out = output(Command::new(nanosb()).args(args), ANSWER)
            .unwrap_or_else(|e| panic!("{e}\n{}", run.all()));
        assert!(out.status.success(), "{}\n{}", said(&out), run.all());
        String::from_utf8(out.stdout).unwrap()
    };
    assert!(nanosb(&["ps"]).contains(&run.name));
    let out = nanosb(&["exec", &run.name, "/bin/echo", "from-exec"]);
    assert_eq!(out.trim(), "from-exec");
    // The workload is still the program it was started with.
    let running = nanosb(&["exec", &run.name, "/bin/ps", "-o", "args"]);
    assert!(
        running.lines().any(|l| l.trim() == "/bin/sleep 600"),
        "{running}"
    );
}

#[test]
#[ignore = "boots microVMs"]
fn a_terminal_takes_input_and_a_resize() {
    let run = Run::running("tty", &["--exec"], &[]);
    let mut conn = run.dial();
    let mut req = ExecRequest::new("sh");
    // The second `read` keeps it there until both answers were seen.
    let script = "stty size; read x; echo got:$x; stty size; read y; exit 3";
    req.args = vec!["-c".into(), script.into()];
    req.tty = true;
    (req.cols, req.rows) = (120, 40);
    conn.call_stream(&Request::ExecStream(Box::new(req)))
        .unwrap_or_else(|e| panic!("{e}\n{}", run.all()));

    let (mut out, mut acks, mut exit) = (String::new(), 0, None);
    let mut read_one = |conn: &mut Connection| {
        match conn.next_response() {
            Ok(Some(Response::Ok { .. })) => acks += 1,
            Ok(Some(Response::Guest(GuestEvent::Stdout { data }))) => out.push_str(&data),
            Ok(Some(Response::Guest(GuestEvent::Exit { code }))) => exit = Some(code),
            Ok(Some(Response::Guest(GuestEvent::Started { .. }))) => {}
            other => panic!("{other:?} after {acks} answers and {out:?}\n{}", run.all()),
        }
        (out.clone(), acks, exit)
    };
    // The size it was opened with, before the resize is sent.
    while !read_one(&mut conn).0.contains("40 120") {}
    let resize = Request::ExecResize {
        cols: 100,
        rows: 30,
    };
    conn.send(&resize).unwrap();
    conn.send(&Request::ExecInput {
        data: "ping\n".into(),
    })
    .unwrap();
    // Both are answered, and the program sees both.
    loop {
        let (out, acks, exit) = read_one(&mut conn);
        assert_eq!(exit, None, "{out:?}");
        let after = out.split_once("got:ping").map_or("", |(_, after)| after);
        if acks == 2 && after.contains("30 100") {
            break;
        }
    }
    conn.send(&Request::ExecInput { data: "\n".into() })
        .unwrap();
    loop {
        if let (out, _, Some(code)) = read_one(&mut conn) {
            assert_eq!(code, 3, "{out:?}");
            break;
        }
    }
}

#[test]
#[ignore = "boots microVMs"]
fn wait_returns_the_exit_code() {
    let script = "echo ready; read x; exit 42";
    let mut run = Run::running("wait", &[], &["/bin/sh", "-c", script]);
    let deadline = Instant::now() + ANSWER;
    while !run.wrote("ready") {
        assert!(Instant::now() < deadline, "{}", run.all());
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut conn = run.dial();
    conn.send(&Request::Wait {
        name: None,
        timeout_secs: Some(120),
    })
    .unwrap();
    // No answer while the program runs.
    conn.set_read_timeout(Duration::from_secs(1)).unwrap();
    if let Ok(early) = conn.next_response() {
        panic!("{early:?}\n{}", run.all());
    }
    conn.set_read_timeout(ANSWER).unwrap();
    let client = SandboxClient::for_sandbox(&run.name).unwrap();
    client.sandbox(&run.name).write_stdin("go\n").unwrap();
    match conn.next_response() {
        Ok(Some(Response::Wait {
            exit_code, state, ..
        })) => assert_eq!((exit_code, state), (42, SandboxState::Stopped)),
        other => panic!("{other:?}\n{}", run.all()),
    }
    assert_eq!(run.ended(ANSWER).code(), Some(42), "{}", run.all());
}

/// The client refuses such a signal itself, so this asks the supervisor.
#[test]
#[ignore = "boots microVMs"]
fn an_unknown_signal_is_unsupported() {
    let mut run = Run::running("signal", &["--exec"], &[]);
    let kill = |signal| Request::Kill {
        name: None,
        signal: Some(signal),
    };
    match run.dial().call(&kill(10)) {
        Err(e) => assert_eq!(e.code(), Some(ErrorCode::Unsupported), "{e}"),
        ok => panic!("{ok:?}\n{}", run.all()),
    }
    // It changed nothing, and SIGTERM stops the sandbox.
    let client = SandboxClient::for_sandbox(&run.name).unwrap();
    let out = client.sandbox(&run.name).exec("echo", &["alive"]).unwrap();
    assert_eq!(out.stdout.trim(), "alive");
    let answer = run.dial().call(&kill(15)).unwrap();
    assert!(matches!(answer, Response::Ok { .. }), "{answer:?}");
    assert_eq!(run.ended(ANSWER).code(), Some(0), "{}", run.all());
    assert_eq!(read_state(&run.name).unwrap()["state"], "stopped");
}

#[test]
#[ignore = "boots microVMs"]
fn hello_lists_the_capabilities() {
    // An exec channel is what `exec` and `exec_pty` depend on.
    for (tag, flags, exec) in [("hello", &["--exec"][..], true), ("noexec", &[], false)] {
        let run = Run::running(tag, flags, &["/bin/sleep", "600"]);
        let mut conn = run.dial();
        let current = conn.capabilities().clone();
        // An older shim asks for 1.0.0.
        let old = match conn.call(&Request::Hello(HelloRequest::new("shim", "1.0.0"))) {
            Ok(Response::HelloOk(hello)) => hello,
            other => panic!("{other:?}\n{}", run.all()),
        };
        assert_eq!(old.protocol, "1.0.0");
        for hello in [current, old] {
            let has = |cap| hello.capabilities.contains(&cap);
            assert!(has(Capability::Lifecycle), "{hello:?}");
            assert!(has(Capability::Wait), "{hello:?}");
            assert_eq!(has(Capability::Exec), exec, "{hello:?}");
            assert_eq!(has(Capability::ExecPty), exec, "{hello:?}");
            // Reserved: `kill` takes SIGTERM and SIGKILL only.
            assert!(!has(Capability::Signal), "{hello:?}");
        }
    }
}
