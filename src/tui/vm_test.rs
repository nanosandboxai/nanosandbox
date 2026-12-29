//! Scripted VM end-to-end test for the TUI.
//!
//! Drives the extracted headless event loop through a real supervised sandbox
//! lifecycle: create, connect, send data, reconnect, stop, restart, kill, verify
//! cleanup.
//!
//! ## Run command
//!
//! ```text
//! cargo test -p nanosb-cli tui::vm_test -- --ignored --nocapture
//! ```
//!
//! ## Requirements
//!
//! - libkrun / libkrunfw (installed by `nanosb doctor` or `scripts/install/macos.sh`)
//! - gvproxy (installed by the same scripts)
//! - `HYPERVISOR` entitlement (codesigned binary, or run via `scripts/tui-smoke.sh`)
//! - Network access to pull `alpine:latest` from Docker Hub
//! - A real terminal (the test does not enter alternate screen, but the VM
//!   engine requires the binary to be codesigned for the `HYPERVISOR` entitlement)

#![cfg(test)]
#[path = "../../crates/client/tests/live_common/hub.rs"]
mod hub;
#[path = "../../crates/client/tests/live_common/images.rs"]
mod images;
use hub::hub;

use std::time::Duration;

use tokio::sync::mpsc;

use sandbox::AgentSandboxConfig;

use super::app::{App, PanelMode};
use super::commands::Command;
use super::event::AppEvent;
use super::run::{add_agent_from_config, handle_command, handle_event, kill_and_wait};

/// Alpine, pulled into the image store that the sandboxes here use.
fn alpine() -> String {
    let image = hub("alpine:latest");
    images::pull_once(&image, |i| {
        let pull = async {
            let store = runtime::image::default_cache_dir();
            let pulled = runtime::ImageManager::new(store)?.pull(i).await;
            pulled.map(drop)
        };
        // (The caller's own async runtime can't wait here.)
        let wait = || tokio::runtime::Runtime::new().unwrap().block_on(pull);
        std::thread::scope(|s| s.spawn(wait).join().unwrap())
    });
    image
}

/// Ends the sandbox of this name and removes its folder when a test is over, also one
/// that failed: once it is down, as a supervisor without its folder leaves its VM.
struct Ends(String);

impl Drop for Ends {
    fn drop(&mut self) {
        match kill_and_wait(&self.0, Duration::from_secs(60)) {
            Ok(()) => {
                let dir = nanosb_host::supervisor::sandbox_dir(&self.0);
                let _ = std::fs::remove_dir_all(dir);
            }
            Err(why) => eprintln!("{why}"),
        }
    }
}

