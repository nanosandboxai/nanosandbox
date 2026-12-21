//! Opt-in VM end-to-end test for the desktop app's Rust core.
//!
//! Drives the same code the app's commands run, against a real runtime and a
//! real microVM, through the desktop lifecycle (macOS, Linux and Windows):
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
//! 6. Apply skills and MCP servers to the running sandbox
//!    (`sandbox_skills::apply`, `sandbox_mcp::apply`): the files land in its
//!    `state/` and a restart is pending; the MCP server signs in through the
//!    app, so its URL in the agent's file is a route through the app's
//!    sign-in proxy (`mcp_broker::Broker`);
//! 7. the MCP proxy reached from inside the guest: the pane's shell fetches
//!    that URL (`http://192.168.127.254:<port>/r/<token>/mcp`) and a tiny
//!    HTTP server on the host's loopback answers, with the bearer the
//!    proxy added;
//! 8. `/kill` (`agents::kill_and_teardown`) and see the sandbox gone;
//! 9. a second sandbox: the safe remove (`remove::stop_and_remove` over
//!    `ProtocolOps`: stop, wait, confirm, remove);
//! 10. a third sandbox: `force_stop` (the fallback for a supervisor that
//!     does not answer; it acts only on the processes `state.json` records
//!     and proves are this sandbox's), then the safe remove of the stopped
//!     sandbox.
//!
//! Three more tests, on sandboxes of their own: the pane runs as the workload
//! user with its state on the host, and every start brings this runtime's
//! guest agent; the OpenCode image keeps its database in `state/`; and a
//! row's state follows a real pause, resume, kill, start, stop and remove.
//!
//! The WebView itself is not driven: Tauri's WebDriver (`tauri-driver`) has no
//! macOS (WKWebView) driver, and the frontend flows are covered by Vitest and
//! Playwright (`npm --prefix desktop run test:e2e`) against a test-only IPC stub.
//!
//! ## Run command
//!
//! ```text
//! NANOSB_BINARY_PATH="$PWD/target/release/nanosb-runtime" \
//!   cargo test -p nanosb-desktop --test e2e_vm -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Windows: `NANOSB_BINARY_PATH` = the installed helper
//! `%NANOSB_HOME%\desktop\runtime\<version>\bin\nanosb-runtime.exe`, with `krun.dll`, `libkrunfw.dll`,
//! `krun-init`, `gvproxy.exe` and `exec-agent` beside it.
//!
//! ## Requirements (like `src/tui/vm_test.rs`)
//!
//! - `NANOSB_BINARY_PATH` pointing at a `nanosb-runtime` (macOS: codesigned
//!   with the `com.apple.security.hypervisor` entitlement). It is used for
//!   the helper when none is already listening, and to spawn the supervisor.
//! - The runtime files under `$NANOSB_HOME` (`scripts/install.sh`, the SDK
//!   runtime bundle, or on Windows the files above).
//! - Network access to pull `alpine:latest`.
//!
//! The test uses `$NANOSB_HOME` for sandboxes (the supervisor needs its
//! runtime files), but keeps `workspace.json`, `recent.json`, the settings,
//! the secret store, the skills and the MCP records in a temp dir so the
//! app's own state is never touched.

mod vm_common;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nanosb_desktop::activity::Activity;
use nanosb_desktop::agents::{kill_and_teardown, ProtocolKiller, Teardown};
use nanosb_desktop::commands::pty::pane_command;
use nanosb_desktop::commands::workspace::Workspace;
use nanosb_desktop::dto::SandboxRowState as Row;
use nanosb_desktop::entry_store::EntryPicks;
use nanosb_desktop::force_stop::{self, Forced};
use nanosb_desktop::mcp_broker::{Broker, EntryLookup};
use nanosb_desktop::mcp_store::{McpAuth, McpEntry, McpTransportSetting};
use nanosb_desktop::new_agent::NewAgentReq;
use nanosb_desktop::persist::{self, ProtocolProbe};
use nanosb_desktop::remove::{self, ProtocolOps, Removed};
use nanosb_desktop::sandbox_skills::Target;
use nanosb_desktop::settings_store::{settings_file, SettingsStore};
use nanosb_desktop::vault::VaultStore;
use nanosb_desktop::watchers::{rows_from_infos, Watchers};
use nanosb_desktop::{sandbox_mcp, sandbox_skills, skill_store};
use nanosb_mcp_broker::{ClientCreds, Grant, TokenSet};
use nanosb_protocol::SandboxState;
use vm_common::{
    create, create_shell, helper, listed, recreate, run_and_expect, shell_command, type_and_expect,
    wait_for, KillOnDrop,
};

