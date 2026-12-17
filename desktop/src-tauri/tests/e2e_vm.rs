//! Opt-in VM end-to-end test for the desktop app's Rust core.
//!
//! Drives the same code the app's commands run, against a real runtime and a
//! real microVM, through the desktop lifecycle:
//!
//! 1. start (or reuse) the `nanosb-runtime` helper (`runtime_mgr::ensure`);
//! 2. New agent with a plain shell image (`new_agent::prepare` + `run_create`
//!    over the shared `nanosb_host::agent::create_agent` path); the pane's
//!    start-up steps advance in order (Checking resources … Attaching
//!    terminal, the supervisor's boot phases in between);
//! 3. open the pane's terminal (`exec_pty` on the supervisor's
//!    `control.sock`, the pane command the create wrote), type
//!    `echo nanosb-e2e-$((6*7))` and see `nanosb-e2e-42`;
//! 4. "quit": save `workspace.json` and drop the in-memory workspace — the
//!    sandbox keeps running;
//! 5. "relaunch": load `workspace.json`, restore panes against the runtime
//!    (the pane is reattached, not dropped), and type into it again;
//! 6. `/kill` (`agents::kill_and_teardown`) and see the sandbox gone.
//!
//! The WebView itself is not driven: Tauri's WebDriver (`tauri-driver`) has no
//! macOS (WKWebView) driver, and the frontend flows are covered by Vitest and
//! Playwright (`npm --prefix desktop run test:e2e`) against a test-only IPC stub.
//!
//! ## Run command
//!
//! ```text
//! NANOSB_BINARY_PATH="$PWD/target/release/nanosb-runtime" \
//!   cargo test -p nanosb-desktop --test e2e_vm -- --ignored --nocapture
//! ```
//!
//! ## Requirements (like `src/tui/vm_test.rs`)
//!
//! - `NANOSB_BINARY_PATH` pointing at a codesigned `nanosb-runtime` (macOS:
//!   `com.apple.security.hypervisor` entitlement). It is used for the helper
//!   when none is already listening, and to spawn the supervisor.
//! - libkrunfw, gvproxy and `guest-bin/exec-agent` under `$NANOSB_HOME`
//!   (`scripts/install.sh` or the SDK runtime bundle).
//! - Network access to pull `alpine:latest`.
//!
//! The test uses the real `$NANOSB_HOME` for sandboxes (the supervisor needs
//! its runtime files), but keeps `workspace.json` and `recent.json` in a temp
//! dir so the app's own state is never touched.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use nanosb_client::SandboxClient;
use nanosb_desktop::agents::{kill_and_teardown, ProtocolKiller, Teardown};
use nanosb_desktop::commands::pty::{pane_command, pane_request};
use nanosb_desktop::commands::workspace::Workspace;
use nanosb_desktop::new_agent::{self, CreateEnv, NewAgentReq};
use nanosb_desktop::persist::{self, ProtocolProbe};
use nanosb_desktop::runtime_mgr::{self, RuntimeCfg};

const MARKER: &str = "nanosb-e2e-42";