/// Run the full TUI VM end-to-end lifecycle.
///
/// Steps:
/// 1. Create a unique sandbox name.
/// 2. Build a minimal `AgentSandboxConfig` for `alpine:latest`.
/// 3. Construct `App` and event channel.
/// 4. Call `add_agent_from_config` to push the panel and spawn the supervisor.
/// 5. Assert a panel was pushed.
/// 6. Pump events until the panel reaches `PanelMode::Terminal` (120s timeout).
/// 7. Assert `supervisor_name().is_some()` and `mode == PanelMode::Terminal`.
/// 8. Assert console output (`VM_E2E_READY`) reaches the panel as TerminalData.
/// 9. `/reconnect` — assert reconnecting state, then wait for Terminal again.
/// 10. `/stop`, then `/restart` — wait for Terminal and a new run.
/// 11. `/kill` — assert panel list is empty.
/// 12. Assert the sandbox is gone via `SupervisorClient`.
/// 13. Best-effort cleanup.
#[tokio::test]
#[ignore]
async fn test_tui_vm_end_to_end() {
    let name = format!("tui-vm-test-{}", std::process::id());
    let _ends = Ends(name.clone());

    // Build a minimal config for a plain shell image (no agent CLI).
    // A command is required: with none the guest just holds the VM open and
    // the console produces no output, so there would be no TerminalData to
    // assert. This prints a marker then stays alive for the test window.
    let mut config = AgentSandboxConfig::builder()
        .name(&name)
        .image(alpine())
        .cpus(1)
        .memory_mb(512)
        .timeout_secs(600)
        .build();
    config.sandbox.command = Some("/bin/sh".to_string());
    config.sandbox.command_args =
        vec!["-c".to_string(), "echo VM_E2E_READY; sleep 300".to_string()];

    let mut app = App::new();
    let (tx, mut rx) = mpsc::unbounded_channel::<AppEvent>();

    // Push the panel and spawn the supervisor in background.
    add_agent_from_config(&mut app, &name, config, &tx);

    // Assert a panel was pushed.
    assert_eq!(
        app.panels.len(),
        1,
        "expected exactly one panel after add_agent_from_config"
    );

    // ── Phase 1: Wait for Terminal ──────────────────────────────────────
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    loop {
        match tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
            Ok(Some(ev)) => {
                let _ = handle_event(&mut app, ev, &tx).await;
            }
            Ok(None) => break,
            Err(_) => {} // timeout tick, re-check
        }
        if app.panels.first().map(|p| p.mode) == Some(PanelMode::Terminal) {
            break;
        }
        if tokio::time::Instant::now() > deadline {
            panic!("panel never reached Terminal within 120s timeout");
        }
    }

    // Assert panel state after connection.
    let panel = &app.panels[0];
    assert!(
        panel.supervisor_name().is_some(),
        "expected panel to have a Supervisor backend after connection"
    );
    assert_eq!(
        panel.mode,
        PanelMode::Terminal,
        "expected panel mode to be Terminal after terminal connect"
    );

    // ── Phase 2: console output flows ───────────────────────────────────
    // AC6 requires proving console attaching yields TerminalData. The guest
    // command prints VM_E2E_READY at boot; assert it arrives as TerminalData
    // (or lands on the panel's vt100 screen).
    let data_deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let mut saw_console_output = false;
    loop {
        match tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
            Ok(Some(ev)) => {
                if matches!(&ev, AppEvent::TerminalData { panel_id: 0, .. }) {
                    saw_console_output = true;
                }
                let _ = handle_event(&mut app, ev, &tx).await;
            }
            Ok(None) => break,
            Err(_) => {} // timeout tick
        }
        if let Some(ref term) = app.panels[0].terminal {
            if term.screen().contents().contains("VM_E2E_READY") {
                saw_console_output = true;
            }
        }
        if saw_console_output {
            break;
        }
        if tokio::time::Instant::now() > data_deadline {
            break;
        }
    }
    assert!(
        saw_console_output,
        "expected console output (TerminalData / VM_E2E_READY) within 30s"
    );

    // The console has a live write channel for forwarding input to the guest.
    let write_tx = app.panels[0]
        .terminal_handle
        .as_ref()
        .expect("panel should have a console terminal handle after attach")
        .write_tx
        .clone();
    assert!(
        write_tx.send(b"\n".to_vec()).is_ok(),
        "console write channel should accept input"
    );

    // ── Phase 3: /reconnect ─────────────────────────────────────────────
    handle_command(&mut app, Command::Reconnect, &tx).await;
    assert!(
        app.panels[0].reconnecting,
        "expected reconnecting flag after /reconnect"
    );
    assert_eq!(
        app.panels[0].mode,
        PanelMode::Loading,
        "expected Loading mode after /reconnect"
    );

    // Pump events until TerminalConnected arrives and panel returns to Terminal.
    let reconnect_deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        match tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
            Ok(Some(ev)) => {
                let _ = handle_event(&mut app, ev, &tx).await;
            }
            Ok(None) => break,
            Err(_) => {} // timeout tick
        }
        if app.panels.first().map(|p| p.mode) == Some(PanelMode::Terminal) {
            break;
        }
        if tokio::time::Instant::now() > reconnect_deadline {
            panic!("panel never returned to Terminal after /reconnect (60s timeout)");
        }
    }

    // ── Phase 4: /stop, then /restart ───────────────────────────────────
    // The new run is this panel's, whatever state the stopped one left.
    let client = crate::supervisor::client::SupervisorClient::new(&name);
    let before = client.read_state().expect("a running sandbox has a state");
    handle_command(&mut app, Command::Stop { target: None }, &tx).await;
    let stop_deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while client.is_running() {
        assert!(
            tokio::time::Instant::now() < stop_deadline,
            "sandbox still running 60s after /stop"
        );
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(20), rx.recv()).await {
            let _ = handle_event(&mut app, ev, &tx).await;
        }
    }
    handle_command(
        &mut app,
        Command::Restart {
            target: None,
            discard_unsaved: false,
        },
        &tx,
    )
    .await;
    let restart_deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while app.panels[0].mode != PanelMode::Terminal {
        assert_eq!(app.panels[0].loading_error, None, "/restart failed");
        assert!(
            tokio::time::Instant::now() < restart_deadline,
            "panel never returned to Terminal after /restart (60s timeout)"
        );
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
            let _ = handle_event(&mut app, ev, &tx).await;
        }
    }
    let after = client.read_state().expect("the new run has a state");
    assert_ne!(after.started_at, before.started_at);
    assert_eq!(after.state, crate::supervisor::SandboxState::Running);

    // ── Phase 5: /kill ──────────────────────────────────────────────────
    handle_command(
        &mut app,
        Command::Kill {
            panel: None,
            keep_clone: false,
        },
        &tx,
    )
    .await;
    assert!(
        app.panels.is_empty(),
        "expected all panels to be removed after /kill"
    );

    // ── Phase 6: Verify sandbox is gone ─────────────────────────────────
    // `is_running()` reports real liveness (control socket + supervisor PID),
    // so `!is_running()` means the supervisor is gone.
    let gone_deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while client.is_running() {
        if tokio::time::Instant::now() > gone_deadline {
            panic!("sandbox still running 30s after /kill");
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert!(
        !client.is_running(),
        "supervisor for '{}' should be stopped after /kill",
        name
    );
}

/// Interactive TTY end-to-end test.
///
/// Boots a supervised sandbox with `interactive: true`. The supervisor injects
/// the guest exec agent and bridges a vsock socket; the panel attaches through
/// that PTY (`connect_exec_pty`). Runs a shell that reports whether stdin is a
/// TTY, then drives the extracted event loop and asserts:
///   - the guest sees a TTY (`TTY_CHECK:yes`), and
///   - input sent through the panel's write channel round-trips as output.
///
/// Run: `NANOSB_BINARY_PATH="$PWD/target/debug/nanosb" \
///   cargo test -p nanosb-cli tui::vm_test::test_interactive_tty_roundtrip -- --ignored --nocapture`
#[tokio::test]
#[ignore]
async fn test_interactive_tty_roundtrip() {
    let name = format!("tui-interactive-test-{}", std::process::id());
    let _ends = Ends(name.clone());
    // Default to a bare image; override with a real agent image (e.g. a local
    // registry Claude image) to prove the same path works there:
    //   NANOSB_TEST_INTERACTIVE_IMAGE=localhost:5050/claude:latest
    let image = std::env::var("NANOSB_TEST_INTERACTIVE_IMAGE").unwrap_or_else(|_| alpine());

    let mut config = AgentSandboxConfig::builder()
        .name(&name)
        .image(&image)
        .cpus(1)
        .memory_mb(512)
        .timeout_secs(600)
        .build();
    config.interactive = true;
    config.sandbox.command = Some("/bin/sh".to_string());
    config.sandbox.command_args = vec![
        "-c".to_string(),
        "if [ -t 0 ]; then echo TTY_CHECK:yes; else echo TTY_CHECK:no; fi; \
         while read line; do echo ECHO:$line; done"
            .to_string(),
    ];

    let mut app = App::new();
    let (tx, mut rx) = mpsc::unbounded_channel::<AppEvent>();
    add_agent_from_config(&mut app, &name, config, &tx);
    assert_eq!(app.panels.len(), 1, "expected one panel");
    assert!(app.panels[0].interactive, "panel should be interactive");

    // Pump until the panel reaches Terminal.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    loop {
        match tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
            Ok(Some(ev)) => {
                let _ = handle_event(&mut app, ev, &tx).await;
            }
            Ok(None) => break,
            Err(_) => {}
        }
        if app.panels.first().map(|p| p.mode) == Some(PanelMode::Terminal) {
            break;
        }
        if tokio::time::Instant::now() > deadline {
            panic!("panel never reached Terminal");
        }
    }

    // Collect console output and assert the TTY check + echo round-trip.
    let write_tx = app.panels[0]
        .terminal_handle
        .as_ref()
        .expect("console handle")
        .write_tx
        .clone();
    let _ = write_tx.send(b"hello-tty\n".to_vec());

    let deadline = tokio::time::Instant::now() + Duration::from_secs(40);
    let mut saw_tty_yes = false;
    let mut saw_echo = false;
    loop {
        match tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
            Ok(Some(ev)) => {
                let _ = handle_event(&mut app, ev, &tx).await;
            }
            Ok(None) => break,
            Err(_) => {}
        }
        if let Some(term) = app.panels.first().and_then(|p| p.terminal.as_ref()) {
            let text = term.screen().contents();
            if text.contains("TTY_CHECK:yes") {
                saw_tty_yes = true;
            }
            if text.contains("ECHO:hello-tty") {
                saw_echo = true;
            }
        }
        if saw_tty_yes && saw_echo {
            break;
        }
        if tokio::time::Instant::now() > deadline {
            break;
        }
    }

    assert!(
        saw_tty_yes,
        "guest stdin was not a TTY (expected TTY_CHECK:yes)"
    );
    assert!(
        saw_echo,
        "input did not round-trip (expected ECHO:hello-tty)"
    );
}

