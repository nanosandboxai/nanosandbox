//! `nanosb supervise --foreground` of a sandbox whose root is a folder, as the
//! containerd shim starts it: it passes on the exit code of the program, tells a
//! program that ran from a start that failed, and writes `supervisor.pid`.
//!
//!   cargo build -p nanosb-cli
//!   (macOS: codesign target/debug/nanosb with runtime/entitlements.plist)
//!   NANOSB_CLI=target/debug/nanosb \
//!     cargo test -p nanosb-client --test supervise_live -- --ignored --nocapture
//!
//! `NANOSB_CLI` is `nanosb` (default: beside `NANOSB_RUNTIME_BIN`, else above the
//! test binary). Needs libkrun + libkrunfw, gvproxy and the exec agent
//! (`<NANOSB_HOME>/guest-bin`). No image and no network.
#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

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
        let _ = Command::new(nanosb())
            .args(["rm", "-f", &self.name])
            .output();
    }
}

impl Folder {
    fn new(tag: &str) -> Self {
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
        let out = cmd.output().unwrap();
        eprintln!(
            "{}: {}\n{}{}",
            self.name,
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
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

#[test]
#[ignore = "boots microVMs"]
fn a_foreground_sandbox_writes_its_pid() {
    let sb = Folder::new("pid");
    sb.put(&runs_on());
    let mut child = sb
        .supervise(&sb.root())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = String::new();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    out.read_line(&mut said).unwrap();
    let logs = || read_logs(&sb.name);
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

    let stop = Command::new(nanosb()).args(["stop", &sb.name]).output();
    assert!(stop.unwrap().status.success(), "{}", logs());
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
