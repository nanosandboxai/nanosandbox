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
//! Three more cover the panel's changed files: a sandbox with no project on an
//! Alpine and a Debian image (the listing from the guest, Save
//! byte by byte, Save again, what a remove would lose, the remove), a project
//! with two repositories (a group for each, the Create PR dialog's data, one
//! branch pushed to a local bare remote), and Folder sandboxes in a Git
//! worktree and in a folder without Git (its earlier copies' real diff).
//!
//! Two more start a sandbox from different places of this computer: two repositories, one
//! from another branch, whose work goes back to each, also after a recreate; and two folders.
//!
//! One more covers the editor drawer's Save check: a file the agent changed
//! after it was opened is a `Conflict` and nothing is replaced, Overwrite
//! saves the user's text, in a Folder sandbox and through the guest's save
//! script in a sandbox with no project (Alpine BusyBox, Debian dash).
//!
//! One more covers the project's home volume: a second sandbox while the first writes to
//! it stops with a question, starts with a copy, and the Volumes page's actions (list,
//! save, versions, restore, copy, remove) work on the real volumes.
//!
//! Two more cover the conversations in the home volume, with files made up for them and no
//! real sign-in: every agent of the table keeps its conversation for the project's next
//! sandbox and its sign-in out of the volume and its saved versions, also after it
//! replaced the file; and the app lists and deletes them through the running sandbox, a
//! copy has them, and a sandbox from before keeps its own.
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
use nanosb_desktop::commands::workflow::Discards;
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
    create, create_shell, file_url, for_git, helper, hub, listed, recreate, run_and_expect,
    shell_command, try_create, type_and_expect, wait_for, KillOnDrop,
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
            .any(|i| i.reference.ends_with("/library/alpine:latest"))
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
        discard: false,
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
        discard: false,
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
        image: Some(hub("alpine:latest")),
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
             echo $i > .last.new; mv .last.new last; sync last; echo $i >> $t/done; echo $i > $t/last.new; mv $t/last.new $t/last; done\nE\n\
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
        // Each `last` is whole (written aside, then renamed): every value the
        // agent finished, and the one it may have renamed just before the kill.
        let done: Vec<u32> = std::fs::read_to_string(told.join("done"))
            .unwrap()
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect();
        let saved = format!("refs/nanosb/{}", branch.trim_start_matches("nanosb/"));
        for c in &commits {
            git(&src, &["merge-base", "--is-ancestor", c, &saved]);
        }
        let shown = git(&src, &["show", &format!("{saved}:last")]);
        let kept: u32 = shown
            .parse()
            .unwrap_or_else(|e| panic!("the saved `last` is {shown:?}: {e}"));
        let newest = done.iter().copied().max().unwrap_or(0);
        assert!(
            done.contains(&kept) || kept == newest + 1,
            "the saved `last` ({kept}) is no value the agent wrote (last finished {newest})"
        );
        eprintln!(
            "round {round}: {} commits, last synced file {last}, saved {kept}, in {took:?}",
            commits.len()
        );
        assert!(commits.len() > 5 && kept >= last, "{kept} < {last}");
    }
}

/// A fork works in the clone of the sandbox it was made of. Killing that one
/// while the fork runs leaves the clone, and the fork goes on in it; the end of
/// the fork saves the work of both.
#[test]
#[ignore = "needs a nanosb-runtime (NANOSB_BINARY_PATH; macOS: codesigned), the runtime files and network"]
fn a_kill_leaves_the_clone_a_running_fork_works_in() {
    use nanosb_desktop::commands::snapshots;
    let status = helper();
    let state = tempfile::tempdir().unwrap();
    let src = state.path().join("project");
    std::fs::create_dir(&src).unwrap();
    let src = nanosb_platform::path::simplify(&src.canonicalize().unwrap());
    trepo(&src);
    let ws = Workspace::default();
    let req = NewAgentReq {
        agent: "opencode".into(),
        project: Some(src.clone()),
        cpus: Some(1),
        memory_mb: Some(1024),
        timeout_secs: Some(900),
        ..NewAgentReq::default()
    };
    let (name, pane) = create(&status, &ws, state.path(), &Mutex::default(), &req);
    let guard = |name: &str| KillOnDrop {
        name: name.to_string(),
        socket: status.helper_socket.clone(),
    };
    let _one = guard(&name);
    let clone = ws.referenced_clones().into_iter().next().unwrap();
    in_guest(&name, "echo one > one.txt; sync");

    let client = nanosb_client::SandboxClient::connect(&status.helper_socket).unwrap();
    let fork = format!("{name}-fork");
    let snap = snapshots::create(&client, &status.capabilities, &name).unwrap();
    snapshots::fork(&client, &status.capabilities, &snap.id, &fork).unwrap();
    let _two = guard(&fork);
    let slow = client.clone().with_timeout(Duration::from_secs(120));
    slow.sandbox(fork.clone()).restart().unwrap();
    in_guest(&fork, "echo two > two.txt; sync");

    let killer = ProtocolKiller::new(status.helper_socket.clone());
    let (_, teardown) = ws.kill_pane(pane, &killer).expect("kill");
    assert!(
        matches!(&teardown, Teardown::Shared { with, .. } if *with == fork),
        "{teardown:?}; the clone was {}, the fork's record: {}",
        clone.display(),
        std::fs::read_to_string(nanosb_client::sandbox_dir(&fork).join("deploy.json"))
            .unwrap_or_else(|e| e.to_string())
    );
    in_guest(&fork, "cat one.txt two.txt && echo three > three.txt; sync");
    assert!(clone.join("three.txt").is_file());

    // The last one of them: its Remove saves.
    client.sandbox(name.clone()).remove(false).unwrap();
    client.sandbox(fork.clone()).kill().unwrap();
    let sup = nanosb_host::supervisor::client::SupervisorClient::new(&fork);
    assert!(sup.wait_down(Duration::from_secs(30)));
    let scan = remove::CloneScan {
        sandboxes_root: &nanosb_host::supervisor::sandboxes_root(),
        projects: std::slice::from_ref(&src),
        referenced: &Default::default(),
        clones_dir: &sandbox::project::clones_dir,
        sessions: &|_| Ok(Vec::new()),
    };
    remove::save_config_clones(&scan, &fork, &mut Vec::new()).unwrap();
    client.sandbox(fork.clone()).remove(false).unwrap();
    snapshots::remove(&client, &status.capabilities, &snap.id).unwrap();
    assert!(!clone.exists());
    let saved = tgit(
        &src,
        &["for-each-ref", "--format=%(refname)", "refs/nanosb"],
    );
    let files = tgit(&src, &["ls-tree", "--name-only", saved.trim()]);
    for f in ["one.txt", "two.txt", "three.txt"] {
        assert!(files.contains(f), "{saved}: {files}");
    }
}

/// Links and modes are the same on every system: the project's are links and
/// executable files in the sandbox, where git finds nothing changed; those the
/// agent makes, committed or not, show in the app and are in the saved branch
/// as `120000` and `100755`.
#[test]
#[ignore = "needs a nanosb-runtime (NANOSB_BINARY_PATH; macOS: codesigned), the runtime files and network"]
fn links_and_executable_files_reach_the_project() {
    let status = helper();
    let state = tempfile::tempdir().unwrap();
    let src = state.path().join("project");
    std::fs::create_dir(&src).unwrap();
    let src = nanosb_platform::path::simplify(&src.canonicalize().unwrap());
    trepo(&src);
    // In git's own records: Windows can't make them in the user's folder.
    std::fs::write(src.join("run.sh"), "#!/bin/sh\necho ran-$((6*7))\n").unwrap();
    std::fs::write(src.join("target"), "README").unwrap();
    let to = tgit(&src, &["hash-object", "-w", "target"]);
    std::fs::remove_file(src.join("target")).unwrap();
    tgit(&src, &["add", "run.sh"]);
    tgit(&src, &["update-index", "--chmod=+x", "run.sh"]);
    for name in ["link", "turned"] {
        let entry = format!("120000,{to},{name}");
        tgit(&src, &["update-index", "--add", "--cacheinfo", &entry]);
    }
    tgit(&src, &["commit", "-q", "-m", "a link and a script"]);
    let ws = Workspace::default();
    let req = NewAgentReq {
        agent: "opencode".into(),
        project: Some(src.clone()),
        cpus: Some(1),
        memory_mb: Some(1024),
        timeout_secs: Some(900),
        ..NewAgentReq::default()
    };
    let (name, pane) = create(&status, &ws, state.path(), &Mutex::default(), &req);
    let _guard = KillOnDrop {
        name: name.clone(),
        socket: status.helper_socket.clone(),
    };
    let ask = |line: &str, marker: &str| {
        run_and_expect(&name, shell_command(), Some(line), line, |s| {
            s.contains(marker)
        })
    };
    ask(
        "echo changed=$(git status --porcelain | wc -l | tr -d ' ')=",
        "changed=0=",
    );
    ask("test -L link && cat link && ./run.sh", "ran-42");
    // Committed by the guest's git, and left for the save.
    in_guest(
        &name,
        "git config user.name a; git config user.email a@a; \
         ln -s README made; printf '#!/bin/sh\\n' > made.sh; chmod +x made.sh; \
         git add made made.sh; git commit -qm made; \
         ln -s README near; ln -s ../../outside up; ln -s /usr/bin/env abs; ln -sfn run.sh turned; \
         printf '#!/bin/sh\\n' > new.sh; chmod +x new.sh; chmod +x README; sync",
    );
    let shown = nanosb_desktop::commands::workspace::changed_files(&ws, pane).unwrap();
    let shown: Vec<_> = shown.iter().map(|f| f.path.as_str()).collect();
    for path in ["abs", "near", "new.sh", "turned", "up"] {
        assert!(shown.contains(&path), "{path}: {shown:?}");
    }
    assert!(!shown.contains(&"link"), "{shown:?}");

    let killer = ProtocolKiller::new(status.helper_socket.clone());
    let (_, teardown) = ws.kill_pane(pane, &killer).expect("kill");
    assert!(matches!(teardown, Teardown::Done { .. }), "{teardown:?}");
    let saved = tgit(
        &src,
        &["for-each-ref", "--format=%(refname)", "refs/nanosb"],
    );
    for (path, mode, to) in [
        ("link", "120000", "README"),
        ("turned", "120000", "run.sh"),
        ("made", "120000", "README"),
        ("near", "120000", "README"),
        ("up", "120000", "../../outside"),
        ("abs", "120000", "/usr/bin/env"),
        ("run.sh", "100755", ""),
        ("made.sh", "100755", ""),
        ("new.sh", "100755", ""),
        ("README", "100755", ""),
    ] {
        let entry = tgit(&src, &["ls-tree", &saved, path]);
        assert!(entry.starts_with(mode), "{path}: {entry}");
        if mode == "120000" {
            assert_eq!(tgit(&src, &["show", &format!("{saved}:{path}")]), to);
        }
    }
}