/// `/env` reaches the agent: the restart it offers starts the sandbox with the
/// value, and what the agent left in the project's clone is still there, also
/// after a restart that failed, `/stop` and `/restart`, and `/quit` and a resume.
///
/// Run: `NANOSB_BINARY_PATH="$PWD/target/debug/nanosb" \
///   cargo test -p nanosb-cli tui::vm_test::env_reaches_the_agent_by_the_restart_it_offers -- --ignored --nocapture`
#[tokio::test]
#[ignore]
async fn env_reaches_the_agent_by_the_restart_it_offers() {
    use ratatui::crossterm::event::{Event, KeyCode};
    let name = format!("tui-env-test-{}", std::process::id());
    let tmp = tempfile::tempdir().unwrap();
    let _ends = Ends(name.clone());
    let project = tmp.path().canonicalize().unwrap().join("project");
    std::fs::create_dir(&project).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["commit", "-q", "--allow-empty", "-m", "init"],
    ] {
        let git = std::process::Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .current_dir(&project)
            .status();
        assert!(git.unwrap().success());
    }
    let mut config = AgentSandboxConfig::builder()
        .name(&name)
        .image(alpine())
        .cpus(1)
        .memory_mb(512)
        .timeout_secs(600)
        .project(&project, None)
        .build();
    config.interactive = true;
    config.sandbox.command = Some("/bin/sh".to_string());
    // Counts its runs in the project, where it starts, and says what it was given.
    let script = "echo run >> runs; \
                  echo \"RUN:$(wc -l < runs | tr -d ' ') GOT:[$TUI_TYPED]\"; \
                  while read line; do :; done";
    config.sandbox.command_args = vec!["-c".to_string(), script.to_string()];

    let mut app = App::new();
    let (tx, mut rx) = mpsc::unbounded_channel::<AppEvent>();
    add_agent_from_config(&mut app, &name, config, &tx);
    async fn shows(
        app: &mut App,
        rx: &mut mpsc::UnboundedReceiver<AppEvent>,
        tx: &mpsc::UnboundedSender<AppEvent>,
        what: &str,
    ) -> bool {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        while tokio::time::Instant::now() < deadline {
            let next = tokio::time::timeout(Duration::from_millis(500), rx.recv());
            if let Ok(Some(ev)) = next.await {
                let _ = handle_event(app, ev, tx).await;
            }
            let panel = &app.panels[0];
            if let Some(why) = &panel.loading_error {
                eprintln!("panel: {why}");
                return false;
            }
            let screen = panel.terminal.as_ref().map(|t| t.screen().contents());
            if screen.is_some_and(|s| s.contains(what)) {
                return true;
            }
        }
        false
    }
    let first = shows(&mut app, &mut rx, &tx, "RUN:1 GOT:[]").await;
    let assignment = Some(("TUI_TYPED".to_string(), "typed value".to_string()));
    handle_command(&mut app, Command::Env { assignment }, &tx).await;
    let offered = app.offered_restart.is_some();
    // The stop works, the start does not.
    let supervisor = std::env::var_os("NANOSB_BINARY_PATH").expect("NANOSB_BINARY_PATH");
    std::env::set_var("NANOSB_BINARY_PATH", "/usr/bin/false");
    let y = AppEvent::Terminal(Event::Key(KeyCode::Char('y').into()));
    let _ = handle_event(&mut app, y, &tx).await;
    let ran = shows(&mut app, &mut rx, &tx, "RUN:2").await;
    let failed = app.panels[0].loading_error.clone().unwrap_or_default();
    std::env::set_var("NANOSB_BINARY_PATH", supervisor);
    let restart = Command::Restart {
        target: None,
        discard_unsaved: false,
    };
    handle_command(&mut app, restart, &tx).await;
    let second = shows(&mut app, &mut rx, &tx, "RUN:2 GOT:[typed value]").await;
    handle_command(&mut app, Command::Stop { target: None }, &tx).await;
    let restart = Command::Restart {
        target: None,
        discard_unsaved: false,
    };
    handle_command(&mut app, restart, &tx).await;
    let third = shows(&mut app, &mut rx, &tx, "RUN:3 GOT:[typed value]").await;
    // `/quit`, and a resume.
    app.project_path = Some(project.clone());
    app.should_quit = true;
    super::run::shut_down(&mut app, &mut rx, None).await;
    let saved = sandbox::session::Session::list(&project).remove(0).session;
    let _ = sandbox::session::Session::delete(&project, true);
    app = App::new();
    super::run::resume_session(&mut app, &saved, &[], &tx).unwrap();
    let resumed = shows(&mut app, &mut rx, &tx, "RUN:4 GOT:[]").await;

    let client = crate::supervisor::client::SupervisorClient::new(&name);
    let down = super::run::kill_and_wait(&name, Duration::from_secs(30));
    if let Some(mut mount) = app.panels[0].project_mount.take() {
        let _ = mount.teardown_with_notes();
    }
    let _ = std::fs::remove_dir_all(client.sandbox_dir());
    assert!(first, "the first run did not show");
    assert!(offered, "/env offered no restart");
    assert!(
        !ran && failed.contains("/restart goes on in it"),
        "{failed}"
    );
    assert!(second, "the second run lacks the value or the clone's work");
    assert!(third, "/stop and /restart did not go on in the clone");
    assert!(resumed, "a resume did not go on in the clone");
    assert_eq!(down, Ok(()));
}

