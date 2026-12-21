//! Shared steps of the opt-in VM tests (`e2e_vm`, `live_vm`): start the
//! helper the app's way, create a shell sandbox through the desktop core,
//! and type into its pane terminal. macOS, Linux and Windows alike: the
//! helper is reached through `$NANOSB_HOME/desktop/helper.sock` (a named pipe on
//! Windows) and the sandbox through its own `control.sock`.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use nanosb_client::SandboxClient;
use nanosb_desktop::commands::pty::{pane_command, pane_request, PaneCommand};
use nanosb_desktop::commands::workspace::Workspace;
use nanosb_desktop::new_agent::{self, CreateEnv, NewAgentReq};
use nanosb_desktop::runtime_mgr::{self, RuntimeCfg, RuntimeSource, RuntimeStatus};

/// Start (or reuse) the helper as the app does. `NANOSB_BINARY_PATH` names
/// the helper (`$NANOSB_HOME/bin/nanosb-runtime[.exe]` for the installed
/// one); it also spawns the supervisors.
pub fn helper() -> RuntimeStatus {
    let exe = PathBuf::from(
        std::env::var("NANOSB_BINARY_PATH")
            .expect("set NANOSB_BINARY_PATH to a (macOS: codesigned) nanosb-runtime"),
    );
    assert!(
        exe.is_file(),
        "NANOSB_BINARY_PATH {} is not a file",
        exe.display()
    );
    let mut cfg = RuntimeCfg::from_env(None);
    cfg.runtime_bin_env = Some(exe.clone());
    cfg.spawn_wait = Duration::from_secs(30);
    let status = runtime_mgr::ensure(&cfg).expect("runtime helper");
    assert!(
        status.compatible,
        "helper protocol {}",
        status.protocol_version
    );
    eprintln!(
        "helper: {:?} {} protocol {} exe {:?} socket {}",
        status.source,
        status.runtime_version,
        status.protocol_version,
        status.runtime_exe,
        status.helper_socket.display()
    );
    if status.source != RuntimeSource::Running {
        assert_eq!(status.runtime_exe.as_deref(), Some(exe.as_path()));
    }
    status
}

/// A shell sandbox (`alpine:latest`) created as the New sandbox sheet does,
/// with its pane in `ws`. Returns its name and pane id; the labels of the
/// start-up steps the pane showed, in order, go to `seen`.
pub fn create_shell(
    status: &RuntimeStatus,
    ws: &Workspace,
    state: &Path,
    seen: &std::sync::Mutex<Vec<String>>,
) -> (String, u32) {
    let req = NewAgentReq {
        agent: "shell".into(),
        image: Some("alpine:latest".into()),
        cpus: Some(1),
        memory_mb: Some(512),
        timeout_secs: Some(600),
        ..NewAgentReq::default()
    };
    create(status, ws, state, seen, &req)
}

/// [`create_shell`] for any New sandbox request.
pub fn create(
    status: &RuntimeStatus,
    ws: &Workspace,
    state: &Path,
    seen: &std::sync::Mutex<Vec<String>>,
    req: &NewAgentReq,
) -> (String, u32) {
    create_as(status, ws, state, seen, req, false)
}

/// The create half of a Recreate: on the saved work of the request's branch.
pub fn recreate(
    status: &RuntimeStatus,
    ws: &Workspace,
    state: &Path,
    req: &NewAgentReq,
) -> (String, u32) {
    create_as(status, ws, state, &Default::default(), req, true)
}

fn create_as(
    status: &RuntimeStatus,
    ws: &Workspace,
    state: &Path,
    seen: &std::sync::Mutex<Vec<String>>,
    req: &NewAgentReq,
    resume: bool,
) -> (String, u32) {
    let mut prepared =
        new_agent::prepare(req, &|_| None, &[], false, &new_agent::EnvLayers::default())
            .expect("prepare");
    prepared.resume_branch = resume;
    let name = prepared.name.clone();
    let pane = ws.add_creating(prepared.pane.clone(), new_agent::first_step(&prepared));
    let killer = nanosb_desktop::agents::ProtocolKiller::new(status.helper_socket.clone());
    let sandbox_dir = nanosb_client::sandbox_dir(&name);
    let record = || {
        let snap = ws.snapshot();
        let active = snap
            .panes
            .iter()
            .find(|p| p.id == pane)
            .and_then(|p| p.startup.as_ref())
            .and_then(|sp| sp.active_label().map(str::to_string));
        let mut seen = seen.lock().unwrap();
        if let Some(label) = active.filter(|l| seen.last() != Some(l)) {
            seen.push(label);
        }
    };
    let clock = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    };
    let env = CreateEnv {
        ws,
        sandboxes_root: sandbox_dir.parent().unwrap().to_path_buf(),
        recent_file: state.join("recent.json"),
        killer: &killer,
        notify: &record,
        notice: &|text| eprintln!("notice: {text}"),
        now_ms: 0,
        clock: &clock,
    };
    let started = Instant::now();
    new_agent::run_create(
        &env,
        pane,
        prepared,
        runtime_mgr::supervisor_exe(status),
        &nanosb_host::agent::create_agent,
    )
    .unwrap_or_else(|e| panic!("create {name}: {e:?}"));
    eprintln!("created {name} in {:.1} s", started.elapsed().as_secs_f64());
    (name, pane)
}