/// A shallow project with files in Git LFS: what the agent commits, a new
/// file in Git LFS with its content in the clone's store among it, reaches
/// the project at the kill, content included and checked; the project stays
/// shallow and whole. A second sandbox on the saved branch gets the content.
/// Then a kill whose save the user ends with Close pane: the
/// clone stays, marked as kept.
#[test]
#[ignore = "needs a nanosb-runtime (NANOSB_BINARY_PATH; macOS: codesigned), the runtime files, git-lfs and network"]
fn a_shallow_lfs_project_is_saved_whole() {
    use sha2::{Digest, Sha256};
    let status = helper();
    sandbox::clone_worker::use_program(std::env::var_os("NANOSB_BINARY_PATH").unwrap().into());
    let state = tempfile::tempdir().unwrap();
    let root = state.path().canonicalize().unwrap();
    let git = |dir: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "protocol.file.allow=always"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let origin = root.join("origin");
    std::fs::create_dir(&origin).unwrap();
    git(&origin, &["init", "-q", "-b", "main"]);
    git(&origin, &["lfs", "install", "--local"]);
    git(&origin, &["lfs", "track", "*.bin"]);
    std::fs::write(origin.join("old.bin"), "old content\n").unwrap();
    git(&origin, &["add", "-A"]);
    git(&origin, &["commit", "-q", "-m", "one"]);
    std::fs::write(origin.join("README"), "two").unwrap();
    git(&origin, &["add", "-A"]);
    git(&origin, &["commit", "-q", "-m", "two"]);
    let url = file_url(&for_git(&origin), cfg!(windows));
    git(&root, &["clone", "-q", "--depth", "1", &url, "project"]);
    let src = root.join("project");
    git(&src, &["lfs", "install", "--local"]);
    git(&src, &["lfs", "pull"]);
    assert_eq!(git(&src, &["rev-parse", "--is-shallow-repository"]), "true");

    let content = "made in the sandbox\n";
    let oid: String = Sha256::digest(content.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let req = NewAgentReq {
        agent: "opencode".into(),
        project: Some(src.clone()),
        cpus: Some(2),
        memory_mb: Some(1024),
        timeout_secs: Some(900),
        ..NewAgentReq::default()
    };
    let killer = ProtocolKiller::new(status.helper_socket.clone());
    let ws = Workspace::default();
    let (name, pane) = create(&status, &ws, state.path(), &Mutex::default(), &req);
    let _guard = KillOnDrop {
        name: name.clone(),
        socket: status.helper_socket.clone(),
    };
    // As git-lfs does it: the pointer is committed, the content is in the
    // clone's store.
    let work = format!(
        "git config user.name a; git config user.email a@a; \
         test \"$(cat old.bin)\" = 'old content' && echo had-$((6*7)); \
         d=.git/lfs/objects/{a}/{b}; mkdir -p $d; printf '{content_esc}' > $d/{oid}; \
         printf 'version https://git-lfs.github.com/spec/v1\\noid sha256:{oid}\\nsize {size}\\n' > new.bin; \
         git add new.bin; git commit -qm lfs; echo did-$((6*7))",
        a = &oid[..2],
        b = &oid[2..4],
        content_esc = "made in the sandbox\\n",
        size = content.len(),
    );
    let shown = run_and_expect(&name, shell_command(), Some(&work), "lfs work", |s| {
        s.contains("did-42")
    });
    assert!(shown.contains("had-42"), "old.bin is a pointer: {shown}");
    let shown = ws.snapshot();
    let branch = shown
        .panes
        .iter()
        .find(|p| p.id == pane)
        .and_then(|p| p.branch.clone())
        .expect("a branch");
    let (_, teardown) = ws.kill_pane(pane, &killer).expect("kill");
    assert!(matches!(teardown, Teardown::Done { .. }), "{teardown:?}");
    let saved = format!("refs/nanosb/{}", branch.trim_start_matches("nanosb/"));
    let store = src
        .join(".git/lfs/objects")
        .join(&oid[..2])
        .join(&oid[2..4])
        .join(&oid);
    assert_eq!(std::fs::read_to_string(&store).unwrap(), content);
    git(&src, &["cat-file", "-e", &format!("{saved}:new.bin")]);
    assert_eq!(git(&src, &["rev-parse", "--is-shallow-repository"]), "true");
    git(&src, &["fsck", "--connectivity-only", "--no-dangling"]);

    // Merged, the next sandbox has the content in its working file.
    git(&src, &["merge", "-q", "--ff-only", &saved]);
    assert_eq!(
        std::fs::read_to_string(src.join("new.bin")).unwrap(),
        content
    );
    let ws = Workspace::default();
    let (name, pane) = create(&status, &ws, state.path(), &Mutex::default(), &req);
    let _guard2 = KillOnDrop {
        name: name.clone(),
        socket: status.helper_socket.clone(),
    };
    run_and_expect(
        &name,
        shell_command(),
        Some("cat new.bin; echo end-$((6*7))"),
        "content",
        |s| s.contains("made in the sandbox") && s.contains("end-42"),
    );
    // A save that takes long (300 MB that is nowhere else), which the user
    // ends by keeping the clone as it is.
    run_and_expect(
        &name,
        shell_command(),
        Some("head -c 300000000 /dev/urandom > big.dat; sync; echo big-$((6*7))"),
        "big",
        |s| s.contains("big-42"),
    );
    let clone = ws.referenced_clones().into_iter().next().unwrap();
    let saving = std::thread::scope(|scope| {
        let kill = scope.spawn(|| ws.kill_pane(pane, &killer));
        // Once the save runs.
        let until = Instant::now() + Duration::from_secs(60);
        while !ws.is_saving(pane) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_secs(1));
        let t = Instant::now();
        let kept = ws.kill_pane_keeping_clone(pane, &killer);
        let took = t.elapsed();
        let killed = kill.join().unwrap();
        eprintln!("the kill that saved: {killed:?}");
        (kept.map(|(_, t)| t), took)
    });
    eprintln!(
        "keep the clone during a save: {:?} after {:?}",
        saving.0, saving.1
    );
    assert!(saving.0.is_ok(), "{:?}", saving.0);
    assert!(saving.1 < Duration::from_secs(30), "{:?}", saving.1);
    assert!(sandbox::project::is_kept_clone(std::path::Path::new(
        &clone
    )));
    let _ = std::fs::remove_dir_all(&clone);
}

/// The meters of a sandbox: its vCPUs busy and idle, the memory its programs
/// take and give back, and its disk without the holes of its image.
#[test]
#[ignore = "needs a nanosb-runtime (NANOSB_BINARY_PATH; macOS: codesigned), the runtime files and network"]
fn the_meters_say_what_a_sandbox_uses() {
    let status = helper();
    let state = tempfile::tempdir().unwrap();
    let req = NewAgentReq {
        agent: "shell".into(),
        image: Some(hub("alpine:latest")),
        cpus: Some(2),
        memory_mb: Some(1024),
        timeout_secs: Some(600),
        ..NewAgentReq::default()
    };
    let (name, _) = create(
        &status,
        &Workspace::default(),
        state.path(),
        &Mutex::default(),
        &req,
    );
    let _guard = KillOnDrop {
        name: name.clone(),
        socket: status.helper_socket.clone(),
    };
    let client = nanosb_client::SandboxClient::connect(&status.helper_socket).expect("helper");
    let sandbox = client.sandbox(name.clone());
    let config = std::fs::read(nanosb_client::sandbox_dir(&name).join("config.json")).unwrap();
    let config: serde_json::Value = serde_json::from_slice(&config).unwrap();
    let vcpus = config["cpus"].as_u64().unwrap();
    // Over two seconds, not since whoever looked before.
    let look = |what: &str| {
        sandbox.metrics().expect("metrics");
        std::thread::sleep(Duration::from_secs(2));
        let m = sandbox.metrics().expect("metrics");
        eprintln!("{what}: {:.0} % of its vCPUs, {m:?}", m.cpu_share());
        m
    };
    let sh = |line: &str| {
        let line = format!("{line}; echo ready-$((6*7))");
        run_and_expect(&name, shell_command(), Some(&line), "ready", |s| {
            s.contains("ready-42")
        });
    };
    std::thread::sleep(Duration::from_secs(3));
    let idle = look("idle");
    assert_eq!(u64::from(idle.cpus), vcpus);
    assert_eq!(
        idle.memory_total_bytes,
        config["memory_mb"].as_u64().unwrap() << 20
    );
    assert!(idle.cpu_share() < 50.0);
    let before = idle.guest_memory_used_bytes.expect("the guest says it");
    assert!(before > 0 && before < idle.memory_total_bytes);
    assert!(idle.disk_used_bytes < 4 << 30, "without the holes");

    // One vCPU busy is its share of all, and all of them are never over 100.
    sh("sh -c 'while :; do :; done' & echo $! > /tmp/one");
    let one = look("one busy");
    let share = 100.0 / vcpus as f64;
    assert!(one.cpu_share() > share * 0.5, "{one:?}");
    assert!(one.cpu_share() < share * 1.5, "{one:?}");
    sh(&format!(
        "for i in $(seq 1 {vcpus}); do sh -c 'while :; do :; done' & echo $! >> /tmp/one; done"
    ));
    let all = look("all busy");
    assert!(all.cpu_percent > one.cpu_percent, "{all:?}");
    assert!((50.0..=100.0).contains(&all.cpu_share()), "{all:?}");
    sh("kill $(cat /tmp/one)");
    assert!(look("idle again").cpu_share() < 50.0);

    // 200 MB held by a program count; as a file's cache they do not.
    let mb = 1 << 20;
    sh("head -c 200000000 /dev/zero > ~/big; sync; cat ~/big > /dev/null");
    let cached = look("200 MB cached").guest_memory_used_bytes.unwrap();
    assert!(cached < before + 120 * mb, "{before} {cached}");
    sh("(head -c 200000000 /dev/zero | tail -c 200000000 | (sleep 8; cat > /dev/null)) & sleep 1");
    let held = look("200 MB held").guest_memory_used_bytes.unwrap();
    assert!(held > cached + 120 * mb, "{cached} {held}");
}