/// Interactive mode launches the **real agent command** (no shell override).
///
/// Unlike [`test_interactive_tty_roundtrip`] (which overrides the command with
/// `/bin/sh` to probe the PTY), this boots with a real agent type and no
/// command override, so `spawn_supervisor_panel` runs the command built by
/// `AgentCommandBuilder` over the exec-agent PTY. It asserts the agent produced
/// output — i.e. the real agent command actually launched and rendered.
///
/// `NANOSB_TEST_AGENT_TYPE` selects the agent type (default `claude`), so the
/// same test covers the `oh-my-*` agents (`oh-my-openagent`, `oh-my-codex`,
/// `oh-my-claude`) with their respective images. Pre-pull the image with
/// `nanosb pull` so the pull time does not count against the test deadline.
///
///   NANOSB_TEST_AGENT_IMAGE=ghcr.io/nanosandboxai/nanosandbox/oh-my-codex:rc1 \
///   NANOSB_TEST_AGENT_TYPE=oh-my-codex \
///   NANOSB_BINARY_PATH="$PWD/target/debug/nanosb" \
///   cargo test -p nanosb-cli tui::vm_test::test_interactive_launches_agent_command -- --ignored --nocapture
#[tokio::test]
#[ignore]
async fn test_interactive_launches_agent_command() {
    let Ok(image) = std::env::var("NANOSB_TEST_AGENT_IMAGE") else {
        eprintln!("skipped: set NANOSB_TEST_AGENT_IMAGE=<agent image> to run");
        return;
    };
    let agent_type = std::env::var("NANOSB_TEST_AGENT_TYPE")
        .unwrap_or_else(|_| "claude".to_string())
        .parse::<sandbox::AgentType>()
        .expect("NANOSB_TEST_AGENT_TYPE must be a valid agent type");
    // The oh-my-* agents have blocking credential validation, so a dummy key is
    // needed for /add to create the panel at all. The agent still launches and
    // prints its own auth error, which is enough to prove the command ran.
    for key in [
        "ANTHROPIC_API_KEY",
        "OPENAI_API_KEY",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CODEX_API_KEY",
    ] {
        std::env::set_var(key, "test-key");
    }
    let name = format!("tui-agent-cmd-test-{}", std::process::id());
    let _ends = Ends(name.clone());

    let mut config = AgentSandboxConfig::builder()
        .name(&name)
        .image(&image)
        .cpus(1)
        .memory_mb(1024)
        .timeout_secs(600)
        .build();
    config.interactive = true;
    config.agent_type = Some(agent_type);
    // No `config.sandbox.command` override: the real agent command runs.

    let mut app = App::new();
    let (tx, mut rx) = mpsc::unbounded_channel::<AppEvent>();
    add_agent_from_config(&mut app, &name, config, &tx);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    let mut saw_output = false;
    loop {
        match tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
            Ok(Some(ev)) => {
                let _ = handle_event(&mut app, ev, &tx).await;
            }
            Ok(None) => break,
            Err(_) => {}
        }
        if let Some(term) = app.panels.first().and_then(|p| p.terminal.as_ref()) {
            if !term.screen().contents().trim().is_empty() {
                saw_output = true;
            }
        }
        if saw_output {
            break;
        }
        if tokio::time::Instant::now() > deadline {
            break;
        }
    }

    assert!(
        saw_output,
        "the real agent command produced no PTY output (agent did not launch)"
    );
}