const MARKER: &str = "nanosb-e2e-42";
const MCP_ID: &str = "00000000000000e2";
const UPSTREAM_BODY: &str = "nanosb-upstream-answered";
const BEARER: &str = "at-nanosb-e2e";

#[test]
#[ignore = "needs a nanosb-runtime (NANOSB_BINARY_PATH; macOS: codesigned), the runtime files and network"]
fn desktop_vm_end_to_end() {
    // 1. Runtime.
    let status = helper();
    let socket = status.helper_socket.clone();

    // 2. New agent (shell image). Whether the image must be pulled: a
    // stored image passes the Image phase faster than the supervisor's
    // throttled `state.json` boot writer, so the pane may mark it done
    // without ever showing it as the active step.
    let pulled = {
        let client = nanosb_client::SandboxClient::connect(&socket).expect("helper");
        let caps = status.capabilities.clone();
        !nanosb_desktop::commands::images::list(&client, &caps)
            .expect("images")
            .iter()
            .any(|i| i.name == "alpine" && i.tag == "latest")
    };
    let state = tempfile::tempdir().unwrap();
    let ws = Workspace::default();
    let seen = Mutex::default();
    let (name, _pane) = create_shell(&status, &ws, state.path(), &seen);
    let guard = KillOnDrop {
        name: name.clone(),
        socket: socket.clone(),
    };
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
    eprintln!("start-up steps: {seen:?}");
    let at: Vec<usize> = seen
        .iter()
        .map(|l| order.iter().position(|o| o == l).expect("a known step"))
        .collect();
    assert!(at.windows(2).all(|w| w[0] < w[1]), "out of order: {seen:?}");
    for must in ["Checking resources", "Attaching terminal"] {
        assert!(seen.iter().any(|l| l == must), "{must} not seen: {seen:?}");
    }
    if pulled {
        assert!(
            seen.iter().any(|l| l == "Image"),
            "Image not seen: {seen:?}"
        );
    }

    // 3. Terminal round trip.
    let echo = "echo nanosb-e2e-$((6*7))";
    type_and_expect(&name, echo, MARKER, "first attach");

    // 4. Quit: persist and drop the in-memory state; the sandbox keeps running.
    let file = state.path().join("workspace.json");
    persist::write_atomic(&file, &ws.persisted()).expect("save workspace.json");
    drop(ws);

    // 5. Relaunch: the pane comes back and reattaches.
    let loaded = persist::load(&file);
    assert!(loaded.warning.is_none(), "{:?}", loaded.warning);
    let ws = Workspace::from_persisted(loaded.workspace);
    let probe = ProtocolProbe::connect(&socket).expect("probe");
    let report = persist::restore_panes(&ws, &probe);
    assert_eq!(report.reattached.len(), 1, "pane reattached: {report:?}");
    assert!(report.dropped.is_empty(), "{report:?}");
    type_and_expect(&name, echo, MARKER, "after relaunch");

    // 6. + 7. Skills, MCP and the sign-in proxy reached from the guest.
    apply_and_reach_the_proxy(&name, state.path());

    // 8. Kill: the sandbox is gone.
    let project = ws.take_project(report.reattached[0]);
    assert!(
        project.is_none(),
        "a shell agent without a project has no clone"
    );
    let killer = ProtocolKiller::new(socket.clone());
    let outcome = kill_and_teardown(&killer, &name, None).expect("kill");
    assert_eq!(outcome, Teardown::NoClone);
    wait_for(&socket, &name, Duration::from_secs(60), "killed", |s| {
        !matches!(s, Some(SandboxState::Running | SandboxState::Starting))
    });
    drop(guard);

    // 9. Safe remove of a running sandbox: stop, wait, confirm, remove.
    let ws = Workspace::default();
    let (name, _) = create_shell(&status, &ws, state.path(), &Mutex::default());
    let guard = KillOnDrop {
        name: name.clone(),
        socket: socket.clone(),
    };
    type_and_expect(&name, echo, MARKER, "before the safe remove");
    let client = nanosb_client::SandboxClient::connect(&socket).expect("helper");
    let ops = ProtocolOps {
        client: &client,
        forced: std::cell::Cell::new(false),
    };
    let mut saved = 0;
    let removed = remove::stop_and_remove(&ops, &name, remove::STOP_WAIT, &mut || {
        saved += 1;
        Ok(())
    })
    .expect("stop and remove");
    assert_eq!(removed, Removed::Removed);
    assert_eq!(
        saved, 1,
        "the project work is saved once, before the remove"
    );
    assert!(!ops.forced.get(), "the supervisor answered the stop");
    assert_eq!(listed(&socket, &name), None, "{name} still listed");
    drop(guard);

    // 10. Force stop (the supervisor's processes, proven to be this
    // sandbox's), then the safe remove of the stopped sandbox.
    let (name, _) = create_shell(&status, &ws, state.path(), &Mutex::default());
    let guard = KillOnDrop {
        name: name.clone(),
        socket: socket.clone(),
    };
    type_and_expect(&name, echo, MARKER, "before the force stop");
    let dir = nanosb_client::sandbox_dir(&name);
    let started = Instant::now();
    let forced = force_stop::force_stop(
        &dir,
        &name,
        &force_stop::SystemProcesses,
        force_stop::TERM_GRACE,
        force_stop::KILL_GRACE,
    )
    .expect("force stop");
    eprintln!(
        "force stop of {name}: {forced:?} in {:.1} s",
        started.elapsed().as_secs_f64()
    );
    assert_eq!(forced, Forced::Stopped);
    wait_for(&socket, &name, Duration::from_secs(60), "stopped", |s| {
        matches!(s, Some(SandboxState::Stopped | SandboxState::Error))
    });
    let removed = remove::stop_and_remove(&ops, &name, remove::STOP_WAIT, &mut || Ok(()))
        .expect("remove the stopped sandbox");
    assert_eq!(removed, Removed::Removed);
    assert_eq!(listed(&socket, &name), None, "{name} still listed");
    drop(guard);
}