#[test]
#[ignore = "needs a codesigned nanosb-runtime (NANOSB_BINARY_PATH), libkrun runtime files and network"]
fn desktop_vm_end_to_end() {
    let exe = PathBuf::from(
        std::env::var("NANOSB_BINARY_PATH")
            .expect("set NANOSB_BINARY_PATH to a codesigned nanosb-runtime"),
    );
    assert!(
        exe.is_file(),
        "NANOSB_BINARY_PATH {} is not a file",
        exe.display()
    );

    // 1. Runtime.
    let mut cfg = RuntimeCfg::from_env(None);
    cfg.runtime_bin_env = Some(exe);
    cfg.spawn_wait = Duration::from_secs(30);
    let status = runtime_mgr::ensure(&cfg).expect("runtime helper");
    assert!(
        status.compatible,
        "helper protocol {}",
        status.protocol_version
    );

    // 2. New agent (shell image).
    let state = tempfile::tempdir().unwrap();
    let req = NewAgentReq {
        agent: "shell".into(),
        image: Some("alpine:latest".into()),
        cpus: Some(1),
        memory_mb: Some(512),
        timeout_secs: Some(600),
        ..NewAgentReq::default()
    };
    let prepared = new_agent::prepare(
        &req,
        &|_| None,
        &[],
        false,
        &new_agent::EnvLayers::default(),
    )
    .expect("prepare");
    let name = prepared.name.clone();
    let ws = Workspace::default();
    let pane = ws.add_creating(prepared.pane.clone(), new_agent::first_step(&prepared));
    let killer = ProtocolKiller::new(status.helper_socket.clone());
    let sandbox_dir = nanosb_client::sandbox_dir(&name);
    // Every active start-up step the pane shows, in the order seen.
    let seen: std::sync::Mutex<Vec<String>> = std::sync::Mutex::default();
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
        ws: &ws,
        sandboxes_root: sandbox_dir.parent().unwrap().to_path_buf(),
        recent_file: state.path().join("recent.json"),
        killer: &killer,
        notify: &record,
        notice: &|text| eprintln!("notice: {text}"),
        now_ms: 0,
        clock: &clock,
    };
    let guard = KillOnDrop {
        name: name.clone(),
        socket: status.helper_socket.clone(),
    };
    new_agent::run_create(
        &env,
        pane,
        prepared,
        runtime_mgr::supervisor_exe(&status),
        &nanosb_host::agent::create_agent,
    )
    .expect("create the sandbox");
    // The start-up steps advanced in order, through the boot phases.
    let order = [
        "Preparing sandbox",
        "Checking resources",
        "Image",
        "Root filesystem",
        "Network",
        "Starting microVM",
        "Guest boot",
        "Starting agent",
        "Attaching terminal",
    ];
    let seen = seen.into_inner().unwrap();
    let at: Vec<usize> = seen
        .iter()
        .map(|l| order.iter().position(|o| o == l).expect("a known step"))
        .collect();
    assert!(at.windows(2).all(|w| w[0] < w[1]), "out of order: {seen:?}");
    for must in ["Checking resources", "Image", "Attaching terminal"] {
        assert!(seen.iter().any(|l| l == must), "{must} not seen: {seen:?}");
    }

    // 3. Terminal round trip.
    type_and_expect(&name, "first attach");

    // 4. Quit: persist and drop the in-memory state; the sandbox keeps running.
    let file = state.path().join("workspace.json");
    persist::write_atomic(&file, &ws.persisted()).expect("save workspace.json");
    drop(ws);

    // 5. Relaunch: the pane comes back and reattaches.
    let loaded = persist::load(&file);
    assert!(loaded.warning.is_none(), "{:?}", loaded.warning);
    let ws = Workspace::from_persisted(loaded.workspace);
    let probe = ProtocolProbe::connect(&status.helper_socket).expect("probe");
    let report = persist::restore_panes(&ws, &probe);
    assert_eq!(report.reattached.len(), 1, "pane reattached: {report:?}");
    assert!(report.dropped.is_empty(), "{report:?}");
    type_and_expect(&name, "after relaunch");

    // 6. Kill: the sandbox is gone.
    let project = ws.take_project(report.reattached[0]);
    assert!(
        project.is_none(),
        "a shell agent without a project has no clone"
    );
    let outcome = kill_and_teardown(&killer, &name, None).expect("kill");
    assert_eq!(outcome, Teardown::NoClone);
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let client = SandboxClient::connect(&status.helper_socket).expect("helper");
        let running = client
            .list(false)
            .expect("list")
            .iter()
            .any(|s| s.name == name);
        if !running {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "'{name}' still running after kill"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    drop(guard);
}

/// Open the pane's terminal, type an `echo`, and wait for its output (the
/// marker is computed by the shell, so the echoed keystrokes do not match).
fn type_and_expect(name: &str, when: &str) {
    let cmd = pane_command(&nanosb_client::sandbox_dir(name)).expect("pane command");
    let client = SandboxClient::for_sandbox(name).expect("control.sock");
    let session = client
        .sandbox(name.to_string())
        .exec_pty(pane_request(
            cmd,
            80,
            24,
            nanosb_desktop::resume::workdir(&nanosb_client::sandbox_dir(name)),
        ))
        .expect("exec_pty");
    let (mut reader, mut writer) = session.split().expect("split");

    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        while let Ok(Some(event)) = reader.next() {
            if let nanosb_protocol::GuestEvent::Stdout { data } = event {
                if tx.send(data).is_err() {
                    break;
                }
            }
        }
    });
    writer.input(b"echo nanosb-e2e-$((6*7))\n").expect("type");

    let deadline = Instant::now() + Duration::from_secs(120);
    let mut seen = String::new();
    while !seen.contains(MARKER) {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(chunk) => seen.push_str(&chunk),
            Err(_) => panic!("{when}: no '{MARKER}' in terminal output: {seen:?}"),
        }
    }
    // Hang up: the supervisor ends this terminal's process (not the sandbox),
    // like the app closing a pane's session.
    writer.shutdown().ok();
}

/// Best-effort cleanup if an assertion fails before the kill step.
struct KillOnDrop {
    name: String,
    socket: PathBuf,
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