/// Docker-enabled `sandbox.yml` agent, opened the TUI way (interactive PTY
/// over the resident exec agent). The PTY session must run as the workload
/// user `developer` (not the resident agent's root) and reach `dockerd`
/// through the socket group.
///
///   NANOSB_TEST_DOCKER_IMAGE=localhost:5050/nanosandbox/claude-docker:dev \
///   NANOSB_BINARY_PATH="$PWD/target/debug/nanosb" \
///   cargo test -p nanosb-cli tui::vm_test::docker_interactive_session_runs_as_developer -- --ignored --nocapture
#[tokio::test]
#[ignore]
async fn docker_interactive_session_runs_as_developer() {
    let image = std::env::var("NANOSB_TEST_DOCKER_IMAGE")
        .unwrap_or_else(|_| "ghcr.io/nanosandboxai/nanosandbox/claude-docker:latest".to_string());
    let name = format!("tui-docker-dev-{}", std::process::id());
    let _ends = Ends(name.clone());
    let dir = std::env::temp_dir().join(format!("nsb-tui-docker-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let manifest = dir.join("sandbox.yml");
    std::fs::write(
        &manifest,
        format!(
            "sandboxes:\n  dockeragent:\n    name: {name}\n    image: {image}\n    cpus: 2\n    \
             memory: 3072\n    timeout: 600\n    interactive: true\n    docker:\n      \
             enabled: true\n      data_size_bytes: 4294967296\n"
        ),
    )
    .unwrap();
    let mut configs = sandbox::load_sandbox_file(&manifest).expect("sandbox.yml parses");
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(configs.len(), 1);
    let (_, mut config) = configs.remove(0);
    assert!(config.interactive, "sandbox.yml sets interactive");
    assert!(
        config.sandbox.docker.as_ref().is_some_and(|d| d.enabled),
        "sandbox.yml enables docker"
    );
    // Probe the session instead of launching the agent CLI. dockerd bootstraps
    // in the background, so wait (bounded) for it before the final check.
    config.sandbox.command = Some("/bin/sh".to_string());
    config.sandbox.command_args = vec![
        "-c".to_string(),
        "echo \"SESSION_USER:$(id -un)\"; \
         i=0; while [ $i -lt 90 ] && ! docker info >/dev/null 2>&1; do i=$((i+1)); sleep 1; done; \
         if docker info >/dev/null 2>&1; then echo DOCKER_INFO:ok; else echo DOCKER_INFO:fail; fi; \
         sleep 300"
            .to_string(),
    ];

    let mut app = App::new();
    let (tx, mut rx) = mpsc::unbounded_channel::<AppEvent>();
    add_agent_from_config(&mut app, &name, config, &tx);
    assert_eq!(app.panels.len(), 1, "expected one panel");
    assert!(app.panels[0].interactive, "panel should be interactive");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(240);
    let mut screen = String::new();
    loop {
        match tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
            Ok(Some(ev)) => {
                let _ = handle_event(&mut app, ev, &tx).await;
            }
            Ok(None) => break,
            Err(_) => {}
        }
        if let Some(term) = app.panels.first().and_then(|p| p.terminal.as_ref()) {
            screen = term.screen().contents();
        }
        if screen.contains("DOCKER_INFO:") || tokio::time::Instant::now() > deadline {
            break;
        }
    }

    eprintln!("PTY screen:\n{screen}");
    assert!(
        screen.contains("SESSION_USER:developer"),
        "PTY session did not run as developer:\n{screen}"
    );
    assert!(
        screen.contains("DOCKER_INFO:ok"),
        "docker info failed in the developer PTY session:\n{screen}"
    );
}

/// The home volume of a project, with real microVMs: a second agent works on a copy, and
/// a later sandbox goes on with the home of the first. The project's folder is inside it.
///
/// Run: `NANOSB_BINARY_PATH="$PWD/target/debug/nanosb" \
///   cargo test -p nanosb-cli tui::vm_test::a_project_keeps_its_home -- --ignored --nocapture`
#[tokio::test]
#[ignore]
async fn a_project_keeps_its_home() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("my app");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("code"), "source").unwrap();
    let id = std::process::id();
    let volumes = nanosb_host::volumes::VolumeRegistry::new();

    let mut app = App::new();
    let (tx, mut rx) = mpsc::unbounded_channel::<AppEvent>();
    let mut run = async |app: &mut App, n: usize, home, script: &str| -> (String, Ends) {
        let name = format!("tui-home-{id}-{n}");
        let mut config = AgentSandboxConfig::builder()
            .name(&name)
            .image(alpine())
            .cpus(1)
            .memory_mb(512)
            .timeout_secs(600)
            .project(&project, None)
            .interactive(true)
            .build();
        config.home_volume = home;
        config.sandbox.user = Some("developer".into());
        config.sandbox.home = Some("/home/developer".into());
        config.sandbox.command = Some("/bin/sh".into());
        let script = format!("{script}; echo DONE; while read line; do :; done");
        config.sandbox.command_args = vec!["-c".into(), script];
        add_agent_from_config(app, &name, config, &tx);
        let panel_id = app.panels.last().unwrap().panel_id;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        while tokio::time::Instant::now() < deadline {
            let next = tokio::time::timeout(Duration::from_millis(300), rx.recv());
            if let Ok(Some(ev)) = next.await {
                let _ = handle_event(app, ev, &tx).await;
            }
            let panel = app.panels.iter().find(|p| p.panel_id == panel_id).unwrap();
            assert_eq!(panel.loading_error, None, "{name}");
            let screen = panel.terminal.as_ref().map(|t| t.screen().contents());
            if let Some(screen) = screen.filter(|s| s.contains("DONE")) {
                return (screen, Ends(name));
            }
        }
        panic!("{name} never said DONE");
    };
    use sandbox::HomeVolume::{Auto, Copy};
    let (said, first) = run(
        &mut app,
        1,
        Auto,
        "echo one > ~/kept; pwd; cat code; echo; touch made; id -un; mount | grep -c ' /home/developer type ext4'",
    )
    .await;
    assert!(
        said.contains("/home/developer/my-app\n") || said.contains("/home/developer/my-app"),
        "{said}"
    );
    assert!(
        said.contains("source") && said.contains("developer\n1"),
        "{said}"
    );
    assert!(
        project.join("made").exists(),
        "the project is the user's own folder"
    );

    let (said, second) = run(&mut app, 2, Copy, "cat ~/kept; echo two > ~/kept; cat code").await;
    assert!(said.contains("one") && said.contains("source"), "{said}");
    let names: Vec<_> = volumes.list().into_iter().map(|v| v.name).collect();
    assert!(names.contains(&"my-app".into()) && names.contains(&"my-app (copy 1)".into()));

    drop((first, second));
    let (said, third) = run(&mut app, 3, Auto, "cat ~/kept; ls ~").await;
    assert!(said.contains("one") && !said.contains("two"), "{said}");
    drop(third);
    super::run::shut_down(&mut app, &mut rx, None).await;
}