/// The state a row shows ([`nanosb_desktop::activity`] over the runtime's
/// list) follows a real VM: paused once paused and running once resumed; a
/// kill, which the runtime acknowledges while the VM still runs, reads
/// Stopping until it has stopped; a start from outside does not inherit it;
/// a paused sandbox still stops, and is removed.
#[test]
#[ignore = "needs a nanosb-runtime (NANOSB_BINARY_PATH; macOS: codesigned), the runtime files and network"]
fn a_rows_state_follows_the_sandbox() {
    let status = helper();
    let socket = status.helper_socket.clone();
    let state = tempfile::tempdir().unwrap();
    let ws = Workspace::default();
    let (name, _) = create_shell(&status, &ws, state.path(), &Mutex::default());
    let _guard = KillOnDrop {
        name: name.clone(),
        socket: socket.clone(),
    };
    let client = nanosb_client::SandboxClient::connect(&socket).expect("helper");
    let sandbox = client.sandbox(name.clone());
    let watchers = Watchers::default();
    // One list, as the watcher takes it: what the runtime says, what the row shows.
    let list = || {
        let start = watchers.begin_list();
        let raw = rows_from_infos(&client.list(true).expect("list"));
        let real = raw.iter().find(|r| r.name == name).cloned();
        watchers.advance(raw, start);
        (
            real.as_ref().map(|r| r.state),
            watchers.shown(&name).map(|r| r.state),
            real.and_then(|r| r.started_at_ms),
        )
    };
    // Lists until the row shows `end`; every state on the way, real and shown.
    let until = |end: Option<Row>, what: &str| {
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut seen: Vec<(Option<Row>, Option<Row>)> = Vec::new();
        loop {
            let (real, shown, _) = list();
            if seen.last() != Some(&(real, shown)) {
                seen.push((real, shown));
            }
            if shown == end {
                eprintln!("{what}: {seen:?}");
                return seen;
            }
            assert!(Instant::now() < deadline, "{what}: {seen:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let act = |what: Activity, request: &dyn Fn()| {
        let id = watchers.begin(&name, what, true, None).expect("allowed");
        let before = watchers.shown(&name).map(|r| r.state);
        request();
        if what == Activity::Remove {
            watchers.removed(&name);
        } else {
            watchers.end(&name, id, true);
        }
        before
    };

    until(Some(Row::Running), "created");
    type_and_expect(
        &name,
        "echo nanosb-e2e-$((6*7))",
        MARKER,
        "before the pause",
    );

    // Pause, then resume.
    let asked = act(Activity::Pause, &|| sandbox.pause().expect("pause"));
    assert_eq!(asked, Some(Row::Pausing));
    until(Some(Row::Paused), "pause");
    assert!(client.get(&name).expect("get").paused);
    let t = Instant::now();
    sandbox.metrics().expect("metrics of a paused sandbox");
    eprintln!("paused: metrics in {:?}", t.elapsed());
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "not asked of the guest"
    );
    let asked = act(Activity::Resume, &|| sandbox.resume().expect("resume"));
    assert_eq!(asked, Some(Row::Resuming));
    until(Some(Row::Running), "resume");
    assert!(!client.get(&name).expect("get").paused);
    type_and_expect(
        &name,
        "echo nanosb-e2e-$((6*7))",
        MARKER,
        "after the resume",
    );

    // Kill: acknowledged at once, Stopping until it has stopped.
    let asked = act(Activity::Stop, &|| sandbox.kill().expect("kill"));
    assert_eq!(asked, Some(Row::Stopping));
    let seen = until(Some(Row::Stopped), "kill");
    assert!(
        seen.iter()
            .all(|(_, shown)| matches!(shown, Some(Row::Stopping | Row::Stopped))),
        "never the running buttons again: {seen:?}"
    );
    assert!(
        seen.contains(&(Some(Row::Running), Some(Row::Stopping))),
        "the runtime still said running after the ack: {seen:?}"
    );

    // Started from outside the app: never Stopping. Paused, it still stops.
    sandbox.start().expect("start");
    let seen = until(Some(Row::Running), "start outside the app");
    assert!(
        !seen.iter().any(|(_, s)| *s == Some(Row::Stopping)),
        "{seen:?}"
    );
    act(Activity::Pause, &|| sandbox.pause().expect("pause"));
    until(Some(Row::Paused), "pause again");
    act(Activity::Stop, &|| sandbox.stop(false).expect("stop"));
    until(Some(Row::Stopped), "stop while paused");

    // Remove a paused one.
    sandbox.start().expect("start");
    until(Some(Row::Running), "started again");
    act(Activity::Pause, &|| sandbox.pause().expect("pause"));
    until(Some(Row::Paused), "pause before the remove");
    let ops = ProtocolOps {
        client: &client,
        forced: std::cell::Cell::new(false),
    };
    act(Activity::Remove, &|| {
        remove::stop_and_remove(&ops, &name, remove::STOP_WAIT, &mut || Ok(())).expect("remove");
    });
    until(None, "remove while paused");
    assert!(!ops.forced.get());
}

/// The pane's session runs as the sandbox's workload user, with that user's
/// home: it can create folders beside the mounted ones, what it writes into a
/// mounted state folder is on the host, and every start brings this
/// runtime's guest agent, also over one an earlier version left.
/// (`NANOSB_OLD_AGENT`: that older agent; else a file that is no agent.)
#[test]
#[ignore = "needs a nanosb-runtime (NANOSB_BINARY_PATH; macOS: codesigned), the runtime files and network"]
fn a_pane_runs_as_the_workload_user_and_starts_bring_the_agent() {
    let status = helper();
    let socket = status.helper_socket.clone();
    let state = tempfile::tempdir().unwrap();
    let ws = Workspace::default();
    // An agent's mounts (its `state/` folders) on a small image.
    let req = NewAgentReq {
        agent: "opencode".into(),
        image: Some("alpine:latest".into()),
        cpus: Some(1),
        memory_mb: Some(512),
        timeout_secs: Some(900),
        ..NewAgentReq::default()
    };
    let (name, _) = create(&status, &ws, state.path(), &Mutex::default(), &req);
    let _guard = KillOnDrop {
        name: name.clone(),
        socket: socket.clone(),
    };
    let dir = nanosb_client::sandbox_dir(&name);
    let data = mounted_state(&dir, "/home/developer/.local/share/opencode");
    let check = |when: &str| {
        let file = format!("e2e-{}", when.replace(' ', "-"));
        let out = run_and_expect(
            &name,
            shell_command(),
            Some(&format!(
                "echo who=$(id -un) home=$HOME; mkdir -p ~/.local/share/{file} && echo made-$((6*7)); \
                 echo $(id -un) > ~/.local/share/opencode/{file}; sync; echo end-$((6*8))"
            )),
            when,
            |seen| seen.contains("end-48"),
        );
        assert!(
            out.contains("who=developer home=/home/developer"),
            "{when}: {out:?}"
        );
        assert!(out.contains("made-42"), "{when}: {out:?}");
        let host = data.join(&file);
        assert_eq!(
            std::fs::read_to_string(&host)
                .unwrap_or_else(|e| panic!("{when}: {}: {e}", host.display()))
                .trim(),
            "developer"
        );
        eprintln!("{when}: the pane runs as developer; its state is on the host");
    };
    check("first start");

    let client = nanosb_client::SandboxClient::connect(&socket).expect("helper");
    let sandbox = client.sandbox(name.clone());
    let agent = dir.join("agent").join("exec-agent");
    let current = std::fs::read(&agent).expect("the staged guest agent");
    let old = match std::env::var_os("NANOSB_OLD_AGENT") {
        Some(p) => std::fs::read(p).expect("NANOSB_OLD_AGENT"),
        None => b"not an agent\n".to_vec(),
    };
    assert_ne!(old, current);

    sandbox.stop(false).expect("stop");
    wait_for(&socket, &name, Duration::from_secs(60), "stopped", |s| {
        s == Some(SandboxState::Stopped)
    });
    std::fs::write(&agent, &old).unwrap();
    sandbox.start().expect("start");
    assert!(
        std::fs::read(&agent).unwrap() == current,
        "the start kept the old guest agent"
    );
    check("after a start with an old agent");

    std::fs::write(&agent, &old).unwrap();
    sandbox.restart().expect("restart");
    assert!(
        std::fs::read(&agent).unwrap() == current,
        "the restart kept the old guest agent"
    );
    check("after a restart with an old agent");
}

/// The real OpenCode image: started in a pane, it keeps its database in the
/// sandbox's `state/` on the host. No credentials are needed for that.
#[test]
#[ignore = "pulls the OpenCode image; needs what the other tests here need"]
fn opencode_keeps_its_database_in_the_sandboxs_state() {
    let status = helper();
    let state = tempfile::tempdir().unwrap();
    let ws = Workspace::default();
    let req = NewAgentReq {
        agent: "opencode".into(),
        cpus: Some(2),
        memory_mb: Some(2048),
        timeout_secs: Some(1800),
        ..NewAgentReq::default()
    };
    let (name, _) = create(&status, &ws, state.path(), &Mutex::default(), &req);
    let _guard = KillOnDrop {
        name: name.clone(),
        socket: status.helper_socket.clone(),
    };
    let dir = nanosb_client::sandbox_dir(&name);
    let db = mounted_state(&dir, "/home/developer/.local/share/opencode").join("opencode.db");
    let cmd = pane_command(&dir, None).expect("pane command");
    eprintln!("pane command: {cmd:?}");
    let out = run_and_expect(&name, cmd, None, "opencode", |_| db.is_file());
    eprintln!("opencode wrote {} bytes to its terminal", out.len());
    let size = std::fs::metadata(&db).unwrap().len();
    eprintln!("{}: {size} bytes", db.display());
    assert!(size > 0);
    let out = run_and_expect(
        &name,
        shell_command(),
        Some(
            "ps -o user,args 2>/dev/null | grep -i [o]pencode | head -3; ls -la ~/.local/share; \
             ls -la /root/.local/share/opencode 2>&1 | tail -3; echo end-$((6*8))",
        ),
        "after opencode",
        |seen| seen.contains("end-48"),
    );
    eprintln!("{out}");
}

/// An agent writes and commits without a pause until its VM is gone. After
/// the kill every commit it made, and the last file it synced, are on the
/// project's branch: the clone is saved only once the sandbox is down.
#[test]
#[ignore = "needs a nanosb-runtime (NANOSB_BINARY_PATH; macOS: codesigned), the runtime files and network"]
fn a_kill_saves_what_the_agent_wrote_until_the_end() {
    let status = helper();
    let state = tempfile::tempdir().unwrap();
    let git = |dir: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let src = state.path().canonicalize().unwrap().join("project");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    git(&src, &["commit", "-q", "--allow-empty", "-m", "init"]);
    for round in 0..3 {
        let ws = Workspace::default();
        let req = NewAgentReq {
            agent: "opencode".into(),
            project: Some(src.clone()),
            cpus: Some(2),
            memory_mb: Some(1024),
            timeout_secs: Some(900),
            ..NewAgentReq::default()
        };
        let (name, pane) = create(&status, &ws, state.path(), &Mutex::default(), &req);
        let _guard = KillOnDrop {
            name: name.clone(),
            socket: status.helper_socket.clone(),
        };
        let dir = nanosb_client::sandbox_dir(&name);
        // What it made, told outside the clone.
        let told = mounted_state(&dir, "/home/developer/.local/share/opencode");
        let work = "cat > /tmp/w <<'E'\n\
             t=~/.local/share/opencode; i=0\n\
             while :; do i=$((i+1)); echo $i > n; git add n; git commit -qm $i && git rev-parse HEAD >> $t/commits\n\
             echo $i > last; sync last; echo $i > $t/last; done\nE\n\
             git config user.name a; git config user.email a@a; nohup sh /tmp/w >/tmp/log 2>&1 & \
             sleep 3; echo loop-$((6*7))";
        run_and_expect(&name, shell_command(), Some(work), "loop", |s| {
            s.contains("loop-42")
        });
        std::thread::sleep(Duration::from_secs(2));
        let killer = ProtocolKiller::new(status.helper_socket.clone());
        let t = Instant::now();
        let snap = ws.snapshot();
        let shown = snap.panes.iter().find(|p| p.id == pane).unwrap();
        let branch = shown.branch.clone().expect("a branch");
        let (_, teardown) = ws.kill_pane(pane, &killer).expect("kill");
        let took = t.elapsed();
        assert!(matches!(teardown, Teardown::Done { .. }), "{teardown:?}");
        let commits = std::fs::read_to_string(told.join("commits")).unwrap();
        let commits: Vec<&str> = commits.lines().filter(|l| l.len() == 40).collect();
        let last: u32 = std::fs::read_to_string(told.join("last"))
            .unwrap()
            .trim()
            .parse()
            .unwrap_or(0);
        let saved = format!("refs/nanosb/{}", branch.trim_start_matches("nanosb/"));
        for c in &commits {
            git(&src, &["merge-base", "--is-ancestor", c, &saved]);
        }
        let kept: u32 = git(&src, &["show", &format!("{saved}:last")])
            .parse()
            .unwrap();
        eprintln!(
            "round {round}: {} commits, last synced file {last}, saved {kept}, in {took:?}",
            commits.len()
        );
        assert!(commits.len() > 5 && kept >= last, "{kept} < {last}");
    }
}

/// Recreate of a sandbox whose own disk is damaged, by the core's steps: its
/// work goes to its branch, the disk is replaced and the damaged one is gone
/// once it runs, `state/` stays, and the new clone has the work. Then the F1
/// case: with its supervisor killed, nothing is saved while its VM may run.
#[test]
#[ignore = "needs a nanosb-runtime (NANOSB_BINARY_PATH; macOS: codesigned), the runtime files, network and NANOSB_E2FSCK"]
fn a_recreate_replaces_a_damaged_disk_and_keeps_the_rest() {
    use nanosb_host::supervisor::{disk_damaged, disk_swap};
    let fsck = std::path::PathBuf::from(std::env::var_os("NANOSB_E2FSCK").expect("NANOSB_E2FSCK"));
    let status = helper();
    let state = tempfile::tempdir().unwrap();
    let git = |dir: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let src = state.path().canonicalize().unwrap().join("project");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    git(&src, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let ws = Workspace::default();
    let mut req = NewAgentReq {
        agent: "opencode".into(),
        project: Some(src.clone()),
        image: Some("alpine:latest".into()),
        cpus: Some(1),
        memory_mb: Some(512),
        timeout_secs: Some(900),
        ..NewAgentReq::default()
    };
    let (name, pane) = create(&status, &ws, state.path(), &Mutex::default(), &req);
    let _guard = KillOnDrop {
        name: name.clone(),
        socket: status.helper_socket.clone(),
    };
    let dir = nanosb_client::sandbox_dir(&name);
    let talk = mounted_state(&dir, "/home/developer/.local/share/opencode").join("talk");
    let ask = |line: &str, end: &str| {
        run_and_expect(&name, shell_command(), Some(line), "shell", |s| {
            s.contains(end)
        })
    };
    ask(
        "echo w > work.txt; echo t > ~/.local/share/opencode/talk; echo p > /tmp/pkg; sync; echo did-$((6*7))",
        "did-42",
    );
    let killer = ProtocolKiller::new(status.helper_socket.clone());
    let down = |name: &str| {
        nanosb_host::supervisor::client::SupervisorClient::new(name)
            .wait_down(Duration::from_secs(30))
    };
    nanosb_client::SandboxClient::connect(&status.helper_socket)
        .unwrap()
        .sandbox(name.clone())
        .stop(false)
        .unwrap();
    assert!(down(&name));

    // Its disk's root directory is gone.
    let disk = dir.join("rw.ext4");
    let tool = |bin: &str, args: &[&str]| {
        let run = std::process::Command::new(fsck.with_file_name(bin))
            .args(args)
            .arg(&disk)
            .output();
        run.unwrap();
    };
    tool("e2fsck", &["-fy"]);
    tool("debugfs", &["-w", "-R", "clri <2>"]);
    let start = nanosb_client::SandboxClient::connect(&status.helper_socket)
        .unwrap()
        .sandbox(name.clone())
        .start();
    eprintln!("{}", start.expect_err("a damaged disk starts"));
    assert!(disk_damaged(&dir));

    // Recreate, as `commands::env::start_recreate` does it.
    let branch = {
        let snap = ws.snapshot();
        let shown = snap.panes.iter().find(|p| p.id == pane).unwrap();
        shown.branch.clone().expect("a branch")
    };
    ws.stop_for_recreate(pane, &killer).expect("save the work");
    let saved = format!(
        "refs/nanosb/{}:work.txt",
        branch.trim_start_matches("nanosb/")
    );
    assert_eq!(git(&src, &["show", &saved]), "w");
    let swap = disk_swap::set_aside(&dir).unwrap().expect("damaged");
    let kept = swap.kept_at().expect("kept").to_path_buf();
    assert!(kept.exists() && !disk.exists());
    req.name = Some(name.clone());
    req.branch = Some(branch);
    let (again, _) = recreate(&status, &ws, state.path(), &req);
    assert_eq!(again, name);
    swap.done();
    assert!(disk.exists() && !kept.exists());
    assert_eq!(std::fs::read_to_string(&talk).unwrap().trim(), "t");
    let out = ask("cat work.txt; ls /tmp/pkg; echo end-$((6*7))", "end-42");
    assert!(out.contains("No such file"), "a new disk: {out:?}");

    // Its supervisor is killed: the VM ends too, before anything is saved.
    let raw = std::fs::read_to_string(dir.join("state.json")).unwrap();
    let json: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let sup = json["supervisor_pid"].as_i64().unwrap() as i32;
    let vm = json["pid"].as_i64().unwrap() as i32;
    nanosb_platform::process::terminate(sup, nanosb_platform::process::StopKind::Force).unwrap();
    let forced = force_stop::force_stop(
        &dir,
        &name,
        &force_stop::SystemProcesses,
        force_stop::TERM_GRACE,
        force_stop::KILL_GRACE,
    )
    .expect("force stop");
    eprintln!("supervisor {sup} killed: {forced:?}");
    let gone = nanosb_platform::process::ProcessHandle::open(vm).is_err();
    assert!(gone && down(&name), "its VM {vm} still runs");
}

/// The host folder mounted at `target` in the sandbox at `dir`.
fn mounted_state(dir: &std::path::Path, target: &str) -> std::path::PathBuf {
    let deploy: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("deploy.json")).unwrap()).unwrap();
    let mounts: Vec<serde_json::Value> =
        serde_json::from_str(deploy["extra_mounts_json"].as_str().unwrap()).unwrap();
    let host = mounts
        .iter()
        .find(|m| m["target"] == target)
        .unwrap_or_else(|| panic!("no mount at {target}: {mounts:?}"))["host_path"]
        .as_str()
        .unwrap();
    let host = std::path::PathBuf::from(host);
    assert!(host.starts_with(dir.join("state")), "{}", host.display());
    host
}