/// Everything the app does with a clone, on one a real agent's shell worked in:
/// a large repository; changed files, diff, sync, discard, Create PR (pushed to a
/// repository on this machine), the files a clone shares with the project, and
/// the save when it is killed. Then a project of several repositories with a
/// submodule, removed and created again. `NANOSB_E2E_FILES` (default 20000)
/// is the size of the large one; the times are printed.
#[test]
#[ignore = "needs a nanosb-runtime (NANOSB_BINARY_PATH; macOS: codesigned), the runtime files and network"]
fn the_work_of_a_real_sandbox_reaches_the_project() {
    use nanosb_desktop::commands::{workflow, workspace};
    use nanosb_desktop::pull_request;
    let status = helper();
    sandbox::clone_worker::use_program(std::env::var_os("NANOSB_BINARY_PATH").unwrap().into());
    let state = tempfile::tempdir().unwrap();
    let root = state.path().canonicalize().unwrap();
    let git = |dir: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "protocol.file.allow=always", "-c", "gc.auto=0"])
            .args(["-c", "maintenance.auto=false"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let repo = |name: &str| {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("README"), name).unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", "init"]);
        dir
    };
    let src = repo("large");
    let files: u32 = std::env::var("NANOSB_E2E_FILES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(20_000);
    for n in 0..files {
        let dir = src.join(format!("d{}", n % 200));
        if n < 200 {
            std::fs::create_dir(&dir).unwrap();
        }
        std::fs::write(dir.join(format!("f{n}")), format!("{n}\n").repeat(200)).unwrap();
    }
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "many"]);
    git(&src, &["gc", "-q"]);
    let remote = root.join("remote.git");
    std::fs::create_dir(&remote).unwrap();
    git(&remote, &["init", "-q", "--bare"]);
    let url = "https://github.com/acme/app.git";
    git(&src, &["remote", "add", "origin", url]);
    let push = format!("url.{}.pushInsteadOf", for_git(&remote));
    git(&src, &["config", &push, url]);
    let main = git(&src, &["rev-parse", "main"]);

    let ws = Workspace::default();
    let request = |project: &std::path::Path| NewAgentReq {
        agent: "opencode".into(),
        project: Some(project.to_path_buf()),
        cpus: Some(2),
        memory_mb: Some(1024),
        timeout_secs: Some(1800),
        ..NewAgentReq::default()
    };
    let killer = ProtocolKiller::new(status.helper_socket.clone());
    let client = nanosb_client::SandboxClient::connect(&status.helper_socket).unwrap();
    let down = |name: &str| {
        nanosb_host::supervisor::client::SupervisorClient::new(name)
            .wait_down(Duration::from_secs(30))
    };
    let t = Instant::now();
    let (name, pane) = create(
        &status,
        &ws,
        state.path(),
        &Mutex::default(),
        &request(&src),
    );
    eprintln!("create, {files} files: {:?}", t.elapsed());
    let _guard = KillOnDrop {
        name: name.clone(),
        socket: status.helper_socket.clone(),
    };
    let clone = ws.referenced_clones().into_iter().next().unwrap();
    let ask = |name: &str, line: &str| {
        let line = format!("{line}; echo did-$((6*7))");
        run_and_expect(name, shell_command(), Some(&line), "shell", |s| {
            s.contains("did-42")
        })
    };
    // The guest's git finds the clone as the project has it, whatever the
    // user's git does to line ends.
    let clean = ask(
        &name,
        "echo changed=$(git status --porcelain | wc -l | tr -d ' ')=",
    );
    assert!(clean.contains("changed=0="), "{clean}");
    ask(
        &name,
        "git config user.name a; git config user.email a@a; echo one > d1/new.txt; \
         git add -A; git commit -qm one; git tag agents-tag; echo two > d2/late.txt; rm d3/f3; sync",
    );

    // Looking at it.
    let t = Instant::now();
    let changed = workspace::changed_files(&ws, pane).unwrap();
    eprintln!("changed files: {:?}", t.elapsed());
    let names: Vec<&str> = changed.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(names, ["d3/f3", "d2/late.txt"]);
    assert!(!changed.is_empty());
    // Sync, and what came with it.
    let t = Instant::now();
    let said = format!(
        "{:?}",
        workflow::sync(&ws, pane, false, Some("now")).unwrap()
    );
    eprintln!("sync: {:?}", t.elapsed());
    assert!(said.contains("Synced to"), "{said}");
    let branch = {
        let snap = ws.snapshot();
        let p = snap.panes.iter().find(|p| p.id == pane).unwrap();
        p.branch.clone().unwrap()
    };
    let review = format!("refs/nanosb/{}", branch.trim_start_matches("nanosb/"));
    assert_eq!(git(&src, &["show", &format!("{review}:d1/new.txt")]), "one");
    assert_eq!(git(&src, &["tag"]), "");
    assert!(workspace::diff(&ws, pane, false)
        .unwrap()
        .contains("d1/new.txt"));

    // A clone from an earlier version shares its object files with the
    // project: can the guest write to them? Then: not after its next start.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let probe = "nanosb probe";
        std::fs::write(root.join("probe"), probe).unwrap();
        let path = root.join("probe").display().to_string();
        let id = git(&src, &["hash-object", "-w", "--no-filters", &path]);
        let rel = format!(".git/objects/{}/{}", &id[..2], &id[2..]);
        let (theirs, mine) = (src.join(&rel), clone.join(&rel));
        std::fs::create_dir_all(mine.parent().unwrap()).unwrap();
        std::fs::hard_link(&theirs, &mine).unwrap();
        // As an older version left it: never given files of its own.
        let name_of = clone.file_name().unwrap().to_string_lossy().to_string();
        let _ = std::fs::remove_file(clone.with_file_name(format!(".own-{name_of}")));
        let before = std::fs::read(&theirs).unwrap();
        let shown = ask(
            &name,
            &format!(
                "id -u; ls -ln {rel}; chmod u+w {rel}; echo changed > {rel}; ls -ln {rel}; sync"
            ),
        );
        eprintln!("{shown}");
        let reached = std::fs::read(&theirs).unwrap() != before;
        eprintln!("the guest changed the project's object through a shared file: {reached}");
        client.sandbox(name.clone()).stop(false).unwrap();
        assert!(down(&name));
        assert_eq!(mine.metadata().unwrap().nlink(), 2);
        let t = Instant::now();
        client.sandbox(name.clone()).start().unwrap();
        eprintln!("start that gives it files of its own: {:?}", t.elapsed());
        assert_eq!(mine.metadata().unwrap().nlink(), 1);
        std::fs::remove_file(&theirs).unwrap();
        std::fs::write(&theirs, &before).unwrap();
        ask(&name, &format!("echo again > {rel}; rm -f {rel}; sync"));
        assert_eq!(std::fs::read(&theirs).unwrap(), before);
    }

    // Create PR: what is not committed too; the clone has the commit then.
    let target = nanosb_desktop::repos::target(&ws, state.path(), pane, "").unwrap();
    let shown = pull_request::info(&target, &pull_request::Tools::default(), |_| None).unwrap();
    assert_eq!((shown.review.commit_count, shown.uncommitted), (1, 2));
    let req = pull_request::PrRequest {
        title: "Two".into(),
        body: String::new(),
        base: "main".into(),
        draft: false,
        commit_first: true,
        branch: branch.clone(),
        head: shown.review.head,
        uncommitted_state: shown.review.uncommitted_state,
        new_branch: None,
        confirmed: Vec::new(),
    };
    let t = Instant::now();
    pull_request::create(
        &target,
        &req,
        &pull_request::Tools::default(),
        None,
        &|_| {},
    )
    .unwrap();
    eprintln!("create PR: {:?}", t.elapsed());
    let pushed = git(
        &remote,
        &["show", &format!("refs/heads/{branch}:d2/late.txt")],
    );
    assert_eq!(pushed, "two");
    let shown = ask(
        &name,
        "git log -1 --format=last-%s; git status --porcelain | wc -l",
    );
    assert!(shown.contains("last-Two"), "{shown:?}");

    // Discard by the host: not while it runs.
    let never = |_: &str, _: &[&str]| nanosb_host::clone_ops::Guest::NotAsked;
    let e = workflow::discard(&ws, pane, &workflow::Discards::default(), never).unwrap_err();
    assert!(
        e.message.contains("did not reset its clone"),
        "{}",
        e.message
    );
    client.sandbox(name.clone()).stop(false).unwrap();
    assert!(down(&name));
    workflow::discard(&ws, pane, &workflow::Discards::default(), never).unwrap();
    assert!(!clone.join("d1/new.txt").exists() && clone.join("d3/f3").exists());
    client.sandbox(name.clone()).start().unwrap();
    ask(
        &name,
        "test -z \"$(git status --porcelain)\" && echo three > d4/three.txt; sync",
    );

    let t = Instant::now();
    let (_, teardown) = ws.kill_pane(pane, &killer).unwrap();
    eprintln!("kill and save, {files} files: {:?}", t.elapsed());
    // What was synced and then discarded is on the branch the PR made, so it
    // needs no other ref.
    assert!(
        matches!(&teardown, Teardown::Done { notes, .. } if notes.is_empty()),
        "{teardown:?}"
    );
    let kept = format!("refs/heads/{branch}:d1/new.txt");
    assert_eq!(git(&src, &["show", &kept]), "one");
    assert_eq!(
        git(&src, &["show", &format!("{review}:d4/three.txt")]),
        "three"
    );
    assert!(!clone.exists());
    assert_eq!(git(&src, &["rev-parse", "main"]), main);
    git(&src, &["fsck"]);

    // Several repositories, one with a submodule.
    let lib = repo("lib");
    let (a, b) = (repo("all/a"), repo("all/b"));
    git(&a, &["submodule", "add", "-q", &for_git(&lib), "lib"]);
    git(&a, &["commit", "-qm", "lib"]);
    let ws = Workspace::default();
    let mut req = request(&root.join("all"));
    let (name, pane) = create(&status, &ws, state.path(), &Mutex::default(), &req);
    let _guard = KillOnDrop {
        name: name.clone(),
        socket: status.helper_socket.clone(),
    };
    ask(&name, "for r in a b; do echo $r > $r/of-$r; done; sync");
    let branch = {
        let snap = ws.snapshot();
        let p = snap.panes.iter().find(|p| p.id == pane).unwrap();
        p.branch.clone().unwrap()
    };
    ws.stop_for_recreate(&Discards::default(), pane, &killer)
        .expect("save the work");
    let review = format!("refs/nanosb/{}", branch.trim_start_matches("nanosb/"));
    for (r, n) in [(&a, "a"), (&b, "b")] {
        assert_eq!(git(r, &["show", &format!("{review}:of-{n}")]), n);
    }
    assert!(git(&a, &["ls-tree", &review, "lib"]).starts_with("160000"));
    req.name = Some(name.clone());
    req.branch = Some(branch);
    let (again, _) = recreate(&status, &ws, state.path(), &req);
    assert_eq!(again, name);
    let shown = ask(&name, "cat a/of-a b/of-b; echo more >> a/of-a; sync");
    assert!(shown.contains('a') && shown.contains('b'), "{shown:?}");
    let ids: Vec<u32> = ws.snapshot().panes.iter().map(|p| p.id).collect();
    let ops = ProtocolOps {
        client: &client,
        forced: std::cell::Cell::new(false),
        discard: false,
    };
    let mut notes = Vec::new();
    let mut save = || {
        remove::save_pane_work(
            &ws,
            &nanosb_host::supervisor::sandboxes_root(),
            &ids,
            &mut notes,
        )
    };
    let removed = remove::stop_and_remove(&ops, &name, Duration::from_secs(30), &mut save).unwrap();
    assert_eq!(removed, Removed::Removed);
    assert_eq!(git(&a, &["show", &format!("{review}:of-a")]), "a\nmore");
    assert!(ws.referenced_clones().is_empty(), "{notes:?}");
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
        image: Some(hub("alpine:latest")),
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
        let out = std::process::Command::new(fsck.with_file_name(bin))
            .args(args)
            .arg(&disk)
            .output()
            .unwrap_or_else(|e| panic!("{bin} beside NANOSB_E2FSCK: {e}"));
        // (`e2fsck` ends with 1 when it repaired something.)
        assert!(matches!(out.status.code(), Some(0 | 1)), "{bin}: {out:?}");
        eprintln!("{bin}: {}", String::from_utf8_lossy(&out.stderr).trim());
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
    ws.stop_for_recreate(&Discards::default(), pane, &killer)
        .expect("save the work");
    let saved = format!(
        "refs/nanosb/{}:work.txt",
        branch.trim_start_matches("nanosb/")
    );
    assert_eq!(git(&src, &["show", &saved]), "w");
    let swap = disk_swap::set_aside(&nanosb_host::starting::claim(&dir).unwrap())
        .unwrap()
        .expect("damaged");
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

