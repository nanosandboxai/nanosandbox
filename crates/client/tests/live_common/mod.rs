//! Shared helpers for the Docker live-VM tests (`docker_lifecycle_live`,
//! `registry_auth_live`). Each test binary uses a subset of them.
#![allow(dead_code)]

mod hub;
pub use hub::hub;
pub mod images;

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use nanosb_client::{Sandbox, SandboxClient};
use nanosb_protocol::{DockerConfig, DockerState, DockerStatus, PullPolicy, SandboxSpec};

pub const GIB: u64 = 1024 * 1024 * 1024;

/// A `nanosb-runtime serve` helper on a private socket; killed on drop.
pub struct Daemon {
    child: Child,
    pub socket: PathBuf,
    dir: PathBuf,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub fn runtime_bin() -> PathBuf {
    if let Ok(p) = std::env::var("NANOSB_RUNTIME_BIN") {
        return PathBuf::from(p);
    }
    // The helper sits above the test binary in either cargo layout
    // (`target/debug/deps/<test>` and `target/<triple>/debug/deps/<test>`).
    let exe = std::env::current_exe().unwrap();
    let name = format!("nanosb-runtime{}", std::env::consts::EXE_SUFFIX);
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join(&name))
        .find(|p| p.exists())
        .unwrap_or_else(|| panic!("helper not found above {}", exe.display()))
}