/// Open the pane's terminal of `name`, type `line`, and wait until the output
/// holds `marker` (computed by the guest, so the echoed keystrokes do not
/// match). Returns everything read.
pub fn type_and_expect(name: &str, line: &str, marker: &str, when: &str) -> String {
    let cmd = pane_command(&nanosb_client::sandbox_dir(name), None).expect("pane command");
    run_and_expect(name, cmd, Some(line), when, |seen| seen.contains(marker))
}

/// A login shell in the pane's own kind of session, for an agent sandbox.
pub fn shell_command() -> PaneCommand {
    PaneCommand {
        program: "/bin/sh".into(),
        args: vec!["-l".into()],
    }
}

/// Open a terminal of `name` running `cmd` as a pane does, type `line`, and
/// wait until `done(output so far)`. Returns everything read.
pub fn run_and_expect(
    name: &str,
    cmd: PaneCommand,
    line: Option<&str>,
    when: &str,
    done: impl Fn(&str) -> bool,
) -> String {
    let client = SandboxClient::for_sandbox(name).expect("control.sock");
    let session = client
        .sandbox(name.to_string())
        .exec_pty(pane_request(
            cmd,
            200,
            24,
            nanosb_desktop::resume::workdir(&nanosb_client::sandbox_dir(name)),
        ))
        .expect("exec_pty");
    let (mut reader, mut writer) = session.split().expect("split");

    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        // Anything but output goes to the test's log: it says why a session
        // ended early.
        loop {
            match reader.next() {
                Ok(Some(nanosb_protocol::GuestEvent::Stdout { data })) => {
                    if tx.send(data).is_err() {
                        break;
                    }
                }
                Ok(Some(other)) => eprintln!("terminal event: {other:?}"),
                Ok(None) => break,
                Err(e) => {
                    eprintln!("terminal ended: {e:?}");
                    break;
                }
            }
        }
    });
    if let Some(line) = line {
        writer.input(format!("{line}\n").as_bytes()).expect("type");
    }

    let deadline = Instant::now() + Duration::from_secs(120);
    let mut seen = String::new();
    while !done(&seen) {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(chunk) => seen.push_str(&chunk),
            Err(_) => panic!("{when}: not in the terminal output: {seen:?}"),
        }
    }
    // Hang up: the supervisor ends this terminal's process (not the sandbox),
    // like the app closing a pane's session.
    writer.shutdown().ok();
    seen
}

/// Whether the helper lists `name` (stopped ones too).
pub fn listed(socket: &Path, name: &str) -> Option<nanosb_protocol::SandboxState> {
    let client = SandboxClient::connect(socket).expect("helper");
    client
        .list(true)
        .expect("list")
        .into_iter()
        .find(|s| s.name == name)
        .map(|s| s.state)
}

/// Wait up to `within` for `done(listed state)`.
pub fn wait_for(
    socket: &Path,
    name: &str,
    within: Duration,
    what: &str,
    done: impl Fn(Option<nanosb_protocol::SandboxState>) -> bool,
) {
    let deadline = Instant::now() + within;
    loop {
        let state = listed(socket, name);
        if done(state) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "'{name}' not {what} after {within:?}: {state:?}"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Best-effort cleanup if an assertion fails before the test removes it.
pub struct KillOnDrop {
    pub name: String,
    pub socket: PathBuf,
}

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Ok(client) = SandboxClient::connect(&self.socket) {
            let sb = client.sandbox(self.name.clone());
            sb.kill().ok();
            sb.remove(true).ok();
        }
    }
}