/// `/destroy` while the sandbox of a panel boots, at once and a moment later:
/// nothing runs afterwards and its clone is gone. The leaving itself is the
/// program's own (`shut_down`).
#[tokio::test]
#[ignore]
async fn destroy_while_a_sandbox_boots_leaves_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["commit", "-q", "--allow-empty", "-m", "init"],
    ] {
        let git = std::process::Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .current_dir(&project)
            .status();
        assert!(git.unwrap().success());
    }
    let project = project.canonicalize().unwrap();
    for (n, wait_ms) in [0, 150, 400, 900].into_iter().enumerate() {
        let name = format!("tui-vm-destroy-{}-{n}", std::process::id());
        let mut config = AgentSandboxConfig::builder()
            .name(&name)
            .image(alpine())
            .cpus(1)
            .memory_mb(512)
            .build();
        config.sandbox.command = Some("/bin/sleep".to_string());
        config.sandbox.command_args = vec!["300".to_string()];
        config.sandbox.project = Some(sandbox::ProjectConfig {
            path: project.clone(),
            branch: None,
            mount_point: sandbox::deploy::GUEST_HOME.to_string(),
            auto_sync: false,
        });
        let mut app = App::new();
        app.project_path = Some(project.clone());
        let (tx, mut rx) = mpsc::unbounded_channel::<AppEvent>();
        add_agent_from_config(&mut app, &name, config, &tx);
        // Nothing the start says is heard.
        tokio::time::sleep(Duration::from_millis(wait_ms)).await;
        handle_command(&mut app, Command::Destroy, &tx).await;
        super::run::shut_down(&mut app, &mut rx, None).await;

        let client = crate::supervisor::client::SupervisorClient::new(&name);
        assert!(
            client.wait_down(Duration::ZERO),
            "{name} runs after {wait_ms} ms"
        );
        let clones = sandbox::project::clones_in(&sandbox::project::clones_dir(&project));
        assert_eq!(clones.unwrap_or_default().len(), 0, "after {wait_ms} ms");
        let dir = client.sandbox_dir();
        drop(nanosb_host::starting::claim(dir).expect("it can be started again"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