pub fn start_daemon(tag: &str) -> Daemon {
    let dir = std::env::temp_dir().join(format!("nsb-dl-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("helper.sock");
    let child = Command::new(runtime_bin())
        .arg("serve")
        .arg("--socket")
        .arg(&socket)
        .spawn()
        .expect("spawn nanosb-runtime");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !socket.exists() {
        assert!(Instant::now() < deadline, "helper socket never appeared");
        std::thread::sleep(Duration::from_millis(50));
    }
    Daemon { child, socket, dir }
}

pub fn docker_image() -> String {
    std::env::var("NANOSB_TEST_DOCKER_IMAGE")
        .unwrap_or_else(|_| "ghcr.io/nanosandboxai/nanosandbox/claude-docker:latest".into())
}

/// Force-stops and removes a sandbox (and its state dir) on drop, including on
/// panic. Declare it after the `Daemon` so it drops first.
pub struct SandboxGuard {
    pub client: SandboxClient,
    pub name: String,
}

impl Drop for SandboxGuard {
    fn drop(&mut self) {
        let sb = self.client.sandbox(self.name.clone());
        let _ = sb.stop(true);
        let _ = sb.remove(true);
        let _ = std::fs::remove_dir_all(nanosb_client::sandbox_dir(&self.name));
    }
}

pub fn docker_spec(image: &str, name: &str, data_size_bytes: u64) -> SandboxSpec {
    let mut spec = SandboxSpec::new(image);
    spec.name = Some(name.to_string());
    spec.cpus = Some(2);
    spec.memory_mb = Some(3072);
    spec.pull_policy = PullPolicy::Never;
    spec.docker = Some(DockerConfig {
        enabled: true,
        data_size_bytes,
        ..Default::default()
    });
    spec
}

/// Poll `status().docker` until it reaches `want` (bounded).
pub fn wait_for_docker_state(
    sandbox: &Sandbox,
    want: DockerState,
    timeout: Duration,
) -> DockerStatus {
    let deadline = Instant::now() + timeout;
    let mut last = None;
    loop {
        if let Ok(Some(st)) = sandbox.docker_status() {
            if st.state == want {
                return st;
            }
            last = Some(st);
        }
        if Instant::now() >= deadline {
            // Attach guest diagnostics so a live failure is debuggable.
            let diag = sandbox
                .shell(
                    "cat /proc/partitions; blkid 2>&1; findmnt /var/lib/docker; dmesg | tail -40",
                )
                .map(|o| format!("{}{}", o.stdout, o.stderr))
                .unwrap_or_else(|e| format!("(diagnostics unavailable: {e})"));
            panic!(
                "docker status never reached {want:?} within {timeout:?}; last: {last:?}\n{diag}"
            );
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Wait (bounded) for the supervisor control socket to disappear.
pub fn wait_supervisor_gone(name: &str, timeout: Duration) -> Duration {
    let start = Instant::now();
    let socket = nanosb_client::sandbox_control_socket(name);
    while socket.exists() {
        assert!(
            start.elapsed() < timeout,
            "supervisor for '{name}' did not exit within {timeout:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    start.elapsed()
}

/// Clear `state.json` so the same name can be created again over the existing
/// directory (the helper refuses a name that has one). Keeps
/// `docker-data.img` and the logs.
pub fn reset_state(name: &str) {
    let _ =
        std::fs::remove_file(nanosb_client::sandbox_dir(name).join(nanosb_protocol::STATE_FILE));
}

/// The sandbox's `state.json` as JSON (`pid`, `supervisor_pid`, `state`,
/// `exit_code`, ...).
pub fn read_state(name: &str) -> Option<serde_json::Value> {
    let raw =
        std::fs::read_to_string(nanosb_client::sandbox_dir(name).join(nanosb_protocol::STATE_FILE))
            .ok()?;
    serde_json::from_str(&raw).ok()
}

/// Concatenated contents of every file in `<sandbox_dir>/logs`.
pub fn read_logs(name: &str) -> String {
    let dir = nanosb_client::sandbox_dir(name).join("logs");
    let mut out = String::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for p in paths {
            if let Ok(bytes) = std::fs::read(&p) {
                out.push_str(&format!("==> {} <==\n", p.display()));
                out.push_str(&String::from_utf8_lossy(&bytes));
                out.push('\n');
            }
        }
    }
    out
}

pub fn supervisor_log(name: &str) -> String {
    std::fs::read_to_string(
        nanosb_client::sandbox_dir(name)
            .join("logs")
            .join("supervisor.log"),
    )
    .unwrap_or_default()
}

/// Whether a process with `pid` exists (zombies included on Unix).
pub fn pid_alive(pid: i32) -> bool {
    nanosb_platform::process::is_alive(pid)
}

/// Whether the process `pid` is suspended (SIGSTOP on Unix, every thread
/// suspended on Windows), the state `pause` leaves the VM process in.
pub fn pid_suspended(pid: i32) -> bool {
    nanosb_platform::process::is_suspended(pid).unwrap_or(false)
}

/// PIDs of the VM processes `parent` (a supervisor) owns: its
/// `internal-boot-vm` children on Unix, its `--spec <vm-spec.json>` boot
/// children on Windows. Other sandboxes on the host are not counted.
#[cfg(unix)]
pub fn vm_children(parent: i32) -> Vec<i32> {
    let out = Command::new("pgrep")
        .arg("-P")
        .arg(parent.to_string())
        .arg("-f")
        .arg("internal-boot-vm")
        .output()
        .expect("pgrep");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .collect()
}

/// See the Unix variant.
#[cfg(windows)]
pub fn vm_children(parent: i32) -> Vec<i32> {
    let script = format!(
        "Get-CimInstance Win32_Process -Filter 'ParentProcessId={parent}' | \
         Where-Object {{ $_.CommandLine -like '*--spec *vm-spec.json*' }} | \
         ForEach-Object {{ $_.ProcessId }}"
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .expect("powershell");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .collect()
}

/// Run a shell snippet as root in the guest and require exit 0.
pub fn sh_ok(sandbox: &Sandbox, script: &str) -> String {
    let out = sandbox
        .shell(script)
        .unwrap_or_else(|e| panic!("exec `{script}`: {e}"));
    assert_eq!(
        out.exit_code, 0,
        "`{script}` failed ({}):\nstdout: {}\nstderr: {}",
        out.exit_code, out.stdout, out.stderr
    );
    out.stdout
}

pub fn unique_tempdir(tag: &str) -> PathBuf {
    // Distinct prefix from the helper daemon's `nsb-dl-*` directory.
    let dir = std::env::temp_dir().join(format!("nsb-share-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // Canonicalize: on macOS the temp dir is a /var -> /private/var symlink.
    dir.canonicalize().unwrap()
}

pub fn file_contains(path: &Path, needle: &str) -> bool {
    std::fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).contains(needle))
        .unwrap_or(false)
}

/// Run a long shell snippet as root over the streaming exec (no 30 s request
/// timeout), bounded in the guest by `timeout <secs>`. Returns the exit code
/// and the combined stdout + stderr.
pub fn sh_stream(sandbox: &Sandbox, secs: u32, script: &str) -> (i32, String) {
    let quoted = script.replace('\'', r"'\''");
    let wrapped = format!("timeout {secs} sh -c '{quoted}' 2>&1");
    let mut out = String::new();
    let code = sandbox
        .shell_stream(&wrapped, |ev| match ev {
            nanosb_protocol::GuestEvent::Stdout { data }
            | nanosb_protocol::GuestEvent::Stderr { data } => out.push_str(&data),
            nanosb_protocol::GuestEvent::Error { message } => out.push_str(&message),
            _ => {}
        })
        .unwrap_or_else(|e| panic!("exec `{script}`: {e}"));
    (code, out)
}

/// `docker pull <image>` in the guest, retried up to 3 times (TLS handshakes
/// through gvproxy occasionally time out). It has its own name there also when it
/// comes from another registry ([`hub`]).
pub fn docker_pull(sandbox: &Sandbox, image: &str) {
    let mut last = String::new();
    for _ in 0..3 {
        let from = hub(image);
        let (code, out) = sh_stream(sandbox, 180, &format!("docker pull {from}"));
        if code == 0 {
            if from != image {
                sh_ok(sandbox, &format!("docker tag {from} {image}"));
            }
            return;
        }
        last = out;
        std::thread::sleep(Duration::from_secs(2));
    }
    panic!("docker pull {image} failed 3 times:\n{last}");
}

/// `client.create(spec)`, tolerating the client's 30 s per-request read
/// timeout: the helper keeps booting for up to `SUPERVISOR_START_TIMEOUT_SECS`
/// (300 s), so on a busy host the create ack can arrive after the client gave
/// up. On that transport timeout, wait (bounded) for the sandbox to report
/// `running` instead of failing.
pub fn create_sandbox(client: &SandboxClient, spec: SandboxSpec) -> Sandbox {
    let name = spec.name.clone().expect("spec.name");
    match client.create(spec) {
        Ok(sandbox) => sandbox,
        Err(nanosb_client::Error::Protocol(e))
            if e.code == nanosb_protocol::ErrorCode::Transport =>
        {
            eprintln!(
                "create ack timed out ({}); waiting for '{name}' to run",
                e.message
            );
            let sandbox = client.sandbox(name.clone());
            let deadline = Instant::now() + Duration::from_secs(300);
            loop {
                if sandbox.state().ok() == Some(nanosb_protocol::SandboxState::Running) {
                    return sandbox;
                }
                assert!(
                    Instant::now() < deadline,
                    "'{name}' not running within 300 s of create"
                );
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        Err(e) => panic!("create '{name}': {e}"),
    }
}