/// The second sandbox of a project meets the home of the first: the user is asked, a copy
/// has the files, and the Volumes page works on the real volumes.
#[test]
#[ignore = "needs a nanosb-runtime (NANOSB_BINARY_PATH; macOS: codesigned), the runtime files and network"]
fn a_home_in_use_is_a_question_and_a_copy_has_its_files() {
    use nanosb_desktop::commands::volumes as page;
    use nanosb_desktop::error::ApiErrorCode;
    use nanosb_desktop::home_volume::{HomeChoice, HomeInUse};

    let status = helper();
    let caps = status.capabilities.clone();
    let socket = status.helper_socket.clone();
    let client = nanosb_client::SandboxClient::connect(&socket).unwrap();
    let root = nanosb_host::supervisor::sandboxes_root();
    let state = tempfile::tempdir().unwrap();
    // A name no other volume here has.
    let volume = format!("home-e2e-{}", std::process::id());
    let project = state.path().canonicalize().unwrap().join(&volume);
    std::fs::create_dir(&project).unwrap();
    let ws = Workspace::default();
    let req = |home_volume| NewAgentReq {
        agent: "opencode".into(),
        project: Some(project.clone()),
        image: Some(hub("alpine:latest")),
        cpus: Some(1),
        memory_mb: Some(512),
        timeout_secs: Some(900),
        home_volume,
        ..NewAgentReq::default()
    };
    let row = |name: &str| {
        let rows = page::list(&client, &caps, &root).expect("the list");
        rows.into_iter().find(|r| r.name == name)
    };
    let guard = |name: &str| KillOnDrop {
        name: name.into(),
        socket: socket.clone(),
    };
    let ask = |name: &str, line: &str, end: &str| {
        run_and_expect(name, shell_command(), Some(line), "shell", |s| {
            s.contains(end)
        })
    };

    let (first, _) = create(
        &status,
        &ws,
        state.path(),
        &Mutex::default(),
        &req(HomeChoice::Auto),
    );
    let first_guard = guard(&first);
    ask(
        &first,
        "echo one > ~/kept; sync; echo did-$((6*7))",
        "did-42",
    );
    let shown = row(&volume).expect("the home volume");
    assert_eq!(shown.written_by.as_deref(), Some(first.as_str()));
    assert_eq!(shown.home_of, project.to_str().map(str::to_string));
    assert_eq!(shown.saved_at_ms, None);

    // Nobody said what to do: nothing is made, and the pane asks.
    let (second, pane, made) = try_create(&status, &ws, state.path(), &req(HomeChoice::Auto));
    assert_eq!(made.unwrap_err().code, ApiErrorCode::HomeInUse);
    let panes = ws.snapshot().panes;
    let asked = panes.iter().find(|p| p.id == pane).unwrap();
    let home = asked.startup.as_ref().unwrap().home_in_use.clone();
    let by = Some(first.clone());
    let used = HomeInUse {
        volume: volume.clone(),
        by,
    };
    assert_eq!(home, Some(used));
    assert!(!nanosb_client::sandbox_dir(&second)
        .join("config.json")
        .exists());

    // Where a disk in use cannot be cloned, the copy is made of a saved version, and that
    // needs the sandbox stopped.
    let clones = page::save(&client, &caps, &volume).is_ok();
    if clones {
        assert!(row(&volume).unwrap().saved_at_ms.is_some());
        let kept = &page::versions(&client, &caps, &volume).unwrap()[0];
        assert!(kept.kept);
        let refused = page::restore(&client, &caps, &volume, &kept.id).unwrap_err();
        assert_eq!(refused.code, ApiErrorCode::Conflict, "{refused:?}");

        let (copy, _) = create(
            &status,
            &ws,
            state.path(),
            &Mutex::default(),
            &req(HomeChoice::Copy),
        );
        let _copy_guard = guard(&copy);
        let out = ask(
            &copy,
            "cat ~/kept; echo two > ~/kept; sync; echo did-$((6*7))",
            "did-42",
        );
        assert!(out.contains("one"), "{out:?}");
        let its = row(&format!("{volume} (copy 1)")).expect("the copy");
        assert_eq!(its.written_by, Some(copy));
        assert_eq!(its.home_of, None);
    } else {
        eprintln!("this disk cannot be cloned while it is in use: no copy of it is tried");
    }
    // An empty home is not a volume.
    let (empty, _) = create(
        &status,
        &ws,
        state.path(),
        &Mutex::default(),
        &req(HomeChoice::Off),
    );
    let empty_guard = guard(&empty);
    let out = ask(&empty, "ls ~/kept; echo did-$((6*7))", "did-42");
    assert!(out.contains("No such file"), "{out:?}");
    drop(empty_guard);

    // The first one ends: a version is saved, and what changed since comes back with it.
    ask(
        &first,
        "echo three > ~/kept; sync; echo did-$((6*7))",
        "did-42",
    );
    client.sandbox(first.clone()).stop(false).unwrap();
    let ended = nanosb_host::supervisor::client::SupervisorClient::new(&first)
        .wait_down(Duration::from_secs(60));
    assert!(ended, "{first} still runs");
    drop(first_guard);
    let versions = page::versions(&client, &caps, &volume).unwrap();
    assert!(!versions[0].kept, "saved at the stop: {versions:?}");
    if let Some(earlier) = versions.iter().find(|v| v.kept) {
        page::restore(&client, &caps, &volume, &earlier.id).unwrap();
        let (again, _) = create(
            &status,
            &ws,
            state.path(),
            &Mutex::default(),
            &req(HomeChoice::Auto),
        );
        let _again_guard = guard(&again);
        let out = ask(&again, "cat ~/kept; echo did-$((6*7))", "did-42");
        assert!(out.contains("one"), "{out:?}");
    }

    let other = format!("{volume}-copy");
    page::copy(&client, &caps, &volume, &other).unwrap();
    for name in [volume.clone(), format!("{volume} (copy 1)"), other] {
        if row(&name).is_some() {
            page::remove(&client, &caps, &name).unwrap();
        }
        assert_eq!(row(&name), None);
    }
}

/// A sandbox of an image that the app knows nothing of, with a shared volume and a folder
/// as extra volumes; one that only reads the shared one meanwhile; and a project whose
/// home volume gets the name that was typed.
#[test]
#[ignore = "needs a nanosb-runtime (NANOSB_BINARY_PATH; macOS: codesigned), the runtime files and network"]
fn an_own_image_has_extra_volumes_and_a_home_has_the_typed_name() {
    use nanosb_desktop::commands::volumes as page;
    use nanosb_desktop::extra_volumes::{problems, ExtraVolume};
    use nanosb_desktop::home_volume::HomeChoice;
    use nanosb_desktop::sources::{settle, Sources};

    let status = helper();
    let caps = status.capabilities.clone();
    let socket = status.helper_socket.clone();
    let client = nanosb_client::SandboxClient::connect(&socket).unwrap();
    let root = nanosb_host::supervisor::sandboxes_root();
    let home = nanosb_host::supervisor::nanosb_home();
    let state = tempfile::tempdir().unwrap();
    let id = std::process::id();
    let (data, docs, typed) = (
        format!("e2e-data-{id}"),
        format!("e2e-docs-{id}"),
        format!("e2e-tools-{id}"),
    );
    let shop = state.path().canonicalize().unwrap().join("shop");
    let folder = state.path().canonicalize().unwrap().join("docs");
    std::fs::create_dir_all(&shop).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("read.me"), "from-the-host\n").unwrap();
    page::create_shared(&client, &caps, &data, 1).unwrap();
    page::create(&client, &caps, &docs, None, folder.to_str()).unwrap();
    let extra = |name: &str, path: &str, readonly| ExtraVolume {
        name: name.into(),
        path: path.into(),
        readonly,
    };
    let ws = Workspace::default();
    let own = |name: &str, extra_volumes: Vec<ExtraVolume>| NewAgentReq {
        agent: "custom".into(),
        image: Some(hub("alpine:latest")),
        name: Some(format!("{name}-{id}")),
        cpus: Some(1),
        memory_mb: Some(512),
        timeout_secs: Some(900),
        sources: Some(Sources::default()),
        extra_volumes,
        ..NewAgentReq::default()
    };
    let make = |req: &NewAgentReq| {
        let name = req.name.clone().unwrap();
        let req = settle(req, &home, &name).expect("settle").0;
        let (name, _) = create(&status, &ws, state.path(), &Mutex::default(), &req);
        KillOnDrop {
            name,
            socket: socket.clone(),
        }
    };
    let ask = |name: &str, line: &str| {
        let line = format!("{line}; sync; echo did-$((6*7))");
        run_and_expect(name, shell_command(), Some(&line), "shell", |s| {
            s.contains("did-42")
        })
    };

    let both = vec![extra(&data, "/data", false), extra(&docs, "/docs", true)];
    let writer = make(&own("e2e-own", both));
    let out = ask(
        &writer.name,
        "id; echo one > /data/kept && cat /docs/read.me /data/kept; echo no > /docs/new",
    );
    assert!(
        out.contains("from-the-host") && out.contains("one"),
        "{out:?}"
    );
    assert!(!folder.join("new").exists(), "{out:?}");
    // The same user as in the pane, which starts from the image's own shell.
    let pane = pane_command(&nanosb_client::sandbox_dir(&writer.name), None).unwrap();
    run_and_expect(
        &writer.name,
        pane,
        Some("echo two >> /data/kept; cat /data/kept; echo did-$((6*7))"),
        "pane",
        |s| s.contains("two") && s.contains("did-42"),
    );

    let volumes = nanosb_host::volumes::VolumeRegistry::new();
    let says = |readonly| problems(&[extra(&data, "/data", readonly)], None, &volumes).join("");
    assert!(says(false).contains("can only read it"), "{}", says(false));
    if page::save(&client, &caps, &data).is_ok() {
        assert_eq!(says(true), "");
        let req = own("e2e-reads", vec![extra(&data, "/data", true)]);
        let reader = make(&req);
        let out = ask(&reader.name, "cat /data/kept; echo no > /data/other");
        assert!(out.contains("one") && out.contains("Read-only"), "{out:?}");
        // Made again, it has what is saved by then.
        ask(&writer.name, "echo three >> /data/kept");
        page::save(&client, &caps, &data).unwrap();
        drop(reader);
        let again = make(&req);
        assert!(ask(&again.name, "cat /data/kept").contains("three"));
    } else {
        eprintln!("this disk cannot be cloned while it is in use: no reader of it is tried");
    }

    // A project's folder with an agent, whose files are kept under the typed name.
    let req = NewAgentReq {
        agent: "opencode".into(),
        home_volume: HomeChoice::Copy,
        home_name: Some(typed.clone()),
        sources: Some(Sources {
            folders: vec![shop.to_string_lossy().into_owned()],
            ..Sources::default()
        }),
        ..own("e2e-home", Vec::new())
    };
    let kept = make(&req);
    ask(&kept.name, "echo kept > ~/kept");
    let rows = page::list(&client, &caps, &root).unwrap();
    let row = rows.iter().find(|r| r.name == typed).expect("the volume");
    assert_eq!(row.written_by.as_deref(), Some(kept.name.as_str()));

    drop((writer, kept));
    for name in [&data, &docs, &typed] {
        page::remove(&client, &caps, name).unwrap();
    }
    assert!(
        folder.join("read.me").exists(),
        "the user's own folder stays"
    );
}