/// Steps 6 and 7 for the running sandbox `name`; the app's own state lives
/// under `app_home` (a temp dir).
fn apply_and_reach_the_proxy(name: &str, app_home: &std::path::Path) {
    let sandbox_dir = nanosb_client::sandbox_dir(name);
    let settings = SettingsStore::open(settings_file(app_home));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;

    // Skills: one store skill applied for a Claude agent.
    let skill = skill_store::save(
        &settings,
        app_home,
        skill_store::SkillInput {
            id: None,
            name: "e2e-skill".into(),
            description: "e2e skill".into(),
            when_to_use: String::new(),
            allowed_tools: Vec::new(),
            paths: Vec::new(),
            body: "# e2e\n\nSay nanosb-e2e-skill.\n".into(),
            default: false,
        },
    )
    .expect("save skill");
    let picks = EntryPicks {
        picked: vec![skill.id.clone()],
        excluded: Vec::new(),
    };
    let target = Target {
        agent_type: sandbox::AgentType::Claude,
        prompt: String::new(),
    };
    let applied = sandbox_skills::apply(
        app_home,
        &sandbox_dir,
        name,
        std::slice::from_ref(&skill),
        &picks,
        Some(&target),
        true,
        now,
    )
    .expect("apply skills");
    assert!(applied.written >= 1, "{applied:?}");
    assert!(applied.running);
    let record = sandbox_skills::load(app_home, name)
        .expect("skills record")
        .expect("saved");
    assert!(record.restart_pending);
    for rel in &record.written {
        let file = sandbox_dir.join("state").join(rel);
        let text =
            std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        assert!(text.contains("nanosb-e2e-skill"), "{}", file.display());
    }
    eprintln!("skills applied: {:?}", record.written);

    // The upstream MCP server: a tiny HTTP server on the host's loopback.
    let upstream = TcpListener::bind("127.0.0.1:0").expect("upstream listener");
    let up_port = upstream.local_addr().unwrap().port();
    let requests: Arc<Mutex<Vec<String>>> = Arc::default();
    {
        let requests = requests.clone();
        std::thread::spawn(move || {
            for conn in upstream.incoming() {
                let Ok(mut conn) = conn else { continue };
                conn.set_read_timeout(Some(Duration::from_secs(10))).ok();
                let mut head = Vec::new();
                let mut buf = [0u8; 4096];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match conn.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => head.extend_from_slice(&buf[..n]),
                    }
                }
                requests
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&head).into_owned());
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{UPSTREAM_BODY}",
                    UPSTREAM_BODY.len()
                );
                conn.write_all(reply.as_bytes()).ok();
            }
        });
    }
    let upstream_url = format!("http://127.0.0.1:{up_port}/mcp");

    // MCP: a store server that signs in through the app, signed in.
    let entry = McpEntry {
        id: MCP_ID.into(),
        name: "e2e".into(),
        transport: McpTransportSetting::Http {
            url: upstream_url.clone(),
            headers: Vec::new(),
        },
        auth: McpAuth::OAuth {
            client_id: None,
            client_secret_id: None,
            scopes: Vec::new(),
        },
        changed_ms: 1,
        ..Default::default()
    };
    let entries = vec![entry.clone()];
    let lookup: EntryLookup = {
        let entries = entries.clone();
        Arc::new(move |id: &str| entries.iter().find(|e| e.id == id).cloned())
    };
    let vault = Arc::new(VaultStore::for_home(app_home));
    let (broker, _) =
        tauri::async_runtime::block_on(Broker::start(app_home, vault.clone(), &settings, lookup))
            .expect("start the sign-in proxy");
    broker
        .keeper
        .signed_in(
            MCP_ID,
            Grant {
                issuer: url::Url::parse("https://auth.example/").unwrap(),
                token_endpoint: url::Url::parse("https://auth.example/token").unwrap(),
                resource: url::Url::parse(&upstream_url).unwrap(),
                client: ClientCreds {
                    client_id: "e2e".into(),
                    client_secret: None,
                },
                tokens: TokenSet {
                    access_token: BEARER.into(),
                    refresh_token: None,
                    // Far from expiry: no refresh.
                    expires_ms: u64::MAX / 2,
                    scope: String::new(),
                },
            },
        )
        .expect("sign in");
    let picks = EntryPicks {
        picked: vec![MCP_ID.into()],
        excluded: Vec::new(),
    };
    let applied = sandbox_mcp::apply(
        app_home,
        &sandbox_dir,
        name,
        &entries,
        &picks,
        vault.as_ref(),
        Some(&broker),
        Some(sandbox::AgentType::Claude),
        true,
        now,
    )
    .expect("apply MCP");
    assert_eq!(applied.servers, 1, "{applied:?}");
    let record = sandbox_mcp::load(app_home, name)
        .expect("MCP record")
        .expect("saved");
    assert!(record.restart_pending);
    let rel = record.file.clone().expect("the agent's MCP file");
    let text = std::fs::read_to_string(sandbox_dir.join("state").join(&rel)).expect("MCP file");
    let prefix = format!("http://192.168.127.254:{}/r/", broker.port);
    let start = text
        .find(&prefix)
        .unwrap_or_else(|| panic!("no proxy route in {rel}: {text}"));
    let url: String = text[start..]
        .chars()
        .take_while(|c| !matches!(c, '"' | '\'' | ' ' | '\n'))
        .collect();
    assert!(url.ends_with("/mcp"), "{url}");
    assert_eq!(broker.routes.entries_of(name), vec![MCP_ID.to_string()]);
    eprintln!("MCP applied: {rel} routes {url}");

    // 7. From inside the guest, through gvproxy's host alias.
    let out = type_and_expect(
        name,
        &format!("wget -q -O - '{url}'; echo; echo proxy-done-$((40+3))"),
        "proxy-done-43",
        "MCP proxy from the guest",
    );
    assert!(
        out.contains(UPSTREAM_BODY),
        "the upstream's answer did not reach the guest: {out:?}"
    );
    let seen = requests.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(seen[0].starts_with("GET /mcp "), "{:?}", seen[0]);
    assert!(
        seen[0].to_ascii_lowercase().contains(&format!(
            "authorization: bearer {}",
            BEARER.to_ascii_lowercase()
        )),
        "the proxy did not add the bearer: {:?}",
        seen[0]
    );
    eprintln!("MCP proxy reached from the guest: upstream answered");

    // A token the proxy does not know gets nothing from the upstream.
    let bad = format!("{prefix}{}/mcp", "0".repeat(64));
    let out = type_and_expect(
        name,
        &format!("wget -q -S -O - '{bad}' 2>&1; echo; echo proxy-bad-$((40+4))"),
        "proxy-bad-44",
        "unknown route",
    );
    assert!(out.contains("404"), "{out:?}");
    assert_eq!(
        requests.lock().unwrap().len(),
        1,
        "the upstream was reached"
    );

    sandbox_mcp::forget(app_home, name, Some(&broker)).expect("forget MCP");
    assert!(broker.routes.entries_of(name).is_empty());
    tauri::async_runtime::block_on(broker.shutdown());
}