/// How often `what` is in the disk image `file`. Holes are not read.
fn on_disk(file: &std::path::Path, what: &str) -> usize {
    use std::io::{Seek, SeekFrom};
    const PART: u64 = 16 << 20;
    let mut f = std::fs::File::open(file).unwrap();
    let mut n = 0;
    for (start, len) in nanosb_platform::sparse::data_ranges(file).unwrap() {
        let mut at = start;
        while at < start + len {
            // With what a marker at the end of the part can have in the next one.
            let size = (PART + what.len() as u64 - 1).min(start + len - at);
            let mut part = vec![0; size as usize];
            f.seek(SeekFrom::Start(at)).unwrap();
            f.read_exact(&mut part).unwrap();
            let found = part.windows(what.len());
            n += found.filter(|w| *w == what.as_bytes()).count();
            at += PART;
        }
    }
    n
}

/// The disk of the shared volume `volume` and its saved versions.
fn images_of(volume: &str) -> Vec<std::path::PathBuf> {
    let dir = nanosb_host::volumes::VolumeRegistry::new()
        .root()
        .join(volume);
    let saved = std::fs::read_dir(dir.join("checkpoints")).unwrap();
    let saved = saved.map(|e| e.unwrap().path());
    let mut all: Vec<_> = saved
        .filter(|p| p.extension().is_some_and(|e| e == "raw"))
        .collect();
    assert!(!all.is_empty(), "no saved version of {volume}");
    all.push(dir.join("disk.raw"));
    all
}

/// A project whose sandboxes the conversation tests make.
struct Talks {
    status: vm_common::Helper,
    ws: Workspace,
    state: tempfile::TempDir,
    project: std::path::PathBuf,
    volume: String,
}

impl Talks {
    fn new(name: &str) -> Self {
        let state = tempfile::tempdir().unwrap();
        // A name no other volume here has.
        let volume = format!("{name}-{}", std::process::id());
        let project = state.path().canonicalize().unwrap().join(&volume);
        std::fs::create_dir(&project).unwrap();
        // Some agents are not started without a key. It is made up, and never used.
        let keys = "GEMINI_API_KEY=x\nANTHROPIC_API_KEY=x\nOPENAI_API_KEY=x\n";
        std::fs::write(state.path().join("keys.env"), keys).unwrap();
        Self {
            status: helper(),
            ws: Workspace::default(),
            state,
            project,
            volume,
        }
    }

    fn sandbox(
        &self,
        agent: &str,
        home_volume: nanosb_desktop::home_volume::HomeChoice,
    ) -> KillOnDrop {
        let req = NewAgentReq {
            agent: agent.into(),
            project: Some(self.project.clone()),
            image: Some(hub("alpine:latest")),
            cpus: Some(1),
            memory_mb: Some(512),
            timeout_secs: Some(900),
            home_volume,
            // (Claude needs none, and with one a restart would ask for it again.)
            env_file: (agent != "claude").then(|| self.state.path().join("keys.env")),
            ..NewAgentReq::default()
        };
        let state = self.state.path();
        let (name, _) = create(&self.status, &self.ws, state, &Mutex::default(), &req);
        KillOnDrop {
            name,
            socket: self.status.helper_socket.clone(),
        }
    }

    /// What `script` prints in the sandbox, as its user.
    fn run(&self, sandbox: &KillOnDrop, script: &str) -> String {
        let client = nanosb_client::SandboxClient::for_sandbox(&sandbox.name).unwrap();
        let mut req = nanosb_protocol::ExecRequest::new(script);
        req.name = Some(sandbox.name.clone());
        req.shell = true;
        req.workload_user = true;
        let out = client.sandbox(sandbox.name.clone()).exec_with(req).unwrap();
        assert_eq!(out.exit_code, 0, "{script}: {}{}", out.stdout, out.stderr);
        out.stdout
    }

    fn stop(&self, sandbox: &KillOnDrop) {
        let client = nanosb_client::SandboxClient::connect(&self.status.helper_socket).unwrap();
        client.sandbox(sandbox.name.clone()).stop(false).unwrap();
        let ended = nanosb_host::supervisor::client::SupervisorClient::new(&sandbox.name)
            .wait_down(Duration::from_secs(60));
        assert!(ended, "{} still runs", sandbox.name);
    }

    fn remove_volumes(&self) {
        let volumes = nanosb_host::volumes::VolumeRegistry::new();
        for volume in volumes.list() {
            if volume.name.starts_with(&self.volume) {
                volumes.remove(&volume.name).unwrap();
            }
        }
    }
}

/// Each agent's conversation is there in the project's next sandbox of it. Its sign-in is
/// in its folder on the host, also a renewed one, and nowhere on the volume's disk.
#[test]
#[ignore = "needs a nanosb-runtime (NANOSB_BINARY_PATH; macOS: codesigned), the runtime files and network"]
fn each_agent_keeps_conversations_and_no_sign_in_in_the_home_volume() {
    use nanosb_desktop::home_volume::HomeChoice;
    use sandbox::deploy::{agent_files, Conversations};

    let t = Talks::new("talks-each");
    let (talk, token) = ("NSB-MADE-UP-TALK", "NSB-MADE-UP-TOKEN");
    // (Two agents can have the same one.)
    let mut kept = std::collections::BTreeSet::new();
    for agent in sandbox::AgentType::ALL {
        let files = agent_files(*agent);
        let one = t.sandbox(&agent.to_string(), HomeChoice::Auto);
        for sign_in in files.sign_ins {
            // As agents renew it: a new file is renamed over the old one.
            let script = format!(
                "p=~/{sign_in}; case $p in *.*/*.*) ;; *) p=$p/secrets.yaml ;; esac; \
                 mkdir -p \"${{p%/*}}\" && echo {token}-{agent}-old > \"$p\" && \
                 echo {token}-{agent}-new > \"$p.tmp\" && mv \"$p.tmp\" \"$p\" && sync"
            );
            t.run(&one, &script);
        }
        let state = nanosb_client::sandbox_dir(&one.name).join("state");
        let new = format!("{token}-{agent}-new");
        let mut on_host = Vec::new();
        files_with(&state, &new, &mut on_host);
        assert_eq!(on_host.len(), files.sign_ins.len(), "{agent}: {on_host:?}");

        // Every agent and tool of the tables, started by hand here. What the own agent
        // has is in its folder on the host.
        let by_hand = format!(
            "for d in {}; do echo {token}-hand > ~/$d/by-hand || exit 1; done; \
             for d in {}; do echo {talk}-hand-{agent} > ~/$d/by-hand || exit 1; done; sync",
            sandbox::deploy::kept_out().join(" "),
            sandbox::deploy::all_conversations().join(" "),
        );
        t.run(&one, &by_hand);

        let Conversations::InHome(folders) = files.conversations else {
            t.stop(&one);
            continue;
        };
        for (n, folder) in folders.iter().enumerate() {
            let script = format!(
                "mkdir -p ~/{folder}/sub && echo {talk}-{agent}-{n} > ~/{folder}/sub/file && sync"
            );
            t.run(&one, &script);
            kept.insert(folder);
        }
        let mut talks = Vec::new();
        files_with(&state, talk, &mut talks);
        assert_eq!(talks, Vec::<std::path::PathBuf>::new(), "{agent}");
        t.stop(&one);

        let two = t.sandbox(&agent.to_string(), HomeChoice::Auto);
        for (n, folder) in folders.iter().enumerate() {
            let there = t.run(&two, &format!("cat ~/{folder}/sub/file"));
            assert_eq!(there.trim(), format!("{talk}-{agent}-{n}"));
        }
        let hand = format!("grep -rl {talk}-hand-{agent} ~ | wc -l");
        let hand = t.run(&two, &hand);
        let all = sandbox::deploy::all_conversations().len();
        assert_eq!(hand.trim(), all.to_string(), "{agent}");
        let found = t.run(&two, &format!("grep -rl {token} ~ 2>/dev/null || true"));
        assert_eq!(found, "", "{agent}: the sign-in of the first sandbox");
        t.stop(&two);
    }
    for image in images_of(&t.volume) {
        assert_eq!(on_disk(&image, token), 0, "{}", image.display());
    }
    // The search finds what is there.
    let disk = images_of(&t.volume).pop().unwrap();
    assert!(on_disk(&disk, talk) >= kept.len());
    eprintln!(
        "{} folders of conversations, and no sign-in on the disk",
        kept.len()
    );
    t.remove_volumes();
}

/// The files below `dir` that have `what` in them.
fn files_with(dir: &std::path::Path, what: &str, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let (path, kind) = (entry.path(), entry.file_type().unwrap());
        if kind.is_dir() {
            files_with(&path, what, out);
        } else if kind.is_file() {
            let bytes = std::fs::read(&path).unwrap();
            if bytes.windows(what.len()).any(|w| w == what.as_bytes()) {
                out.push(path);
            }
        }
    }
}

/// The app's list of a sandbox with its conversations in the home volume: read, followed
/// and deleted through the sandbox while it runs. A copy of the home has them, and a
/// sandbox from before keeps its own.
#[test]
#[ignore = "needs a nanosb-runtime (NANOSB_BINARY_PATH; macOS: codesigned), the runtime files and network"]
fn conversations_in_a_home_volume_are_read_through_the_sandbox() {
    use nanosb_desktop::commands::pty::{session_delete, session_list};
    use nanosb_desktop::home_talks::{ask, Copies};
    use nanosb_desktop::home_volume::HomeChoice;
    use nanosb_host::conversations::{in_home, Extent, NOT_RUNNING};

    const CLAUDE: sandbox::AgentType = sandbox::AgentType::Claude;
    let t = Talks::new("talks-app");
    let copies = Copies::default();
    let dir = |s: &KillOnDrop| nanosb_client::sandbox_dir(&s.name);
    let list = |s: &KillOnDrop| -> Result<Vec<String>, String> {
        let dir = dir(s);
        copies.read("claude", &dir, Extent::All, |at| {
            let list = session_list(Some("claude"), false, &dir, at, None, None);
            assert!(list.supported && list.readable, "{list:?}");
            list.sessions.into_iter().map(|s| s.title).collect()
        })
    };
    let folder = format!(
        "~/.claude/projects/{}",
        nanosb_host::conversations::claude_project_key(&format!("/home/developer/{}", t.volume))
    );
    let talk = |s: &KillOnDrop, id: &str, text: &str| {
        let line = format!(
            r#"{{"type":"user","message":{{"role":"user","content":"{text}"}},"sessionId":"{id}"}}"#
        );
        let script = format!("mkdir -p {folder} && echo '{line}' > {folder}/{id}.jsonl");
        t.run(s, &script);
    };

    let one = t.sandbox("claude", HomeChoice::Auto);
    assert!(in_home(&dir(&one), CLAUDE));
    assert_eq!(list(&one), Ok(vec![]));
    let before = ask("claude", &dir(&one)).unwrap();
    talk(&one, "aaaa-1", "fix the login");
    let after = ask("claude", &dir(&one)).unwrap();
    assert_ne!(before, after, "the panel hears of it");
    assert_eq!(ask("claude", &dir(&one)).unwrap(), after);
    assert_eq!(list(&one), Ok(vec!["fix the login".into()]));
    talk(&one, "bbbb-2", "a second one");
    assert_eq!(list(&one).unwrap().len(), 2);
    // A link in the folder is not followed.
    let link = format!("ln -s /etc/passwd {folder}/cccc-3.jsonl");
    t.run(&one, &link);
    assert_eq!(list(&one).unwrap().len(), 2);

    let deleted = copies.read("claude", &dir(&one), Extent::All, |at| {
        let cache = Mutex::default();
        session_delete(
            Some("claude"),
            false,
            &dir(&one),
            at,
            None,
            "bbbb-2",
            &cache,
        )
    });
    assert_eq!(deleted.unwrap().unwrap().sessions.len(), 1);
    let left = t.run(&one, &format!("ls {folder}"));
    assert!(
        left.contains("aaaa-1") && !left.contains("bbbb-2"),
        "{left}"
    );

    // Where a disk in use cannot be cloned, there is no copy of it yet.
    let client = nanosb_client::SandboxClient::connect(&t.status.helper_socket).unwrap();
    let caps = t.status.capabilities.clone();
    t.run(&one, "sync");
    if nanosb_desktop::commands::volumes::save(&client, &caps, &t.volume).is_ok() {
        let copy = t.sandbox("claude", HomeChoice::Copy);
        assert_eq!(list(&copy), Ok(vec!["fix the login".into()]));
        talk(&copy, "dddd-4", "only in the copy");
        assert_eq!(list(&copy).unwrap().len(), 2);
        assert_eq!(list(&one).unwrap().len(), 1);
    }
    let snap = nanosb_desktop::commands::snapshots::create(&client, &caps, &one.name).unwrap();
    t.stop(&one);
    assert_eq!(list(&one), Err(NOT_RUNNING.into()));

    // It goes on where it was, and so does a fork, which has the same home.
    let runs = |s: &KillOnDrop| {
        client.sandbox(s.name.clone()).start().unwrap();
        let socket = &t.status.helper_socket;
        wait_for(socket, &s.name, Duration::from_secs(60), "running", |s| {
            s == Some(SandboxState::Running)
        });
    };
    let fork = KillOnDrop {
        name: format!("{}-fork", one.name),
        socket: t.status.helper_socket.clone(),
    };
    nanosb_desktop::commands::snapshots::fork(&client, &caps, &snap.id, &fork.name).unwrap();
    for sandbox in [&one, &fork] {
        runs(sandbox);
        assert!(in_home(&dir(sandbox), CLAUDE), "{}", sandbox.name);
        assert_eq!(list(sandbox), Ok(vec!["fix the login".into()]));
        t.stop(sandbox);
    }
    nanosb_desktop::commands::snapshots::remove(&client, &caps, &snap.id).unwrap();

    // One from before: its home volume has no conversations, its own folder has.
    let old = t.sandbox("claude", HomeChoice::Auto);
    t.stop(&old);
    let mut found = 0;
    for file in ["config.json", "deploy.json"] {
        let path = dir(&old).join(file);
        let mut json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let mut strip = |config: &mut serde_json::Value| {
            for mount in config["mounts"].as_array_mut().unwrap() {
                let mount = mount.as_object_mut().unwrap();
                mount.remove("keep_out");
                found += usize::from(mount.remove("on_top").is_some());
            }
        };
        match json["config_json"].as_str().map(str::to_string) {
            None => strip(&mut json),
            Some(text) => {
                let mut config = serde_json::from_str(&text).unwrap();
                strip(&mut config);
                json["config_json"] = config.to_string().into();
            }
        }
        std::fs::write(&path, json.to_string()).unwrap();
    }
    assert_eq!(found, 2, "both files said where the conversations are");
    runs(&old);
    assert!(!in_home(&dir(&old), CLAUDE));
    talk(&old, "eeee-5", "from before");
    assert_eq!(list(&old), Ok(vec!["from before".into()]));
    t.stop(&old);
    assert_eq!(list(&old), Ok(vec!["from before".into()]), "also stopped");
    drop((one, fork, old));
    t.remove_volumes();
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

// ── Changed files of every kind of sandbox (the plan's Task 7) ──────────────

/// `git` in `dir` with a test identity and local file transport only.
fn tgit(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(["-c", "protocol.file.allow=always", "-c", "gc.auto=0"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A repository with one commit on `main`.
fn trepo(dir: &std::path::Path) {
    std::fs::create_dir_all(dir).unwrap();
    tgit(dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("README"), "start\n").unwrap();
    tgit(dir, &["add", "-A"]);
    tgit(dir, &["commit", "-q", "-m", "start"]);
}

/// Type `line` into a shell of `name` and wait for it to finish.
fn in_guest(name: &str, line: &str) {
    let line = format!("{line}; echo done-$((6*7))");
    run_and_expect(name, shell_command(), Some(&line), "guest", |s| {
        s.contains("done-42")
    });
}

/// A sandbox with no project, on an Alpine (BusyBox) and a Debian (GNU)
/// image: the listing from the guest, Save byte by byte, Save
/// again into the app's own folder, what a remove would lose, and the remove.
#[test]
#[ignore = "needs a nanosb-runtime (NANOSB_BINARY_PATH; macOS: codesigned), the runtime files and network"]
fn a_sandbox_without_a_project_lists_and_saves_its_files() {
    use nanosb_desktop::guest_files;
    use nanosb_desktop::save_out::{self, Guest};
    let status = helper();
    let client = nanosb_client::SandboxClient::connect(&status.helper_socket).unwrap();
    for image in ["alpine:latest", "debian:12-slim"] {
        let state = tempfile::tempdir().unwrap();
        let desktop = state.path();
        let ws = Workspace::default();
        let req = NewAgentReq {
            agent: "shell".into(),
            image: Some(hub(image)),
            cpus: Some(1),
            memory_mb: Some(512),
            timeout_secs: Some(900),
            ..NewAgentReq::default()
        };
        let (name, _pane) = create(&status, &ws, desktop, &Mutex::default(), &req);
        let _guard = KillOnDrop {
            name: name.clone(),
            socket: status.helper_socket.clone(),
        };
        in_guest(
            &name,
            "cd ~ && mkdir -p todo-app/src todo-app/.git/hooks todo-app/node_modules/x \
             && printf 'line one\\nline two\\n' > todo-app/README.md \
             && printf '#!/bin/sh\\necho hi\\n' > todo-app/src/run.sh && chmod +x todo-app/src/run.sh \
             && echo hook > todo-app/.git/hooks/pre-commit && echo m > todo-app/node_modules/x/i.js \
             && printf 'odd\\n' > \"todo-app/a b\" && echo n > notes.txt && sync",
        );
        let t = Instant::now();
        let listing = guest_files::list(&client, &name).expect("listing");
        eprintln!(
            "{image}: listed {} files in {:?}",
            listing.files.len(),
            t.elapsed()
        );
        let paths: Vec<&str> = listing.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "notes.txt",
                "todo-app/README.md",
                "todo-app/a b",
                "todo-app/src/run.sh"
            ],
            "{image}"
        );
        assert_eq!(listing.files[1].lines, Some(2), "{image}");
        assert!(!listing.partial, "{image}");

        // The file view reads it whole, also from an older guest agent.
        let view = guest_files::file_view(&client, &name, "todo-app/README.md").unwrap();
        let nanosb_desktop::file_view::FileContent::Text { lines, .. } = view.content else {
            panic!("{image}: {view:?}")
        };
        let shown: Vec<String> = lines
            .iter()
            .map(|l| format!("{}{}", l.kind, l.text))
            .collect();
        assert_eq!(shown, ["+line one", "+line two"], "{image}");
        // Save: byte by byte, nothing hidden, nothing executable.
        let out = tempfile::tempdir().unwrap();
        let files = save_out::of_group(&listing, "todo-app");
        let from = Guest {
            client: &client,
            sandbox: &name,
        };
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let (res, saved) = save_out::save(
            &from,
            &listing.home,
            &name,
            "todo-app",
            &files,
            out.path(),
            None,
            &[],
            save_out::MAX_BYTES,
            &cancel,
            &|_, _| {},
        )
        .expect("save");
        assert_eq!((res.saved, res.skipped.len()), (3, 0), "{image}: {res:?}");
        let copy = out.path().join("todo-app");
        assert_eq!(
            std::fs::read(copy.join("README.md")).unwrap(),
            b"line one\nline two\n"
        );
        assert_eq!(std::fs::read(copy.join("a b")).unwrap(), b"odd\n");
        assert!(!copy.join(".git").exists() && !copy.join("node_modules").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(copy.join("src/run.sh"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o111, 0, "{image}");
        }
        save_out::remember(desktop, &name, "todo-app", saved.clone()).unwrap();
        let lost = save_out::unsaved_of(desktop, &name, Some(&listing)).unwrap();
        assert_eq!(
            lost.groups
                .iter()
                .map(|g| g.group.as_str())
                .collect::<Vec<_>>(),
            ["."]
        );

        // The agent changes a file: Save again asks, then replaces it.
        in_guest(&name, "cd ~ && echo three >> todo-app/README.md && sync");
        let listing = guest_files::list(&client, &name).unwrap();
        assert!(save_out::unsaved_of(desktop, &name, Some(&listing))
            .unwrap()
            .groups
            .iter()
            .any(|g| g.group == "todo-app"));
        let files = save_out::of_group(&listing, "todo-app");
        let (ask, _) = save_out::save(
            &from,
            &listing.home,
            &name,
            "todo-app",
            &files,
            out.path(),
            Some(&saved),
            &[],
            save_out::MAX_BYTES,
            &cancel,
            &|_, _| {},
        )
        .unwrap();
        assert_eq!(ask.differs, ["README.md"], "{image}");
        let (again, _) = save_out::save(
            &from,
            &listing.home,
            &name,
            "todo-app",
            &files,
            out.path(),
            Some(&saved),
            &["README.md".to_string()],
            save_out::MAX_BYTES,
            &cancel,
            &|_, _| {},
        )
        .unwrap();
        assert_eq!((again.saved, again.same), (1, 2), "{image}");
        assert!(
            again.dest.ends_with("todo-app"),
            "the same folder: {}",
            again.dest
        );
        assert_eq!(
            std::fs::read(copy.join("README.md")).unwrap(),
            b"line one\nline two\nthree\n"
        );

        // Removed: the guest is gone, the records with it.
        let ops = ProtocolOps {
            client: &client,
            forced: std::cell::Cell::new(false),
            discard: false,
        };
        remove::stop_and_remove(&ops, &name, remove::STOP_WAIT, &mut || Ok(())).expect("remove");
        assert_eq!(listed(&status.helper_socket, &name), None);
    }
}

/// A Git repo project with two repositories: a group for each, the Create PR
/// dialog's data for one, and its branch pushed to a local bare remote.
#[test]
#[ignore = "needs a nanosb-runtime (NANOSB_BINARY_PATH; macOS: codesigned), the runtime files and network"]
fn two_repositories_each_push_their_own_branch() {
    use nanosb_desktop::pull_request::{self as pr, Push, Tools};
    use nanosb_desktop::repos::{self, Group};
    let status = helper();
    sandbox::clone_worker::use_program(std::env::var_os("NANOSB_BINARY_PATH").unwrap().into());
    let state = tempfile::tempdir().unwrap();
    let root = state.path().canonicalize().unwrap();
    let shop = root.join("shop");
    for r in ["api", "web"] {
        trepo(&shop.join(r));
    }
    let bare = root.join("api.git");
    std::fs::create_dir(&bare).unwrap();
    tgit(&bare, &["init", "-q", "--bare"]);
    let url = "https://github.com/acme/api.git";
    tgit(&shop.join("api"), &["remote", "add", "origin", url]);
    let rule = format!("url.{}.pushInsteadOf", for_git(&bare));
    tgit(&shop.join("api"), &["config", &rule, url]);
    let ws = Workspace::default();
    let req = NewAgentReq {
        agent: "shell".into(),
        image: Some(hub("alpine:latest")),
        project: Some(shop.clone()),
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
    in_guest(
        &name,
        "echo api > api/new.rs && echo web >> web/README && sync",
    );
    let groups = repos::groups(&ws, state.path(), pane).unwrap();
    let all = repos::changes(&groups, &|_, _| None);
    let shown: Vec<_> = all
        .iter()
        .map(|g| {
            (
                g.repo.as_str(),
                g.files
                    .iter()
                    .map(|f| (f.path.as_str(), f.added, f.removed))
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("api", vec![("new.rs", Some(1), Some(0))]),
            ("web", vec![("README", Some(1), Some(0))]),
        ]
    );
    let Ok(Group::Repo(api)) = repos::group(&ws, state.path(), pane, "api") else {
        panic!("api")
    };
    let tools = Tools::default();
    let info = pr::info(&api, &tools, |_| None).unwrap();
    assert_eq!(info.problem, None, "{info:?}");
    assert_eq!(info.remote.as_deref(), Some("github.com/acme/api"));
    assert_eq!(info.review.uncommitted, ["new.rs"]);
    let what = Push {
        shown: &info.branch,
        head: &info.review.head,
        new_branch: None,
        commit: Some(("Add new.rs", &info.review.uncommitted_state)),
        confirmed: &info.confirm,
    };
    let (done, _) = pr::push(&api, what, &tools, None).expect("push");
    let tip = tgit(
        &bare,
        &["rev-parse", &format!("refs/heads/{}", done.branch)],
    );
    assert_eq!(tgit(&bare, &["show", &format!("{tip}:new.rs")]), "api");
    // The other repository is not pushed.
    assert_eq!(tgit(&bare, &["branch", "--list"]).lines().count(), 1);
    let ops = ProtocolOps {
        client: &nanosb_client::SandboxClient::connect(&status.helper_socket).unwrap(),
        forced: std::cell::Cell::new(false),
        discard: false,
    };
    let _ = remove::stop_and_remove(&ops, &name, remove::STOP_WAIT, &mut || Ok(()));
}

/// What the launch form chose: folders or repositories from different places.
fn launch(sources: nanosb_desktop::sources::Sources, name: &str) -> NewAgentReq {
    let req = NewAgentReq {
        agent: "shell".into(),
        image: Some(hub("alpine:latest")),
        name: Some(name.into()),
        cpus: Some(1),
        memory_mb: Some(512),
        timeout_secs: Some(900),
        sources: Some(sources),
        ..NewAgentReq::default()
    };
    let home = nanosb_host::supervisor::nanosb_home();
    nanosb_desktop::sources::settle(&req, &home, name)
        .expect("settle")
        .0
}

/// Two repositories from different folders, one from a branch that is not checked out:
/// each has its own changes, and the work of each goes back to it, whether the sandbox
/// is made again or killed.
#[test]
#[ignore = "needs a nanosb-runtime (NANOSB_BINARY_PATH; macOS: codesigned), the runtime files and network"]
fn repositories_from_different_places_keep_their_own_work() {
    use nanosb_desktop::repos;
    use nanosb_desktop::sources::{RepositoryPick, Sources};
    let status = helper();
    sandbox::clone_worker::use_program(std::env::var_os("NANOSB_BINARY_PATH").unwrap().into());
    let state = tempfile::tempdir().unwrap();
    let root = nanosb_platform::path::simplify(&state.path().canonicalize().unwrap());
    let (web, api) = (root.join("one/web"), root.join("two/api"));
    trepo(&web);
    trepo(&api);
    tgit(&api, &["checkout", "-q", "-b", "next"]);
    std::fs::write(api.join("next.txt"), "next\n").unwrap();
    tgit(&api, &["add", "-A"]);
    tgit(&api, &["commit", "-q", "-m", "next"]);
    tgit(&api, &["checkout", "-q", "main"]);
    let pick = |path: &std::path::Path, branch: Option<&str>| RepositoryPick {
        address: path.to_string_lossy().into_owned(),
        branch: branch.map(Into::into),
    };
    let sources = Sources {
        repositories: vec![pick(&web, None), pick(&api, Some("next"))],
        ..Sources::default()
    };
    let name = format!("e2e-repos-{}", std::process::id());
    let req = launch(sources, &name);
    let ws = Workspace::default();
    let (name, pane) = create(&status, &ws, state.path(), &Mutex::default(), &req);
    let _guard = KillOnDrop {
        name: name.clone(),
        socket: status.helper_socket.clone(),
    };
    in_guest(
        &name,
        "cat api/next.txt && echo web > web/new.txt && echo api > api/new.txt && sync",
    );
    let groups = repos::groups(&ws, state.path(), pane).unwrap();
    let all = repos::changes(&groups, &|_, _| None);
    let shown: Vec<_> = all
        .iter()
        .map(|g| {
            let files: Vec<_> = g.files.iter().map(|f| f.path.as_str()).collect();
            (g.repo.as_str(), g.base_name.as_str(), files)
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("web", "main", vec!["new.txt"]),
            ("api", "next", vec!["new.txt"])
        ]
    );
    let branch = ws.snapshot().panes[0].branch.clone().expect("a branch");
    let saved = format!("refs/nanosb/{}", branch.trim_start_matches("nanosb/"));
    let killer = ProtocolKiller::new(status.helper_socket.clone());
    let (_, teardown) = ws.kill_pane(pane, &killer).expect("kill");
    assert!(matches!(teardown, Teardown::Done { .. }), "{teardown:?}");
    for (repo, text) in [(&web, "web"), (&api, "api")] {
        assert_eq!(tgit(repo, &["show", &format!("{saved}:new.txt")]), text);
        assert_eq!(tgit(repo, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
        assert!(!repo.join("new.txt").exists());
    }
    let next = tgit(&api, &["rev-parse", "next"]);
    tgit(&api, &["merge-base", "--is-ancestor", &next, &saved]);

    // Made again on that branch, it goes on from what was saved.
    let again = NewAgentReq {
        name: Some(format!("{name}-b")),
        branch: Some(branch),
        ..req
    };
    let (name, pane) = recreate(&status, &ws, state.path(), &again);
    let _again = KillOnDrop {
        name: name.clone(),
        socket: status.helper_socket.clone(),
    };
    in_guest(
        &name,
        "cat web/new.txt api/new.txt api/next.txt && echo more >> api/new.txt && sync",
    );
    let (_, teardown) = ws.kill_pane(pane, &killer).expect("kill");
    assert!(matches!(teardown, Teardown::Done { .. }), "{teardown:?}");
    let text = tgit(&api, &["show", &format!("{saved}:new.txt")]);
    assert_eq!(text, "api\nmore");
}

/// Two folders from different places are beside each other, and are the user's own.
#[test]
#[ignore = "needs a nanosb-runtime (NANOSB_BINARY_PATH; macOS: codesigned), the runtime files and network"]
fn folders_from_different_places_are_worked_on_in_place() {
    use nanosb_desktop::sources::Sources;
    let status = helper();
    let state = tempfile::tempdir().unwrap();
    let root = nanosb_platform::path::simplify(&state.path().canonicalize().unwrap());
    let (docs, notes) = (root.join("one/docs"), root.join("two/notes"));
    for dir in [&docs, &notes] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("here.txt"), "here\n").unwrap();
    }
    let sources = Sources {
        folders: [&docs, &notes].map(|d| d.to_string_lossy().into()).to_vec(),
        ..Sources::default()
    };
    let name = format!("e2e-folders-{}", std::process::id());
    let ws = Workspace::default();
    let req = launch(sources, &name);
    let (name, pane) = create(&status, &ws, state.path(), &Mutex::default(), &req);
    let _guard = KillOnDrop {
        name: name.clone(),
        socket: status.helper_socket.clone(),
    };
    in_guest(
        &name,
        "cat docs/here.txt && echo docs > docs/new.txt && echo notes > notes/new.txt && sync",
    );
    for (dir, text) in [(&docs, "docs\n"), (&notes, "notes\n")] {
        assert_eq!(std::fs::read_to_string(dir.join("new.txt")).unwrap(), text);
    }
    let killer = ProtocolKiller::new(status.helper_socket.clone());
    ws.kill_pane(pane, &killer).expect("kill");
    assert!(docs.join("new.txt").exists() && notes.join("here.txt").exists());
}

/// A Folder sandbox in a Git worktree, and one in a folder without Git whose
/// earlier copies give a real diff.
#[test]
#[ignore = "needs a nanosb-runtime (NANOSB_BINARY_PATH; macOS: codesigned), the runtime files and network"]
fn folders_with_and_without_git() {
    use nanosb_desktop::file_view::FileContent;
    use nanosb_desktop::new_agent::ProjectMode;
    use nanosb_desktop::repos::{self, Group, RepoKind};
    let status = helper();
    let state = tempfile::tempdir().unwrap();
    let root = state.path().canonicalize().unwrap();
    let main = root.join("app");
    trepo(&main);
    let tree = root.join("app-feature");
    tgit(
        &main,
        &["worktree", "add", "-q", "-b", "feature", &for_git(&tree)],
    );
    let plain = root.join("notes");
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::write(plain.join("edit.txt"), "one\ntwo\nthree\n").unwrap();
    std::fs::write(plain.join("drop.txt"), "gone\n").unwrap();
    let client = nanosb_client::SandboxClient::connect(&status.helper_socket).unwrap();
    for (folder, kind) in [(&tree, RepoKind::Worktree), (&plain, RepoKind::Files)] {
        let ws = Workspace::default();
        let req = NewAgentReq {
            agent: "shell".into(),
            image: Some(hub("alpine:latest")),
            project: Some(folder.clone()),
            project_mode: ProjectMode::Folder,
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
        // The earlier copies are made beside the start.
        std::thread::sleep(Duration::from_secs(2));
        match kind {
            RepoKind::Worktree => {
                in_guest(&name, "echo more >> README && echo n > new.txt && sync")
            }
            _ => in_guest(
                &name,
                "printf 'one\\n2\\nthree\\n' > edit.txt && rm drop.txt && sync",
            ),
        }
        let groups = repos::groups(&ws, state.path(), pane).unwrap();
        let all = repos::changes(&groups, &|_, _| None);
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all[0].kind, kind);
        let rows: Vec<_> = all[0]
            .files
            .iter()
            .map(|f| (f.status.as_str(), f.path.as_str(), f.added, f.removed))
            .collect();
        match kind {
            RepoKind::Worktree => {
                assert_eq!(all[0].branch, "feature");
                assert_eq!(
                    rows,
                    [
                        ("M", "README", Some(1), Some(0)),
                        ("A", "new.txt", Some(1), Some(0))
                    ]
                );
            }
            _ => {
                // A folder without Git: the newest first, a deleted file
                // (no time) after (`branch_changes::capped_newest`).
                assert_eq!(
                    rows,
                    [
                        ("M", "edit.txt", Some(1), Some(1)),
                        ("D", "drop.txt", Some(0), Some(1))
                    ]
                );
                let Ok(Group::Files(f)) = repos::group(&ws, state.path(), pane, "") else {
                    panic!("files")
                };
                let view = f.file_view("edit.txt", true).unwrap();
                let FileContent::Text { lines, .. } = view.content else {
                    panic!("{view:?}")
                };
                let got: Vec<String> = lines
                    .iter()
                    .map(|l| format!("{}{}", l.kind, l.text))
                    .collect();
                assert_eq!(got, [" one", "-two", "+2", " three"]);
            }
        }
        let ops = ProtocolOps {
            client: &client,
            forced: std::cell::Cell::new(false),
            discard: false,
        };
        remove::stop_and_remove(&ops, &name, remove::STOP_WAIT, &mut || Ok(())).expect("remove");
    }
}

/// The editor drawer's Save check against a real guest: a Folder sandbox's
/// file the agent changed after it was opened is a `Conflict` and keeps the
/// agent's line; Overwrite then saves the user's text. A sandbox with no
/// project, on an Alpine (BusyBox) and a Debian (GNU) image: the same through
/// the guest's save script, which writes the guest's own file.
#[test]
#[ignore = "needs a nanosb-runtime (NANOSB_BINARY_PATH; macOS: codesigned), the runtime files and network"]
fn an_edit_the_agent_raced_is_not_lost() {
    use nanosb_desktop::edit_file;
    use nanosb_desktop::error::ApiErrorCode;
    use nanosb_desktop::guest_files;
    use nanosb_desktop::new_agent::ProjectMode;
    use nanosb_desktop::repos;
    let status = helper();
    let client = nanosb_client::SandboxClient::connect(&status.helper_socket).unwrap();
    let mine = "first\nmine\n";

    // A Folder sandbox: the file is the host's, the guest shares it.
    let state = tempfile::tempdir().unwrap();
    let folder = state.path().canonicalize().unwrap().join("notes");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("notes.md"), "first\n").unwrap();
    let ws = Workspace::default();
    let req = NewAgentReq {
        agent: "shell".into(),
        image: Some(hub("alpine:latest")),
        project: Some(folder.clone()),
        project_mode: ProjectMode::Folder,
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
    let group = repos::group(&ws, state.path(), pane, "").expect("the folder's group");
    let open = edit_file::open_in(&group, "notes.md", None).expect("open");
    assert!(open.editable, "{open:?}");
    assert_eq!(open.text.as_deref(), Some("first\n"));
    in_guest(&name, "echo agent >> notes.md && sync");
    let raced = edit_file::save_in(&group, "notes.md", mine, Some(&open.sha256))
        .expect_err("the agent changed it");
    assert_eq!(raced.code, ApiErrorCode::Conflict, "{raced:?}");
    assert!(raced.message.contains(edit_file::CHANGED), "{raced:?}");
    assert_eq!(
        std::fs::read_to_string(folder.join("notes.md")).unwrap(),
        "first\nagent\n",
        "nothing replaced"
    );
    let forced = edit_file::save_in(&group, "notes.md", mine, None).expect("overwrite");
    assert_eq!(
        std::fs::read_to_string(folder.join("notes.md")).unwrap(),
        mine
    );
    let seen = run_and_expect(
        &name,
        shell_command(),
        Some("cat notes.md; echo done-$((6*7))"),
        "guest",
        |s| s.contains("done-42"),
    );
    assert!(seen.contains("mine"), "the guest sees the save: {seen}");
    // Saved again from the new hash: no conflict, no temp file left.
    edit_file::save_in(
        &group,
        "notes.md",
        "first\nmine\nmore\n",
        Some(&forced.sha256),
    )
    .expect("save after overwrite");
    let left: Vec<_> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, ["notes.md"], "{left:?}");
    let ops = ProtocolOps {
        client: &client,
        forced: std::cell::Cell::new(false),
        discard: false,
    };
    remove::stop_and_remove(&ops, &name, remove::STOP_WAIT, &mut || Ok(())).expect("remove");

    // No project: the file is the guest's, saved by its own script.
    for image in ["alpine:latest", "debian:12-slim"] {
        let state = tempfile::tempdir().unwrap();
        let ws = Workspace::default();
        let req = NewAgentReq {
            agent: "shell".into(),
            image: Some(hub(image)),
            cpus: Some(1),
            memory_mb: Some(512),
            timeout_secs: Some(900),
            ..NewAgentReq::default()
        };
        let (name, _pane) = create(&status, &ws, state.path(), &Mutex::default(), &req);
        let _guard = KillOnDrop {
            name: name.clone(),
            socket: status.helper_socket.clone(),
        };
        let shell = run_and_expect(
            &name,
            shell_command(),
            Some("readlink -f /bin/sh; echo done-$((6*7))"),
            "guest",
            |s| s.contains("done-42"),
        );
        eprintln!("{image}: /bin/sh is {}", shell.trim());
        // The save's script runs under each image's own /bin/sh: BusyBox on
        // Alpine, dash on Debian (the echoed command names neither).
        let want = match image {
            "alpine:latest" => "/bin/busybox",
            _ => "bin/dash",
        };
        assert!(
            shell.lines().any(|l| l.trim().ends_with(want)),
            "{image}: /bin/sh is not {want}: {shell}"
        );
        in_guest(
            &name,
            "cd ~ && mkdir -p todo && printf 'first\\n' > todo/notes.md && chmod 600 todo/notes.md && sync",
        );
        guest_files::list(&client, &name).expect("listing");
        let (size, bytes) =
            guest_files::read_whole(&client, &name, "todo/notes.md", 1 << 20).expect("read");
        let open = edit_file::opened("todo/notes.md", bytes.as_deref(), size, None, None);
        assert!(open.editable, "{image}: {open:?}");
        in_guest(&name, "cd ~ && echo agent >> todo/notes.md && sync");
        let raced = guest_files::write(&client, &name, "todo/notes.md", mine, Some(&open.sha256))
            .expect_err("the agent changed it");
        assert_eq!(raced.code, ApiErrorCode::Conflict, "{image}: {raced:?}");
        assert!(
            raced.message.contains(edit_file::CHANGED),
            "{image}: {raced:?}"
        );
        let (_, now) = guest_files::read_whole(&client, &name, "todo/notes.md", 1 << 20).unwrap();
        assert_eq!(now.as_deref(), Some(&b"first\nagent\n"[..]), "{image}");
        let sha =
            guest_files::write(&client, &name, "todo/notes.md", mine, None).expect("overwrite");
        let (_, now) = guest_files::read_whole(&client, &name, "todo/notes.md", 1 << 20).unwrap();
        assert_eq!(now.as_deref(), Some(mine.as_bytes()), "{image}");
        assert_eq!(
            sha,
            nanosb_desktop::skill_store::sha256_hex(mine.as_bytes()),
            "{image}"
        );
        // The guest's hash is the host's: a save from it is no conflict.
        let more = "first\nmine\nmore\n";
        guest_files::write(&client, &name, "todo/notes.md", more, Some(&sha))
            .expect("save after overwrite");
        let after = run_and_expect(
            &name,
            shell_command(),
            Some("cd ~/todo && stat -c %a notes.md && ls -A && cat notes.md; echo done-$((6*7))"),
            "guest",
            |s| s.contains("done-42"),
        );
        eprintln!("{image}: after the saves: {after}");
        assert!(after.contains("600"), "{image}: the mode is kept: {after}");
        assert!(!after.contains(edit_file::SAVE_PREFIX), "{image}: {after}");
        assert!(after.contains("more"), "{image}: {after}");
        let ops = ProtocolOps {
            client: &client,
            forced: std::cell::Cell::new(false),
            discard: false,
        };
        remove::stop_and_remove(&ops, &name, remove::STOP_WAIT, &mut || Ok(())).expect("remove");
    }
}
