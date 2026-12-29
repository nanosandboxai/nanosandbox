//! Main event loop for the TUI.

use std::collections::HashMap;
use std::io::{self, BufRead, IsTerminal};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ratatui::crossterm::cursor::SetCursorStyle;
use ratatui::crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event as CrosstermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton,
    MouseEvent, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::prelude::CrosstermBackend;
use ratatui::Terminal;
use tokio::sync::{mpsc, Mutex};

use sandbox::session::EnvFrom;
use sandbox::Sandbox;
use sandbox::{AgentSandboxConfig, SandboxConfig};

use crate::agent_env::resolve_goose_env;

use crate::gitcmd::{At, CloneGit, UserRepo, NO_SUBMODULES};

use super::app::{
    AgentPanel, App, ChatMessage, InputFocus, Kill, MessageRole, MouseSelection, PanelMode,
    PanelStart, PanelUndo, SidebarFilesTab, StartEnd, SubmitResult, SYSTEM_POPUP_TICKS_DEFAULT,
};
use super::commands::{self, Command};
use super::event::{spawn_terminal_event_reader, AppEvent};
use super::frame_pacer::{Draw, FramePacer};
use super::renderer;

/// Maximum consecutive automatic reconnect attempts after transient console
/// read errors before a panel is treated as genuinely disconnected.
pub(crate) const MAX_RECONNECT_ATTEMPTS: u8 = 3;
/// Delay between automatic reconnect attempts (simple fixed backoff).
const RECONNECT_BACKOFF_MS: u64 = 300;

/// How long the initial attach keeps retrying (previously 90 attempts at 1 s).
const ATTACH_BUDGET: Duration = Duration::from_secs(90);

/// Stderr redirection while the TUI owns the terminal.
///
/// Native libraries (libkrun, gvproxy) write straight to stderr, bypassing
/// Rust's logging, which corrupts the ratatui alternate screen. stderr points
/// at the null device while the TUI is active (`nanosb_platform::stdio`).
mod stderr_redirect {
    use nanosb_platform::stdio;

    pub type SavedStderr = Option<stdio::SavedStderr>;

    pub fn save_and_redirect() -> SavedStderr {
        stdio::silence_stderr_saving().ok()
    }

    pub fn restore(saved: SavedStderr) {
        if let Some(saved) = saved {
            let _ = stdio::restore_stderr(saved);
        }
    }

    pub fn redirect_to_null() {
        let _ = stdio::silence_stderr();
    }

    pub fn restore_and_close(saved: SavedStderr) {
        if let Some(saved) = saved {
            let _ = stdio::restore_and_close_stderr(saved);
        }
    }
}

/// Puts the terminal and stderr back when the TUI exits early with an error.
struct TerminalGuard {
    saved_stderr: stderr_redirect::SavedStderr,
    armed: bool,
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            SetCursorStyle::DefaultUserShape,
            DisableBracketedPaste,
            DisableMouseCapture,
            LeaveAlternateScreen
        );
        stderr_redirect::restore(self.saved_stderr);
    }
}

/// Run the TUI application.
///
/// This enables raw mode, enters the alternate screen, and runs the main
/// event loop. On exit (or error) it restores the terminal.
#[derive(Debug, Clone)]
pub enum SessionStartMode {
    Fresh,
    ResumeLatest,
    ResumeById(String),
}

/// The saved session `id` of `project`, as this home's: one that v0.3.0 left in
/// another is copied ([`sandbox::session::Session::import`]). With what the user has to
/// know of that.
fn taken_over(
    project: &std::path::Path,
    id: &str,
) -> anyhow::Result<(sandbox::session::Session, Option<String>)> {
    use sandbox::session::Session;
    // (Not of a sandbox that still runs: a resume joins it, where it works.)
    let clone = |p: &sandbox::session::SessionPanel| {
        let clone = p.clone_path.clone();
        clone.filter(|_| !goes_on(&p.config.sandbox.name))
    };
    let clones = |s: &Session| -> Vec<_> { s.panels.iter().map(clone).collect() };
    let was = Session::load_by_id(project, id);
    let in_use = &nanosb_host::clone_ops::written_to;
    let session = Session::import(project, id, in_use)
        .map_err(|why| anyhow::anyhow!("The session {id} was not resumed: {why}."))?;
    let was = was.map_or(Vec::new(), |was| clones(&was));
    let now = clones(&session);
    let copied = was.iter().zip(&now).filter(|(was, now)| was != now);
    let copied: Vec<_> = copied
        .filter_map(|(was, now)| Some((was.clone()?, now.clone()?)))
        .collect();
    Ok((session, in_a_copy_message(&copied)))
}

/// For the clones `copied` (from, to) of a session that was taken over.
pub(crate) fn in_a_copy_message(
    copied: &[(std::path::PathBuf, std::path::PathBuf)],
) -> Option<String> {
    let line = |(from, to): &(std::path::PathBuf, std::path::PathBuf)| {
        format!("  {}\n    now {}", from.display(), to.display())
    };
    let lines: Vec<_> = copied.iter().map(line).collect();
    (!copied.is_empty()).then(|| {
        format!(
            "This session goes on in a copy. nanosb v0.3.0 left it and its project clones in ~/.nanosandbox, which this NANOSB_HOME only reads:\n{}\nThe originals stay as they are, and get nothing of what is done here.",
            lines.join("\n")
        )
    })
}

/// Result of processing a single [`AppEvent`] in the headless event core.
pub enum EventOutcome {
    /// Keep looping.
    Continue,
    /// The application should exit.
    Quit,
    /// A TUI tool must be launched with the terminal suspended. The caller
    /// (which owns the real terminal) performs the suspend/run/resume.
    RunTuiTool {
        /// Binary name of the tool to launch.
        binary: String,
        /// Path to the clone directory to open.
        path: std::path::PathBuf,
    },
}

/// RAII guard that signals the dedicated metrics poller thread to exit when
/// dropped, so the thread never outlives the TUI (including early returns).
struct MetricsShutdownGuard(Arc<AtomicBool>);

impl Drop for MetricsShutdownGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub async fn run_tui(
    project_path: Option<std::path::PathBuf>,
    sandbox_configs: Vec<(String, sandbox::AgentSandboxConfig)>,
    session_start: SessionStartMode,
    runtime_env_pool: HashMap<String, String>,
) -> anyhow::Result<()> {
    // Check if we're running in a real terminal.
    if !io::stdout().is_terminal() {
        anyhow::bail!(
            "nanosb requires an interactive terminal to run.\n\
             Use 'nanosb <command>' for non-interactive usage (e.g., nanosb doctor, nanosb run)."
        );
    }

    // Install a silent logger early so that the libkrun FFI's
    // `env_logger::try_init_from_env()` call (inside Sandbox::create) finds
    // a logger already present and skips installing one that writes to stderr.
    // Without this, tracing INFO logs corrupt the ratatui alternate screen.
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("off"))
        .try_init();

    // The same checks as `nanosb doctor` and the desktop's startup screen
    // (`nanosb_host::doctor::cli_checks`), before the alternate screen.
    println!("\nChecking runtime prerequisites...\n");
    // Windows: the runtime's own checks with their fixes (`crate::doctor`).
    let checks = crate::doctor::cli_checks().await;
    let (lines, ok) = prelaunch_report(&checks);
    for line in &lines {
        println!("{line}");
    }
    if !ok {
        anyhow::bail!("Runtime prerequisites not met.");
    }

    println!();
    // Brief pause so the user can see the results
    tokio::time::sleep(Duration::from_millis(800)).await;

    // Resolve startup behavior before entering the alternate screen.
    let (resume_session_data, resumed_session_id) = if let Some(ref pp) = project_path {
        match &session_start {
            SessionStartMode::Fresh => (None, None),
            SessionStartMode::ResumeLatest => {
                if let Some(entry) = sandbox::session::Session::list(pp).into_iter().next() {
                    let issues = entry.session.validate();
                    if issues.iter().any(|i| !i.recoverable) {
                        eprintln!("Latest session has unrecoverable issues. Starting fresh.");
                        for issue in issues {
                            eprintln!("  - {}", issue);
                        }
                        (None, None)
                    } else {
                        if !issues.is_empty() {
                            eprintln!("Resuming latest session with warnings:");
                            for issue in issues {
                                eprintln!("  - {}", issue);
                            }
                        } else {
                            eprintln!("Resuming latest session.");
                        }
                        (Some(taken_over(pp, &entry.id)?), Some(entry.id))
                    }
                } else {
                    eprintln!("No previous session found. Starting fresh.");
                    (None, None)
                }
            }
            SessionStartMode::ResumeById(session_id) => {
                if let Some(session) = sandbox::session::Session::load_by_id(pp, session_id) {
                    let issues = session.validate();
                    if issues.iter().any(|i| !i.recoverable) {
                        eprintln!(
                            "Session '{}' has unrecoverable issues. Starting fresh.",
                            session_id
                        );
                        for issue in issues {
                            eprintln!("  - {}", issue);
                        }
                        (None, None)
                    } else {
                        if !issues.is_empty() {
                            eprintln!("Resuming session '{}' with warnings:", session_id);
                            for issue in issues {
                                eprintln!("  - {}", issue);
                            }
                        } else {
                            eprintln!("Resuming session '{}'.", session_id);
                        }
                        (Some(taken_over(pp, session_id)?), Some(session_id.clone()))
                    }
                } else {
                    eprintln!(
                        "Session '{}' not found for this project. Starting fresh.",
                        session_id
                    );
                    let available: Vec<String> = sandbox::session::Session::list(pp)
                        .into_iter()
                        .map(|entry| entry.id)
                        .collect();
                    if !available.is_empty() {
                        eprintln!("Available session IDs: {}", available.join(", "));
                    }
                    (None, None)
                }
            }
        }
    } else {
        match session_start {
            SessionStartMode::Fresh => {}
            _ => eprintln!("No project path available; cannot resume session. Starting fresh."),
        }
        (None, None)
    };

    // Redirect stderr to /dev/null before entering the alternate screen.
    // Native C libraries (libkrun, gvproxy) write to stderr via fprintf()
    // which bypasses Rust's logging. Without this redirect those writes
    // corrupt the ratatui alternate screen or cause panics when the
    // terminal buffer fills up (EAGAIN / os error 35).
    let saved_stderr = stderr_redirect::save_and_redirect();
    // Restores the terminal and stderr if run_tui returns early with an
    // error; otherwise the error would go to the null device and the
    // terminal would stay in raw mode on the alternate screen.
    let mut terminal_guard = TerminalGuard {
        saved_stderr,
        armed: true,
    };

    // Set up terminal.
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste,
        SetCursorStyle::SteadyBar
    )?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    // Install a panic hook that restores the terminal before printing
    // the panic message. Without this, panics corrupt the alternate screen.
    let original_hook = std::panic::take_hook();
    let saved_stderr_for_hook = saved_stderr;
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            SetCursorStyle::DefaultUserShape,
            DisableBracketedPaste,
            DisableMouseCapture,
            LeaveAlternateScreen
        );
        // Restore stderr so the panic message is visible.
        stderr_redirect::restore(saved_stderr_for_hook);
        original_hook(info);
    }));

    // Create app state.
    let mut app = App::new();
    app.project_path = project_path.clone();
    app.runtime_env_pool = runtime_env_pool;
    app.host_capacity = Some(super::host_capacity::HostCapacity::detect());

    // Auto-register the current project in the project registry.
    if let Some(ref pp) = project_path {
        let mut registry = sandbox::ProjectRegistry::load();
        registry.register(pp);
    }

    // Create shared image manager so all sandboxes coordinate pulls
    // (prevents concurrent downloads of the same image layers).
    app.image_manager = sandbox::ImageManager::with_default_cache()
        .ok()
        .map(Arc::new);

    // Try to load agents registry from well-known locations.
    app.registry = load_agents_registry();

    // Create the event channel.
    let (tx, mut rx) = mpsc::unbounded_channel::<AppEvent>();

    // Spawn terminal event reader.
    spawn_terminal_event_reader(tx.clone());

    // Resolve agent definitions + skills from registry before launching.
    // An unknown skill is fatal: it would otherwise surface later as a
    // microVM timeout, so fail before any microVM is created.
    let resolved_configs = resolve_agent_configs(app.registry.as_ref(), sandbox_configs)?;

    // Either resume a previous session or start fresh sandboxes.
    if let Some(ref session) = resume_session_data {
        if let Err(e) = resume_session(&mut app, &session.0, &resolved_configs, &tx) {
            eprintln!("Warning: failed to resume session: {}", e);
        }
        if let Some(content) = session.1.clone() {
            let message = ChatMessage {
                role: MessageRole::System,
                content,
            };
            match app.system_messages.is_empty() {
                true => app.set_system_message_persistent(message),
                false => app.add_system_message(message),
            }
        }
    } else {
        // Auto-start sandboxes from config file.
        for (key, config) in resolved_configs {
            add_agent_from_config(&mut app, &key, config, &tx);
        }
    }

    // Spawn tick timer (every 250ms).
    {
        let tick_tx = tx.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(250));
            loop {
                interval.tick().await;
                if tick_tx.send(AppEvent::Tick).is_err() {
                    break;
                }
            }
        });
    }

    // Spawn the dedicated metrics poller on its own OS thread. It owns a
    // channel and loops on an interval, so socket polling never runs on the
    // async event loop nor on the shared Tokio blocking pool used by the
    // terminal reader. The thread is sequential, so polls never overlap.
    {
        let metrics_tx = tx.clone();
        let metrics_targets = app.metrics_targets.clone();
        let metrics_shutdown = app.metrics_shutdown.clone();
        std::thread::Builder::new()
            .name("metrics-poller".to_string())
            .spawn(move || {
                let interval = Duration::from_secs(2);
                loop {
                    // Sleep in small increments so shutdown is prompt.
                    let mut slept = Duration::ZERO;
                    while slept < interval {
                        if metrics_shutdown.load(Ordering::Relaxed) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                        slept += Duration::from_millis(100);
                    }
                    if metrics_shutdown.load(Ordering::Relaxed) {
                        return;
                    }
                    let targets = metrics_targets.lock().unwrap().clone();
                    if targets.is_empty() {
                        continue;
                    }
                    let mut samples = Vec::new();
                    for (name, limit) in targets {
                        let Ok(client) = nanosb_client::SandboxClient::for_sandbox(&name) else {
                            continue;
                        };
                        let Ok(m) = client.sandbox(&name).metrics() else {
                            continue;
                        };
                        samples.push((
                            name,
                            super::app::SandboxMetrics {
                                cpu_percent: m.cpu_share(),
                                memory_used_bytes: m
                                    .guest_memory_used_bytes
                                    .unwrap_or(m.memory_used_bytes),
                                memory_limit_bytes: limit,
                                disk_used_bytes: m.disk_used_bytes,
                            },
                        ));
                    }
                    if metrics_shutdown.load(Ordering::Relaxed) {
                        return;
                    }
                    if metrics_tx
                        .send(AppEvent::MetricsUpdated { samples })
                        .is_err()
                    {
                        return;
                    }
                }
            })
            .expect("failed to spawn metrics poller thread");
    }
    let _metrics_shutdown_guard = MetricsShutdownGuard(app.metrics_shutdown.clone());

    // Initial render.
    terminal.draw(|frame| renderer::render(frame, &mut app))?;

    // Main event loop: event-driven, paced redraws (see `drive`).
    let mut pacer = FramePacer::default();
    loop {
        match drive(&mut terminal, &mut app, &mut rx, &tx, &mut pacer).await? {
            DriveExit::Quit | DriveExit::ChannelClosed => break,
            DriveExit::RunTuiTool { binary, path } => {
                // Suspend TUI: leave alternate screen, disable raw mode
                let _ = disable_raw_mode();
                let _ = execute!(
                    terminal.backend_mut(),
                    SetCursorStyle::DefaultUserShape,
                    DisableMouseCapture,
                    LeaveAlternateScreen
                );

                // Restore stderr so the tool can use it
                stderr_redirect::restore(saved_stderr);

                // Build tool-specific arguments
                let path_str = path.to_string_lossy().to_string();
                let mut cmd = std::process::Command::new(&binary);
                match binary.as_str() {
                    "gitui" => {
                        cmd.args(["-d", &path_str]);
                    }
                    "lazygit" => {
                        cmd.args(["-p", &path_str]);
                    }
                    "tig" => {
                        cmd.current_dir(&path);
                    }
                    _ => {
                        cmd.arg(&path);
                    }
                };
                // Block until tool exits
                let _ = cmd.status();

                // Redirect stderr back to /dev/null
                stderr_redirect::redirect_to_null();

                // Resume TUI: enter alternate screen, enable raw mode
                let _ = enable_raw_mode();
                let _ = execute!(
                    terminal.backend_mut(),
                    EnterAlternateScreen,
                    EnableMouseCapture,
                    EnableBracketedPaste,
                    SetCursorStyle::SteadyBar
                );
                terminal.clear()?;
                app.needs_render = true;
            }
        }
    }

    // Restore terminal before cleanup so the user sees progress messages.
    terminal_guard.armed = false;
    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        SetCursorStyle::DefaultUserShape,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen
    )?;
    terminal.show_cursor()?;

    // Restore stderr so cleanup log messages are visible.
    stderr_redirect::restore_and_close(saved_stderr);

    shut_down(&mut app, &mut rx, resumed_session_id.as_deref()).await;

    // Exit immediately: a parked blocking reader (exec-PTY SSE / terminal event
    // thread) cannot be cancelled, so the tokio runtime drop would otherwise keep
    // the process alive. Exiting explicitly makes /quit and /destroy immediate.
    std::process::exit(0);
}

/// How long a `/discard` in a guest is waited for: before its sandbox is stopped, and for
/// the host to begin once it is.
const DISCARD_WAIT: std::time::Duration = match cfg!(test) {
    true => std::time::Duration::from_secs(1),
    false => std::time::Duration::from_secs(30),
};

/// Wait for the `/discard`s that were begun and say what they came to: for those in a
/// guest up to [`DISCARD_WAIT`], for those by the host to their end. Those that go on stay
/// in the list.
async fn discards_end(app: &mut App) {
    let until = tokio::time::Instant::now() + DISCARD_WAIT;
    for mut discard in std::mem::take(&mut app.discards) {
        // (What one said that had ended is on the screen.)
        if discard.task.is_finished() {
            continue;
        }
        eprintln!("Waiting for /discard to end...");
        let ended = loop {
            let look = std::time::Duration::from_millis(100);
            let by_host = || discard.by_host.load(std::sync::atomic::Ordering::SeqCst);
            match tokio::time::timeout(look, &mut discard.task).await {
                Ok(ended) => break Some(ended),
                Err(_) if tokio::time::Instant::now() >= until && !by_host() => break None,
                Err(_) => {}
            }
        };
        match ended {
            Some(Ok(Ok(said) | Err(said))) => eprintln!("{said}"),
            Some(Err(e)) => eprintln!("Discard failed: {e}"),
            None => app.discards.push(discard),
        }
    }
}

/// What `/quit` and `/destroy` do once the event loop ended: stop every
/// sandbox, then keep the clones and save the session (`/quit` with a project),
/// or tear the clones down.
pub(crate) async fn shut_down(
    app: &mut App,
    rx: &mut mpsc::UnboundedReceiver<AppEvent>,
    resumed_session_id: Option<&str>,
) {
    // Saves that run in the background end here; this one does it again.
    for clone in app.saving.values() {
        sandbox::clone_worker::stop_saving(clone);
    }
    for (_, backup) in app.backups.drain() {
        backup.stop.stop();
        let _ = backup.task.await;
    }
    for discard in &app.discards {
        let stop = &discard.stop;
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    // One in the guest has to end before its sandbox does.
    discards_end(app).await;
    // A start that waits for such a save ends with it.
    for start in app.starts.values() {
        if let Some(backup) = &start.backup {
            backup.stop();
        }
    }

    // The starts under way: nobody else would stop what they make.
    let mut undone: Vec<_> = app.undoing.take().into_iter().collect();
    undone.extend(
        app.starts
            .drain()
            .map(|(id, start)| begin_undo(id, start, None)),
    );
    if !undone.is_empty() {
        eprintln!("Stopping {} start(s) under way...", undone.len());
        let until = tokio::time::Instant::now() + UNDO_WAIT;
        for undo in undone {
            let (panel_id, name) = (undo.panel_id, undo.sandbox);
            let why = match tokio::time::timeout_at(until, undo.task).await {
                Ok(Ok(Ok(()))) => continue,
                Ok(Ok(Err(why))) => why,
                Ok(Err(e)) => e.to_string(),
                Err(_) => format!("'{name}' was still being prepared"),
            };
            eprintln!("{why}. `nanosb ps -a` and `nanosb cleanup --dry-run` show what is left.");
            // Tried again below, and its clone is kept if that fails too.
            if let Some(idx) = app.panel_index_by_id(panel_id) {
                app.panels[idx].set_supervisor(name);
            }
        }
        // One that was ready before it could be given up: its panel's now.
        while let Ok(event) = rx.try_recv() {
            let AppEvent::SupervisorReady {
                panel_id,
                name,
                project_mount,
                joined,
                ..
            } = event
            else {
                continue;
            };
            if let Some(idx) = app.panel_index_by_id(panel_id) {
                let panel = &mut app.panels[idx];
                panel.set_supervisor(name);
                if project_mount.is_some() {
                    panel.project_mount = project_mount;
                    panel.made_elsewhere = joined;
                }
            }
        }
    }

    // Suspend when: project is mounted AND /quit (not /destroy). Else fully teardown.
    let should_suspend = app.project_path.is_some() && !app.destroy_on_quit;
    if should_suspend {
        for why in note_home_conversations(app) {
            eprintln!("{why}");
        }
    }

    // Stop the supervisor-backed sandboxes first: their agents write to the
    // clones until then. (/quit used to leave the supervisor, its VM and
    // gvproxy running.) The session is saved below, so `nanosb -r` can redeploy.
    let supervisor_names: Vec<String> = app
        .panels
        .iter()
        .filter_map(|p| p.supervisor_name().map(str::to_string))
        .collect();
    let mut still_running = std::collections::HashSet::new();
    if !supervisor_names.is_empty() {
        // (The user was asked, but for Ctrl+C while a panel is being killed.)
        for name in supervisor_names
            .iter()
            .filter(|n| ends_with_run(n).is_some())
        {
            eprintln!("{}", nanosb_host::agent::ended_with_run(name));
        }
        eprintln!("Stopping {} sandbox(es)...", supervisor_names.len());
        let handles: Vec<_> = supervisor_names
            .into_iter()
            .map(|name| {
                std::thread::spawn(move || {
                    let why = kill_and_wait(&name, DOWN_WAIT).err();
                    (name, why)
                })
            })
            .collect();
        for (name, why) in handles.into_iter().filter_map(|h| h.join().ok()) {
            if let Some(why) = why {
                eprintln!("{why}");
                still_running.insert(name);
            }
        }
        if still_running.is_empty() {
            eprintln!("All sandboxes stopped.");
        }
    }
    // One whose guest was cut short is brought to its end by the host now, before the
    // clones are saved. (Its sandbox may go on: it could not be stopped, or its panel was
    // closed.)
    discards_end(app).await;
    if !app.discards.is_empty() {
        eprintln!(
            "A /discard did not end: that clone may be reset in part. Try it again in the next session."
        );
    }

    if should_suspend {
        // Suspend session: auto-commit + sync but keep clones alive.
        eprintln!("Suspending session...");
        for panel in &mut app.panels {
            if panel.made_elsewhere {
                continue;
            }
            if let Some(ref mut pm) = panel.project_mount {
                if let Err(e) = pm.suspend() {
                    eprintln!("{}: its work is only in its clone: {e}", panel.agent_name);
                }
            }
        }

        for left in left_on_disks(app) {
            eprintln!("{left}");
        }

        // Save session state for later resume.
        let mut saved = None;
        if let Some(ref project_path) = app.project_path {
            let sandbox_yml_content = sandbox::find_sandbox_file(project_path)
                .and_then(|p| std::fs::read_to_string(p).ok())
                .unwrap_or_default();

            match build_session_from_app(app, project_path, &sandbox_yml_content) {
                Ok(session) => match session.save_with_id(resumed_session_id) {
                    Ok(session_id) => {
                        eprintln!(
                            "Session saved (id: {}). Use `nanosb -r` to resume latest or `nanosb --session {}`.",
                            session_id,
                            nanosb_platform::shell::word_or(&session_id, "id")
                        );
                        saved = Some(session_id);
                    }
                    Err(e) => {
                        eprintln!("Warning: failed to save session: {}", e);
                    }
                },
                Err(e) => {
                    eprintln!("Warning: failed to build session state: {}", e);
                }
            }
        }
        for panel in &app.panels {
            if let Some(left) = left_elsewhere(panel, saved.as_deref()) {
                eprintln!("{left}");
            }
        }
    } else {
        // Full teardown: auto-commit + sync + remove clones.
        for panel in &mut app.panels {
            if let Some(left) = left_elsewhere(panel, None) {
                eprintln!("{left}");
                panel.project_mount = None;
                continue;
            }
            let name = panel.sandbox_name().map(str::to_string);
            let runs = name.as_ref().is_some_and(|n| still_running.contains(n));
            if let Some(mut pm) = panel.project_mount.take() {
                if runs {
                    if let Some(clone) = &pm.worktree_base {
                        eprintln!(
                            "{}: its clone was kept at {} because the sandbox still runs. Run `nanosb cleanup` once it stopped.",
                            panel.agent_name,
                            clone.display()
                        );
                    }
                    continue;
                }
                if let Some(note) = teardown_note(name.as_deref(), &mut pm) {
                    eprintln!("{}: {}", panel.agent_name, note);
                }
            }
        }

        // Delete session file if /destroy was used.
        if app.destroy_on_quit {
            if let Some(ref project_path) = app.project_path {
                let _ = sandbox::session::Session::delete(project_path, true);
                eprintln!("Session destroyed.");
                let left = sandbox::session::Session::list(project_path).len();
                if let Some(home) = sandbox::project::other_home().filter(|_| left > 0) {
                    eprintln!(
                        "{left} session(s) of this project that nanosb v0.3.0 left in {} stay there: /destroy without NANOSB_HOME removes them.",
                        home.display()
                    );
                }
            }
        }
    }

    // Stop/destroy all sandbox VMs.
    let sandbox_count = app.panels.iter().filter(|p| p.sandbox().is_some()).count();
    if sandbox_count > 0 {
        eprintln!("Shutting down {} sandbox(es)...", sandbox_count);

        let mut handles = Vec::new();
        for panel in &mut app.panels {
            if let Some(sb_arc) = panel.take_sandbox() {
                handles.push(tokio::spawn(async move {
                    match Arc::try_unwrap(sb_arc) {
                        Ok(mutex) => {
                            let sandbox = mutex.into_inner();
                            let _ = sandbox.destroy().await;
                        }
                        Err(arc) => {
                            let mut sb = arc.lock().await;
                            let _ = sb.stop().await;
                        }
                    }
                }));
            }
        }

        // Wait for all sandbox cleanups to complete (with a short cap).
        let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_secs(3);
        for handle in handles {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let _ = tokio::time::timeout(remaining, handle).await;
        }

        eprintln!("All sandboxes stopped.");
    }
}

/// Why [`drive`] returned control to its caller.
#[derive(Debug)]
pub enum DriveExit {
    /// The user quit.
    Quit,
    /// A TUI tool must run with the terminal suspended; the caller suspends,
    /// runs it, resumes, and calls [`drive`] again.
    RunTuiTool {
        binary: String,
        path: std::path::PathBuf,
    },
    /// Every event sender was dropped.
    ChannelClosed,
}

/// Most events handled before a frame is drawn, so a long burst of terminal
/// output cannot starve drawing (or key handling) indefinitely.
pub const MAX_EVENTS_PER_FRAME: usize = 512;

/// The TUI main loop: handle events and draw paced frames (TTY-2 #290).
///
/// After each event it drains everything already queued (up to
/// [`MAX_EVENTS_PER_FRAME`]) and then draws at most once per
/// [`FramePacer`] interval. A change that lands inside the interval is drawn
/// when the interval ends, even if no further event arrives, so the last
/// chunk of an output burst is never left undrawn.
///
/// Generic over the backend so tests run the real loop on `TestBackend`.
pub async fn drive<B: ratatui::backend::Backend>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    rx: &mut mpsc::UnboundedReceiver<AppEvent>,
    tx: &mpsc::UnboundedSender<AppEvent>,
    pacer: &mut FramePacer,
) -> io::Result<DriveExit> {
    loop {
        let event = match pacer.decide(tokio::time::Instant::now(), app.needs_render) {
            Draw::Now => {
                draw_frame(terminal, app, pacer)?;
                continue;
            }
            Draw::At(due) => {
                tokio::select! {
                    ev = rx.recv() => ev,
                    _ = tokio::time::sleep_until(due) => {
                        draw_frame(terminal, app, pacer)?;
                        continue;
                    }
                }
            }
            Draw::Idle => rx.recv().await,
        };
        let Some(event) = event else {
            return Ok(DriveExit::ChannelClosed);
        };
        let mut outcome = handle_event(app, event, tx).await;
        let mut handled = 1;
        while matches!(outcome, EventOutcome::Continue)
            && !app.should_quit
            && handled < MAX_EVENTS_PER_FRAME
        {
            let Ok(event) = rx.try_recv() else { break };
            outcome = handle_event(app, event, tx).await;
            handled += 1;
        }
        match outcome {
            EventOutcome::Quit => return Ok(DriveExit::Quit),
            EventOutcome::RunTuiTool { binary, path } => {
                return Ok(DriveExit::RunTuiTool { binary, path })
            }
            EventOutcome::Continue => {}
        }
        if app.should_quit {
            return Ok(DriveExit::Quit);
        }
        if pacer.decide(tokio::time::Instant::now(), app.needs_render) == Draw::Now {
            draw_frame(terminal, app, pacer)?;
        }
    }
}

/// Scan dirty panels for auth URLs, draw one frame, and record it.
fn draw_frame<B: ratatui::backend::Backend>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    pacer: &mut FramePacer,
) -> io::Result<()> {
    scan_dirty_panel_urls(app, std::time::Instant::now());
    terminal
        .draw(|frame| renderer::render(frame, app))
        .map_err(|e| io::Error::other(e.to_string()))?;
    app.needs_render = false;
    pacer.drew(tokio::time::Instant::now());
    Ok(())
}

/// Queue auth URLs visible on the screen of every panel that received output
/// since its last scan. Runs once per frame (and on Tick) instead of once per
/// output chunk, so an output burst costs one full-screen scan, not hundreds.
pub fn scan_dirty_panel_urls(app: &mut App, now: std::time::Instant) {
    for panel in app.panels.iter_mut() {
        if !std::mem::take(&mut panel.url_scan_dirty) {
            continue;
        }
        let Some(ref term) = panel.terminal else {
            continue;
        };
        // Extract URLs from the parsed vt100 screen, then validate the
        // hostname. TUI apps (ink.js) re-render the screen, sometimes
        // garbling text — host validation rejects those broken URLs. The
        // first clean read is buffered for 2s (keeping the longest per
        // host+path), then opened once on Tick.
        let urls = super::terminal::extract_urls_from_screen(term.screen());
        for url in urls {
            if !super::terminal::is_auth_url(&url) {
                continue;
            }
            // OAuth authorize URLs always have query parameters
            // (?client_id=...). Truncated URLs from partial screen renders
            // won't have reached the '?' yet — skip them. Device-code URLs are
            // only complete when their code query param has arrived (see
            // device_code_url_is_complete).
            if !url.contains('?') && !super::terminal::device_code_url_is_complete(&url) {
                continue;
            }
            let key = super::terminal::url_dedup_key(&url);
            if panel.opened_urls.contains(&key) {
                continue;
            }
            // Keep the longest valid URL seen for each dedup key. Reset the
            // debounce timer when the URL grows so we wait for the screen to
            // stabilise after a re-render.
            panel
                .pending_urls
                .entry(key)
                .and_modify(|(existing_url, ts)| {
                    if url.len() > existing_url.len() {
                        *existing_url = url.clone();
                        *ts = now;
                    }
                })
                .or_insert((url, now));
        }
    }
}

/// How long a sign-in page must have stood on the screen unchanged.
const SIGN_IN_DEBOUNCE: Duration = Duration::from_secs(2);

/// The most sign-in pages (and callback ports with them) that are opened by
/// themselves for one panel within [`SIGN_IN_WINDOW`]: what it shows decides them.
pub(crate) const MAX_SIGN_INS: usize = 5;
pub(crate) const SIGN_IN_WINDOW: Duration = Duration::from_secs(600);

/// The sign-in pages of `panel` to open now, each once for a run of its
/// terminal, and the last of those past [`MAX_SIGN_INS`], which the user is told.
pub(crate) fn due_sign_ins(
    panel: &mut AgentPanel,
    now: std::time::Instant,
) -> (Vec<String>, Option<String>) {
    let mut due = Vec::new();
    panel.pending_urls.retain(|key, (url, seen)| {
        let ready = now.duration_since(*seen) >= SIGN_IN_DEBOUNCE;
        if ready {
            due.push((key.clone(), url.clone()));
        }
        !ready
    });
    panel
        .sign_ins
        .retain(|at| now.duration_since(*at) < SIGN_IN_WINDOW);
    let (mut open, mut refused) = (Vec::new(), None);
    for (key, url) in due {
        if panel.sign_ins.len() < MAX_SIGN_INS {
            panel.sign_ins.push(now);
            open.push(url);
        } else {
            refused = Some(url);
        }
        panel.opened_urls.insert(key);
    }
    (open, refused)
}

/// Tell of a sign-in page that was not opened as `panel` showed too many: only of
/// the last, with its address.
fn say_not_opened(app: &mut App, panel: &str, url: &str) {
    let what = format!("{panel} shows many sign-in pages, so this one was not opened.");
    app.system_messages
        .retain(|m| !m.content.starts_with(&what));
    app.add_system_message(ChatMessage {
        role: MessageRole::System,
        content: format!(
            "{what} If you are signing in, open it yourself, or /reconnect: pages are \
             opened again then.\n{url}"
        ),
    });
    app.system_message_ticks = None;
}

/// Process a single [`AppEvent`], mutating `app` and possibly spawning work
/// via `tx`. This is the headless event core: it performs NO terminal I/O.
/// The one terminal-coupled event ([`AppEvent::OpenTuiTool`]) is returned to
/// the caller as [`EventOutcome::RunTuiTool`] instead of being executed here.
pub async fn handle_event(
    app: &mut App,
    event: AppEvent,
    tx: &mpsc::UnboundedSender<AppEvent>,
) -> EventOutcome {
    let outcome = handle_event_inner(app, event, tx).await;
    surface_terminal_notes(app);
    outcome
}

/// A terminal panel shows the agent's PTY, never its chat history, so the
/// notes commands leave there (/exec, /logs, /disk, /env, /agent, /sync,
/// /copy, ...) would be lost: show them as a popup instead.
fn surface_terminal_notes(app: &mut App) {
    let mut notes: Vec<String> = Vec::new();
    for panel in app
        .panels
        .iter_mut()
        .filter(|p| p.mode == PanelMode::Terminal)
    {
        if !panel
            .chat_history
            .iter()
            .any(|m| m.role == MessageRole::System)
        {
            continue;
        }
        let (system, rest): (Vec<ChatMessage>, Vec<ChatMessage>) = panel
            .chat_history
            .drain(..)
            .partition(|m| m.role == MessageRole::System);
        panel.chat_history = rest;
        notes.extend(system.into_iter().map(|m| m.content));
    }
    if !notes.is_empty() {
        app.set_system_message(ChatMessage {
            role: MessageRole::System,
            content: notes.join("\n"),
        });
    }
}

async fn handle_event_inner(
    app: &mut App,
    event: AppEvent,
    tx: &mpsc::UnboundedSender<AppEvent>,
) -> EventOutcome {
    // Every event marks the UI dirty, terminal output included, so an echoed
    // keystroke is drawn on the next frame instead of waiting for a Tick. A
    // burst of output still costs one frame: the main loop (`drive`) drains
    // all queued events before drawing and paces frames with `FramePacer`.
    app.needs_render = true;
    if app.killing.is_some() {
        // It says so for as long as it takes.
        if let Some((_, ticks)) = app.status_message.as_mut() {
            *ticks = (*ticks).max(2);
        }
    }
    match event {
        AppEvent::Notice(content) => {
            app.set_status_message(content.clone());
            app.add_system_message(ChatMessage {
                role: MessageRole::System,
                content,
            });
        }
        AppEvent::StayingNotice(content) => {
            app.add_system_message(ChatMessage {
                role: MessageRole::System,
                content,
            });
            app.system_message_ticks = None;
        }
        AppEvent::KillLoses { panel_id, what } => {
            told_at_kill(app, panel_id, what, tx);
        }
        AppEvent::PanelText { panel_id, text } => match text {
            Ok(content) => {
                let message = ChatMessage {
                    role: MessageRole::System,
                    content,
                };
                match app.panels.iter_mut().find(|p| Some(p.panel_id) == panel_id) {
                    Some(panel) => panel.chat_history.push(message),
                    None => app.set_system_message(message),
                }
            }
            Err(why) => app.set_status_message(why),
        },
        AppEvent::PanelDown { panel_id, down } => {
            app.undoing.take_if(|u| u.panel_id == panel_id);
            finish_kill(app, panel_id, down, tx);
            next_kills(app, tx);
        }
        AppEvent::PanelSaved {
            panel_id,
            mount,
            saved,
        } => {
            app.saving.remove(&panel_id);
            saved_at_kill(app, panel_id, *mount, saved, tx);
            next_kills(app, tx);
        }
        // While a kill saves, Esc keeps the clone as it is: in the killed
        // panel or the global bar, never in another agent's panel.
        AppEvent::Terminal(CrosstermEvent::Key(key))
            if key.code == KeyCode::Esc
                && key.kind == KeyEventKind::Press
                && app.killing.as_ref().is_some_and(|k| {
                    let here = app.panels.get(app.focused_panel).map(|p| p.panel_id);
                    // (Not while Esc closes something else first: a
                    // popup or the suggestions of the bar.)
                    let first = (!app.system_messages.is_empty() && !app.panels.is_empty())
                        || app.autocomplete_active();
                    app.saving.contains_key(&k.panel_id)
                        && !first
                        && (app.input_focus != InputFocus::Panel || here == Some(k.panel_id))
                }) =>
        {
            keep_while_saving(app);
        }
        // It ends because it is being killed: no reconnect, no other report. Nor
        // when it is being started: that was the terminal of the run before.
        AppEvent::TerminalDisconnected { panel_id, .. }
        | AppEvent::ConsoleReadError { panel_id, .. }
            if app.killing.as_ref().is_some_and(|k| k.panel_id == panel_id)
                || app.starts.contains_key(&panel_id) => {}
        // Its sandbox ends because of `/stop`: its clone stays the panel's, for
        // `/restart` or `/kill`, whether it is down by now or not.
        AppEvent::TerminalDisconnected { panel_id, .. }
        | AppEvent::ConsoleReadError { panel_id, .. }
            if stop_asked(app, panel_id) =>
        {
            if let Some(panel) = app.panels.iter_mut().find(|p| p.panel_id == panel_id) {
                panel.terminal_handle = None;
                panel.reconnecting = false;
            }
        }
        // Typed while a panel is being killed: dropped, but Ctrl+C quits
        // (the quit waits for the sandboxes itself and saves what they left).
        AppEvent::Terminal(CrosstermEvent::Key(key)) if drops_keys(app) => {
            if key.code == KeyCode::Char('c')
                && key.modifiers.contains(KeyModifiers::CONTROL)
                && key.kind == KeyEventKind::Press
            {
                app.should_quit = true;
            }
        }
        AppEvent::Terminal(CrosstermEvent::Paste(_)) if drops_keys(app) => {}
        AppEvent::Terminal(crossterm_event) => {
            match crossterm_event {
                CrosstermEvent::Key(key) if key.kind == KeyEventKind::Press => {
                    // Ctrl+C with active selection → copy to clipboard
                    // instead of forwarding/clearing.
                    if key.code == KeyCode::Char('c')
                        && key.modifiers.contains(KeyModifiers::CONTROL)
                        && app
                            .mouse_selection
                            .as_ref()
                            .is_some_and(|s| !s.dragging && s.start != s.end)
                    {
                        if let Some(sel) = app.mouse_selection.as_ref() {
                            let (start, end) = sel.normalized();
                            if let Some(panel) = app.panels.get(sel.panel_idx) {
                                if let Some(ref term) = panel.terminal {
                                    let text = term
                                        .screen()
                                        .contents_between(start.0, start.1, end.0, end.1);
                                    if !text.is_empty() {
                                        let _ = copy_to_clipboard(&text);
                                        app.set_status_message(format!(
                                            "Copied {} chars to clipboard.",
                                            text.len()
                                        ));
                                    }
                                }
                            }
                        }
                        app.mouse_selection = None;
                    } else {
                        // Clear mouse selection on any other keypress.
                        app.mouse_selection = None;
                        handle_key_event(app, key, tx).await;
                    }
                }
                CrosstermEvent::Key(_) => {
                    // Ignore Release / Repeat events.
                }
                CrosstermEvent::Mouse(mouse) => {
                    handle_mouse_event(app, mouse);
                }
                CrosstermEvent::Paste(text) => {
                    tracing::info!(
                        text_len = text.len(),
                        focused_panel = app.focused_panel,
                        "Received terminal paste event"
                    );
                    handle_paste_event(app, text, tx);
                }
                CrosstermEvent::Resize(_cols, _rows) => {
                    // ratatui picks up new size on next draw();
                    // render_panel() detects the delta and propagates
                    // to vt100 parser + agent PTY.
                }
                CrosstermEvent::FocusGained => {}
                CrosstermEvent::FocusLost => {}
            }
        }
        AppEvent::SandboxCreating { panel_id, message } => {
            if let Some(panel_idx) = app.panel_index_by_id(panel_id) {
                if let Some(panel) = app.panels.get_mut(panel_idx) {
                    panel.loading_message = Some(message);
                }
            }
        }
        AppEvent::SupervisorReady {
            panel_id,
            name,
            short_id,
            project_mount,
            joined,
            exec_pty,
        } => {
            app.starts.remove(&panel_id);
            let Some(panel_idx) = app.panel_index_by_id(panel_id) else {
                return EventOutcome::Continue;
            };
            // Top-level files of a multi-repo project that were not copied
            // into the clone base (symlink, too large, …): the agent won't
            // see them. Each is named with its reason.
            if let Some(pm) = project_mount
                .as_ref()
                .filter(|pm| !pm.skipped_loose_items().is_empty())
            {
                app.add_system_message(ChatMessage {
                    role: MessageRole::System,
                    content: sandbox::project::skipped_loose_note(pm.skipped_loose_items()),
                });
            }
            // A mount that failed, an entry that was moved.
            let notices = crate::supervisor::client::SupervisorClient::new(&name).boot_notices();
            if !notices.is_empty() {
                app.add_system_message(ChatMessage {
                    role: MessageRole::System,
                    content: format!("{name}: {}", notices.join("\n")),
                });
            }
            if let Some(panel) = app.panels.get_mut(panel_idx) {
                panel.backend = None;
                panel.set_supervisor(name.clone());
                panel.sandbox_id_short = short_id;
                if project_mount.is_some() {
                    panel.project_mount = project_mount;
                    panel.made_elsewhere = joined;
                }
                panel.exec_pty = exec_pty.clone();
                panel.loading_message = Some("Attaching to supervised sandbox...".into());
                panel.mode = PanelMode::Loading;
            }

            let (pty_cols, pty_rows) = {
                let term_size = ratatui::crossterm::terminal::size().unwrap_or((160, 40));
                let has_sidebar = app.show_mcp_sidebar || app.show_sandbox_sidebar;
                super::grid::estimate_panel_inner_size(term_size.0, term_size.1, has_sidebar)
            };

            let tx = tx.clone();
            tokio::spawn(async move {
                // The supervisor reports ready only after the guest exec agent
                // answered a handshake, so try at once and back off
                // exponentially (10 ms doubling to 500 ms) instead of a fixed
                // 300 ms + 1 s cadence (TTY-4 #292).
                let attach_deadline = tokio::time::Instant::now() + ATTACH_BUDGET;
                let mut attempts = 0u32;
                let mut last_err = String::new();
                while tokio::time::Instant::now() < attach_deadline {
                    if attempts > 0 {
                        tokio::time::sleep(runtime::exec::retry_backoff(attempts)).await;
                    }
                    attempts += 1;
                    let result = match exec_pty.clone() {
                        Some((sock, program, args)) => {
                            super::terminal::connect_exec_pty(
                                sock,
                                program,
                                args,
                                pty_cols,
                                pty_rows,
                                panel_id,
                                tx.clone(),
                            )
                            .await
                        }
                        None => {
                            super::terminal::connect_console(
                                name.clone(),
                                pty_cols,
                                pty_rows,
                                panel_id,
                                tx.clone(),
                            )
                            .await
                        }
                    };
                    match result {
                        Ok(handle) => {
                            let _ = tx.send(AppEvent::TerminalConnected { panel_id, handle });
                            return;
                        }
                        Err(e) => {
                            last_err = e;
                        }
                    }
                }
                let _ = tx.send(AppEvent::TerminalDisconnected {
                    panel_id,
                    error: Some(format!(
                        "Console attach failed after {} attempts: {}",
                        attempts, last_err
                    )),
                });
            });
        }
        AppEvent::SandboxFailed { panel_id, error } => {
            app.starts.remove(&panel_id);
            if let Some(panel_idx) = app.panel_index_by_id(panel_id) {
                if let Some(panel) = app.panels.get_mut(panel_idx) {
                    let mount = panel.project_mount.as_ref();
                    let clone = mount.and_then(|m| m.worktree_base.as_ref());
                    panel.loading_error = Some(match clone.filter(|c| c.exists()) {
                        Some(clone) => format!(
                            "{error}\nIts project work is in {}: /restart goes on in it, /kill saves it.",
                            clone.display()
                        ),
                        None => error,
                    });
                    panel.start_failed = true;
                    // One that could not be stopped runs without them still.
                    panel.env_changed = panel.supervisor_name().is_some();
                }
            }
        }
        AppEvent::TerminalConnected { panel_id, handle } => {
            if let Some(panel_idx) = app.panel_index_by_id(panel_id) {
                if let Some(panel) = app.panels.get_mut(panel_idx) {
                    if handle.exec_session.is_some() {
                        panel.exec_session = handle.exec_session.clone();
                    }
                    let was_reconnecting = panel.reconnecting;
                    if was_reconnecting && panel.terminal.is_some() {
                        // Reconnect: keep the existing terminal screen intact
                        // so the user doesn't see any flicker. Only attach
                        // the new terminal handle.
                        panel.terminal_handle = Some(handle);
                    } else {
                        // Fresh connection: create new terminal.
                        let (cols, rows) = panel.last_terminal_size;
                        panel.terminal = Some(super::terminal::PanelTerminal::new(cols, rows));
                        panel.terminal_handle = Some(handle);
                    }
                    panel.mode = if panel.auto_mode {
                        PanelMode::Headless
                    } else {
                        PanelMode::Terminal
                    };
                    panel.reconnecting = false;
                    panel.reconnect_attempts = 0;
                    panel.loading_message = None;
                    panel.loading_error = None;
                    panel.exited = None;
                    panel.stop_asked = false;
                }
            }
        }
        AppEvent::TerminalData { panel_id, data } => {
            let Some(panel_idx) = app.panel_index_by_id(panel_id) else {
                return EventOutcome::Continue;
            };
            // Clear selection if terminal content changes in the selected panel
            // (but not while user is actively dragging).
            if app
                .mouse_selection
                .as_ref()
                .is_some_and(|s| s.panel_idx == panel_idx && !s.dragging)
            {
                app.mouse_selection = None;
            }
            if let Some(panel) = app.panels.get_mut(panel_idx) {
                if panel.mode == PanelMode::Headless {
                    // Headless: parse NDJSON lines from raw terminal bytes.
                    if let Some(ref mut hs) = panel.headless_state {
                        parse_headless_data(hs, &data);
                    }
                    // Still feed vt100 for /terminal fallback + URL extraction.
                    if let Some(ref mut term) = panel.terminal {
                        term.process_bytes(&data);
                        for r in super::terminal::query_responses(term.screen(), &data) {
                            if let Some(ref h) = panel.terminal_handle {
                                let _ = h.write_tx.send(r);
                            }
                        }

                        panel.url_scan_dirty = true;
                    }
                } else if let Some(ref mut term) = panel.terminal {
                    term.process_bytes(&data);
                    for r in super::terminal::query_responses(term.screen(), &data) {
                        if let Some(ref h) = panel.terminal_handle {
                            let _ = h.write_tx.send(r);
                        }
                    }

                    panel.url_scan_dirty = true;
                }
            }
        }
        AppEvent::TerminalDisconnected { panel_id, error } => {
            let Some(panel_idx) = app.panel_index_by_id(panel_id) else {
                return EventOutcome::Continue;
            };
            // Check if this is a reconnect attempt that failed.
            let is_reconnecting = app.panels.get(panel_idx).is_some_and(|p| p.reconnecting);
            let is_headless = app
                .panels
                .get(panel_idx)
                .is_some_and(|p| p.mode == PanelMode::Headless);

            if is_reconnecting {
                // Reconnect failed: revert to loading screen with error.
                if let Some(panel) = app.panels.get_mut(panel_idx) {
                    panel.terminal = None;
                    panel.terminal_handle = None;
                    panel.mode = PanelMode::Loading;
                    panel.loading_error = error.map(|e| format!("Reconnect failed: {}", e));
                    panel.reconnecting = false;
                    panel.loading_tick = 0;
                }
            } else if is_headless {
                // Headless panel: keep panel visible so user can read output.
                // Mark the headless state as completed/error and clean up terminal resources.
                if let Some(panel) = app.panels.get_mut(panel_idx) {
                    // Only update status if not already marked completed/error
                    // (ExitStatus + Eof/Close both fire TerminalDisconnected).
                    if let Some(ref mut hs) = panel.headless_state {
                        if hs.status != "completed" && hs.status != "error" {
                            if let Some(ref err) = error {
                                hs.agent_text.push_str(&format!("\n[process] {}\n", err));
                                hs.finish("error");
                            } else {
                                hs.finish("completed");
                            }
                        }
                    }
                    // Drop the terminal handle but keep the panel.
                    panel.terminal_handle = None;

                    let name = panel.agent_name.clone();
                    let msg = if let Some(ref err) = error {
                        format!("'{}' headless agent exited: {}", name, err)
                    } else {
                        format!("'{}' headless agent completed.", name)
                    };
                    app.set_status_message(msg);
                }
            } else {
                // The agent's PTY exited. If the supervisor is still running the
                // sandbox itself is healthy, so keep the panel and report the
                // exit instead of tearing down the VM. Agents that restart their
                // own session (e.g. Goose after its telemetry prompt) otherwise
                // look like a disconnect and lose the sandbox.
                let alive = app
                    .panels
                    .get(panel_idx)
                    .and_then(|p| p.supervisor_name().map(|n| n.to_string()))
                    .map(|n| crate::supervisor::client::SupervisorClient::new(&n).is_running())
                    .unwrap_or(false);

                if !alive {
                    let reason = error.unwrap_or_else(|| "sandbox ended".to_string());
                    sandbox_ended(app, panel_idx, reason, tx);
                } else if let Some(panel) = app.panels.get_mut(panel_idx) {
                    let name = panel.agent_name.clone();
                    let reason = error.unwrap_or_else(|| "agent exited (no exit code)".to_string());
                    panel.terminal_handle = None;
                    panel.reconnecting = false;
                    panel.exited = Some(reason.clone());
                    if panel.terminal.is_some() {
                        // Keep the frozen terminal screen so the agent's real
                        // error output stays visible to the user.
                        panel.mode = PanelMode::Terminal;
                    } else {
                        panel.mode = PanelMode::Loading;
                        panel.loading_error = Some(reason);
                    }
                    panel.loading_tick = 0;
                    app.set_status_message(format!("'{}' agent exited; see panel output.", name));
                }
            }
        }
        AppEvent::ConsoleReadError { panel_id, error } => {
            let Some(panel_idx) = app.panel_index_by_id(panel_id) else {
                return EventOutcome::Continue;
            };
            let is_headless = app
                .panels
                .get(panel_idx)
                .is_some_and(|p| p.mode == PanelMode::Headless);

            if is_headless {
                // Headless panels keep their output and are not retried: a read
                // failure here means the headless agent session ended.
                if let Some(panel) = app.panels.get_mut(panel_idx) {
                    if let Some(ref mut hs) = panel.headless_state {
                        if hs.status != "completed" && hs.status != "error" {
                            hs.agent_text.push_str(&format!("\n[process] {}\n", error));
                            hs.finish("error");
                        }
                    }
                    panel.terminal_handle = None;
                    let name = panel.agent_name.clone();
                    app.set_status_message(format!("'{}' headless agent exited: {}", name, error));
                }
            } else {
                // Only tear down when the supervised sandbox is really gone, or
                // when automatic reconnects are exhausted. A healthy sandbox
                // must never be killed because a single read failed.
                let alive = app
                    .panels
                    .get(panel_idx)
                    .and_then(|p| p.supervisor_name().map(|n| n.to_string()))
                    .map(|n| crate::supervisor::client::SupervisorClient::new(&n).is_running())
                    .unwrap_or(false);
                let attempts_exhausted = app.panels.get(panel_idx).is_some_and(|p| {
                    p.reconnecting && p.reconnect_attempts >= MAX_RECONNECT_ATTEMPTS
                });

                if !alive {
                    sandbox_ended(app, panel_idx, error, tx);
                } else if attempts_exhausted {
                    let msg = format!(
                        "'{}' dropped after {} reconnect attempts: {}",
                        app.panels[panel_idx].agent_name, MAX_RECONNECT_ATTEMPTS, error
                    );
                    let kill = Kill {
                        panel_id,
                        said: msg,
                        asked: false,
                        keep_clone: false,
                    };
                    if app.killing.is_none() {
                        start_kill(app, panel_idx, kill, tx);
                    } else if !app.kill_next.iter().any(|k| k.panel_id == panel_id) {
                        app.kill_next.push_back(kill);
                    }
                } else {
                    // Transient read failure with a healthy sandbox behind it:
                    // keep the panel and reconnect after a short delay. The
                    // retry budget is bounded by MAX_RECONNECT_ATTEMPTS.
                    if let Some(panel) = app.panels.get_mut(panel_idx) {
                        panel.reconnecting = true;
                        panel.reconnect_attempts = panel.reconnect_attempts.saturating_add(1);
                    }
                    let (pty_cols, pty_rows) = {
                        let term_size = ratatui::crossterm::terminal::size().unwrap_or((160, 40));
                        let has_sidebar = app.show_mcp_sidebar || app.show_sandbox_sidebar;
                        super::grid::estimate_panel_inner_size(
                            term_size.0,
                            term_size.1,
                            has_sidebar,
                        )
                    };
                    let console_name = app.panels[panel_idx]
                        .supervisor_name()
                        .map(|s| s.to_string());
                    let exec_pty = app.panels[panel_idx].exec_pty.clone();
                    let exec_session = app.panels[panel_idx].exec_session.clone();
                    if let Some(name) = console_name {
                        spawn_panel_reconnect(
                            tx.clone(),
                            panel_id,
                            name,
                            exec_pty,
                            exec_session,
                            pty_cols,
                            pty_rows,
                            Duration::from_millis(RECONNECT_BACKOFF_MS),
                        );
                    }
                }
            }
        }
        AppEvent::MetricsUpdated { samples } => {
            app.metrics_poll_in_flight = false;
            for (name, sample) in samples {
                if let Some(panel) = app
                    .panels
                    .iter_mut()
                    .find(|p| p.supervisor_name() == Some(name.as_str()))
                {
                    panel.metrics = Some(sample);
                }
            }
        }
        AppEvent::HostCapacityUpdated { capacity } => {
            app.host_capacity = Some(capacity);
        }
        AppEvent::SidebarFilesUpdated { panel_id, looked } => {
            app.show_files(panel_id, looked);
        }
        AppEvent::CommitSyncResult(result) => {
            app.apply_commit_sync(result);
        }
        AppEvent::Tick => {
            // Increment loading animation counter and tick down panel notifications.
            for panel in app.panels.iter_mut() {
                if panel.mode == PanelMode::Loading {
                    panel.loading_tick = panel.loading_tick.wrapping_add(1);
                }
                if let Some((_, _, ref mut ticks)) = panel.notification {
                    *ticks = ticks.saturating_sub(1);
                    if *ticks == 0 {
                        panel.notification = None;
                    }
                }
            }

            // Pick up auth URLs from panels whose output was not yet scanned
            // (e.g. no frame was drawn since), then flush pending URLs whose
            // 2s debounce window has elapsed.
            let now = std::time::Instant::now();
            scan_dirty_panel_urls(app, now);
            let mut not_opened = Vec::new();
            for panel in app.panels.iter_mut() {
                let (open, refused) = due_sign_ins(panel, now);
                let title = panel.display_name.as_ref().unwrap_or(&panel.agent_name);
                not_opened.extend(refused.map(|url| (title.clone(), url)));
                for url in open {
                    tracing::debug!(panel = %panel.agent_name, url = %url, "Opening auth URL");
                    forward_oauth_callback_port(panel, &url).await;
                    open_sign_in_page(url, tx);
                }
            }
            for (title, url) in not_opened {
                say_not_opened(app, &title, &url);
            }

            // Tick down temporary status message.
            if let Some((_, ref mut ticks)) = app.status_message {
                *ticks = ticks.saturating_sub(1);
                if *ticks == 0 {
                    app.status_message = None;
                }
            }

            // Tick down auto-dismiss system message popup.
            if let Some(ref mut ticks) = app.system_message_ticks {
                *ticks = ticks.saturating_sub(1);
                if *ticks == 0 {
                    app.system_messages.clear();
                    app.system_message_ticks = None;
                }
            }
            app.sidebar_tick_counter = app.sidebar_tick_counter.wrapping_add(1);
            if app.sidebar_tick_counter.is_multiple_of(40) {
                // Detect host capacity off the event loop (spawns df/sysctl).
                let tx = tx.clone();
                tokio::task::spawn_blocking(move || {
                    let capacity = super::host_capacity::HostCapacity::detect();
                    let _ = tx.send(AppEvent::HostCapacityUpdated { capacity });
                });
            }
            // Refresh file lists when sidebar is visible (~every 2s, and when
            // another panel is focused): one look at a time.
            let every_2s = app.sidebar_tick_counter.is_multiple_of(8);
            if app.show_sandbox_sidebar && (every_2s || app.sidebar_files_due) {
                look_at_files_now(app, tx);
            }
            if every_2s {
                // Update the dedicated metrics poller's target list. The
                // poller thread is sequential, so polls never overlap.
                let targets: Vec<(String, u64)> = if app.show_sandbox_sidebar {
                    app.panels
                        .iter()
                        .filter_map(|p| {
                            p.supervisor_name()
                                .map(|n| (n.to_string(), p.configured_memory_bytes()))
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                *app.metrics_targets.lock().unwrap() = targets;
                // Auto-sync commits from all panel clones to source repos.
                // Not while the last pass runs, whose result is not known yet.
                if let Some(running) = app.commits_look.begin() {
                    let inputs = app.commit_sync_inputs();
                    let global_auto_sync = app.settings.gitsync.auto_sync;
                    let notify_on_commit = app.settings.gitsync.notify_on_commit;
                    let tx = tx.clone();
                    tokio::task::spawn_blocking(move || {
                        let _running = running;
                        let result = super::app::compute_project_commits(
                            &inputs,
                            global_auto_sync,
                            notify_on_commit,
                        );
                        let _ = tx.send(AppEvent::CommitSyncResult(result));
                    });
                }
            }
        }
        AppEvent::OpenTuiTool { binary, path } => {
            return EventOutcome::RunTuiTool { binary, path };
        }
        AppEvent::UploadStarted { panel_id, filename } => {
            let msg = format!("Uploading {}...", filename);
            // Show immediately; stays until replaced by Complete/Failed.
            // 120 ticks × 250ms = 30s (generous timeout, replaced on completion).
            if let Some(panel_idx) = app.panel_index_by_id(panel_id) {
                if let Some(panel) = app.panels.get_mut(panel_idx) {
                    panel.notification = Some((msg, false, 120));
                }
            }
        }
        AppEvent::UploadComplete {
            panel_id,
            filename,
            remote_path,
            size,
        } => {
            let msg = format!(
                "Uploaded {} ({}) -> {}",
                filename,
                super::upload::format_size(size),
                remote_path,
            );
            // Show overlay notification on the panel (replaces previous, auto-dismisses).
            // 16 ticks × 250ms = 4s.
            if let Some(panel_idx) = app.panel_index_by_id(panel_id) {
                if let Some(panel) = app.panels.get_mut(panel_idx) {
                    panel.notification = Some((msg, false, 16));
                }
            }
        }
        AppEvent::UploadFailed { panel_id, error } => {
            let msg = format!("Upload failed: {}", error);
            // 24 ticks × 250ms = 6s (errors stay longer).
            if let Some(panel_idx) = app.panel_index_by_id(panel_id) {
                if let Some(panel) = app.panels.get_mut(panel_idx) {
                    panel.notification = Some((msg, true, 24));
                }
            }
        }
    }

    if app.should_quit {
        EventOutcome::Quit
    } else {
        EventOutcome::Continue
    }
}

/// The TUI's pre-launch checklist from [`nanosb_host::doctor::cli_checks`]:
/// one line per check (`[v]` ok, `[!]` warning, `[x]` failed), a failed or
/// warned check's fix and command under it, then the verdict. `true` when
/// the TUI may start (no check failed; warnings are fine).
pub(crate) fn prelaunch_report(checks: &[nanosb_host::doctor::Check]) -> (Vec<String>, bool) {
    use nanosb_host::doctor::Status;
    let mut lines = Vec::new();
    for c in checks {
        let mark = match c.status {
            Status::Ok => "[v]",
            Status::Warn => "[!]",
            Status::Fail => "[x]",
        };
        lines.push(format!("  {mark} {}: {}", c.name, c.message));
        if c.status != Status::Ok {
            if let Some(fix) = &c.fix {
                lines.push(format!("      Fix: {fix}"));
            }
            if let Some(cmd) = &c.command {
                lines.push(format!("      {cmd}"));
            }
        }
    }
    let ok = nanosb_host::doctor::passed(checks);
    if ok {
        lines.push(String::new());
        lines.push("Ready. Starting TUI...".into());
    } else {
        lines.push(String::new());
        lines.push("Cannot start the TUI: fix the failed checks above.".into());
        lines.push("Run 'nanosb doctor' for full details.".into());
    }
    (lines, ok)
}

/// Save the project work of the stopped sandbox `name` and remove its clone
/// ([`nanosb_host::agent::save_and_remove_clone`]), unless another works in it.
fn save_clone(
    name: Option<&str>,
    mount: &mut sandbox::ProjectMount,
) -> Result<Vec<String>, String> {
    // Every panel with a clone has one ([`AgentPanel::sandbox_name`]).
    let name = name.ok_or("its sandbox is not known")?;
    let dir = supervisor_sandbox_dir(name);
    let clone = mount.worktree_base.clone().unwrap_or_default();
    let end = nanosb_host::agent::save_and_remove_clone(&dir, None, mount).map_err(|e| {
        match nanosb_host::deploy::unsaved_work(&dir) {
            Some(_) => format!("{e}{}", nanosb_host::deploy::save_by_cli(&dir, name)),
            None => e,
        }
    })?;
    Ok(match end {
        nanosb_host::agent::CloneEnd::Saved(notes) => notes,
        nanosb_host::agent::CloneEnd::Shared(shared) => vec![shared.message(&clone)],
    })
}

/// The panels' sandboxes whose own disk has work the project lacks (Windows),
/// with the reason and what saves it: what `/quit` leaves behind.
pub(crate) fn left_on_disks(app: &App) -> Vec<String> {
    let names = app.panels.iter().filter_map(|p| p.supervisor_name());
    names
        .filter_map(|name| {
            let dir = supervisor_sandbox_dir(name);
            let why = nanosb_host::deploy::unsaved_work(&dir)?;
            let how = nanosb_host::deploy::save_by_cli(&dir, name);
            Some(format!("'{name}': {why}{how}."))
        })
        .collect()
}

/// Tear down the project mount of the panel of sandbox `name` and return what
/// the user should be told, if anything: work saved under a `refs/nanosb/<branch>-moved-<n>`
/// ref (the agent moved the clone off its branch), or a clone that was kept
/// and why.
fn teardown_note(name: Option<&str>, pm: &mut sandbox::ProjectMount) -> Option<String> {
    match save_clone(name, pm) {
        Ok(notes) if notes.is_empty() => None,
        Ok(notes) => Some(notes.join("\n")),
        Err(e) => Some(format!("Project work not fully saved: {e}.")),
    }
}

fn made_elsewhere(clone: &std::path::Path) -> String {
    format!(
        "Its clone {} was made elsewhere, by the program that started the sandbox first",
        clone.display()
    )
}

/// What removing the clone of `mount`, which was made elsewhere, deletes for good.
fn deletes_elsewhere(mount: &sandbox::ProjectMount) -> Option<String> {
    const NAMED: usize = 5;
    let mut names = nanosb_host::clone_ops::ignored_in(mount);
    let more = names.len().saturating_sub(NAMED);
    names.truncate(NAMED);
    let more = match more {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    let clone = mount.worktree_base.as_ref()?;
    (!names.is_empty()).then(|| {
        format!(
            "{}; what git ignores there is not saved, and goes with it: {}{more}",
            made_elsewhere(clone),
            names.join(", ")
        )
    })
}

/// What to say of the clone of `panel` when it is left as it is, as another program
/// made it. A saved `session` goes on in it, and nothing else may remove it then.
pub(super) fn left_elsewhere(
    panel: &super::app::AgentPanel,
    session: Option<&str>,
) -> Option<String> {
    let clone = panel.project_mount.as_ref()?.worktree_base.as_ref()?;
    let how = match session {
        Some(id) => format!(
            "The saved session goes on in it: to save the work and remove the clone, resume \
             that (`nanosb --session {}`) and `/kill` the panel",
            nanosb_platform::shell::word_or(id, "id")
        ),
        None => format!(
            "`{}` saves its work to the project and removes it",
            nanosb_host::clone_ops::cleanup_command(&clone.to_string_lossy())
        ),
    };
    panel.made_elsewhere.then(|| {
        format!(
            "{}: {}, and stays as it is. Its work was not saved to the project. {how}.",
            panel.agent_name,
            made_elsewhere(clone),
        )
    })
}

/// Kill the next panels that wait, as long as none is under way.
fn next_kills(app: &mut App, tx: &tokio::sync::mpsc::UnboundedSender<AppEvent>) {
    // Those that ended meanwhile; one without a clone is done at once.
    while app.killing.is_none() {
        let Some(next) = app.kill_next.pop_front() else {
            break;
        };
        if let Some(idx) = app.panel_index_by_id(next.panel_id) {
            start_kill(app, idx, next, tx);
        }
    }
}

/// The user keeps the clone of the panel whose kill saves it: the save stops,
/// what it saved stays saved, and the panel goes with its clone left as it is.
fn keep_while_saving(app: &mut App) {
    let Some(kill) = app.killing.as_mut() else {
        return;
    };
    kill.keep_clone = true;
    if let Some(clone) = app.saving.get(&kill.panel_id).cloned() {
        std::thread::spawn(move || sandbox::clone_worker::stop_saving(&clone));
    }
    app.set_status_message("Stopping the save; the clone is kept as it is.");
}

/// The sandbox of panel `idx` ended by itself: the panel stays, with what it shows
/// and `reason`, and so does its clone, as after `/stop`. So `/restart` goes on in it
/// whether that comes before the end is heard of or after. Its work goes to the
/// project too, in the background: the TUI may never come to a `/kill` or `/quit`.
fn sandbox_ended(
    app: &mut App,
    idx: usize,
    reason: String,
    tx: &tokio::sync::mpsc::UnboundedSender<AppEvent>,
) {
    let panel = &mut app.panels[idx];
    let id = panel.panel_id;
    // Its supervisor is gone; its VM may take a moment more.
    let supervisor = panel.supervisor_name().map(str::to_string);
    let sandbox = panel.take_sandbox();
    panel.terminal_handle = None;
    panel.reconnecting = false;
    panel.exited = Some(format!("{reason} \u{2014} sandbox ended"));
    if panel.terminal.is_some() {
        panel.mode = PanelMode::Terminal;
    } else {
        panel.mode = PanelMode::Loading;
        panel.loading_error = Some(reason);
    }
    let clone = panel.project_mount.as_ref();
    let clone = clone.and_then(|m| m.worktree_base.clone());
    let there = clone.as_ref().is_some_and(|c| c.exists());
    let work = match &clone {
        Some(_) if there => {
            " Its work is in its clone: /restart goes on there, /kill saves it.".to_string()
        }
        Some(clone) => format!(" Its clone {} is gone.", clone.display()),
        None => String::new(),
    };
    let name = panel.agent_name.clone();
    if let Some(sandbox) = sandbox {
        spawn_sandbox_destroy(sandbox);
    }
    // What another program made is left to it.
    let mount = panel.project_mount.clone();
    let mount = mount.filter(|_| there && !panel.made_elsewhere);
    if let Some(supervisor) = supervisor {
        let (tx, title) = (tx.clone(), name.clone());
        let stop = super::app::StopBackup {
            clone: clone.unwrap_or_default(),
            asked: Default::default(),
        };
        let asked = stop.asked.clone();
        let task = move || {
            let dir = nanosb_host::supervisor::sandbox_dir(&supervisor);
            // Never the VM of a run that `/restart` begins meanwhile.
            if let Err(e) = nanosb_host::supervisor::vm::end_orphan(&dir) {
                tracing::warn!(sandbox = %supervisor, error = %e, "ending its VM failed");
                return;
            }
            let Some((mut mount, clone)) = mount.and_then(|m| Some((m.clone(), m.worktree_base?)))
            else {
                return;
            };
            // Somebody who works there may be in the middle of a commit. A start of this
            // one waits, or is refused, until the save is over.
            let root = nanosb_host::supervisor::sandboxes_root();
            let stopped = || asked.load(std::sync::atomic::Ordering::SeqCst);
            if nanosb_host::clone_ops::running_user_unless(&root, &clone, &stopped).is_some() {
                return;
            }
            let Ok(held) = nanosb_host::starting::claim(&dir) else {
                return;
            };
            held.saves_last_run();
            if let Err(e) = mount.suspend_unless(&stopped) {
                let _ = tx.send(AppEvent::Notice(format!(
                    "The work of '{title}' is only in its clone {}: {e}",
                    clone.display()
                )));
            }
        };
        // Heard of twice: the first save is enough.
        let under_way = app.backups.get(&id);
        let under_way = under_way.is_some_and(|b| !b.task.is_finished());
        if !under_way {
            let task = tokio::task::spawn_blocking(task);
            app.backups.insert(id, super::app::Backup { stop, task });
        }
    }
    app.set_status_message(format!("'{name}' sandbox ended; see panel output.{work}"));
}

/// Whether what is typed now is dropped: the user's `/kill` is under way, or
/// the panel typed into is the one that goes.
pub(super) fn drops_keys(app: &App) -> bool {
    app.killing.as_ref().is_some_and(|k| {
        let focused = app.panels.get(app.focused_panel).map(|p| p.panel_id);
        k.asked || (app.input_focus == InputFocus::Panel && focused == Some(k.panel_id))
    })
}

/// What [`remove_panel_at`] returns: the sandbox Arc for background
/// destruction and the supervisor name.
type KilledPanel = (Option<Arc<Mutex<Sandbox>>>, Option<String>);

/// How long a kill waits for the sandbox to stop before it leaves the panel
/// and its clone as they are: a kill's longest time on this OS (Windows saves
/// the workspace first) and a margin, 15 s on macOS and Linux.
const DOWN_WAIT: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(200)
} else {
    std::time::Duration::from_secs(nanosb_protocol::exec_v2::kill_budget_secs(cfg!(windows)) + 4)
};

/// Kill the supervised sandbox `name` and wait until it is down: its agent
/// writes to the clone until then, and what it writes must be saved too.
/// `Err` says that it still runs.
pub(crate) fn kill_and_wait(name: &str, within: std::time::Duration) -> Result<(), String> {
    let client = crate::supervisor::client::SupervisorClient::new(name);
    let asked = client.stop(true);
    if client.wait_down(within) {
        return Ok(());
    }
    let why = asked.err().map(|e| format!(" ({e})")).unwrap_or_default();
    Err(format!("'{name}' is still stopping{why}"))
}

fn stop_asked(app: &App, panel_id: u64) -> bool {
    let mut panels = app.panels.iter();
    panels.any(|p| p.panel_id == panel_id && p.stop_asked)
}

/// How long a restart waits for the stop, when no save of its work moves on.
const STOP_WAIT: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_secs(5)
} else {
    crate::supervisor::GRACEFUL_STOP_WAIT
};

/// Stop the supervised sandbox `name` as `nanosb stop` does and wait until it is
/// down. `Err` says that it still runs.
fn stop_and_wait(name: &str) -> Result<(), String> {
    use nanosb_host::supervisor::save_progress::StopWait;
    let client = crate::supervisor::client::SupervisorClient::new(name);
    let asked = client.stop(false);
    let mut wait = StopWait::new(STOP_WAIT);
    while !client.wait_down(std::time::Duration::from_millis(200)) {
        if wait.over(client.sandbox_dir()) {
            let why = asked.err().map(|e| format!(" ({e})")).unwrap_or_default();
            return Err(format!("'{name}' is still stopping{why}"));
        }
    }
    Ok(())
}

/// Kill panel `idx`'s sandbox, as `kill` says. One with
/// project work is waited for in the background (its agent writes to the clone
/// until it is down) and finished by [`finish_kill`]; meanwhile the panel says
/// so. `None`: there is no such panel, or one is being killed already.
fn start_kill(
    app: &mut App,
    idx: usize,
    kill: Kill,
    tx: &tokio::sync::mpsc::UnboundedSender<AppEvent>,
) -> Option<()> {
    let saving = &app.saving;
    let panel = app
        .panels
        .get_mut(idx)
        .filter(|p| app.killing.is_none() && !saving.contains_key(&p.panel_id))?;
    let id = panel.panel_id;
    if kill.asked {
        // A reset in its guest is cut off with it. The host finishes that once the sandbox
        // is down, and the save waits for it: half a reset is not the user's work.
        for discard in app.discards.iter().filter(|d| d.panel_id == Some(id)) {
            let stop = &discard.stop;
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
    if let Some(start) = app.starts.remove(&id) {
        // Its sandbox is being started: that is undone first.
        let what = format!("Stopping '{}'", panel.agent_name);
        panel.set_supervisor(start.sandbox.clone());
        app.killing = Some(kill);
        app.set_status_message(what);
        app.undoing = Some(begin_undo(id, start, Some(tx.clone())));
        return Some(());
    }
    let waits = panel.project_mount.is_some();
    match panel
        .supervisor_name()
        .map(str::to_string)
        .filter(|_| waits)
    {
        None => {
            app.killing = Some(kill);
            finish_kill(app, id, Ok(()), tx);
        }
        Some(name) => {
            let what = match kill.keep_clone {
                true => format!("Stopping '{}'", panel.agent_name),
                false => format!("Stopping '{}' to save its project work", panel.agent_name),
            };
            let what = match kill.asked {
                true => format!("{what} (Ctrl+C quits)"),
                false => what,
            };
            app.killing = Some(kill);
            app.set_status_message(what);
            let tx = tx.clone();
            std::thread::spawn(move || {
                let down = kill_and_wait(&name, DOWN_WAIT);
                let _ = tx.send(AppEvent::PanelDown { panel_id: id, down });
            });
        }
    }
    Some(())
}

/// The sandbox of the panel being killed is down: save its project work and
/// remove the panel. `Err`: it is not, so both stay. They do as well when the
/// work can't be saved, unless the user chose to leave the clone.
fn finish_kill(
    app: &mut App,
    panel_id: u64,
    down: Result<(), String>,
    tx: &tokio::sync::mpsc::UnboundedSender<AppEvent>,
) {
    let Some(kill) = app.killing.take_if(|k| k.panel_id == panel_id) else {
        return;
    };
    let Some(idx) = app.panel_index_by_id(panel_id) else {
        return;
    };
    // One save at a time: that of a sandbox that ended by itself is waited for.
    let backup = (!kill.keep_clone).then(|| app.backups.remove(&panel_id));
    if let Some(save) = backup.flatten().filter(|b| !b.task.is_finished()) {
        app.killing = Some(kill);
        let tx = tx.clone();
        tokio::spawn(async move {
            let _ = save.task.await;
            let _ = tx.send(AppEvent::PanelDown { panel_id, down });
        });
        return;
    }
    let panel = &mut app.panels[idx];
    let clone = panel
        .project_mount
        .as_ref()
        .and_then(|pm| pm.worktree_base.clone());
    let saved = match (&down, kill.keep_clone) {
        (Err(_), _) => Ok(None),
        // Nobody asked for the end of a clone that is another program's.
        (Ok(()), false) if !kill.asked && panel.made_elsewhere => {
            let left = left_elsewhere(panel, None);
            panel.project_mount = None;
            Ok(left)
        }
        (Ok(()), false) => match panel.project_mount.clone() {
            None => Ok(None),
            // Nothing goes before the user could read what is lost with it.
            Some(mount) if panel.made_elsewhere && panel.told_lost.is_none() => {
                let what = format!(
                    "Looking for what git ignores in the clone of '{}'",
                    panel.agent_name
                );
                app.killing = Some(kill);
                app.set_status_message(what);
                let tx = tx.clone();
                tokio::task::spawn_blocking(move || {
                    let what = deletes_elsewhere(&mount);
                    let _ = tx.send(AppEvent::KillLoses { panel_id, what });
                });
                return;
            }
            // Off the event loop; Esc keeps the clone meanwhile.
            Some(mut mount) => {
                let name = panel.sandbox_name().map(str::to_string);
                let what = format!(
                    "Saving the project work of '{}' (Esc keeps the clone as it is)",
                    panel.agent_name
                );
                let loses = panel.told_lost.clone().filter(|what| !what.is_empty());
                let elsewhere = panel.made_elsewhere;
                if let Some(clone) = clone.clone() {
                    app.saving.insert(panel_id, clone);
                }
                app.killing = Some(kill);
                app.set_status_message(what);
                let tx = tx.clone();
                tokio::task::spawn_blocking(move || {
                    let clone = mount.worktree_base.clone();
                    let mut saved = save_clone(name.as_deref(), &mut mount);
                    if let (Ok(notes), Some(clone), true) = (&mut saved, clone, elsewhere) {
                        if !clone.exists() {
                            notes.push(loses.unwrap_or_else(|| made_elsewhere(&clone)));
                        }
                    }
                    let _ = tx.send(AppEvent::PanelSaved {
                        panel_id,
                        mount: Box::new(mount),
                        saved,
                    });
                });
                return;
            }
        },
        (Ok(()), true) => {
            if let Some(backup) = app.backups.remove(&panel_id) {
                std::thread::spawn(move || backup.stop.stop());
            }
            keep_clone_note(panel, clone.as_deref())
        }
    };
    conclude(app, kill, idx, down, saved, clone, tx);
}

/// What the kill under way would delete for good is known. If there is any of it, the
/// user is asked first: the sandbox is down, and the panel and the clone stay.
fn told_at_kill(
    app: &mut App,
    panel_id: u64,
    what: Option<String>,
    tx: &tokio::sync::mpsc::UnboundedSender<AppEvent>,
) {
    let panel = app.panels.iter_mut().find(|p| p.panel_id == panel_id);
    let killed = app.killing.as_ref().is_some_and(|k| k.panel_id == panel_id);
    let Some(panel) = panel.filter(|_| killed) else {
        return;
    };
    panel.told_lost = Some(what.clone().unwrap_or_default());
    let Some(what) = what else {
        finish_kill(app, panel_id, Ok(()), tx);
        return;
    };
    app.killing = None;
    panel.terminal_handle = None;
    panel.reconnecting = false;
    panel
        .exited
        .get_or_insert_with(|| "sandbox stopped".to_string());
    let question = format!(
        "'{}' is stopped. {what}. Save its work to the project and remove the clone? (y/n)\n\
         Later: /kill. /kill --keep-clone removes only the panel, /restart goes on in the clone.",
        panel.agent_name
    );
    app.set_status_message(question.lines().next().unwrap_or_default().to_string());
    app.offered_kill = Some((panel_id, question.clone()));
    app.set_system_message_persistent(ChatMessage {
        role: MessageRole::System,
        content: question,
    });
    next_kills(app, tx);
}

/// The background save of the panel being killed is over.
fn saved_at_kill(
    app: &mut App,
    panel_id: u64,
    mount: sandbox::ProjectMount,
    saved: Result<Vec<String>, String>,
    tx: &tokio::sync::mpsc::UnboundedSender<AppEvent>,
) {
    let Some(kill) = app.killing.take_if(|k| k.panel_id == panel_id) else {
        return;
    };
    let Some(idx) = app.panel_index_by_id(panel_id) else {
        return;
    };
    let clone = mount.worktree_base.clone();
    let panel = &mut app.panels[idx];
    let saved = match saved {
        Ok(notes) => {
            panel.project_mount = None;
            Ok((!notes.is_empty()).then(|| notes.join("\n")))
        }
        // The user chose to keep it meanwhile.
        Err(_) if kill.keep_clone => {
            panel.project_mount = Some(mount);
            keep_clone_note(panel, clone.as_deref())
        }
        Err(e) => {
            panel.project_mount = Some(mount);
            Err(e)
        }
    };
    conclude(app, kill, idx, Ok(()), saved, clone, tx);
}

/// Leave the clone of `panel` as it is, marked as kept: what to say.
fn keep_clone_note(
    panel: &mut super::app::AgentPanel,
    clone: Option<&std::path::Path>,
) -> Result<Option<String>, String> {
    panel.project_mount = None;
    Ok(clone.map(|c| {
        let marked = sandbox::project::keep_clone(c).err();
        let warn = marked.map(|e| format!(" (It could not be marked as kept: {e}.)"));
        format!(
            "Its work was not saved to the project: it is only in the clone at {c}. {how}; nothing else does.{}",
            warn.unwrap_or_default(),
            c = c.display(),
            how = nanosb_host::clone_ops::how_to_save(&c.to_string_lossy())
        )
    }))
}

/// Tell what the kill of panel `idx` came to, and remove the panel if it went.
fn conclude(
    app: &mut App,
    kill: Kill,
    idx: usize,
    down: Result<(), String>,
    saved: Result<Option<String>, String>,
    clone: Option<std::path::PathBuf>,
    tx: &tokio::sync::mpsc::UnboundedSender<AppEvent>,
) {
    let failed = down.is_err() || saved.is_err();
    let panel = &mut app.panels[idx];
    let content = match (down, saved) {
        (Ok(()), Err(why)) => {
            panel.terminal_handle = None;
            panel.reconnecting = false;
            panel
                .exited
                .get_or_insert_with(|| "sandbox stopped".to_string());
            let dir = panel
                .sandbox_name()
                .map(nanosb_host::supervisor::sandbox_dir);
            // Somebody may have started it again meanwhile: that is why, then.
            let but = dir.map_or("is stopped, but", |d| nanosb_host::clone_ops::ended_but(&d));
            format!(
                "'{}' {but} its project work could not be saved: {why}. The panel and its clone were kept. /kill tries again; /kill --keep-clone removes the panel and leaves the clone.",
                panel.agent_name
            )
        }
        (Err(why), _) => {
            // It says so where it is.
            panel.exited = Some(format!("{why}: it did not stop"));
            let clone = clone
                .map(|c| format!(" ({})", c.display()))
                .unwrap_or_default();
            format!(
                "{why}, so its project work was not saved yet. The panel and its clone{clone} were kept. Try again in a moment."
            )
        }
        (Ok(()), Ok(note)) => {
            // Typing goes to no other agent by itself.
            let typed_here = app.focused_panel == idx && app.input_focus == InputFocus::Panel;
            if !kill.asked && typed_here {
                app.focus_global();
            }
            let Some((sandbox_arc, supervisor_name)) = remove_panel_at(app, idx) else {
                return;
            };
            if let Some(sb) = sandbox_arc {
                spawn_sandbox_destroy(sb);
            }
            if let Some(name) = supervisor_name {
                // One with a clone is down already; the other is told of here if
                // it does not stop, as its panel is gone.
                let tx = tx.clone();
                std::thread::spawn(move || {
                    if let Err(why) = kill_and_wait(&name, DOWN_WAIT) {
                        let _ = tx.send(AppEvent::Notice(format!(
                            "{why}. Its panel is closed; `nanosb stop {}` ends it.",
                            nanosb_platform::shell::word_or(&name, "name")
                        )));
                    }
                });
            }
            match note {
                Some(note) => format!("{}\n{note}", kill.said),
                None => kill.said,
            }
        }
    };
    app.set_status_message(content.lines().next().unwrap_or_default().to_string());
    let role = MessageRole::System;
    if failed {
        // Its reason is long, and what to do is at its end: it stays until Esc,
        // and is in the log.
        tracing::warn!("{content}");
        app.set_system_message_persistent(ChatMessage { role, content });
    } else {
        app.set_system_message(ChatMessage { role, content });
    }
}

/// Remove a panel, whose project work is seen to, from the panel list.
fn remove_panel_at(app: &mut App, idx: usize) -> Option<KilledPanel> {
    let panel = app.panels.get_mut(idx)?;
    let sandbox_arc = panel.take_sandbox();
    let supervisor_name = panel.supervisor_name().map(|s| s.to_string());

    app.panels.remove(idx);
    if app.panels.is_empty() {
        app.focused_panel = 0;
        app.focus_global();
        app.zoomed = false;
    } else {
        if app.focused_panel >= app.panels.len() {
            app.focused_panel = app.panels.len() - 1;
        }
        // Ensure focused panel is visible.
        if !app.panels[app.focused_panel].visible {
            if let Some(next) = app.next_visible_panel(app.focused_panel) {
                app.focused_panel = next;
            } else {
                app.focused_panel = 0;
                app.focus_global();
                app.zoomed = false;
            }
        }
    }

    Some((sandbox_arc, supervisor_name))
}

/// Spawn a background task to destroy a sandbox.
/// If a supervised sandbox with this name is already running, ask the panel to
/// attach to its console instead of starting a duplicate VM.
///
/// It works in a project clone that the panel does not know (`kept` is `None`) if
/// another program started it: its records say which.
async fn try_attach_supervisor(
    config: &sandbox::AgentSandboxConfig,
    kept: Option<&sandbox::ProjectMount>,
    panel_id: u64,
    tx: &tokio::sync::mpsc::UnboundedSender<AppEvent>,
) -> bool {
    let sandbox_name = config.sandbox.name.as_str();
    if sandbox_name.is_empty() {
        return false;
    }
    if goes_on(sandbox_name) {
        let short_id = sandbox_name.chars().take(8).collect::<String>();
        let project = config.sandbox.project.as_ref();
        let cloned = project
            .filter(|_| kept.is_none() && !nanosb_host::agent::works_in_folder(&config.sandbox));
        let project_mount = match cloned.map(|p| p.path.clone()) {
            Some(project) => {
                let dir = nanosb_host::supervisor::sandbox_dir(sandbox_name);
                let clone = move || nanosb_host::clone_ops::clone_in_use(&dir, &project);
                tokio::task::spawn_blocking(clone).await.unwrap_or_default()
            }
            None => None,
        };
        let _ = tx.send(AppEvent::SupervisorReady {
            panel_id,
            name: sandbox_name.to_string(),
            short_id,
            joined: project_mount.is_some(),
            project_mount,
            exec_pty: None,
        });
        true
    } else {
        false
    }
}

/// Whether sandbox `name` runs or starts, and is not about to end: one that is
/// can only be started again.
fn goes_on(name: &str) -> bool {
    use crate::supervisor::client::{Life, SupervisorClient};
    SupervisorClient::new(name).life() == Life::Up
}

fn supervisor_sandbox_dir(name: &str) -> std::path::PathBuf {
    crate::supervisor::client::SupervisorClient::new(name)
        .sandbox_dir()
        .to_path_buf()
}

/// Host directory holding a sandbox's dedicated agent-state mounts
/// (`<sandbox_dir>/state`), where the agent writes session state — outside the
/// untrusted workspace.
fn sandbox_state_dir(name: &str) -> std::path::PathBuf {
    supervisor_sandbox_dir(name).join("state")
}

/// Open the sign-in page `url`, which a sandbox's output named, in the host's
/// browser ([`nanosb_platform::browser`]). If that fails the user is given it.
fn open_sign_in_page(url: String, tx: &mpsc::UnboundedSender<AppEvent>) {
    let tx = tx.clone();
    std::thread::spawn(move || {
        if let Err(e) = nanosb_platform::browser::open_web_url(&url) {
            tracing::warn!(error = %e, "the sign-in page was not opened");
            let _ = tx.send(AppEvent::StayingNotice(format!(
                "The browser was not opened: {e}. Open this page to sign in:\n{url}"
            )));
        }
    });
}

/// Forward an OAuth callback port from the host to the guest before the
/// browser opens the auth URL. Codex's callback server binds loopback-only
/// inside the VM, so the host's `127.0.0.1:<port>` must be forwarded to the
/// guest's loopback or the redirect hits nothing (`ERR_CONNECTION_REFUSED`).
///
/// The port is forwarded once per panel (tracked in `forwarded_ports`); a
/// failure logs a warning but never blocks opening the URL.
async fn forward_oauth_callback_port(panel: &mut AgentPanel, url: &str) {
    let Some(port) = super::terminal::extract_oauth_callback_port(url) else {
        return;
    };
    if panel.forwarded_ports.contains(&port) {
        return;
    }
    let result = match &panel.backend {
        Some(super::app::PanelBackend::Legacy { sandbox }) => sandbox
            .lock()
            .await
            .expose_port(port)
            .map_err(|e| e.to_string()),
        Some(super::app::PanelBackend::Supervisor { name }) => {
            crate::supervisor::client::SupervisorClient::new(name)
                .expose_port(port)
                .map_err(|e| e.to_string())
        }
        None => return,
    };
    match result {
        Ok(()) => {
            panel.forwarded_ports.insert(port);
            tracing::debug!(
                panel = %panel.agent_name,
                port,
                "Forwarded OAuth callback port to guest"
            );
        }
        Err(e) => {
            tracing::warn!(
                panel = %panel.agent_name,
                port,
                error = %e,
                "Failed to forward OAuth callback port; opening URL anyway"
            );
        }
    }
}

/// How long leaving the TUI waits for a start to be undone: a clone that is
/// being made is finished first, and a supervisor gets its time to end.
const UNDO_WAIT: std::time::Duration = std::time::Duration::from_secs(45);

/// Start panel `panel_id`'s sandbox in the background ([`App::starts`]), or
/// attach to it if it runs.
pub(crate) fn start_panel(
    app: &mut App,
    config: sandbox::AgentSandboxConfig,
    panel_id: u64,
    tx: &tokio::sync::mpsc::UnboundedSender<AppEvent>,
) {
    start_panel_as(app, config, panel_id, false, None, tx);
}

/// [`start_panel`]; with `stop_first` the sandbox is stopped if it runs, and
/// started anew with `config`, which an in-place restart does not read.
///
/// A panel that has a project clone goes on in it. `home`: of a new sandbox, claimed.
fn start_panel_as(
    app: &mut App,
    config: sandbox::AgentSandboxConfig,
    panel_id: u64,
    stop_first: bool,
    home: Option<ClaimedHome>,
    tx: &tokio::sync::mpsc::UnboundedSender<AppEvent>,
) {
    let mut kept = None;
    // What to say if a sandbox that ran before gets another clone.
    let mut new_clone = None;
    let backup = app.backups.remove(&panel_id);
    let backup = backup.filter(|b| !b.task.is_finished());
    let stop = backup.as_ref().map(|b| b.stop.clone());
    if let Some(panel) = app.panels.iter_mut().find(|p| p.panel_id == panel_id) {
        panel.env_changed = false;
        panel.stop_asked = false;
        panel.start_failed = false;
        panel.told_lost = None;
        begin_task_again(panel);
        kept = kept_clone(panel, &config);
        let clones = config.sandbox.project.is_some()
            && !nanosb_host::agent::works_in_folder(&config.sandbox);
        if kept.is_none() && clones && panel.supervisor_name().is_some() {
            let gone = panel.project_mount.as_ref();
            new_clone = Some(match gone.and_then(|m| m.worktree_base.as_ref()) {
                Some(gone) => format!("The clone {} is gone", gone.display()),
                None => "The clone of its last run is not known here, or is gone".to_string(),
            });
        }
    }
    let sandbox = config.sandbox.name.clone();
    let sandbox_name = sandbox.clone();
    let mut panels = app.panels.iter();
    let own_disk = panels.any(|p| p.panel_id == panel_id && p.own_disk);
    let (cancel, cancelled) = tokio::sync::watch::channel(false);
    let tx = tx.clone();
    let task = tokio::spawn(async move {
        let name = config.sandbox.name.clone();
        if let Some(save) = backup {
            let message = "Saving the work of its last run...".into();
            let _ = tx.send(AppEvent::SandboxCreating { panel_id, message });
            let _ = save.task.await;
        }
        if !stop_first && try_attach_supervisor(&config, kept.as_ref(), panel_id, &tx).await {
            return StartEnd::Ready;
        }
        if stop_first {
            let message = "Stopping the sandbox...".into();
            let _ = tx.send(AppEvent::SandboxCreating { panel_id, message });
            let stopped = tokio::task::spawn_blocking(move || stop_and_wait(&name)).await;
            if let Err(why) = stopped.unwrap_or_else(|e| Err(e.to_string())) {
                let error = format!("{why}. Try again in a moment.");
                let _ = tx.send(AppEvent::SandboxFailed { panel_id, error });
                return StartEnd::Left(why);
            }
        }
        // Held until it runs. (A copy stays when it does not: /restart starts it with that.)
        let _claim = match home {
            None => None,
            Some((home, mut claim)) => {
                let volumes = nanosb_host::volumes::VolumeRegistry::new();
                let made = tokio::task::spawn_blocking(move || {
                    let sandboxes = nanosb_platform::sys::nanosb_home().join("sandboxes");
                    let flush =
                        |disk: &std::path::Path| crate::host_volumes::flush_users(&sandboxes, disk);
                    home.make_volume(&volumes, &flush, &mut claim)
                        .map_err(|e| format!("the home volume '{}': {e}", home.volume))?;
                    Ok(claim)
                });
                match made.await.unwrap_or_else(|e| Err(e.to_string())) {
                    Ok(claim) => Some(claim),
                    Err(error) => {
                        let _ = tx.send(AppEvent::SandboxFailed {
                            panel_id,
                            error: error.clone(),
                        });
                        return StartEnd::Left(error);
                    }
                }
            }
        };
        let given_up = nanosb_host::deploy::asked_work(&supervisor_sandbox_dir(&sandbox_name));
        if own_disk && given_up.is_some() {
            return start_as_it_is(config, panel_id, &tx, cancelled).await;
        }
        let end = spawn_supervisor_panel(config, panel_id, &tx, cancelled, kept).await;
        if let (Some(why), StartEnd::Ready) = (new_clone, &end) {
            let _ = tx.send(AppEvent::StayingNotice(format!(
                "{sandbox_name}: {why}, so it works in a new clone of the project."
            )));
        }
        end
    });
    let start = PanelStart {
        sandbox,
        backup: stop,
        cancel,
        task,
    };
    app.starts.insert(panel_id, start);
}

/// [`undo_start`] in the background; `tell` hears of its end
/// ([`AppEvent::PanelDown`]).
fn begin_undo(
    panel_id: u64,
    start: PanelStart,
    tell: Option<tokio::sync::mpsc::UnboundedSender<AppEvent>>,
) -> PanelUndo {
    let sandbox = start.sandbox.clone();
    let task = tokio::spawn(async move {
        let left = undo_start(start).await;
        if let Some(tx) = tell {
            let down = left.clone();
            let _ = tx.send(AppEvent::PanelDown { panel_id, down });
        }
        left
    });
    PanelUndo {
        panel_id,
        sandbox,
        task,
    }
}

/// Give `start` up and wait until nothing of it runs. One that was ready by
/// then is stopped, and its clone is its panel's. `Err`: what is left.
async fn undo_start(start: PanelStart) -> Result<(), String> {
    let _ = start.cancel.send(true);
    let name = start.sandbox;
    match start.task.await {
        Ok(StartEnd::Undone) => Ok(()),
        Ok(StartEnd::Left(what)) => Err(format!("'{name}': {what}")),
        Ok(StartEnd::Ready) => {
            let stopped = tokio::task::spawn_blocking(move || kill_and_wait(&name, DOWN_WAIT));
            stopped.await.unwrap_or_else(|e| Err(e.to_string()))
        }
        Err(e) => Err(format!("the start of '{name}' ended: {e}")),
    }
}

/// What to say of the clones that only the records of the sandbox in `dir` name,
/// before a start writes them anew: such a clone stays as it is. It may be another
/// project's, whose sandbox had the same name, or a saved session's.
pub(crate) fn clones_left(name: &str, dir: &std::path::Path) -> Vec<String> {
    use nanosb_host::clone_ops::{cleanup_command, clones_of};
    let mut left = clones_of(dir);
    // The user was told of those when they chose to keep them.
    left.retain(|clone| !sandbox::project::is_kept_clone(clone));
    let say = |clone: &std::path::PathBuf| {
        // Where it was when the clone was made, if it was moved since.
        let of = sandbox::project::leftover_clone_project(clone);
        let of = of.map_or("its project".to_string(), |p| p.display().to_string());
        let sessions = sandbox::session::NamedIn::all(clone);
        let session = sessions.iter().find(|s| s.resumes(clone));
        let saved = nanosb_host::clone_ops::saved_as(dir, clone);
        let saved = match saved.is_empty() {
            true => String::new(),
            false => format!(" Its commits are in that project as {}.", saved.join(", ")),
        };
        let clone = clone.display().to_string();
        let how = match session {
            Some(session) => format!("It is still wanted: {}.", session.how_to_resume()),
            None => format!(
                "`{}` saves its work to that project and removes the clone.",
                cleanup_command(&clone)
            ),
        };
        format!(
            "{name}: an earlier sandbox of this name worked in the clone {clone} of {of}. \
             It is not used now, and stays as it is.{saved} {how}"
        )
    };
    left.iter().map(say).collect()
}

/// Tear down the clone a start made that has no sandbox yet.
fn undo_clone(
    starting: &nanosb_host::starting::StartClaim,
    project: Option<sandbox::ProjectMount>,
) -> StartEnd {
    let undo = nanosb_host::agent::undo_clone;
    match project.map(|mut pm| (undo(starting, &mut pm), pm.worktree_base)) {
        Some((Err(e), clone)) => StartEnd::Left(format!(
            "its clone {} was kept: {e}",
            clone.unwrap_or_default().display()
        )),
        _ => StartEnd::Undone,
    }
}

/// Start the stopped sandbox of a panel from its records, as `nanosb restart` does:
/// nothing of it is made again, and it goes on with its own disk. The agent's terminal
/// is opened as in any other.
async fn start_as_it_is(
    config: sandbox::AgentSandboxConfig,
    panel_id: u64,
    tx: &tokio::sync::mpsc::UnboundedSender<AppEvent>,
    cancelled: tokio::sync::watch::Receiver<bool>,
) -> StartEnd {
    use crate::deploy;
    let name = config.sandbox.name.clone();
    let dir = supervisor_sandbox_dir(&name);
    let message = "Starting it with the work on its own disk...".into();
    let _ = tx.send(AppEvent::SandboxCreating { panel_id, message });
    let start = {
        let (name, dir, config) = (name.clone(), dir.clone(), config.clone());
        move || -> anyhow::Result<_> {
            let env = &config.sandbox.env;
            let mut given = restart_env(&dir, &name, env)
                .map_err(anyhow::Error::msg)?
                .unwrap_or_default();
            given.extend(env.clone());
            let env = deploy::StartEnv {
                given: Some(&given).filter(|given| !given.is_empty()),
                users_shell: true,
                ..Default::default()
            };
            let gone = &|| *cancelled.borrow();
            deploy::restart_unless(&name, env, deploy::SUPERVISOR_START_TIMEOUT_SECS, gone)?;
            nanosb_host::agent::terminal_of(&config, &dir)
        }
    };
    let started = tokio::task::spawn_blocking(start).await;
    let exec_pty = match started.unwrap_or_else(|e| Err(e.into())) {
        Ok(exec_pty) => exec_pty,
        Err(e) => {
            let error = format!("{e:#}");
            let _ = tx.send(AppEvent::SandboxFailed { panel_id, error });
            return StartEnd::Undone;
        }
    };
    let short_id = name.chars().take(8).collect::<String>();
    let _ = tx.send(AppEvent::SupervisorReady {
        panel_id,
        name,
        short_id,
        project_mount: None,
        joined: false,
        exec_pty,
    });
    StartEnd::Ready
}

/// Spawn a supervisor-managed sandbox for a TUI panel and attach its console.
///
/// Mirrors `nanosb run`'s next-mode path: plan the deploy, materialize mounts
/// and config files, spawn the detached supervisor, wait for it to report
/// `Running`, then emit `AppEvent::SupervisorReady` so the panel attaches.
///
/// The plan / materialize / spawn / project-mount steps are the shared
/// `nanosb_host::agent` implementation (also behind `create_agent`, the desktop
/// entry point); this wrapper only adds the TUI's async waiting and events.
/// It works in the project clone `kept`, which stays if the start fails, else in
/// one made here.
pub(crate) async fn spawn_supervisor_panel(
    config: sandbox::AgentSandboxConfig,
    panel_id: u64,
    tx: &tokio::sync::mpsc::UnboundedSender<AppEvent>,
    mut cancelled: tokio::sync::watch::Receiver<bool>,
    kept: Option<sandbox::ProjectMount>,
) -> StartEnd {
    use crate::deploy;
    use nanosb_host::agent;

    let name = config.sandbox.name.clone();
    let sandbox_dir = supervisor_sandbox_dir(&name);

    let _ = tx.send(AppEvent::SandboxCreating {
        panel_id,
        message: "Planning deploy...".into(),
    });

    // Held until the sandbox runs. It may wait for the last run to end, unless it
    // is given up meanwhile.
    let (dir, tell, given_up) = (sandbox_dir.clone(), tx.clone(), cancelled.clone());
    let starting = match nanosb_protocol::check_sandbox_name(&name) {
        Err(e) => Err(anyhow::anyhow!(e.message)),
        Ok(()) => tokio::task::spawn_blocking(move || {
            let say = |what: &str| {
                let message = what.to_string();
                let _ = tell.send(AppEvent::SandboxCreating { panel_id, message });
            };
            let waiter = nanosb_host::starting::Waiter {
                say: &say,
                gone: &|| *given_up.borrow(),
            };
            nanosb_host::starting::claim_for(&dir, &waiter)
        })
        .await
        .unwrap_or_else(|e| Err(e.into())),
    };
    if *cancelled.borrow() {
        return StartEnd::Undone;
    }
    let starting = match starting {
        Ok(claim) => claim,
        Err(e) => {
            let _ = tx.send(AppEvent::SandboxFailed {
                panel_id,
                error: e.to_string(),
            });
            return StartEnd::Undone;
        }
    };
    if let Err(e) = agent::refuse_unsaved_disk(&sandbox_dir) {
        let _ = tx.send(AppEvent::SandboxFailed {
            panel_id,
            error: format!(
                "{e}. Or `/restart --discard-unsaved`: it is made again without that, in a clone of the project; the agent's conversations and sign-ins stay."
            ),
        });
        return StartEnd::Undone;
    }
    // Its config is written anew below: said now where that work is.
    if let Some(at) = nanosb_host::deploy::saved_work(&sandbox_dir) {
        let _ = tx.send(AppEvent::Notice(format!(
            "{name}: its earlier work, on its own disk, was saved to the project as {at}."
        )));
    }

    let made = match kept.as_ref().and_then(|k| k.worktree_base.as_ref()) {
        Some(clone) => {
            starting.works_in(clone);
            Ok(None)
        }
        None => {
            for left in clones_left(&name, &sandbox_dir) {
                let _ = tx.send(AppEvent::StayingNotice(left));
            }
            agent::create_project_mount(&config.sandbox, false, &starting)
        }
    };
    // Only one that was made here.
    let project_mount = match made {
        Ok(pm) => pm,
        Err(e) => {
            let _ = tx.send(AppEvent::SandboxFailed {
                panel_id,
                error: format!("Failed to set up project mount: {}", e),
            });
            return StartEnd::Undone;
        }
    };

    let clone = kept.as_ref().or(project_mount.as_ref());
    let prepared = prepare_panel_spawn(&config, &name, &starting, clone);
    let prepared = match prepared {
        Ok(p) => p,
        Err(e) => {
            let end = undo_clone(&starting, project_mount);
            let _ = tx.send(AppEvent::SandboxFailed {
                panel_id,
                error: e.to_string(),
            });
            return end;
        }
    };
    if *cancelled.borrow() {
        return undo_clone(&starting, project_mount);
    }

    let _ = tx.send(AppEvent::SandboxCreating {
        panel_id,
        message: booting_message(&agent::CreateProgress::booting(
            nanosb_host::supervisor::boot::ADMISSION,
            None,
            None,
        )),
    });

    let spawned = match deploy::supervisor_exe_default()
        .and_then(|exe| agent::spawn_supervisor_with_pid(&exe, &prepared.spawn, &starting))
    {
        Ok(spawned) => spawned,
        Err(e) => {
            // Nothing runs in the clone yet: tear it down (work fetched back).
            let end = undo_clone(&starting, project_mount);
            let _ = tx.send(AppEvent::SandboxFailed {
                panel_id,
                error: format!("Failed to spawn supervisor: {}", e),
            });
            return end;
        }
    };

    let client = crate::supervisor::client::SupervisorClient::new(&name);
    let booting = deploy::wait_supervisor_running_progress(
        &client,
        &spawned,
        deploy::SUPERVISOR_START_TIMEOUT_SECS,
        |boot| {
            let _ = tx.send(AppEvent::SandboxCreating {
                panel_id,
                message: booting_message(&agent::CreateProgress::from_boot(boot)),
            });
        },
    );
    let given_up = async {
        if cancelled.wait_for(|asked| *asked).await.is_err() {
            // Nobody is left who could ask.
            std::future::pending::<()>().await;
        }
    };
    // Asked first: one that is asked to give up is never ready.
    let booted = tokio::select! {
        biased;
        () = given_up => Err(anyhow::anyhow!("it was given up")),
        booted = booting => booted,
    };
    if let Err(e) = booted {
        // Stop the supervisor first (it may use the clone), then tear the
        // clone down, like the desktop's create path.
        let (stopped, pid) = (name.clone(), spawned.pid);
        let clone = project_mount.as_ref().and_then(|p| p.worktree_base.clone());
        let cleanup = tokio::task::spawn_blocking(move || {
            agent::abort_failed_create(&stopped, pid, project_mount, &starting)
        })
        .await
        .unwrap_or_else(|e| format!("cleanup failed: {e}"));
        let left =
            !client.wait_down(std::time::Duration::ZERO) || clone.is_some_and(|c| c.exists());
        let _ = tx.send(AppEvent::SandboxFailed {
            panel_id,
            error: format!("Supervisor did not start: {} ({})", e, cleanup),
        });
        return match left {
            true => StartEnd::Left(cleanup),
            false => StartEnd::Undone,
        };
    }

    let short_id = name.chars().take(8).collect::<String>();
    let _ = tx.send(AppEvent::SupervisorReady {
        panel_id,
        name,
        short_id,
        project_mount,
        joined: false,
        exec_pty: prepared.exec_pty,
    });
    StartEnd::Ready
}

/// Plan, materialize and prepare a panel's supervisor spawn. The workspace
/// mount is the project's clone (`project`), never the source folder: the
/// agent works on its `nanosb/<id>` branch and the user's folder changes only
/// through `/sync` / `/apply`.
pub(crate) fn prepare_panel_spawn(
    config: &sandbox::AgentSandboxConfig,
    name: &str,
    starting: &nanosb_host::starting::StartClaim,
    project: Option<&sandbox::ProjectMount>,
) -> anyhow::Result<nanosb_host::agent::AgentSpawn> {
    prepare_panel_spawn_on(config, name, starting, project, cfg!(windows))
}

/// [`prepare_panel_spawn`] on Windows or not.
pub(crate) fn prepare_panel_spawn_on(
    config: &sandbox::AgentSandboxConfig,
    name: &str,
    starting: &nanosb_host::starting::StartClaim,
    project: Option<&sandbox::ProjectMount>,
    windows: bool,
) -> anyhow::Result<nanosb_host::agent::AgentSpawn> {
    use nanosb_host::agent;
    let (plan, rc) = agent::deploy_plan_with_clone_on(config, starting.dir(), project, windows)
        .map_err(|e| anyhow::anyhow!("Failed to plan deploy: {}", e))?;
    agent::materialize_plan(starting, &plan)
        .map_err(|e| anyhow::anyhow!("Failed to materialize deploy plan: {}", e))?;
    agent::prepare_agent_spawn(config, name, starting, &plan, rc)
}

/// A panel's loading message for a create step, e.g.
/// `Booting microVM: Image (pulling alpine 3/10 MB)...` (the shared
/// `nanosb_host` step and boot-phase labels).
pub(crate) fn booting_message(progress: &nanosb_host::agent::CreateProgress) -> String {
    format!("{}...", progress.summary())
}

fn spawn_sandbox_destroy(sandbox_arc: Arc<Mutex<Sandbox>>) {
    tokio::spawn(async move {
        match Arc::try_unwrap(sandbox_arc) {
            Ok(mutex) => {
                let sandbox = mutex.into_inner();
                let _ = sandbox.destroy().await;
            }
            Err(arc) => {
                let mut sb = arc.lock().await;
                let _ = sb.stop().await;
            }
        }
    });
}

#[derive(Clone, Copy)]
enum LifecycleOp {
    Restart,
    Pause,
    Resume,
}

/// What a restart gives the sandbox `name` in `dir`, when that has stopped meanwhile:
/// the variables it had, from its panel, else from the shell this runs in. `None`: it
/// runs, and keeps what it has.
pub(crate) fn restart_env(
    dir: &std::path::Path,
    name: &str,
    panel: &std::collections::HashMap<String, String>,
) -> Result<Option<std::collections::HashMap<String, String>>, String> {
    use crate::supervisor::client::{Life, SupervisorClient};
    use nanosb_host::boot_env::{find, process_env, Host};
    if SupervisorClient::at(dir.to_path_buf()).life() == Life::Up {
        return Ok(None);
    }
    let origin = nanosb_host::boot_env::origin(dir);
    let had = |k: &&String| origin.env_keys.contains(k);
    let given = panel.iter().filter(|(k, _)| had(k));
    let given: std::collections::HashMap<_, _> =
        given.map(|(k, v)| (k.clone(), v.clone())).collect();
    let found = find(
        dir,
        Some(&given).filter(|g| !g.is_empty()),
        Host::of_user(&process_env),
    );
    match found.lacks() {
        // (Nobody knows what it had: its notice says so.)
        None if found.unnamed => Ok(None),
        None => Ok(Some(found.env)),
        Some(lacks) => Err(format!(
            "'{name}' was not started, as its environment can't be found: {lacks}. In a shell: nanosb restart -e NAME=VALUE {}",
            nanosb_platform::shell::word_or(name, "name")
        )),
    }
}

/// A refused restart: what to do can take several steps, so it stays until Esc.
fn say_not_restarted(app: &mut App, panel: &str, why: &str) {
    app.set_system_message_persistent(ChatMessage {
        role: MessageRole::System,
        content: format!("'{panel}' was not restarted. {why}"),
    });
}

fn handle_lifecycle(app: &mut App, target: Option<&str>, op: LifecycleOp) {
    let Some(idx) = app.resolve_panel_target(target) else {
        app.set_status_message("No panel selected.");
        return;
    };
    let display = app.panels[idx]
        .display_name
        .clone()
        .unwrap_or_else(|| app.panels[idx].agent_name.clone());
    let Some(sname) = app.panels[idx].supervisor_name().map(str::to_string) else {
        app.set_status_message(format!("'{display}' has no supervised sandbox."));
        return;
    };
    let mut env = None;
    if matches!(op, LifecycleOp::Restart) {
        // Refused before anything is stopped.
        let dir = nanosb_host::supervisor::sandbox_dir(&sname);
        let checked = nanosb_host::agent::check_restart(&dir)
            .and_then(|()| restart_env(&dir, &sname, &app.panels[idx].env));
        match checked {
            Ok(found) => env = found,
            Err(why) => {
                say_not_restarted(app, &display, &why);
                return;
            }
        }
    }
    // (One that has stopped has no socket of its own.)
    let client = match env {
        Some(_) => nanosb_client::SandboxClient::local(),
        None => nanosb_client::SandboxClient::for_sandbox(&sname),
    };
    let result = client.and_then(|client| {
        let sandbox = client.sandbox(&sname);
        match op {
            LifecycleOp::Restart => match &env {
                Some(env) => sandbox.restart_with_env(env),
                None => sandbox.restart(),
            },
            LifecycleOp::Pause => sandbox.pause(),
            LifecycleOp::Resume => sandbox.resume(),
        }
    });
    let verb = match op {
        LifecycleOp::Restart => "Restarted",
        LifecycleOp::Pause => "Paused",
        LifecycleOp::Resume => "Resumed",
    };
    match result {
        Ok(()) => {
            app.set_status_message(format!("{verb} '{display}'."));
            if matches!(op, LifecycleOp::Restart) {
                begin_task_again(&mut app.panels[idx]);
            }
            if !matches!(op, LifecycleOp::Resume) {
                app.panels[idx].mode = PanelMode::Loading;
                app.panels[idx].loading_message = Some(format!("{verb}."));
            }
        }
        Err(e) => app.set_status_message(format!("error: {e}")),
    }
}

/// A new run of a headless agent begins its task anew: what the panel shows too.
fn begin_task_again(panel: &mut AgentPanel) {
    if let Some(state) = panel.headless_state.as_mut() {
        *state = super::app::HeadlessState::new(&std::mem::take(&mut state.task));
    }
}

/// The clone `panel` has, in which a start with `config` goes on. `None`: a start
/// makes one, or needs none.
fn kept_clone(
    panel: &AgentPanel,
    config: &sandbox::AgentSandboxConfig,
) -> Option<sandbox::ProjectMount> {
    config.sandbox.project.as_ref()?;
    let there = |m: &&sandbox::ProjectMount| m.worktree_base.as_ref().is_some_and(|c| c.exists());
    panel.project_mount.as_ref().filter(there).cloned()
}

/// Whether the running sandbox of `panel` can be started anew where it works. Not
/// one with a clone that the panel does not know, as it joined a sandbox that ran and
/// whose records did not say.
fn can_rerun(panel: &AgentPanel) -> bool {
    let config = panel.original_config.as_ref();
    panel.supervisor_name().is_some()
        && config.is_some_and(|c| {
            c.sandbox.project.is_none()
                || nanosb_host::agent::works_in_folder(&c.sandbox)
                || kept_clone(panel, c).is_some()
        })
}

/// Why the sandbox of `panel` can't be started now.
fn busy(app: &App, panel_id: u64) -> Option<&'static str> {
    if app.starts.contains_key(&panel_id) {
        return Some("Its sandbox is still being started.");
    }
    let saving = app.saving.contains_key(&panel_id);
    saving.then_some("Its project work is being saved. Try again in a moment.")
}

/// Restart panel `idx`'s running sandbox with the variables `/env` set, which an
/// in-place restart would not give it.
fn rerun_panel(app: &mut App, idx: usize, tx: &mpsc::UnboundedSender<AppEvent>) {
    let panel = &app.panels[idx];
    let Some(config) = panel.original_config.clone() else {
        return;
    };
    let panel_id = panel.panel_id;
    if let Some(why) = busy(app, panel_id) {
        app.set_status_message(why);
        return;
    }
    let dir = nanosb_host::supervisor::sandbox_dir(&config.sandbox.name);
    if let Err(why) = nanosb_host::agent::check_restart_mounts(&dir) {
        say_not_restarted(app, &config.sandbox.name, &why);
        return;
    }
    show_reconnecting(&mut app.panels[idx]);
    start_panel_as(app, config, panel_id, true, None, tx);
}

/// `panel` waits for a new terminal.
fn show_reconnecting(panel: &mut AgentPanel) {
    panel.terminal = None;
    panel.terminal_handle = None;
    panel.opened_urls.clear();
    panel.pending_urls.clear();
    // The user asked for it, and may want to sign in.
    panel.sign_ins.clear();
    panel.forwarded_ports.clear();
    panel.reconnecting = true;
    panel.reconnect_attempts = 0;
    panel.mode = PanelMode::Loading;
    panel.loading_error = None;
    panel.exited = None;
    panel.loading_tick = 0;
}

/// What ends with the run of the sandbox `name` ([`nanosb_host::agent::ends_with_run`]),
/// before the TUI stops it.
fn ends_with_run(name: &str) -> Option<String> {
    nanosb_host::agent::ends_with_run(&supervisor_sandbox_dir(name))
}

/// What names the panel that `command` is about, for one that can end its sandbox's run.
fn target_of(command: &mut Command) -> Option<&mut Option<String>> {
    match command {
        Command::Stop { target }
        | Command::Kill { panel: target, .. }
        | Command::Restart { target, .. } => Some(target),
        _ => None,
    }
}

/// The panel that `command` is about, if it is about one.
fn panel_of(app: &App, command: &Command) -> Option<usize> {
    let mut command = command.clone();
    app.resolve_panel_target(target_of(&mut command)?.as_deref())
}

/// The sandboxes whose run `command` ends, for good: a restart in place does not.
fn runs_it_ends(app: &App, command: &Command) -> Vec<String> {
    let panels: Vec<&AgentPanel> = match command {
        Command::Quit if app.input_focus == InputFocus::Panel => Vec::new(),
        Command::Quit | Command::Destroy => app.panels.iter().collect(),
        _ => {
            let one = panel_of(app, command).map(|i| &app.panels[i]);
            let restart = matches!(command, Command::Restart { .. });
            one.into_iter().filter(|p| !restart || reruns(p)).collect()
        }
    };
    let names = panels.into_iter().filter_map(|p| p.supervisor_name());
    names.map(str::to_string).collect()
}

/// Whether a /restart of `panel`'s sandbox, which runs, stops it and starts it anew.
fn reruns(panel: &AgentPanel) -> bool {
    // (One that is told to stop may run yet.)
    (panel.env_changed || panel.stop_asked) && can_rerun(panel)
}

/// Before `command`: whether it waits for a yes, as files end with the run it ends.
fn asks_first(app: &mut App, command: &Command) -> bool {
    let names = runs_it_ends(app, command);
    let ends: Vec<_> = names.iter().filter_map(|n| ends_with_run(n)).collect();
    if ends.is_empty() {
        return false;
    }
    let question = format!("{}\nEnd it now? (y/n)", ends.join("\n"));
    app.offered_end = Some(super::app::OfferedEnd {
        panel_id: panel_of(app, command).map(|i| app.panels[i].panel_id),
        command: command.clone(),
        sandboxes: names,
        question: question.clone(),
    });
    app.set_system_message_persistent(ChatMessage {
        role: MessageRole::System,
        content: question,
    });
    true
}

/// The user's yes to `offer`: it is for the sandboxes they were asked about. The panels
/// may be others by now.
async fn end_as_asked(
    app: &mut App,
    offer: super::app::OfferedEnd,
    tx: &mpsc::UnboundedSender<AppEvent>,
) {
    let mut command = offer.command;
    let asked = |name: &str| offer.sandboxes.iter().any(|n| n == name);
    if let Some(id) = offer.panel_id {
        let idx = app.panel_index_by_id(id);
        let idx = idx.filter(|&i| app.panels[i].supervisor_name().is_some_and(asked));
        let (Some(idx), Some(target)) = (idx, target_of(&mut command)) else {
            app.set_status_message("That sandbox has no panel any more. Nothing was stopped.");
            return;
        };
        *target = Some(idx.to_string());
    } else {
        let names = runs_it_ends(app, &command);
        let mut new = names.iter().filter(|name| !asked(name));
        if new.any(|name| ends_with_run(name).is_some()) && asks_first(app, &command) {
            return;
        }
    }
    carry_out(app, command, tx).await;
}

fn spawn_supervisor_stop(name: String) {
    tokio::task::spawn_blocking(move || {
        let client = crate::supervisor::client::SupervisorClient::new(&name);
        if let Err(e) = client.stop(false) {
            tracing::warn!(sandbox = %name, error = %e, "supervisor stop failed");
        }
    });
}

pub(crate) enum ReconnectPlan {
    Attach,
    Restart(Box<sandbox::AgentSandboxConfig>),
    NoSandbox,
}

pub(crate) fn plan_reconnect(panel: &AgentPanel) -> ReconnectPlan {
    let Some(name) = panel.supervisor_name() else {
        return ReconnectPlan::NoSandbox;
    };
    if !goes_on(name) {
        if let Some(config) = panel.original_config.clone() {
            return ReconnectPlan::Restart(Box::new(config));
        }
    }
    ReconnectPlan::Attach
}

/// Spawn a background task that re-attaches to `panel_id`'s supervised
/// sandbox after `delay` via the same console/exec path as the initial attach.
/// On success it sends `AppEvent::TerminalConnected` (the handler resets the retry
/// counter); on failure it sends `AppEvent::ConsoleReadError` so the handler
/// can retry within the bounded budget or give up.
#[allow(clippy::too_many_arguments)]
fn spawn_panel_reconnect(
    tx: mpsc::UnboundedSender<AppEvent>,
    panel_id: u64,
    console_name: String,
    exec_pty: Option<(std::path::PathBuf, String, Vec<String>)>,
    exec_session: Option<std::sync::Arc<super::terminal::ExecSessionTrack>>,
    cols: u16,
    rows: u16,
    delay: Duration,
) {
    tokio::spawn(async move {
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        let result = match exec_pty {
            Some((sock, program, args)) => {
                // The terminal screen is kept, so resume right after the
                // last byte it shows.
                super::terminal::connect_exec_pty_resume(
                    sock,
                    program,
                    args,
                    cols,
                    rows,
                    panel_id,
                    tx.clone(),
                    exec_session,
                )
                .await
            }
            None => {
                super::terminal::connect_console(console_name, cols, rows, panel_id, tx.clone())
                    .await
            }
        };
        match result {
            Ok(handle) => {
                let _ = tx.send(AppEvent::TerminalConnected { panel_id, handle });
            }
            Err(e) => {
                let _ = tx.send(AppEvent::ConsoleReadError {
                    panel_id,
                    error: format!("console reconnect failed: {}", e),
                });
            }
        }
    });
}

/// Handle a single key event.
pub(crate) async fn handle_key_event(
    app: &mut App,
    key: KeyEvent,
    tx: &mpsc::UnboundedSender<AppEvent>,
) {
    // The restart `/env` offers, or what a `/kill` would delete, while the question is
    // shown: y/n first.
    // (With Ctrl or Alt a key is no answer, and does what it always does.)
    let chord = KeyModifiers::CONTROL | KeyModifiers::ALT;
    let answers = matches!(
        key.code,
        KeyCode::Char('y' | 'Y' | 'n' | 'N') | KeyCode::Esc
    );
    let messages = &app.system_messages;
    let shown = |question: &str| messages.iter().any(|m| m.content == question);
    app.offered_home.take_if(|offer| !shown(&offer.question));
    if app.offered_home.is_some() && !key.modifiers.intersects(chord) {
        if let Some(offer) = app.offered_home.take_if(|_| answers) {
            app.system_messages.clear();
            let mut config = *offer.config;
            config.home_volume = match key.code {
                KeyCode::Char('y' | 'Y') => sandbox::HomeVolume::Copy,
                KeyCode::Char('n' | 'N') => sandbox::HomeVolume::Off,
                _ => return,
            };
            launch(app, *offer.panel, config, tx);
        }
        return;
    }
    let messages = &app.system_messages;
    let shown = |question: &str| messages.iter().any(|m| m.content == question);
    app.offered_end.take_if(|offer| !shown(&offer.question));
    if app.offered_end.is_some() && !key.modifiers.intersects(chord) {
        if let Some(offer) = app.offered_end.take_if(|_| answers) {
            app.system_messages.clear();
            if matches!(key.code, KeyCode::Char('y' | 'Y')) {
                Box::pin(end_as_asked(app, offer, tx)).await;
            }
        }
        return;
    }
    let restart = Command::Restart {
        target: None,
        discard_unsaved: false,
    };
    let kill = Command::Kill {
        panel: None,
        keep_clone: false,
    };
    let offers = [
        (&mut app.offered_restart, restart),
        (&mut app.offered_kill, kill),
    ];
    let mut answered = None;
    for (offered, command) in offers {
        offered.take_if(|(_, question)| !messages.iter().any(|m| m.content == *question));
        // Any other key is dropped, and it is still asked.
        if offered.is_none() || key.modifiers.intersects(chord) || answered.is_some() {
            continue;
        }
        let answer = offered.take_if(|_| answers);
        answered = Some(answer.map(|(panel_id, _)| (panel_id, command)));
    }
    if let Some(answer) = answered {
        if let Some((panel_id, command)) = answer {
            app.system_messages.clear();
            let yes = matches!(key.code, KeyCode::Char('y' | 'Y'));
            if let Some(idx) = app.panel_index_by_id(panel_id).filter(|_| yes) {
                app.focused_panel = idx;
                Box::pin(carry_out(app, command, tx)).await;
            }
        }
        return;
    }

    // Loading mode: swallow all keystrokes except navigation.
    if app.input_focus == InputFocus::Panel {
        if let Some(panel) = app.panels.get(app.focused_panel) {
            if panel.mode == PanelMode::Loading {
                match key.code {
                    KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => {
                        app.focus_prev();
                    }
                    KeyCode::BackTab => {
                        app.focus_prev();
                    }
                    KeyCode::Tab => {
                        app.focus_next();
                    }
                    KeyCode::Esc => {
                        app.focus_global();
                    }
                    KeyCode::Char('g') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        app.focus_global();
                    }
                    KeyCode::Char('f')
                        if key.modifiers.contains(KeyModifiers::CONTROL)
                            && !app.panels.is_empty() =>
                    {
                        app.zoomed = !app.zoomed;
                    }
                    _ => {} // Swallow everything else
                }
                return;
            }
        }
    }

    // Headless mode: handle scroll + navigation keys only.
    if app.input_focus == InputFocus::Panel {
        if let Some(panel) = app.panels.get(app.focused_panel) {
            if panel.mode == PanelMode::Headless {
                match key.code {
                    KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => {
                        app.focus_prev();
                    }
                    KeyCode::BackTab => {
                        app.focus_prev();
                    }
                    KeyCode::Tab => {
                        app.focus_next();
                    }
                    KeyCode::Esc => {
                        app.focus_global();
                    }
                    KeyCode::Char('g') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        app.focus_global();
                    }
                    KeyCode::Char('f') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        if !app.panels.is_empty() {
                            app.zoomed = !app.zoomed;
                        }
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        if let Some(panel) = app.panels.get_mut(app.focused_panel) {
                            if let Some(ref mut hs) = panel.headless_state {
                                hs.scroll_offset = hs.scroll_offset.saturating_sub(1);
                                hs.auto_scroll = false;
                            }
                        }
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if let Some(panel) = app.panels.get_mut(app.focused_panel) {
                            if let Some(ref mut hs) = panel.headless_state {
                                hs.scroll_offset = hs.scroll_offset.saturating_add(1);
                                hs.auto_scroll = false;
                            }
                        }
                    }
                    KeyCode::PageUp => {
                        if let Some(panel) = app.panels.get_mut(app.focused_panel) {
                            if let Some(ref mut hs) = panel.headless_state {
                                hs.scroll_offset = hs.scroll_offset.saturating_sub(20);
                                hs.auto_scroll = false;
                            }
                        }
                    }
                    KeyCode::PageDown => {
                        if let Some(panel) = app.panels.get_mut(app.focused_panel) {
                            if let Some(ref mut hs) = panel.headless_state {
                                hs.scroll_offset = hs.scroll_offset.saturating_add(20);
                                hs.auto_scroll = false;
                            }
                        }
                    }
                    KeyCode::Home => {
                        if let Some(panel) = app.panels.get_mut(app.focused_panel) {
                            if let Some(ref mut hs) = panel.headless_state {
                                hs.scroll_offset = 0;
                                hs.auto_scroll = false;
                            }
                        }
                    }
                    KeyCode::End => {
                        if let Some(panel) = app.panels.get_mut(app.focused_panel) {
                            if let Some(ref mut hs) = panel.headless_state {
                                hs.auto_scroll = true;
                            }
                        }
                    }
                    _ => {} // Swallow other keys
                }
                return;
            }
        }
    }

    // Terminal mode: forward keystrokes to the agent, intercept only navigation keys.
    if app.input_focus == InputFocus::Panel {
        if let Some(panel) = app.panels.get(app.focused_panel) {
            if panel.mode == PanelMode::Terminal && panel.terminal_handle.is_some() {
                match key.code {
                    // Intercept panel navigation keys
                    KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => {
                        app.focus_prev();
                        return;
                    }
                    KeyCode::BackTab => {
                        app.focus_prev();
                        return;
                    }
                    KeyCode::Tab => {
                        app.focus_next();
                        return;
                    }
                    // Ctrl+G: escape to global bar (Esc is forwarded to terminal)
                    KeyCode::Char('g') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        app.focus_global();
                        return;
                    }
                    // Ctrl+F: toggle zoom
                    KeyCode::Char('f') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        if !app.panels.is_empty() {
                            app.zoomed = !app.zoomed;
                        }
                        return;
                    }
                    // Sidebar navigation: Ctrl+Arrow keys
                    KeyCode::Left | KeyCode::Right if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        if app.show_sandbox_sidebar {
                            app.sidebar_files_tab = match app.sidebar_files_tab {
                                SidebarFilesTab::Modified => SidebarFilesTab::Committed,
                                SidebarFilesTab::Committed => SidebarFilesTab::Modified,
                            };
                        }
                        return;
                    }
                    KeyCode::Up if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        if app.show_sandbox_sidebar {
                            match app.sidebar_files_tab {
                                SidebarFilesTab::Modified => {
                                    app.sidebar_files_scroll = app.sidebar_files_scroll.saturating_sub(1);
                                }
                                SidebarFilesTab::Committed => {
                                    app.sidebar_committed_scroll = app.sidebar_committed_scroll.saturating_sub(1);
                                }
                            }
                        }
                        return;
                    }
                    KeyCode::Down if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        if app.show_sandbox_sidebar {
                            match app.sidebar_files_tab {
                                SidebarFilesTab::Modified => {
                                    if app.sidebar_files_scroll + 1 < app.sidebar_modified_files.len() {
                                        app.sidebar_files_scroll += 1;
                                    }
                                }
                                SidebarFilesTab::Committed => {
                                    if app.sidebar_committed_scroll + 1 < app.sidebar_committed_files.len() {
                                        app.sidebar_committed_scroll += 1;
                                    }
                                }
                            }
                        }
                        return;
                    }
                    // Ctrl+V: check clipboard for image, upload if found.
                    // If no image, forward the keystroke to the terminal.
                    // Note: Cmd+V on macOS is handled by the terminal emulator
                    // and arrives as CrosstermEvent::Paste, handled separately.
                    KeyCode::Char(ch)
                        if ((ch == 'v' || ch == 'V')
                            && (key.modifiers.contains(KeyModifiers::CONTROL)
                                || key.modifiers.contains(KeyModifiers::SUPER)))
                            // Some Windows terminals emit Ctrl+V as SYN (0x16)
                            // without reporting CONTROL in modifiers.
                            => {
                        let focused_panel = app.focused_panel;
                        let panel_mode = app
                            .panels
                            .get(focused_panel)
                            .map(|p| p.mode)
                            .unwrap_or(PanelMode::Loading);
                        tracing::info!(
                            panel_idx = focused_panel,
                            mode = ?panel_mode,
                            key_char = ?ch,
                            modifiers = ?key.modifiers,
                            "Paste key detected (Ctrl/Cmd+V)"
                        );

                        // Clone the write channel so the async task can still
                        // paste text even if terminal metadata is not ready yet.
                        let write_tx = app.panels.get(app.focused_panel)
                            .and_then(|p| p.terminal_handle.as_ref())
                            .map(|h| h.write_tx.clone());
                        let upload_info = panel_mount_root(app);
                        let tx = tx.clone();
                        tokio::spawn(async move {
                            tracing::debug!(
                                has_upload_info = upload_info.is_some(),
                                has_write_tx = write_tx.is_some(),
                                "Handling Ctrl/Cmd+V paste"
                            );

                            // Paste text immediately.
                            let text_result = tokio::task::spawn_blocking(
                                super::upload::read_clipboard_text,
                            )
                            .await;

                            let text = match text_result {
                                Ok(Ok(text)) => text,
                                Ok(Err(e)) => {
                                    tracing::debug!(error = %e, "Clipboard text read failed");
                                    String::new()
                                }
                                Err(e) => {
                                    tracing::warn!(error = %e, "Clipboard text task failed");
                                    String::new()
                                }
                            };

                            // If the clipboard holds host file path(s) (Finder copy /
                            // drag-and-drop pastes paths), upload them instead of
                            // pasting the raw host path as text.
                            let files = super::upload::detect_file_paths(&text);
                            if !files.is_empty() {
                                if let Some((panel_id, mount_root, exec_sock)) = upload_info.clone() {
                                    for f in files {
                                        super::upload::spawn_file_upload(
                                            mount_root.clone(),
                                            f,
                                            exec_sock.clone(),
                                            panel_id,
                                            tx.clone(),
                                        );
                                    }
                                    return;
                                }
                            }

                            if !text.is_empty() {
                                if let Some(ref wtx) = write_tx {
                                    let sent = send_bracketed_paste(wtx, &text);
                                    tracing::debug!(
                                        text_len = text.len(),
                                        sent,
                                        "Forwarded clipboard text as bracketed paste"
                                    );
                                } else {
                                    tracing::warn!(
                                        text_len = text.len(),
                                        "Clipboard text available but terminal write channel missing"
                                    );
                                }
                                return;
                            }

                            if let Some((panel_id, mount_root, exec_sock)) = upload_info {
                                if mount_root.is_none() {
                                    tracing::debug!("Clipboard paste produced empty text and no mount");
                                    return;
                                }
                                let image = tokio::task::spawn_blocking(
                                    super::upload::read_clipboard_image,
                                )
                                .await;
                                if let Ok(Ok((png_bytes, filename))) = image {
                                    tracing::debug!(
                                        panel_id,
                                        filename = %filename,
                                        bytes = png_bytes.len(),
                                        "Clipboard image detected; starting upload"
                                    );
                                    super::upload::spawn_bytes_upload(
                                        mount_root, png_bytes, filename, exec_sock,
                                        panel_id, tx,
                                    );
                                    return;
                                }
                            }
                            tracing::debug!("Clipboard paste produced empty text and no image");
                        });
                        return;
                    }
                    // Scrollback: Shift+PageUp/PageDown to scroll terminal history.
                    KeyCode::PageUp if key.modifiers.contains(KeyModifiers::SHIFT) => {
                        if let Some(panel) = app.panels.get_mut(app.focused_panel) {
                            if let Some(ref mut term) = panel.terminal {
                                let half_page = (panel.last_terminal_size.1 as usize / 2).max(1);
                                term.scroll_up(half_page);
                            }
                        }
                        return;
                    }
                    KeyCode::PageDown if key.modifiers.contains(KeyModifiers::SHIFT) => {
                        if let Some(panel) = app.panels.get_mut(app.focused_panel) {
                            if let Some(ref mut term) = panel.terminal {
                                let half_page = (panel.last_terminal_size.1 as usize / 2).max(1);
                                term.scroll_down(half_page);
                            }
                        }
                        return;
                    }
                    KeyCode::Home if key.modifiers.contains(KeyModifiers::SHIFT) => {
                        if let Some(panel) = app.panels.get_mut(app.focused_panel) {
                            if let Some(ref mut term) = panel.terminal {
                                term.scroll_up(usize::MAX);
                            }
                        }
                        return;
                    }
                    KeyCode::End if key.modifiers.contains(KeyModifiers::SHIFT) => {
                        if let Some(panel) = app.panels.get_mut(app.focused_panel) {
                            if let Some(ref mut term) = panel.terminal {
                                term.scroll_to_bottom();
                            }
                        }
                        return;
                    }
                    _ => {
                        // Any forwarded keystroke snaps back to live view.
                        if let Some(panel) = app.panels.get_mut(app.focused_panel) {
                            if let Some(ref mut term) = panel.terminal {
                                if term.is_scrolled_up() {
                                    term.scroll_to_bottom();
                                }
                            }
                        }
                        // Forward everything else to agent terminal.
                        let bytes = super::terminal::crossterm_key_to_bytes(key);
                        if !bytes.is_empty() {
                            if let Some(panel) = app.panels.get_mut(app.focused_panel) {
                                panel.had_interaction = true;
                                if let Some(ref handle) = panel.terminal_handle {
                                    let _ = handle.write_tx.send(bytes);
                                }
                            }
                        }
                        return;
                    }
                }
            }
        }
    }

    // Sidebar: Ctrl+Up/Down scrolls files, Ctrl+Left/Right switches tabs.
    if app.show_sandbox_sidebar && key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Up => {
                match app.sidebar_files_tab {
                    SidebarFilesTab::Modified => {
                        app.sidebar_files_scroll = app.sidebar_files_scroll.saturating_sub(1);
                    }
                    SidebarFilesTab::Committed => {
                        app.sidebar_committed_scroll =
                            app.sidebar_committed_scroll.saturating_sub(1);
                    }
                }
                return;
            }
            KeyCode::Down => {
                match app.sidebar_files_tab {
                    SidebarFilesTab::Modified => {
                        if app.sidebar_files_scroll + 1 < app.sidebar_modified_files.len() {
                            app.sidebar_files_scroll += 1;
                        }
                    }
                    SidebarFilesTab::Committed => {
                        if app.sidebar_committed_scroll + 1 < app.sidebar_committed_files.len() {
                            app.sidebar_committed_scroll += 1;
                        }
                    }
                }
                return;
            }
            KeyCode::Left | KeyCode::Right => {
                app.sidebar_files_tab = match app.sidebar_files_tab {
                    SidebarFilesTab::Modified => SidebarFilesTab::Committed,
                    SidebarFilesTab::Committed => SidebarFilesTab::Modified,
                };
                return;
            }
            _ => {}
        }
    }

    match key.code {
        // Tab / Shift+Tab: cycle focus.
        KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => {
            app.focus_prev();
        }
        KeyCode::BackTab => {
            app.focus_prev();
        }
        KeyCode::Tab => {
            app.focus_next();
        }

        // Esc: dismiss popup → dismiss autocomplete → return to global bar → close sidebar.
        KeyCode::Esc => {
            if !app.system_messages.is_empty() && !app.panels.is_empty() {
                app.system_messages.clear();
                app.system_message_ticks = None;
            } else if app.autocomplete_index.is_some() {
                app.autocomplete_index = None;
            } else if app.input_focus == InputFocus::Panel {
                app.focus_global();
            } else {
                app.show_mcp_sidebar = false;
            }
        }

        // Ctrl+C: clear the global input bar.
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            if app.input_focus == InputFocus::Global {
                app.global_input.clear();
                app.autocomplete_index = None;
                app.command_history.reset_navigation();
            }
        }

        // Shift+Enter or Alt+Enter: insert newline.
        KeyCode::Enter
            if key.modifiers.contains(KeyModifiers::SHIFT)
                || key.modifiers.contains(KeyModifiers::ALT) =>
        {
            app.handle_newline();
        }

        // Enter: accept autocomplete selection or submit.
        KeyCode::Enter => {
            // If autocomplete has a selected item, fill it into input.
            if app.autocomplete_active() {
                if let Some(idx) = app.autocomplete_index {
                    let suggestions = commands::autocomplete(app.current_input());
                    if let Some(selected) = suggestions.get(idx) {
                        let cmd_text = format!("{} ", selected);
                        match app.input_focus {
                            InputFocus::Global => {
                                app.global_input.set_text(cmd_text);
                            }
                            InputFocus::Panel => {
                                if let Some(panel) = app.focused_panel_mut() {
                                    panel.input.set_text(cmd_text);
                                }
                            }
                        }
                        app.autocomplete_index = None;
                        return;
                    }
                }
            }

            // Capture raw input before handle_submit() clears the buffer.
            let raw_input = app.current_input().to_string();

            let result = app.handle_submit();
            match result {
                SubmitResult::Command(cmd) => {
                    // Record in history (skip /clearhistory itself), a variable
                    // without its value.
                    match &cmd {
                        Command::ClearHistory => {}
                        Command::Env {
                            assignment: Some((key, _)),
                        } => app.command_history.push(&format!("/env {key}=")),
                        _ => app.command_history.push(&raw_input),
                    }
                    handle_command(app, cmd, tx).await;
                }
                SubmitResult::CommandError(msg) => {
                    app.set_system_message_timed(
                        ChatMessage {
                            role: MessageRole::System,
                            content: msg,
                        },
                        SYSTEM_POPUP_TICKS_DEFAULT,
                    );
                }
                SubmitResult::Message(_msg) => {
                    // Panels are terminal-only; messages are not sent.
                }
                SubmitResult::Empty | SubmitResult::NoPanel => {
                    // Nothing to do.
                }
            }
            app.command_history.reset_navigation();
        }

        // Cursor movement: left/right.
        KeyCode::Left => {
            app.handle_move_left();
        }
        KeyCode::Right => {
            app.handle_move_right();
        }

        // Home/End: move to start/end of current logical line.
        KeyCode::Home => {
            app.handle_home();
        }
        KeyCode::End => {
            app.handle_end();
        }

        // Delete key.
        KeyCode::Delete => {
            app.handle_delete();
        }

        // Ctrl+F: toggle zoom.
        KeyCode::Char('f') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            if !app.panels.is_empty() {
                app.zoomed = !app.zoomed;
            }
        }

        // An unbound Ctrl+letter (e.g. Ctrl+G while the global bar already
        // has focus) is not text. Ctrl+Alt stays text: Windows reports AltGr
        // as Ctrl+Alt, and AltGr types '@', '\\', '{' on many layouts.
        KeyCode::Char(_)
            if key.modifiers.contains(KeyModifiers::CONTROL)
                && !key.modifiers.contains(KeyModifiers::ALT) => {}

        // Character input.
        KeyCode::Char(c) => {
            app.handle_char(c);
        }

        // Backspace.
        KeyCode::Backspace => {
            app.handle_backspace();
        }

        // Up/Down: autocomplete → multiline input navigation → history → chat scroll.
        KeyCode::Up => {
            if app.autocomplete_active() {
                let suggestions = commands::autocomplete(app.current_input());
                if !suggestions.is_empty() {
                    let current = app.autocomplete_index.unwrap_or(0);
                    app.autocomplete_index = Some(if current == 0 {
                        suggestions.len() - 1
                    } else {
                        current - 1
                    });
                }
            } else {
                let width = app.active_input_width() as usize;
                let (row, _) = app.active_input().cursor_visual_position(width);
                if row > 0 {
                    app.handle_move_up(width);
                } else if app.input_focus == InputFocus::Global {
                    let current_text = app.global_input.text().to_string();
                    if let Some(entry) = app.command_history.navigate_up(&current_text) {
                        let entry = entry.to_string();
                        app.global_input.set_text(entry);
                    }
                }
            }
        }
        KeyCode::Down => {
            if app.autocomplete_active() {
                let suggestions = commands::autocomplete(app.current_input());
                if !suggestions.is_empty() {
                    let current = app
                        .autocomplete_index
                        .unwrap_or(suggestions.len().saturating_sub(1));
                    app.autocomplete_index = Some((current + 1) % suggestions.len());
                }
            } else {
                let width = app.active_input_width() as usize;
                let total_lines = app.active_input().visual_line_count(width);
                let (row, _) = app.active_input().cursor_visual_position(width);
                if row + 1 < total_lines {
                    app.handle_move_down(width);
                } else if app.input_focus == InputFocus::Global
                    && app.command_history.is_navigating()
                {
                    match app.command_history.navigate_down() {
                        Some(entry) => {
                            let entry = entry.to_string();
                            app.global_input.set_text(entry);
                        }
                        None => {
                            let draft = app.command_history.draft().to_string();
                            app.global_input.set_text(draft);
                        }
                    }
                }
            }
        }

        _ => {}
    }
}

/// Handle a parsed slash command.
pub(crate) async fn handle_command(
    app: &mut App,
    cmd: Command,
    tx: &mpsc::UnboundedSender<AppEvent>,
) {
    if !asks_first(app, &cmd) {
        carry_out(app, cmd, tx).await;
    }
}

/// [`handle_command`] of one that the user was asked about, if there was a question.
async fn carry_out(app: &mut App, cmd: Command, tx: &mpsc::UnboundedSender<AppEvent>) {
    Box::pin(handle_command_inner(app, cmd, tx)).await;
    surface_terminal_notes(app);
}

async fn handle_command_inner(app: &mut App, cmd: Command, tx: &mpsc::UnboundedSender<AppEvent>) {
    match cmd {
        Command::Quit => {
            if app.input_focus == InputFocus::Panel {
                if let Some(panel) = app.focused_panel_mut() {
                    panel.chat_history.push(ChatMessage {
                        role: MessageRole::System,
                        content: "Press Esc to return to the global bar, then /q to quit."
                            .to_string(),
                    });
                }
            } else {
                app.should_quit = true;
            }
        }
        Command::Help => {
            app.set_system_message_persistent(ChatMessage {
                role: MessageRole::System,
                content: commands::format_help(),
            });
        }
        Command::Close { target } => {
            let idx = match app.resolve_panel_target(target.as_deref()) {
                Some(i) => i,
                None => {
                    let msg = match target {
                        Some(t) => format!("No panel matching '{}'.", t),
                        None => "No panels to close.".to_string(),
                    };
                    app.set_system_message(ChatMessage {
                        role: MessageRole::System,
                        content: msg,
                    });
                    return;
                }
            };

            if !app.panels[idx].visible {
                app.set_status_message("Panel is already hidden.");
                return;
            }

            app.panels[idx].visible = false;
            let name = app.panels[idx]
                .display_name
                .as_deref()
                .unwrap_or(&app.panels[idx].agent_name)
                .to_string();
            app.set_status_message(format!("Hidden '{}'. Use /open to show.", name));

            if app.focused_panel == idx {
                if let Some(next) = app.next_visible_panel(idx) {
                    app.focused_panel = next;
                } else {
                    app.focused_panel = 0;
                    app.focus_global();
                    app.zoomed = false;
                }
            }
        }
        Command::Open { target } => {
            let idx = match target.as_deref() {
                None => {
                    // No arg: find the most recently hidden panel (highest index).
                    app.panels
                        .iter()
                        .enumerate()
                        .rev()
                        .find(|(_, p)| !p.visible)
                        .map(|(i, _)| i)
                }
                Some(s) => app.resolve_panel_target(Some(s)),
            };

            match idx {
                Some(i) if i < app.panels.len() => {
                    if app.panels[i].visible {
                        app.set_status_message("Panel is already visible.");
                    } else {
                        app.panels[i].visible = true;
                        let name = app.panels[i]
                            .display_name
                            .as_deref()
                            .unwrap_or(&app.panels[i].agent_name)
                            .to_string();
                        app.set_status_message(format!("Showing '{}'.", name));
                        app.focused_panel = i;
                        app.focus_panel_input();
                    }
                }
                _ => {
                    let msg = match target {
                        Some(t) => format!("No hidden panel matching '{}'.", t),
                        None => "No hidden panels.".to_string(),
                    };
                    app.set_status_message(msg);
                }
            }
        }
        Command::Focus { panel } => {
            if panel < app.panels.len() {
                if !app.panels[panel].visible {
                    app.set_status_message("Panel is hidden. Use /open to show it first.");
                } else {
                    app.focused_panel = panel;
                    app.focus_panel_input();
                }
            } else {
                app.set_system_message(ChatMessage {
                    role: MessageRole::System,
                    content: format!("No panel {}. Use /add <agent> first.", panel),
                });
            }
        }
        Command::McpToggle => {
            app.show_mcp_sidebar = !app.show_mcp_sidebar;
            if app.show_mcp_sidebar {
                app.show_sandbox_sidebar = false;
            }
        }
        Command::AddAgent {
            agent,
            image,
            tag,
            project,
            branch,
            name,
            auto_mode,
            interactive,
            prompt,
            model,
            use_env,
            env_file,
            run_as_root,
            timeout,
            permissions,
        } => {
            add_agent(
                app,
                &agent,
                image.as_deref(),
                tag.as_deref(),
                project.as_deref(),
                branch.as_deref(),
                name.as_deref(),
                auto_mode,
                interactive,
                prompt.as_deref(),
                model.as_deref(),
                &use_env,
                env_file.as_deref(),
                run_as_root,
                timeout,
                permissions.as_deref(),
                tx,
            );
        }
        Command::Env { assignment } => {
            handle_env(app, assignment);
        }
        Command::Sandboxes => {
            app.show_sandbox_sidebar = !app.show_sandbox_sidebar;
            if app.show_sandbox_sidebar {
                app.show_mcp_sidebar = false;
                app.look_at_files_soon();
            }
        }
        Command::Reconnect => {
            let panel_idx = app.focused_panel;
            // Pre-calculate panel dimensions before mutable borrow.
            let (pty_cols, pty_rows) = {
                let term_size = ratatui::crossterm::terminal::size().unwrap_or((160, 40));
                let has_sidebar = app.show_mcp_sidebar || app.show_sandbox_sidebar;
                super::grid::estimate_panel_inner_size(term_size.0, term_size.1, has_sidebar)
            };
            let busy = app
                .panels
                .get(panel_idx)
                .and_then(|p| busy(app, p.panel_id));
            if let Some(why) = busy {
                app.set_status_message(why);
                return;
            }
            let stopping = app.panels.get(panel_idx);
            if stopping.is_some_and(|p| p.stop_asked && can_rerun(p)) {
                rerun_panel(app, panel_idx, tx);
                return;
            }
            if let Some(panel) = app.panels.get_mut(panel_idx) {
                let panel_id = panel.panel_id;
                show_reconnecting(panel);

                let console_name = panel.supervisor_name().map(|s| s.to_string());
                let exec_pty = panel.exec_pty.clone();
                // The screen was cleared, so replay the session from the
                // oldest byte the guest still holds.
                let exec_session = panel.exec_session.as_ref().map(|t| {
                    std::sync::Arc::new(super::terminal::ExecSessionTrack::new(t.id.clone(), 0))
                });

                match plan_reconnect(panel) {
                    ReconnectPlan::NoSandbox => {
                        panel.loading_error = Some(
                            "No supervised sandbox for this panel. Cannot reconnect.".to_string(),
                        );
                        panel.reconnecting = false;
                    }
                    ReconnectPlan::Restart(config) => {
                        start_panel(app, *config, panel_id, tx);
                    }
                    ReconnectPlan::Attach => {
                        let name = console_name.expect("Attach implies a supervisor name");
                        let tx = tx.clone();
                        tokio::spawn(async move {
                            let result = match exec_pty {
                                Some((sock, program, args)) => {
                                    super::terminal::connect_exec_pty_resume(
                                        sock,
                                        program,
                                        args,
                                        pty_cols,
                                        pty_rows,
                                        panel_id,
                                        tx.clone(),
                                        exec_session,
                                    )
                                    .await
                                }
                                None => {
                                    super::terminal::connect_console(
                                        name,
                                        pty_cols,
                                        pty_rows,
                                        panel_id,
                                        tx.clone(),
                                    )
                                    .await
                                }
                            };
                            match result {
                                Ok(handle) => {
                                    let _ =
                                        tx.send(AppEvent::TerminalConnected { panel_id, handle });
                                }
                                Err(e) => {
                                    let _ = tx.send(AppEvent::TerminalDisconnected {
                                        panel_id,
                                        error: Some(format!("Console reconnect failed: {}", e)),
                                    });
                                }
                            }
                        });
                    }
                }
            } else {
                app.set_system_message(ChatMessage {
                    role: MessageRole::System,
                    content: "No panel focused. Use /add <agent> first.".to_string(),
                });
            }
        }
        Command::Kill { panel, keep_clone } => {
            let idx = match app.resolve_panel_target(panel.as_deref()) {
                Some(i) => i,
                None => {
                    let msg = match panel {
                        Some(t) => format!("No panel matching '{}'.", t),
                        None => "No panels to kill.".to_string(),
                    };
                    app.set_system_message(ChatMessage {
                        role: MessageRole::System,
                        content: msg,
                    });
                    return;
                }
            };

            let kill = Kill {
                panel_id: app.panels[idx].panel_id,
                said: format!("Killed '{}'.", app.panels[idx].agent_name),
                asked: true,
                keep_clone,
            };
            if start_kill(app, idx, kill, tx).is_none() {
                app.set_status_message("Another sandbox is being stopped. Try again in a moment.");
            }
        }
        Command::McpList => {
            if app.panels.is_empty() {
                app.set_system_message(ChatMessage {
                    role: MessageRole::System,
                    content: "MCP commands require an active panel. Use /add <agent> first."
                        .to_string(),
                });
            } else {
                handle_mcp_list(app).await;
            }
        }
        Command::Copy => {
            handle_copy(app);
        }
        Command::Zoom => {
            if !app.panels.is_empty() {
                app.zoomed = !app.zoomed;
            }
        }
        Command::Branches => {
            let project_dir = app.project_path.as_ref();
            if let Some(dir) = project_dir {
                let dir = dir.clone();
                let msg = tokio::task::spawn_blocking(move || {
                    let output = UserRepo::of(&dir, None).and_then(|repo| {
                        At::Own(&repo)
                            .git()
                            .args([
                                "for-each-ref",
                                "--format=%(refname)",
                                "refs/heads/nanosb/",
                                "refs/nanosb/",
                                "refs/nanosb-more/",
                            ])
                            .output()
                            .map_err(|e| e.to_string())
                    });
                    match output {
                        Ok(out) => {
                            let branches = String::from_utf8_lossy(&out.stdout);
                            if branches.trim().is_empty() {
                                "No nanosb branches or saved work found.".to_string()
                            } else {
                                // The sandboxes' saved work is under refs/nanosb.
                                format!("Nanosb branches and saved work:\n{}", branches)
                            }
                        }
                        Err(e) => format!("Failed to list branches: {}", e),
                    }
                })
                .await
                .unwrap_or_else(|e| format!("Task failed: {}", e));
                let chat_msg = ChatMessage {
                    role: MessageRole::System,
                    content: msg,
                };
                app.set_system_message(chat_msg);
            } else {
                app.set_system_message(ChatMessage {
                    role: MessageRole::System,
                    content: "No project configured. Use --project flag when launching nanosb."
                        .to_string(),
                });
            }
        }
        Command::Sync { dry_run, action } => {
            // Shared with the desktop app: nanosb_host::clone_ops.
            use nanosb_host::clone_ops;
            let panel_idx = app.focused_panel;
            if dry_run {
                let info = clone_ops::sync_dry_run(
                    app.panels
                        .get(panel_idx)
                        .and_then(|p| p.project_mount.as_ref()),
                );
                push_panel_message(app, info);
                return;
            }
            let push = |panel: &mut super::app::AgentPanel, content: String| {
                panel.chat_history.push(ChatMessage {
                    role: MessageRole::System,
                    content,
                });
            };
            match action.as_deref() {
                None => {
                    // Show sync status
                    let auto = app
                        .panels
                        .get(panel_idx)
                        .and_then(|p| p.sync_override)
                        .unwrap_or(app.settings.gitsync.auto_sync);
                    let notify = app.settings.gitsync.notify_on_commit;
                    if let Some(panel) = app.panels.get_mut(panel_idx) {
                        let msg =
                            clone_ops::sync_status(auto, notify, panel.project_mount.as_ref());
                        push(panel, msg);
                    }
                }
                Some("on") => {
                    if let Some(panel) = app.panels.get_mut(panel_idx) {
                        panel.sync_override = Some(true);
                        push(panel, clone_ops::AUTO_SYNC_ON.to_string());
                        // Create source branch if deferred
                        let created = panel
                            .project_mount
                            .as_mut()
                            .map(clone_ops::ensure_source_branch);
                        if let Some(Err(e)) = created {
                            push(panel, e);
                        }
                    }
                }
                Some("off") => {
                    if let Some(panel) = app.panels.get_mut(panel_idx) {
                        panel.sync_override = Some(false);
                        push(panel, clone_ops::AUTO_SYNC_OFF.to_string());
                    }
                }
                Some("now") => {
                    if let Some(panel) = app.panels.get_mut(panel_idx) {
                        let Some(pm) = panel.project_mount.as_mut() else {
                            push(panel, "No project mount for this panel.".to_string());
                            return;
                        };
                        // Create source branch if deferred
                        if let Err(e) = clone_ops::ensure_source_branch(pm) {
                            push(panel, e);
                            return;
                        }
                        // Fetch current state to namespaced ref (no --force needed).
                        // One fetch per clone (each sub-repo of a multi-repo project).
                        let targets = clone_ops::sync_targets(pm);
                        if !targets.is_empty() {
                            let msg =
                                tokio::task::spawn_blocking(move || {
                                    match clone_ops::sync_all(&targets) {
                                        Ok(m) | Err(m) => m,
                                    }
                                })
                                .await
                                .unwrap_or_else(|_| "Sync failed.".to_string());
                            push(panel, msg);
                        }
                    }
                }
                _ => {} // parse_gitsync already validates
            }
        }
        Command::Theme { name } => {
            use crate::tui::theme::{Theme, ThemeName, ALL_THEME_NAMES};
            match name {
                None => {
                    // List available themes with current highlighted.
                    let current = app.theme_name.to_string();
                    let list: Vec<String> = ALL_THEME_NAMES
                        .iter()
                        .map(|n| {
                            if *n == current {
                                format!("  * {} (active)", n)
                            } else {
                                format!("    {}", n)
                            }
                        })
                        .collect();
                    let msg = format!("Available themes:\n{}", list.join("\n"));
                    app.set_system_message(ChatMessage {
                        role: MessageRole::System,
                        content: msg,
                    });
                }
                Some(name_str) => {
                    // parse_theme already validated the name, but be safe.
                    match name_str.parse::<ThemeName>() {
                        Ok(tn) => {
                            app.theme = Theme::by_name(tn);
                            app.theme_name = tn;
                            app.settings.ui.theme = tn.to_string();
                            // Don't persist during tests (would clobber the real config).
                            #[cfg(not(test))]
                            let _ = app.settings.save();
                            app.set_status_message(format!("Theme set to '{}'.", tn));
                        }
                        Err(msg) => {
                            app.set_status_message(msg);
                        }
                    }
                }
            }
        }

        // ===== Skills commands =====
        Command::SkillsList | Command::SkillsShow { .. } => {
            if app.panels.is_empty() {
                app.set_system_message(ChatMessage {
                    role: MessageRole::System,
                    content: "Skills commands require an active panel. Use /add <agent> first."
                        .to_string(),
                });
            } else {
                match cmd {
                    Command::SkillsList => handle_skills_list(app).await,
                    Command::SkillsShow { name } => handle_skills_show(app, &name),
                    _ => unreachable!(),
                }
            }
        }

        // ===== Agent commands =====
        Command::AgentShow => {
            if app.panels.is_empty() {
                app.set_system_message(ChatMessage {
                    role: MessageRole::System,
                    content: "Agent commands require an active panel. Use /add <agent> first."
                        .to_string(),
                });
            } else {
                handle_agent_show(app).await;
            }
        }
        Command::AgentList => handle_agent_list(app),
        Command::AgentInfo { name } => handle_agent_info(app, &name),
        Command::Destroy => {
            // Full cleanup: teardown all projects, delete session, exit.
            // Mark for destroy so the shutdown path knows to do full teardown.
            app.destroy_on_quit = true;
            app.should_quit = true;
        }
        Command::ClearHistory => {
            app.command_history.clear();
            app.set_status_message("Command history cleared.");
        }
        Command::Projects { forget } => {
            let registry = sandbox::ProjectRegistry::load();
            match forget {
                None => {
                    // List projects.
                    let projects = registry.list();
                    if projects.is_empty() {
                        app.set_system_message(ChatMessage {
                            role: MessageRole::System,
                            content: "No projects registered. Launch nanosb with --project to register one.".to_string(),
                        });
                    } else {
                        let lines: Vec<String> = projects
                            .iter()
                            .enumerate()
                            .map(|(i, entry)| {
                                let age = {
                                    let now = chrono::Utc::now();
                                    let duration = now.signed_duration_since(entry.last_used);
                                    let secs = duration.num_seconds();
                                    if secs < 60 {
                                        format!("{}s ago", secs.max(0))
                                    } else if secs < 3600 {
                                        format!("{}m ago", duration.num_minutes())
                                    } else if secs < 86_400 {
                                        format!("{}h ago", duration.num_hours())
                                    } else {
                                        format!("{}d ago", duration.num_days())
                                    }
                                };
                                format!(
                                    "{}. {} ({}) — last used {}",
                                    i + 1,
                                    entry.display_name,
                                    entry.path,
                                    age,
                                )
                            })
                            .collect();
                        let msg = format!("Registered projects:\n{}", lines.join("\n"));
                        app.set_system_message(ChatMessage {
                            role: MessageRole::System,
                            content: msg,
                        });
                    }
                }
                Some(path) => {
                    let mut registry = registry;
                    let path = std::path::Path::new(&path);
                    if registry.forget(path) {
                        app.set_system_message(ChatMessage {
                            role: MessageRole::System,
                            content: format!("Forgot project '{}'.", path.display()),
                        });
                    } else {
                        app.set_system_message(ChatMessage {
                            role: MessageRole::System,
                            content: format!(
                                "Project '{}' was not in the registry.",
                                path.display()
                            ),
                        });
                    }
                }
            }
        }
        Command::Diff { stat } => {
            handle_diff(app, stat, tx);
        }
        Command::Status => {
            handle_git_status(app, tx);
        }
        Command::Discard => {
            handle_discard(app, tx);
        }
        Command::Mounts => {
            handle_mounts(app);
        }
        Command::Exec { args } => {
            handle_exec(app, &args);
        }
        Command::Logs { count } => {
            handle_logs(app, count);
        }
        Command::Stop { target } => {
            let idx = match app.resolve_panel_target(target.as_deref()) {
                Some(i) => i,
                None => {
                    app.set_status_message("No panel to stop.");
                    return;
                }
            };
            let name = app.panels[idx]
                .display_name
                .clone()
                .unwrap_or_else(|| app.panels[idx].agent_name.clone());
            if let Some(sname) = app.panels[idx].supervisor_name().map(str::to_string) {
                spawn_supervisor_stop(sname);
                app.set_status_message(format!(
                    "Stopped '{}'. Panel kept; use /kill to remove.",
                    name
                ));
                app.panels[idx].mode = PanelMode::Loading;
                app.panels[idx].loading_message = Some("Sandbox stopped.".into());
                app.panels[idx].stop_asked = true;
            } else {
                app.set_status_message(format!("'{}' has no supervised sandbox to stop.", name));
            }
        }
        Command::Restart {
            target,
            discard_unsaved,
        } => {
            // A stopped sandbox has no supervisor to ask: start it again from
            // the panel's config, as /reconnect does.
            let stopped = app
                .resolve_panel_target(target.as_deref())
                .filter(|&i| app.panels[i].supervisor_name().is_some_and(|n| !goes_on(n)));
            match stopped {
                Some(idx) => {
                    // A restart re-uses the saved mounts: refuse when the
                    // clone is gone (as `handle_lifecycle` does for a live one).
                    if let Some(name) = app.panels[idx].supervisor_name() {
                        let dir = nanosb_host::supervisor::sandbox_dir(name);
                        // (After a start that failed, the records name the clone
                        // that was made for it, and is gone: it gets another.)
                        let panel = &app.panels[idx];
                        let again = panel.start_failed && panel.project_mount.is_none();
                        let mounts = nanosb_host::agent::check_restart_mounts(&dir);
                        if let Err(why) = mounts.or_else(|why| again.then_some(()).ok_or(why)) {
                            let title = panel.display_name.clone();
                            let title = title.unwrap_or_else(|| panel.agent_name.clone());
                            say_not_restarted(app, &title, &why);
                            return;
                        }
                        // What only its own disk has is given up on the user's
                        // word: the start below refuses otherwise.
                        if discard_unsaved {
                            let given_up = nanosb_host::starting::claim(&dir).and_then(|claim| {
                                Ok(nanosb_host::deploy::give_up_disk_work(claim.dir())?)
                            });
                            if let Err(e) = given_up {
                                app.set_status_message(format!("error: {e}"));
                                return;
                            }
                        }
                    }
                    app.focused_panel = idx;
                    Box::pin(handle_command_inner(app, Command::Reconnect, tx)).await;
                }
                None if discard_unsaved => app.set_status_message(
                    "Stop it first (/stop): that saves its work. --discard-unsaved is for one that is stopped.",
                ),
                None => {
                    let idx = app.resolve_panel_target(target.as_deref());
                    match idx.filter(|&i| reruns(&app.panels[i])) {
                        Some(idx) => rerun_panel(app, idx, tx),
                        None => handle_lifecycle(app, target.as_deref(), LifecycleOp::Restart),
                    }
                }
            }
        }
        Command::Pause { target } => handle_lifecycle(app, target.as_deref(), LifecycleOp::Pause),
        Command::Resume { target } => handle_lifecycle(app, target.as_deref(), LifecycleOp::Resume),
        Command::Disk => {
            handle_disk_usage(app);
        }
        Command::Gc { dry_run } => {
            handle_gc(app, dry_run);
        }
        Command::Apply { force } => {
            handle_apply(app, force);
        }
        Command::Project { target } => {
            handle_project_switch(app, target.as_deref());
        }
    }
}

/// `/project [n|path]` — switch the TUI's active project (list if no target).
///
/// Existing panels keep their own project mounts; new `/add` panels and session
/// saves use the newly-active project, so panels from multiple projects coexist.
fn handle_project_switch(app: &mut App, target: Option<&str>) {
    let registry = sandbox::ProjectRegistry::load();
    let projects = registry.list();

    let resolved: Option<std::path::PathBuf> = match target {
        None => None,
        Some(t) => {
            // Numeric => registry index (1-based).
            if let Ok(n) = t.parse::<usize>() {
                projects
                    .get(n.saturating_sub(1))
                    .map(|e| std::path::PathBuf::from(&e.path))
            } else {
                let p = std::path::PathBuf::from(t);
                if p.is_dir() {
                    Some(p)
                } else {
                    app.set_status_message(format!("Not a directory: {}", t));
                    return;
                }
            }
        }
    };

    match resolved {
        Some(p) => {
            let canonical = p.canonicalize().unwrap_or(p);
            let mut reg = registry;
            let name = reg.register(&canonical);
            app.project_path = Some(canonical.clone());
            app.set_status_message(format!(
                "Active project: {} ({})",
                name,
                canonical.display()
            ));
        }
        None => {
            if projects.is_empty() {
                app.set_system_message(ChatMessage {
                    role: MessageRole::System,
                    content: "No projects registered. Use /project <path> to add one.".to_string(),
                });
            } else {
                let lines: Vec<String> = projects
                    .iter()
                    .enumerate()
                    .map(|(i, e)| format!("  {}  {}  {}", i + 1, e.display_name, e.path))
                    .collect();
                app.set_system_message(ChatMessage {
                    role: MessageRole::System,
                    content: format!(
                        "Active project: {}\nRegistered projects:\n{}\nUse /project <n|path> to switch.",
                        app.project_path
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| "(none)".to_string()),
                        lines.join("\n")
                    ),
                });
            }
        }
    }
}

/// `/apply [--force]` — merge synced agent commits (`refs/nanosb/<id>`) from the
/// source repo into the user's current branch (fast-forward-only unless forced).
/// Shared with the desktop app ([`nanosb_host::clone_ops::apply`]).
fn handle_apply(app: &mut App, force: bool) {
    use nanosb_host::clone_ops;
    let info = app
        .panels
        .get(app.focused_panel)
        .and_then(|p| p.project_mount.as_ref())
        .ok_or_else(|| clone_ops::NOTHING_TO_APPLY.to_string())
        .and_then(clone_ops::apply_target);
    let (source, nanosb_ref) = match info {
        Ok(v) => v,
        Err(why) => {
            app.set_status_message(why);
            return;
        }
    };
    let content = match clone_ops::apply(&source, &nanosb_ref, force) {
        Ok(m) | Err(m) => m,
    };
    push_panel_message(app, content);
}

/// `/disk` — report nanosb state directory sizes ([`nanosb_host::disk`])
/// under `$NANOSB_HOME` (default `~/.nanosandbox`), the root `/gc` uses.
fn handle_disk_usage(app: &mut App) {
    let root = nanosb_host::supervisor::nanosb_home();
    let lines = nanosb_host::disk::usage_lines(&nanosb_host::disk::usage(&root));
    push_panel_message(app, lines.join("\n"));
}

/// `/gc [--dry-run]` — reclaim dead supervisor dirs + unreferenced clone trees.
///
/// Scans and checks liveness under one state root, `$NANOSB_HOME` (default
/// `~/.nanosandbox`): scanning `$HOME/.nanosandbox` while checking liveness
/// under `$NANOSB_HOME` could remove a running sandbox's directory. Only dirs
/// proven dead are removed (`nanosb_host::disk::gc_may_be_live`).
fn handle_gc(app: &mut App, dry_run: bool) {
    let root = nanosb_host::supervisor::nanosb_home();
    let scan = nanosb_host::disk::gc_scan(&root);
    let failed: Vec<String> = match dry_run {
        true => Vec::new(),
        false => nanosb_host::disk::gc_remove(&root, &scan.dead_dirs)
            .into_iter()
            .filter_map(|(dir, done)| Some(format!("Kept {}: {}.", dir.display(), done.err()?)))
            .collect(),
    };

    // Clones are only reclaimed conservatively by the CLI `nanosb gc`, which can
    // cross-check saved sessions; the TUI removes only dead supervisor dirs here.
    let gone = scan.dead_dirs.len() - failed.len();
    let mut said = nanosb_host::disk::gc_message(gone, scan.clone_trees, dry_run);
    for why in failed {
        said = format!("{said} {why}");
    }
    if let Some(line) = nanosb_host::disk::kept_line(&scan.kept) {
        said = format!("{said} {line}");
    }
    push_panel_message(app, said);
}

/// Focused panel's project clone + base commit, if usable for host git.
fn focused_clone_and_base(app: &App) -> Option<(std::path::PathBuf, Option<String>)> {
    let panel = app.panels.get(app.focused_panel)?;
    let wt = panel
        .project_mount
        .as_ref()
        .and_then(|pm| pm.worktree_base.clone())?;
    Some((wt, panel.base_commit.clone()))
}

fn push_panel_message(app: &mut App, content: String) {
    if let Some(panel) = app.panels.get_mut(app.focused_panel) {
        panel.chat_history.push(ChatMessage {
            role: MessageRole::System,
            content,
        });
    } else {
        app.set_system_message(ChatMessage {
            role: MessageRole::System,
            content,
        });
    }
}

/// Read the sidebar's file lists for the focused panel in the background. If
/// that is being done already, the next tick comes back to it.
fn look_at_files_now(app: &mut App, tx: &mpsc::UnboundedSender<AppEvent>) {
    let Some(panel) = app.panels.get(app.focused_panel) else {
        app.sidebar_files_due = false;
        return;
    };
    let Some(running) = app.files_look.begin() else {
        return;
    };
    let panel_id = panel.panel_id;
    let worktree = panel
        .project_mount
        .as_ref()
        .and_then(|pm| pm.worktree_base.clone());
    let base = panel.base_commit.clone();
    app.sidebar_files_due = false;
    let tx = tx.clone();
    tokio::task::spawn_blocking(move || {
        let _running = running;
        let looked = super::app::look_at_files(worktree.as_deref(), base.as_deref());
        let _ = tx.send(AppEvent::SidebarFilesUpdated { panel_id, looked });
    });
}

/// `/diff [--stat]` — show agent changes in the focused clone vs its base commit.
fn handle_diff(app: &mut App, stat: bool, tx: &mpsc::UnboundedSender<AppEvent>) {
    let Some((wt, base)) = focused_clone_and_base(app) else {
        app.set_status_message("No project clone for this panel.");
        return;
    };
    let Some(base) = base else {
        app.set_status_message("No base commit recorded yet; agent hasn't run.");
        return;
    };
    // Host-owned review state first: the source repo's `refs/nanosb/<id>`.
    // Fall back to the (hardened) clone-local diff only when it is absent.
    let review = app
        .panels
        .get(app.focused_panel)
        .and_then(|p| p.project_mount.as_ref())
        .and_then(|pm| pm.review_target());
    in_background(app, tx, move || {
        let git = CloneGit::open(&wt).map_err(|why| format!("Refusing: {why}."))?;
        // Never let the agent-writable clone run an external diff or `textconv`
        // driver (`diff.<driver>.textconv` executes an agent-controlled command).
        let run_diff = |repo: At<'_>, range: &str| -> Option<String> {
            let mut cmd = repo.git();
            cmd.args(["diff", "--no-ext-diff", "--no-textconv", NO_SUBMODULES]);
            cmd.args([if stat { "--stat" } else { "--name-status" }, range]);
            let out = cmd.output().ok()?;
            out.status
                .success()
                .then(|| String::from_utf8_lossy(&out.stdout).to_string())
        };
        Ok(review
            .as_ref()
            .and_then(|(src, r)| run_diff(At::Own(src), &format!("{base}..{r}")))
            .or_else(|| run_diff(At::Clone(&git), &format!("{base}..HEAD")))
            .map(|s| match s.trim().is_empty() {
                true => "No changes since base.".to_string(),
                false => s,
            })
            .unwrap_or_else(|| "git diff failed.".to_string()))
    });
}

/// Run `work`, which runs git, off the event loop: what it says goes to the
/// focused panel then, why it did not to the status line.
fn in_background(
    app: &App,
    tx: &mpsc::UnboundedSender<AppEvent>,
    work: impl FnOnce() -> Result<String, String> + Send + 'static,
) {
    let panel_id = app.panels.get(app.focused_panel).map(|p| p.panel_id);
    let tx = tx.clone();
    tokio::task::spawn_blocking(move || {
        let _ = tx.send(AppEvent::PanelText {
            panel_id,
            text: work(),
        });
    });
}

/// `/status` — branch, dirty files, and sync state for the focused panel.
fn handle_git_status(app: &mut App, tx: &mpsc::UnboundedSender<AppEvent>) {
    let Some((wt, base)) = focused_clone_and_base(app) else {
        app.set_status_message("No project clone for this panel.");
        return;
    };
    let auto = app
        .panels
        .get(app.focused_panel)
        .and_then(|p| p.sync_override)
        .unwrap_or(app.settings.gitsync.auto_sync);
    in_background(app, tx, move || {
        let git = CloneGit::open(&wt).map_err(|why| format!("Refusing: {why}."))?;
        let branch = git.branch().unwrap_or("HEAD").to_string();
        let dirty = At::Clone(&git)
            .git()
            .args(["status", "--porcelain", NO_SUBMODULES])
            .output()
            .ok()
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .count()
            })
            .unwrap_or(0);
        Ok(format!(
            "Branch: {}\nBase: {}\nDirty files: {}\nAuto-sync: {}\nApply with /apply after reviewing /diff.",
            branch,
            base.as_deref().unwrap_or("<none>"),
            dirty,
            if auto { "ON" } else { "OFF" },
        ))
    });
}

/// `/discard` — reset the clone working tree to the recorded base commit.
fn handle_discard(app: &mut App, tx: &mpsc::UnboundedSender<AppEvent>) {
    let Some((wt, base)) = focused_clone_and_base(app) else {
        app.set_status_message("No project clone for this panel.");
        return;
    };
    let base = match base {
        Some(b) => b,
        None => {
            app.set_status_message("No base commit to discard to.");
            return;
        }
    };
    let sandbox = app
        .panels
        .get(app.focused_panel)
        .and_then(|p| p.supervisor_name())
        .map(str::to_string);
    // The guest can take its time, and a start that has not said yet what it works in
    // is waited for.
    let panel_id = app.panels.get(app.focused_panel).map(|p| p.panel_id);
    let tx = tx.clone();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let by_host = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (asked, begun) = (stop.clone(), by_host.clone());
    let task = tokio::task::spawn_blocking(move || {
        let leaves = || asked.load(std::sync::atomic::Ordering::SeqCst);
        let guest = || {
            use nanosb_host::clone_ops::Guest;
            let sock = sandbox
                .as_deref()
                .map(|n| supervisor_sandbox_dir(n).join("exec.sock"));
            let Some(sock) = sock.filter(|p| p.exists()) else {
                return Guest::NotAsked;
            };
            // One that is paused does not answer: the reset would run once it is resumed,
            // over newer work.
            let answers =
                runtime::exec::ExecClient::new(&sock).with_io_timeout(Duration::from_secs(5));
            let client = runtime::exec::ExecClient::new(&sock);
            let place = sandbox
                .as_deref()
                .map(|n| nanosb_host::agent::project_place(&supervisor_sandbox_dir(n)));
            let place = place.unwrap_or_else(|| sandbox::deploy::GUEST_HOME.into());
            let args = nanosb_host::clone_ops::discard_guest_args_at(&place, &base);
            if answers.probe().is_err() {
                return Guest::NotAsked;
            }
            match client.exec("git", &args) {
                Ok(done) if done.exit_code == 0 => Guest::Done,
                _ => Guest::Failed,
            }
        };
        let sandbox = sandbox.as_deref();
        let asker = nanosb_host::clone_ops::Asker {
            leaves: &leaves,
            // `/quit` and `/kill` kill it.
            down_within: &|| DOWN_WAIT + DISCARD_WAIT / 2,
            host_begins: &|| begun.store(true, std::sync::atomic::Ordering::SeqCst),
        };
        let text = nanosb_host::clone_ops::discard(&wt, &base, sandbox, &asker, guest);
        let said = text.clone();
        let _ = tx.send(AppEvent::PanelText { panel_id, text });
        said
    });
    app.discards.retain(|d| !d.task.is_finished());
    app.discards.push(super::app::Discard {
        panel_id,
        stop,
        by_host,
        task,
    });
}

/// Where the panel's sandbox has its project.
fn panel_project_place(panel: &super::app::AgentPanel) -> String {
    let project = panel.original_config.as_ref();
    project
        .and_then(|c| c.sandbox.project.as_ref())
        .map_or(sandbox::deploy::GUEST_HOME, |p| &p.mount_point)
        .to_string()
}

/// `/mounts` — show the virtiofs/mount surface for the focused panel.
fn handle_mounts(app: &mut App) {
    let panel = match app.panels.get(app.focused_panel) {
        Some(p) => p,
        None => {
            app.set_status_message("No focused panel.");
            return;
        }
    };
    let place = panel_project_place(panel);
    let lines = nanosb_host::clone_ops::mount_lines(&nanosb_host::clone_ops::mounts_at(
        panel.project_mount.as_ref(),
        &place,
    ));
    push_panel_message(app, lines.join("\n"));
}

/// `/exec <cmd...>` — run a command in the sandbox over the exec channel.
fn handle_exec(app: &mut App, args: &[String]) {
    if args.is_empty() {
        app.set_status_message("Usage: /exec <command> [args...]");
        return;
    }
    let sock = app
        .panels
        .get(app.focused_panel)
        .and_then(|p| p.exec_pty.as_ref())
        .map(|(sock, _, _)| sock.clone());
    let sock = match sock {
        Some(s) => s,
        None => {
            app.set_status_message(
                "This sandbox has no exec channel (only interactive/`--exec` sandboxes do).",
            );
            return;
        }
    };
    let program = args[0].clone();
    let rest: Vec<String> = args[1..].to_vec();
    let arg_refs: Vec<&str> = rest.iter().map(String::as_str).collect();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let client = runtime::exec::ExecClient::new(sock);
        client.exec(&program, &arg_refs)
    }));
    match result {
        Ok(Ok(res)) => {
            let mut content = String::new();
            if !res.stdout.is_empty() {
                content.push_str(&res.stdout);
            }
            if !res.stderr.is_empty() {
                content.push_str(&format!("\n[stderr]\n{}", res.stderr));
            }
            if content.trim().is_empty() {
                content = format!("(exit {})", res.exit_code);
            }
            push_panel_message(app, content);
        }
        Ok(Err(e)) => app.set_status_message(format!("exec failed: {}", e)),
        Err(_) => app.set_status_message("exec failed unexpectedly."),
    }
}

/// `/logs [n]` — show the last `n` lines of the sandbox console log.
fn handle_logs(app: &mut App, count: Option<usize>) {
    let name = app
        .panels
        .get(app.focused_panel)
        .and_then(|p| p.supervisor_name())
        .map(str::to_string);
    let name = match name {
        Some(n) => n,
        None => {
            app.set_status_message("No supervised sandbox for this panel.");
            return;
        }
    };
    let client = crate::supervisor::client::SupervisorClient::new(&name);
    let n = count.unwrap_or(50);
    match client.read_log_tail(n) {
        Ok(text) => {
            let content = if text.trim().is_empty() {
                "(console log is empty)".to_string()
            } else {
                text
            };
            push_panel_message(app, content);
        }
        Err(e) => app.set_status_message(format!("Failed to read logs: {}", e)),
    }
}

/// Copy focused panel content to the system clipboard.
fn handle_copy(app: &mut App) {
    let panel = match app.focused_panel_mut() {
        Some(p) => p,
        None => {
            app.set_system_message(ChatMessage {
                role: MessageRole::System,
                content: "No panel focused. Use /add <agent> first.".to_string(),
            });
            return;
        }
    };

    // Collect text to copy.
    let text = if panel.mode == PanelMode::Terminal {
        // Terminal mode: copy the vt100 screen buffer contents.
        panel
            .terminal
            .as_ref()
            .map(|t| t.screen().contents())
            .unwrap_or_default()
    } else {
        // Chat mode: copy chat history.
        panel
            .chat_history
            .iter()
            .map(|msg| match msg.role {
                MessageRole::User => format!("You: {}", msg.content),
                MessageRole::Agent => msg.content.clone(),
                MessageRole::System => format!("! {}", msg.content),
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    if text.is_empty() {
        panel.chat_history.push(ChatMessage {
            role: MessageRole::System,
            content: "Nothing to copy.".to_string(),
        });
        return;
    }

    // Write to system clipboard via platform command.
    let result = copy_to_clipboard(&text);
    // Re-borrow panel after the clipboard operation.
    if let Some(panel) = app.focused_panel_mut() {
        match result {
            Ok(()) => {
                panel.chat_history.push(ChatMessage {
                    role: MessageRole::System,
                    content: format!("Copied {} chars to clipboard.", text.len()),
                });
            }
            Err(e) => {
                panel.chat_history.push(ChatMessage {
                    role: MessageRole::System,
                    content: format!("Failed to copy: {}", e),
                });
            }
        }
    }
}

/// Write text to the system clipboard using platform-specific commands.
/// Copy text to system clipboard without blocking the async event loop.
///
/// Uses `arboard` (cross-platform Rust clipboard library) instead of
/// spawning external processes like `pbcopy` / `xclip`.
fn copy_to_clipboard(text: &str) -> std::result::Result<(), String> {
    arboard::Clipboard::new()
        .map_err(|e| format!("clipboard: {}", e))?
        .set_text(text.to_string())
        .map_err(|e| format!("clipboard set: {}", e))
}

/// Get the focused panel's id, project mount root and exec socket, if available.
fn panel_mount_root(
    app: &App,
) -> Option<(
    u64,
    Option<super::upload::MountRoot>,
    Option<std::path::PathBuf>,
)> {
    let idx = app.focused_panel;
    let panel = app.panels.get(idx)?;
    let mount_root = panel
        .project_mount
        .as_ref()
        .and_then(|pm| pm.worktree_base.clone())
        .map(|host| super::upload::MountRoot {
            host,
            guest: panel_project_place(panel),
        });
    let exec_sock = panel
        .supervisor_name()
        .map(|n| supervisor_sandbox_dir(n).join("exec.sock"))
        .filter(|p| p.exists());
    Some((panel.panel_id, mount_root, exec_sock))
}

/// Handle a bracketed paste event.
///
/// On macOS, Cmd+V is intercepted by the terminal emulator and arrives here
/// as a `CrosstermEvent::Paste`. When the clipboard contains only an image
/// (no text), the terminal sends an empty paste — we detect that and check
/// the clipboard for an image to upload.
fn handle_paste_event(app: &mut App, text: String, tx: &mpsc::UnboundedSender<AppEvent>) {
    tracing::info!(
        text_len = text.len(),
        focused_panel = app.focused_panel,
        input_focus = ?app.input_focus,
        "Processing paste event"
    );

    // If focus is on the global input bar, insert the text there.
    if app.input_focus == InputFocus::Global {
        app.global_input.insert_str(&text);
        tracing::debug!(text_len = text.len(), "Inserted paste into global input");
        return;
    }

    // In Terminal mode: if the paste is empty (image-only clipboard via Cmd+V),
    // check the clipboard for an image to upload.
    if text.is_empty() {
        if let Some((panel_id, mount_root, exec_sock)) = panel_mount_root(app) {
            if mount_root.is_none() {
                tracing::debug!("Empty paste ignored: no project mount for panel");
                return;
            }
            let tx = tx.clone();
            tokio::spawn(async move {
                tracing::debug!(panel_id, "Empty paste; checking clipboard image");
                let result = tokio::task::spawn_blocking(super::upload::read_clipboard_image).await;
                match result {
                    Ok(Ok((png_bytes, filename))) => {
                        tracing::debug!(
                            panel_id,
                            filename = %filename,
                            bytes = png_bytes.len(),
                            "Empty paste resolved to clipboard image upload"
                        );
                        super::upload::spawn_bytes_upload(
                            mount_root, png_bytes, filename, exec_sock, panel_id, tx,
                        );
                    }
                    Ok(Err(e)) => {
                        tracing::debug!(panel_id, error = %e, "No clipboard image for empty paste");
                        let _ = tx.send(AppEvent::UploadFailed { panel_id, error: e });
                    }
                    Err(e) => {
                        tracing::warn!(panel_id, error = %e, "Clipboard image task failed for empty paste");
                        let _ = tx.send(AppEvent::UploadFailed {
                            panel_id,
                            error: format!("Clipboard task panicked: {}", e),
                        });
                    }
                }
            });
        } else {
            tracing::debug!("Empty paste ignored: no panel info available");
        }
        return;
    }

    // Forward pasted text to the terminal wrapped in bracketed-paste escape
    // sequences (\x1b[200~ ... \x1b[201~).  Shells that support bracketed
    // paste (bash 4.4+, zsh, fish) buffer the entire paste and process it
    // in one shot instead of interpreting each character individually, which
    // dramatically speeds up large pastes.
    if let Some(panel) = app.panels.get(app.focused_panel) {
        if panel.mode == PanelMode::Terminal {
            if let Some(ref handle) = panel.terminal_handle {
                let sent = send_bracketed_paste(&handle.write_tx, &text);
                tracing::debug!(
                    panel_idx = app.focused_panel,
                    text_len = text.len(),
                    sent,
                    "Forwarded Crossterm paste to terminal"
                );
            }
        }
    }
}

fn send_bracketed_paste(write_tx: &mpsc::UnboundedSender<Vec<u8>>, text: &str) -> bool {
    let mut buf = Vec::with_capacity(text.len() + 12);
    buf.extend_from_slice(b"\x1b[200~");
    buf.extend_from_slice(text.as_bytes());
    buf.extend_from_slice(b"\x1b[201~");
    write_tx.send(buf).is_ok()
}

/// Handle a mouse event for panel-scoped text selection.
pub(crate) fn handle_mouse_event(app: &mut App, mouse: MouseEvent) {
    let x = mouse.column;
    let y = mouse.row;

    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            // Clear any existing selection.
            app.mouse_selection = None;

            // Find which panel inner area contains (x, y).
            if let Some((panel_idx, inner_area)) = find_panel_at(app, x, y) {
                // Convert absolute coords to panel-relative terminal coords.
                let term_col = x.saturating_sub(inner_area.x);
                let term_row = y.saturating_sub(inner_area.y);

                // Only start selection in terminal mode panels.
                if app
                    .panels
                    .get(panel_idx)
                    .is_some_and(|p| p.mode == PanelMode::Terminal && p.terminal.is_some())
                {
                    app.mouse_selection = Some(MouseSelection {
                        panel_idx,
                        start: (term_row, term_col),
                        end: (term_row, term_col),
                        dragging: true,
                    });
                }

                // Focus the clicked panel.
                if panel_idx != app.focused_panel {
                    app.focused_panel = panel_idx;
                    app.input_focus = InputFocus::Panel;
                }
            }
        }

        MouseEventKind::Drag(MouseButton::Left) => {
            if let Some(ref mut sel) = app.mouse_selection {
                if sel.dragging {
                    // Find the inner area for the selection's panel.
                    let inner_area = app
                        .panel_areas
                        .iter()
                        .find(|(idx, _)| *idx == sel.panel_idx)
                        .map(|(_, area)| *area);

                    if let Some(inner_area) = inner_area {
                        // Clamp to panel boundaries and convert to term coords.
                        let clamped_x = x.clamp(
                            inner_area.x,
                            inner_area.x + inner_area.width.saturating_sub(1),
                        );
                        let clamped_y = y.clamp(
                            inner_area.y,
                            inner_area.y + inner_area.height.saturating_sub(1),
                        );
                        let term_col = clamped_x.saturating_sub(inner_area.x);
                        let term_row = clamped_y.saturating_sub(inner_area.y);
                        sel.end = (term_row, term_col);
                    }
                }
            }
        }

        MouseEventKind::Up(MouseButton::Left) => {
            if let Some(ref mut sel) = app.mouse_selection {
                sel.dragging = false;

                // If start == end, this was a click (no drag) — just focus, don't copy.
                if sel.start == sel.end {
                    app.mouse_selection = None;
                    return;
                }

                // Extract text from the vt100 screen and copy to clipboard.
                let (start, end) = sel.normalized();
                if let Some(panel) = app.panels.get(sel.panel_idx) {
                    if let Some(ref term) = panel.terminal {
                        let text = term
                            .screen()
                            .contents_between(start.0, start.1, end.0, end.1);
                        if !text.is_empty() {
                            let _ = copy_to_clipboard(&text);
                            app.set_status_message(format!(
                                "Copied {} chars to clipboard.",
                                text.len()
                            ));
                        }
                    }
                }
            }
        }

        MouseEventKind::ScrollUp => {
            if let Some((panel_idx, _)) = find_panel_at(app, x, y) {
                if let Some(panel) = app.panels.get_mut(panel_idx) {
                    if panel.mode == PanelMode::Terminal {
                        if let Some(ref mut term) = panel.terminal {
                            term.scroll_up(3);
                        }
                    }
                }
            }
        }
        MouseEventKind::ScrollDown => {
            if let Some((panel_idx, _)) = find_panel_at(app, x, y) {
                if let Some(panel) = app.panels.get_mut(panel_idx) {
                    if panel.mode == PanelMode::Terminal {
                        if let Some(ref mut term) = panel.terminal {
                            term.scroll_down(3);
                        }
                    }
                }
            }
        }

        _ => {}
    }
}

/// Find which panel's inner area contains the given absolute coordinates.
fn find_panel_at(app: &App, x: u16, y: u16) -> Option<(usize, ratatui::layout::Rect)> {
    for &(panel_idx, area) in &app.panel_areas {
        if x >= area.x && x < area.x + area.width && y >= area.y && y < area.y + area.height {
            return Some((panel_idx, area));
        }
    }
    None
}

/// Known agent type names for CLI command resolution and API key detection.
const KNOWN_AGENTS: &[&str] = &[
    "claude",
    "codex",
    "goose",
    "cursor",
    "opencode",
    "aider",
    "gemini",
    "crush",
    "oh-my-openagent",
    "oh-my-codex",
    "oh-my-claude",
];

/// Detect the base agent type from a Docker image name.
///
/// Extracts a known agent name from image patterns like:
/// - `localhost:5050/agent-claude:latest` → `"claude"`
/// - `ghcr.io/nanosandboxai/nanosandbox/codex:v1` → `"codex"`
/// - `nanosb-goose:latest` → `"goose"`
///
/// Parse raw terminal bytes as NDJSON and update the headless state.
///
/// Each agent emits NDJSON events in a slightly different schema, but the
/// general pattern is the same: text deltas, tool calls, tool results, and
/// a final result message. This parser is best-effort — non-JSON lines
/// (shell prompts, ANSI junk) are silently ignored.
fn parse_headless_data(state: &mut super::app::HeadlessState, data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    state.line_buffer.push_str(&text);

    while let Some(newline_pos) = state.line_buffer.find('\n') {
        let line = state.line_buffer[..newline_pos].trim().to_string();
        state.line_buffer = state.line_buffer[newline_pos + 1..].to_string();

        if line.is_empty() {
            continue;
        }

        // Strip any stray ANSI escape sequences (belt-and-suspenders for non-PTY mode).
        let clean = strip_ansi_escapes(&line);
        let clean = clean.trim();
        if clean.is_empty() {
            continue;
        }

        // Try to parse as JSON. Lines that aren't JSON (shell errors,
        // stderr, escape-only chunks) are still streaming output the user
        // wants to see — surface them inline with an [exec] tag so nothing
        // is silently dropped.
        let json: serde_json::Value = match serde_json::from_str(clean) {
            Ok(v) => v,
            Err(_) => {
                if !state.agent_text.is_empty() && !state.agent_text.ends_with('\n') {
                    state.agent_text.push('\n');
                }
                state.agent_text.push_str("[exec] ");
                state.agent_text.push_str(clean);
                state.agent_text.push('\n');
                if state.status == "starting" {
                    state.status = "running".to_string();
                    state.started_at = std::time::Instant::now();
                }
                continue;
            }
        };

        // Transition from "starting" once we receive any valid JSON.
        // Also reset the elapsed timer here so it measures agent execution
        // time, not VM boot + agent CLI init time (which can be ~30s).
        if state.status == "starting" {
            state.status = "running".to_string();
            state.started_at = std::time::Instant::now();
        }

        let event_type = json.get("type").and_then(|t| t.as_str()).unwrap_or("");

        // Trace every parsed event so we can diagnose missing-output bugs.
        // Truncated to keep logs readable for long content blocks.
        tracing::info!(
            "[parse_headless] event_type={:?} raw_len={} agent_text_len={}",
            event_type,
            clean.len(),
            state.agent_text.len()
        );

        match event_type {
            // =================================================================
            // Claude Code: -p --output-format stream-json (full SSE schema)
            // =================================================================

            // Granular SSE events from --include-partial-messages.
            // The Anthropic Messages stream nests its event family under .event.type:
            //   message_start, content_block_start, content_block_delta,
            //   content_block_stop, message_delta, message_stop, ping
            "stream_event" => {
                let inner_type = json
                    .pointer("/event/type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                match inner_type {
                    "message_start" => {
                        if let Some(model) = json
                            .pointer("/event/message/model")
                            .and_then(|v| v.as_str())
                        {
                            state.status = format!("running ({})", model);
                        }
                    }
                    "content_block_start" => {
                        let block_type = json
                            .pointer("/event/content_block/type")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        match block_type {
                            "tool_use" => {
                                let name = json
                                    .pointer("/event/content_block/name")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("tool");
                                state.tool_calls.push(super::app::HeadlessToolCall {
                                    tool_name: name.to_string(),
                                    input_summary: String::new(),
                                    output_preview: String::new(),
                                    status: "running".to_string(),
                                });
                                state.status = "tool_use".to_string();
                            }
                            "thinking" => {
                                state.status = "thinking".to_string();
                            }
                            _ => {}
                        }
                    }
                    "content_block_delta" => {
                        let delta_type = json
                            .pointer("/event/delta/type")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        match delta_type {
                            "text_delta" => {
                                if let Some(text) =
                                    json.pointer("/event/delta/text").and_then(|v| v.as_str())
                                {
                                    state.agent_text.push_str(text);
                                    state.status = "thinking".to_string();
                                }
                            }
                            "thinking_delta" => {
                                if let Some(text) = json
                                    .pointer("/event/delta/thinking")
                                    .and_then(|v| v.as_str())
                                {
                                    state.agent_text.push_str(text);
                                    state.status = "thinking".to_string();
                                }
                            }
                            "input_json_delta" => {
                                if let Some(partial) = json
                                    .pointer("/event/delta/partial_json")
                                    .and_then(|v| v.as_str())
                                {
                                    if let Some(last) = state.tool_calls.last_mut() {
                                        let mut combined = last.input_summary.clone();
                                        combined.push_str(partial);
                                        last.input_summary = truncate_str(&combined, 80);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    "content_block_stop" => {
                        if !state.agent_text.is_empty() && !state.agent_text.ends_with('\n') {
                            state.agent_text.push('\n');
                        }
                    }
                    // Lifecycle markers — no payload to render.
                    "message_delta" | "message_stop" | "ping" => {}
                    // Legacy / un-nested form — preserve prior shallow extraction.
                    _ => {
                        if let Some(text) =
                            json.pointer("/event/delta/text").and_then(|v| v.as_str())
                        {
                            state.agent_text.push_str(text);
                            state.status = "thinking".to_string();
                        }
                        if let Some(name) = json
                            .pointer("/event/content_block/name")
                            .and_then(|v| v.as_str())
                        {
                            state.tool_calls.push(super::app::HeadlessToolCall {
                                tool_name: name.to_string(),
                                input_summary: String::new(),
                                output_preview: String::new(),
                                status: "running".to_string(),
                            });
                            state.status = "tool_use".to_string();
                        }
                    }
                }
            }
            // Complete assistant turn — content[] holds text, thinking, and tool_use blocks.
            "assistant" => {
                if let Some(content) = json
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(|c| c.as_array())
                {
                    for block in content {
                        let block_type = block.get("type").and_then(|t| t.as_str()).unwrap_or("");
                        match block_type {
                            "text" => {
                                if let Some(text) = block.get("text").and_then(|t| t.as_str()) {
                                    state.agent_text.push_str(text);
                                    state.agent_text.push('\n');
                                }
                            }
                            "thinking" => {
                                if let Some(text) = block.get("thinking").and_then(|t| t.as_str()) {
                                    state.agent_text.push_str(text);
                                    state.agent_text.push('\n');
                                }
                            }
                            "tool_use" => {
                                let name = block
                                    .get("name")
                                    .and_then(|n| n.as_str())
                                    .unwrap_or("unknown");
                                let input = block
                                    .get("input")
                                    .map(|v| v.to_string())
                                    .unwrap_or_default();
                                let summary = truncate_str(&input, 200);
                                if !state.agent_text.is_empty() && !state.agent_text.ends_with('\n')
                                {
                                    state.agent_text.push('\n');
                                }
                                state
                                    .agent_text
                                    .push_str(&format!("[tool:{}] {}\n", name, summary));
                                state.tool_calls.push(super::app::HeadlessToolCall {
                                    tool_name: name.to_string(),
                                    input_summary: truncate_str(&input, 80),
                                    output_preview: String::new(),
                                    status: "running".to_string(),
                                });
                                state.status = "tool_use".to_string();
                            }
                            _ => {
                                // Unknown content block — best-effort text extraction.
                                if let Some(text) = block.get("text").and_then(|t| t.as_str()) {
                                    state.agent_text.push_str(text);
                                    state.agent_text.push('\n');
                                }
                            }
                        }
                    }
                }
            }
            // Claude final result. May indicate API failure via is_error/api_error_status
            // even when subtype="success" (Claude Code emits a synthetic result on auth
            // or quota errors, e.g. "Credit balance is too low" with HTTP 400).
            "result" => {
                let is_error = json
                    .get("is_error")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let api_status = json.get("api_error_status").and_then(|v| v.as_i64());
                let result_text = json.get("result").and_then(|r| r.as_str()).unwrap_or("");

                if is_error || api_status.is_some() {
                    let header = match api_status {
                        Some(code) => format!("[error] API {}: ", code),
                        None => "[error] ".to_string(),
                    };
                    if !state.agent_text.is_empty() && !state.agent_text.ends_with('\n') {
                        state.agent_text.push('\n');
                    }
                    state.agent_text.push_str(&header);
                    state.agent_text.push_str(result_text);
                    state.agent_text.push('\n');
                    tracing::info!(
                        "[parse_headless] result is_error=true api={:?} text={:?}",
                        api_status,
                        result_text
                    );
                    state.finish("error");
                } else {
                    if !result_text.is_empty() {
                        state.agent_text.push_str(result_text);
                    }
                    tracing::info!("[parse_headless] result success len={}", result_text.len());
                    state.finish("completed");
                }
            }

            // =================================================================
            // Codex: exec --json (NDJSON streaming)
            // =================================================================

            // Lifecycle events with no content payload.
            // Surface them as visible markers so the user sees activity.
            "thread.started" | "turn.started" => {
                if !state.agent_text.is_empty() && !state.agent_text.ends_with('\n') {
                    state.agent_text.push('\n');
                }
                state.agent_text.push('[');
                state.agent_text.push_str(event_type);
                state.agent_text.push_str("]\n");
            }
            // End-of-turn — for one-shot `exec --json`, this signals run completion.
            "turn.completed" => {
                if let Some(last) = state.tool_calls.last_mut() {
                    if last.status == "running" {
                        last.status = "done".to_string();
                    }
                }
                state.finish("completed");
            }
            // Item events — the main content carriers.
            "item.started" | "item.updated" | "item.completed" => {
                if let Some(item) = json.get("item") {
                    let item_type = item.get("type").and_then(|t| t.as_str()).unwrap_or("");
                    match item_type {
                        "agent_message" | "reasoning" => {
                            // Text is at .item.text (NOT .item.content)
                            if let Some(text) = item.get("text").and_then(|t| t.as_str()) {
                                if event_type == "item.completed" {
                                    state.agent_text.push_str(text);
                                    state.agent_text.push('\n');
                                }
                            }
                            state.status = "thinking".to_string();
                        }
                        "command_execution" => {
                            if event_type == "item.started" {
                                let cmd = item
                                    .get("command")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("command");
                                if !state.agent_text.is_empty() && !state.agent_text.ends_with('\n')
                                {
                                    state.agent_text.push('\n');
                                }
                                state.agent_text.push_str(&format!("$ {}\n", cmd));
                                state.tool_calls.push(super::app::HeadlessToolCall {
                                    tool_name: "command".to_string(),
                                    input_summary: truncate_str(cmd, 80),
                                    output_preview: String::new(),
                                    status: "running".to_string(),
                                });
                                state.status = "tool_use".to_string();
                            }
                            if event_type == "item.completed" {
                                let exit_code =
                                    item.get("exit_code").and_then(|v| v.as_i64()).unwrap_or(0);
                                let output = item
                                    .get("aggregated_output")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                if !output.is_empty() {
                                    state.agent_text.push_str(&truncate_str(output, 800));
                                    if !state.agent_text.ends_with('\n') {
                                        state.agent_text.push('\n');
                                    }
                                }
                                if exit_code != 0 {
                                    state
                                        .agent_text
                                        .push_str(&format!("[exit {}]\n", exit_code));
                                }
                                if let Some(last) = state.tool_calls.last_mut() {
                                    last.status = if exit_code == 0 {
                                        "done".to_string()
                                    } else {
                                        "error".to_string()
                                    };
                                    if !output.is_empty() {
                                        last.output_preview = truncate_str(output, 120);
                                    }
                                }
                            }
                        }
                        "file_change" => {
                            if event_type == "item.started" {
                                let path =
                                    item.get("path").and_then(|v| v.as_str()).unwrap_or("file");
                                if !state.agent_text.is_empty() && !state.agent_text.ends_with('\n')
                                {
                                    state.agent_text.push('\n');
                                }
                                state.agent_text.push_str(&format!("[file] {}\n", path));
                                state.tool_calls.push(super::app::HeadlessToolCall {
                                    tool_name: "file_change".to_string(),
                                    input_summary: truncate_str(path, 80),
                                    output_preview: String::new(),
                                    status: "running".to_string(),
                                });
                                state.status = "tool_use".to_string();
                            }
                            if event_type == "item.completed" {
                                let summary = item
                                    .get("diff")
                                    .or_else(|| item.get("summary"))
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                if !summary.is_empty() {
                                    state.agent_text.push_str(&truncate_str(summary, 400));
                                    if !state.agent_text.ends_with('\n') {
                                        state.agent_text.push('\n');
                                    }
                                }
                                if let Some(last) = state.tool_calls.last_mut() {
                                    last.status = "done".to_string();
                                    if !summary.is_empty() {
                                        last.output_preview = truncate_str(summary, 120);
                                    }
                                }
                            }
                        }
                        "mcp_tool_call" | "web_search" => {
                            if event_type == "item.started" {
                                let name = item
                                    .get("tool")
                                    .or_else(|| item.get("type"))
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("tool");
                                let input = item
                                    .get("arguments")
                                    .or_else(|| item.get("query"))
                                    .map(|v| v.to_string())
                                    .unwrap_or_default();
                                if !state.agent_text.is_empty() && !state.agent_text.ends_with('\n')
                                {
                                    state.agent_text.push('\n');
                                }
                                state.agent_text.push_str(&format!(
                                    "[{}] {}\n",
                                    name,
                                    truncate_str(&input, 200)
                                ));
                                state.tool_calls.push(super::app::HeadlessToolCall {
                                    tool_name: name.to_string(),
                                    input_summary: truncate_str(&input, 80),
                                    output_preview: String::new(),
                                    status: "running".to_string(),
                                });
                                state.status = "tool_use".to_string();
                            }
                            if event_type == "item.completed" {
                                let output = item
                                    .get("result")
                                    .or_else(|| item.get("output"))
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                if !output.is_empty() {
                                    state.agent_text.push_str(&format!(
                                        "[result] {}\n",
                                        truncate_str(output, 400)
                                    ));
                                }
                                if let Some(last) = state.tool_calls.last_mut() {
                                    last.status = "done".to_string();
                                    if !output.is_empty() {
                                        last.output_preview = truncate_str(output, 120);
                                    }
                                }
                            }
                        }
                        "todo_list" | "patch_apply" | "plan_update" => {
                            // Codex extension item types — surface as a tool entry.
                            if event_type == "item.started" {
                                let summary = item
                                    .get("summary")
                                    .or_else(|| item.get("path"))
                                    .or_else(|| item.get("title"))
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                state.tool_calls.push(super::app::HeadlessToolCall {
                                    tool_name: item_type.to_string(),
                                    input_summary: truncate_str(summary, 80),
                                    output_preview: String::new(),
                                    status: "running".to_string(),
                                });
                                state.status = "tool_use".to_string();
                            }
                            if event_type == "item.completed" {
                                if let Some(last) = state.tool_calls.last_mut() {
                                    last.status = "done".to_string();
                                }
                            }
                        }
                        _ => {
                            // Unknown subtype — render the raw type name so users see it.
                            if event_type == "item.started" && !item_type.is_empty() {
                                state.tool_calls.push(super::app::HeadlessToolCall {
                                    tool_name: item_type.to_string(),
                                    input_summary: String::new(),
                                    output_preview: String::new(),
                                    status: "running".to_string(),
                                });
                            }
                            if event_type == "item.completed" {
                                if let Some(last) = state.tool_calls.last_mut() {
                                    if last.status == "running" {
                                        last.status = "done".to_string();
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // =================================================================
            // Goose: run --output-format stream-json
            // =================================================================

            // Message event — assistant text, tool requests, and tool responses.
            "message" => {
                if let Some(content) = json
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(|c| c.as_array())
                {
                    for block in content {
                        let block_type = block.get("type").and_then(|t| t.as_str()).unwrap_or("");
                        match block_type {
                            "text" => {
                                if let Some(text) = block.get("text").and_then(|t| t.as_str()) {
                                    state.agent_text.push_str(text);
                                    state.agent_text.push('\n');
                                    state.status = "thinking".to_string();
                                }
                            }
                            "tool_request" => {
                                let name = block
                                    .pointer("/tool_call/name")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("tool");
                                let args = block
                                    .pointer("/tool_call/arguments")
                                    .map(|v| v.to_string())
                                    .unwrap_or_default();
                                if !state.agent_text.is_empty() && !state.agent_text.ends_with('\n')
                                {
                                    state.agent_text.push('\n');
                                }
                                state.agent_text.push_str(&format!(
                                    "[tool:{}] {}\n",
                                    name,
                                    truncate_str(&args, 200)
                                ));
                                state.tool_calls.push(super::app::HeadlessToolCall {
                                    tool_name: name.to_string(),
                                    input_summary: truncate_str(&args, 80),
                                    output_preview: String::new(),
                                    status: "running".to_string(),
                                });
                                state.status = "tool_use".to_string();
                            }
                            "tool_response" => {
                                let is_error = block
                                    .get("is_error")
                                    .and_then(|v| v.as_bool())
                                    .unwrap_or(false);
                                if let Some(last) = state.tool_calls.last_mut() {
                                    last.status = if is_error {
                                        "error".to_string()
                                    } else {
                                        "done".to_string()
                                    };
                                    // Goose response payloads can live in tool_result[],
                                    // content[], or a flat output string.
                                    let mut output = String::new();
                                    if let Some(arr) =
                                        block.pointer("/tool_result").and_then(|v| v.as_array())
                                    {
                                        for c in arr {
                                            if let Some(t) = c.get("text").and_then(|v| v.as_str())
                                            {
                                                output.push_str(t);
                                            }
                                        }
                                    } else if let Some(arr) =
                                        block.get("content").and_then(|v| v.as_array())
                                    {
                                        for c in arr {
                                            if let Some(t) = c.get("text").and_then(|v| v.as_str())
                                            {
                                                output.push_str(t);
                                            }
                                        }
                                    } else if let Some(s) =
                                        block.get("output").and_then(|v| v.as_str())
                                    {
                                        output.push_str(s);
                                    } else if let Some(s) =
                                        block.get("content").and_then(|v| v.as_str())
                                    {
                                        output.push_str(s);
                                    }
                                    if !output.is_empty() {
                                        last.output_preview = truncate_str(&output, 120);
                                    }
                                }
                                // Surface response inline regardless of tool_calls state.
                                let mut output = String::new();
                                if let Some(arr) =
                                    block.pointer("/tool_result").and_then(|v| v.as_array())
                                {
                                    for c in arr {
                                        if let Some(t) = c.get("text").and_then(|v| v.as_str()) {
                                            output.push_str(t);
                                        }
                                    }
                                } else if let Some(arr) =
                                    block.get("content").and_then(|v| v.as_array())
                                {
                                    for c in arr {
                                        if let Some(t) = c.get("text").and_then(|v| v.as_str()) {
                                            output.push_str(t);
                                        }
                                    }
                                } else if let Some(s) = block.get("output").and_then(|v| v.as_str())
                                {
                                    output.push_str(s);
                                } else if let Some(s) =
                                    block.get("content").and_then(|v| v.as_str())
                                {
                                    output.push_str(s);
                                }
                                let tag = if is_error {
                                    "[result:error]"
                                } else {
                                    "[result]"
                                };
                                let display = if output.is_empty() {
                                    "(empty)"
                                } else {
                                    output.as_str()
                                };
                                if !state.agent_text.is_empty() && !state.agent_text.ends_with('\n')
                                {
                                    state.agent_text.push('\n');
                                }
                                state.agent_text.push_str(&format!(
                                    "{} {}\n",
                                    tag,
                                    truncate_str(display, 400)
                                ));
                            }
                            "image" => {
                                state.agent_text.push_str("[image]\n");
                            }
                            _ => {}
                        }
                    }
                }
            }
            // Notification — extension log / progress messages with severity.
            "notification" => {
                let msg = json
                    .pointer("/log/message")
                    .or_else(|| json.pointer("/progress/message"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let level = json
                    .pointer("/log/level")
                    .and_then(|v| v.as_str())
                    .unwrap_or("info");
                let ext = json
                    .get("extension_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("ext");
                if !msg.is_empty() {
                    if !state.agent_text.is_empty() && !state.agent_text.ends_with('\n') {
                        state.agent_text.push('\n');
                    }
                    state.agent_text.push_str(&format!(
                        "[{}:{}] {}\n",
                        ext,
                        level,
                        truncate_str(msg, 200)
                    ));
                    state.tool_calls.push(super::app::HeadlessToolCall {
                        tool_name: ext.to_string(),
                        input_summary: truncate_str(msg, 80),
                        output_preview: String::new(),
                        status: if level == "error" || level == "warn" {
                            "error".to_string()
                        } else {
                            "done".to_string()
                        },
                    });
                }
            }
            // Goose completion / cancellation.
            "complete" => {
                if !state.agent_text.is_empty() && !state.agent_text.ends_with('\n') {
                    state.agent_text.push('\n');
                }
                state.agent_text.push_str("[done]\n");
                state.finish("completed");
            }
            "cancelled" => {
                state.agent_text.push_str("[cancelled]\n");
                state.finish("error");
            }

            // =================================================================
            // Cursor: -p --output-format stream-json
            // =================================================================

            // Thinking — token-level reasoning stream.
            "thinking" => {
                let subtype = json.get("subtype").and_then(|s| s.as_str()).unwrap_or("");
                match subtype {
                    "started" => {
                        state.status = "thinking".to_string();
                    }
                    "delta" => {
                        if let Some(text) = json.get("text").and_then(|v| v.as_str()) {
                            state.agent_text.push_str(text);
                        }
                        state.status = "thinking".to_string();
                    }
                    "completed"
                        if !state.agent_text.is_empty() && !state.agent_text.ends_with('\n') =>
                    {
                        state.agent_text.push('\n');
                    }
                    _ => {}
                }
            }

            // Tool call lifecycle — tool name is the KEY inside the `tool_call` object.
            // e.g. {"tool_call": {"shellToolCall": {"args": {"command": "ls"}}}}
            "tool_call" => {
                let subtype = json.get("subtype").and_then(|s| s.as_str()).unwrap_or("");
                let tc_obj = json.get("tool_call").and_then(|v| v.as_object()).cloned();
                if subtype == "started" {
                    let (name, input) = if let Some(ref obj) = tc_obj {
                        let key = obj.keys().next().map(|k| k.as_str()).unwrap_or("tool");
                        let friendly = key.strip_suffix("ToolCall").unwrap_or(key);
                        let args = obj
                            .values()
                            .next()
                            .and_then(|v| v.get("args"))
                            .and_then(|a| a.as_object());
                        let input = args
                            .and_then(|a| {
                                a.get("command")
                                    .or_else(|| a.get("path"))
                                    .or_else(|| a.get("query"))
                                    .or_else(|| a.get("pattern"))
                                    .or_else(|| a.get("url"))
                                    .or_else(|| a.get("file_path"))
                                    .and_then(|v| v.as_str())
                            })
                            .unwrap_or("");
                        (friendly.to_string(), input.to_string())
                    } else {
                        ("tool".to_string(), String::new())
                    };
                    if !state.agent_text.is_empty() && !state.agent_text.ends_with('\n') {
                        state.agent_text.push('\n');
                    }
                    state.agent_text.push_str(&format!(
                        "[tool:{}] {}\n",
                        name,
                        truncate_str(&input, 200)
                    ));
                    state.tool_calls.push(super::app::HeadlessToolCall {
                        tool_name: name,
                        input_summary: truncate_str(&input, 80),
                        output_preview: String::new(),
                        status: "running".to_string(),
                    });
                    state.status = "tool_use".to_string();
                } else if subtype == "completed" {
                    let mut found_output: Option<(String, bool)> = None;
                    if let Some(ref obj) = tc_obj {
                        if let Some((_, val)) = obj.iter().next() {
                            let candidates = [
                                ("/result/success/output", false),
                                ("/result/success/content", false),
                                ("/result/success/text", false),
                                ("/result/success/result", false),
                                ("/result/success/message", false),
                                ("/result/error/output", true),
                                ("/result/error/message", true),
                            ];
                            for (path, is_err) in candidates.iter() {
                                if let Some(out) = val.pointer(path).and_then(|v| v.as_str()) {
                                    found_output = Some((out.to_string(), *is_err));
                                    break;
                                }
                            }
                        }
                    }
                    if let Some((ref out, is_err)) = found_output {
                        let tag = if is_err { "[result:error]" } else { "[result]" };
                        if !state.agent_text.is_empty() && !state.agent_text.ends_with('\n') {
                            state.agent_text.push('\n');
                        }
                        state
                            .agent_text
                            .push_str(&format!("{} {}\n", tag, truncate_str(out, 400)));
                    }
                    if let Some(last) = state.tool_calls.last_mut() {
                        last.status = "done".to_string();
                        if let Some((out, is_err)) = found_output {
                            last.output_preview = truncate_str(&out, 120);
                            if is_err {
                                last.status = "error".to_string();
                            }
                        }
                    }
                } else if subtype == "failed" || subtype == "error" {
                    if let Some(last) = state.tool_calls.last_mut() {
                        last.status = "error".to_string();
                        let err = json
                            .pointer("/error/message")
                            .or_else(|| json.get("error"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        if !err.is_empty() {
                            last.output_preview = truncate_str(err, 120);
                        }
                    }
                }
            }

            // =================================================================
            // Lifecycle and system events
            // =================================================================

            // System init — extract model info for display and surface inline.
            "system" => {
                let subtype = json.get("subtype").and_then(|v| v.as_str()).unwrap_or("");
                let model = json.get("model").and_then(|v| v.as_str()).unwrap_or("");
                let cwd = json.get("cwd").and_then(|v| v.as_str()).unwrap_or("");
                if !model.is_empty() {
                    state.status = format!("running ({})", model);
                }
                let mut header = String::from("[system");
                if !subtype.is_empty() {
                    header.push(':');
                    header.push_str(subtype);
                }
                header.push(']');
                if !model.is_empty() {
                    header.push_str(" model=");
                    header.push_str(model);
                }
                if !cwd.is_empty() {
                    header.push_str(" cwd=");
                    header.push_str(cwd);
                }
                if !state.agent_text.is_empty() && !state.agent_text.ends_with('\n') {
                    state.agent_text.push('\n');
                }
                state.agent_text.push_str(&header);
                state.agent_text.push('\n');
            }

            // Tool result events (Claude `user` with tool_result blocks).
            // The result content can be a string, an array of {type,text} blocks,
            // or absent entirely (legacy form — just acknowledge tool done).
            "user" => {
                let content = json
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(|c| c.as_array());
                if let Some(blocks) = content {
                    for block in blocks {
                        if block.get("type").and_then(|t| t.as_str()) == Some("tool_result") {
                            let is_error = block
                                .get("is_error")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false);
                            let mut output = String::new();
                            if let Some(s) = block.get("content").and_then(|v| v.as_str()) {
                                output.push_str(s);
                            } else if let Some(arr) =
                                block.get("content").and_then(|v| v.as_array())
                            {
                                for c in arr {
                                    if let Some(t) = c.get("text").and_then(|v| v.as_str()) {
                                        output.push_str(t);
                                    }
                                }
                            }
                            // Surface the tool result inline in the panel.
                            let tag = if is_error {
                                "[result:error]"
                            } else {
                                "[result]"
                            };
                            let display = if output.is_empty() {
                                "(empty)"
                            } else {
                                output.as_str()
                            };
                            if !state.agent_text.is_empty() && !state.agent_text.ends_with('\n') {
                                state.agent_text.push('\n');
                            }
                            state.agent_text.push_str(&format!(
                                "{} {}\n",
                                tag,
                                truncate_str(display, 400)
                            ));
                            if let Some(last) = state.tool_calls.last_mut() {
                                last.status = if is_error {
                                    "error".to_string()
                                } else {
                                    "done".to_string()
                                };
                                if !output.is_empty() {
                                    last.output_preview = truncate_str(&output, 120);
                                }
                            }
                        }
                    }
                } else if let Some(last) = state.tool_calls.last_mut() {
                    if last.status == "running" {
                        last.status = "done".to_string();
                    }
                }
            }

            // Errors — surface as visible text so the user sees them.
            "error" | "turn.failed" => {
                let msg = json
                    .pointer("/error/message")
                    .and_then(|v| v.as_str())
                    .or_else(|| json.get("error").and_then(|v| v.as_str()))
                    .or_else(|| json.get("message").and_then(|v| v.as_str()))
                    .unwrap_or("unknown error");
                let code = json
                    .pointer("/error/code")
                    .and_then(|v| v.as_str())
                    .or_else(|| json.pointer("/error/type").and_then(|v| v.as_str()));
                let header = match code {
                    Some(c) => format!("[error {}] ", c),
                    None => "[error] ".to_string(),
                };
                if !state.agent_text.is_empty() && !state.agent_text.ends_with('\n') {
                    state.agent_text.push('\n');
                }
                state.agent_text.push_str(&header);
                state.agent_text.push_str(msg);
                state.agent_text.push('\n');
                state.finish("error");
            }

            // Model change — surface inline, others are too chatty to render.
            "model_change" => {
                let model = json
                    .get("model")
                    .or_else(|| json.get("to"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !state.agent_text.is_empty() && !state.agent_text.ends_with('\n') {
                    state.agent_text.push('\n');
                }
                state.agent_text.push_str("[model_change] ");
                state.agent_text.push_str(model);
                state.agent_text.push('\n');
                if !model.is_empty() {
                    state.status = format!("running ({})", model);
                }
            }

            // Truly silent lifecycle events — no payload, very chatty.
            "ping" | "keepalive" | "heartbeat" | "session.created" | "session.updated"
            | "usage" | "rate_limit" => {}

            _ => {
                // Unknown event — try several common text-bearing fields.
                let extracted = json
                    .get("text")
                    .and_then(|v| v.as_str())
                    .or_else(|| json.pointer("/delta/text").and_then(|v| v.as_str()))
                    .or_else(|| json.pointer("/data/text").and_then(|v| v.as_str()))
                    .or_else(|| json.get("content").and_then(|v| v.as_str()))
                    .or_else(|| json.get("output").and_then(|v| v.as_str()));
                if let Some(text) = extracted {
                    state.agent_text.push_str(text);
                }
            }
        }
    }
}

/// Strip ANSI escape sequences from a string.
fn strip_ansi_escapes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // CSI sequence: ESC [ ... final_byte
            if let Some(next) = chars.next() {
                if next == '[' {
                    // Consume until we hit a letter (@ through ~)
                    for seq_char in chars.by_ref() {
                        if seq_char.is_ascii_alphabetic() || seq_char == '~' {
                            break;
                        }
                    }
                }
                // OSC, other escape types — skip until BEL or ST
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// `s`, or its first `max` bytes at most and `...`; never a part of a character.
fn truncate_str(s: &str, max: usize) -> String {
    if s.len() > max {
        let end = (0..=max).rev().find(|&i| s.is_char_boundary(i));
        format!("{}...", &s[..end.unwrap_or(0)])
    } else {
        s.to_string()
    }
}

pub(crate) fn detect_agent_type_from_image(image: &str) -> Option<String> {
    // Get the last path segment first, then strip the tag.
    // This avoids confusing registry port (localhost:5050) with tag separator.
    let last_segment = image.rsplit('/').next().unwrap_or(image);
    let image_name = last_segment.split(':').next().unwrap_or(last_segment);

    // `<agent>-docker` is the agent image built on docker-base (Docker toolchain
    // added); detect the agent before the suffix.
    let image_name = image_name.strip_suffix("-docker").unwrap_or(image_name);

    // Exact match wins: "oh-my-codex" must not fall through to "codex" below.
    if let Some(agent) = KNOWN_AGENTS.iter().find(|a| image_name == **a) {
        return Some((*agent).to_string());
    }
    for agent in KNOWN_AGENTS {
        if image_name.ends_with(&format!("-{}", agent))
            || image_name.starts_with(&format!("{}-", agent))
        {
            return Some(agent.to_string());
        }
    }
    None
}

/// API key environment variables to auto-detect from the host for each agent.
///
/// This is intentionally a SHORT list: it drives only host auto-detection for
/// the env panel. The validator's accepted set
/// ([`super::validation::agent_requirements`]) is a SUPERSET of this list
/// (accepted ⊇ auto-detect), because a sandbox.yml / configurator may emit any
/// accepted provider key while the panel only offers these common ones.
// Visibility: pub(crate) so the #[cfg(test)] validation module can assert the
// superset invariant (accepted ⊇ auto-detect).
pub(crate) fn required_api_keys(agent: &str) -> Vec<(&'static str, bool)> {
    match agent {
        "claude" => vec![
            ("ANTHROPIC_API_KEY", true),
            ("CLAUDE_CODE_OAUTH_TOKEN", false),
        ],
        "codex" => vec![("OPENAI_API_KEY", true), ("CODEX_API_KEY", false)],
        "goose" => vec![
            ("OPENAI_API_KEY", false),
            ("ANTHROPIC_API_KEY", false),
            ("GOOGLE_API_KEY", false),
            ("OPENROUTER_API_KEY", false),
        ],
        "opencode" => vec![
            ("OPENAI_API_KEY", false),
            ("ANTHROPIC_API_KEY", false),
            ("GOOGLE_API_KEY", false),
            ("OPENROUTER_API_KEY", false),
        ],
        "aider" => vec![
            ("OPENAI_API_KEY", false),
            ("ANTHROPIC_API_KEY", false),
            ("GEMINI_API_KEY", false),
            ("DEEPSEEK_API_KEY", false),
        ],
        "gemini" => vec![("GEMINI_API_KEY", true), ("GOOGLE_API_KEY", false)],
        "crush" => vec![
            ("OPENAI_API_KEY", false),
            ("ANTHROPIC_API_KEY", false),
            ("GOOGLE_API_KEY", false),
            ("OPENROUTER_API_KEY", false),
        ],
        "cursor" => vec![("CURSOR_API_KEY", true)],
        "oh-my-openagent" => vec![
            ("ALIBABA_TOKEN_PLAN_API_KEY", false),
            ("ANTHROPIC_API_KEY", false),
            ("ANT_LING_API_KEY", false),
            ("AWS_ACCESS_KEY_ID", false),
            ("AWS_SECRET_ACCESS_KEY", false),
            ("AZURE_OPENAI_API_KEY", false),
            ("BASETEN_API_KEY", false),
            ("CEREBRAS_API_KEY", false),
            ("CLOUDFLARE_ACCOUNT_ID", false),
            ("CLOUDFLARE_API_KEY", false),
            ("CLOUDFLARE_API_TOKEN", false),
            ("CLOUDFLARE_GATEWAY_ID", false),
            ("DEEPSEEK_API_KEY", false),
            ("DEVIN_API_KEY", false),
            ("FIREWORKS_API_KEY", false),
            ("GOOGLE_API_KEY", false),
            ("GOOGLE_APPLICATION_CREDENTIALS", false),
            ("GROQ_API_KEY", false),
            ("HF_TOKEN", false),
            ("KIMI_CODING_API_KEY", false),
            ("MINIMAX_API_KEY", false),
            ("MISTRAL_API_KEY", false),
            ("MOONSHOT_API_KEY", false),
            ("NVIDIA_API_KEY", false),
            ("OPENAI_API_KEY", true),
            ("OPENCODE_API_KEY", false),
            ("OPENROUTER_API_KEY", false),
            ("OPEN_GATEWAY_API_KEY", false),
            ("QWEN_TOKEN_PLAN_API_KEY", false),
            ("RADIUS_API_KEY", false),
            ("TOGETHER_API_KEY", false),
            ("VENICE_API_KEY", false),
            ("VERCEL_API_KEY", false),
            ("XAI_API_KEY", false),
            ("XIAOMI_API_KEY", false),
            ("ZAI_API_KEY", false),
        ],
        "oh-my-codex" => vec![("OPENAI_API_KEY", true), ("CODEX_API_KEY", false)],
        "oh-my-claude" => vec![
            ("ANTHROPIC_API_KEY", true),
            ("CLAUDE_CODE_OAUTH_TOKEN", false),
        ],
        _ => vec![],
    }
}

fn parse_runtime_env_file(path: &str) -> std::result::Result<Vec<(String, String)>, String> {
    // Reject a symlinked path (a symlinked .env could point anywhere) and cap
    // the size before reading, so `--env-file` can't be used to slurp an
    // arbitrary host file into the sandbox's environment.
    const MAX_ENV_FILE: u64 = 1 << 20; // 1 MiB
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(format!("env file '{}' is a symlink; refusing", path));
        }
        Ok(meta) if !meta.is_file() => {
            return Err(format!("env file '{}' is not a regular file", path));
        }
        Ok(meta) if meta.len() > MAX_ENV_FILE => {
            return Err(format!(
                "env file '{}' is too large ({} bytes; max {})",
                path,
                meta.len(),
                MAX_ENV_FILE
            ));
        }
        Ok(_) => {}
        Err(e) => {
            return Err(format!("failed to access env file '{}': {}", path, e));
        }
    }

    let content = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read env file '{}': {}", path, e))?;

    let mut vars = Vec::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            vars.push((key.trim().to_string(), value.trim().to_string()));
        }
    }

    Ok(vars)
}

/// Add a new agent panel, creating and starting a sandbox in the background.
#[allow(clippy::too_many_arguments)]
fn add_agent(
    app: &mut App,
    agent: &str,
    image: Option<&str>,
    tag: Option<&str>,
    project: Option<&str>,
    branch: Option<&str>,
    name: Option<&str>,
    auto_mode: bool,
    interactive: bool,
    prompt: Option<&str>,
    model: Option<&str>,
    use_env_keys: &[String],
    env_file: Option<&str>,
    run_as_root: bool,
    timeout: Option<u64>,
    permissions: Option<&str>,
    tx: &mpsc::UnboundedSender<AppEvent>,
) {
    // Build image reference. --tag overrides the default "latest" tag
    // for bare agent names (e.g., `/add claude --tag rc11` → `claude:rc11`).
    let image_ref = match image {
        Some(img) => img.to_string(),
        None => match tag {
            Some(t) => format!("{}:{}", agent, t),
            None => agent.to_string(),
        },
    };
    let image_name = sandbox::normalize_image(&image_ref);

    let mut panel = AgentPanel::new(agent);

    // Explicit --permissions level (validated by the parser); None keeps the
    // Default unless auto_mode forces AllowAll below.
    let parsed_permissions = permissions.and_then(|s| s.parse::<sandbox::Permissions>().ok());

    // Mode setup: interactive is the default (parser passes interactive=true);
    // --headless sets auto_mode so the headless/auto-approved path wins.
    panel.auto_mode = auto_mode;
    panel.interactive = interactive && !auto_mode;
    if let Some(p) = parsed_permissions {
        panel.permissions = p;
    }
    if auto_mode {
        panel.permissions = sandbox::Permissions::AllowAll;
        let task = prompt.unwrap_or("(no prompt)");
        panel.headless_state = Some(super::app::HeadlessState::new(task));
    }

    // Import startup runtime env pool by default (lowest precedence).
    for (key, value) in &app.runtime_env_pool {
        panel.set_env(key, value, EnvFrom::Startup);
    }

    // Merge per-panel --env-file values over runtime defaults.
    if let Some(env_file_path) = env_file {
        match parse_runtime_env_file(env_file_path) {
            Ok(file_vars) => {
                for (key, value) in file_vars {
                    panel.set_env(&key, &value, EnvFrom::PanelFile);
                }
            }
            Err(e) => {
                app.set_system_message(ChatMessage {
                    role: MessageRole::System,
                    content: format!("Cannot add panel: {}", e),
                });
                return;
            }
        }
    }

    // Auto-detect API keys from host environment.
    for (key, _is_required) in &required_api_keys(agent) {
        if let Ok(val) = std::env::var(key) {
            panel.default_env(key, &val, EnvFrom::Host);
        }
    }

    if agent == "goose" {
        resolve_goose_env(&mut panel.env, model);
    }

    // Explicit runtime key picks override all inferred/default values.
    if !use_env_keys.is_empty() {
        let mut missing: Vec<String> = Vec::new();
        for key in use_env_keys {
            if let Some(value) = app.runtime_env_pool.get(key) {
                panel.set_env(key, value, EnvFrom::Startup);
            } else {
                missing.push(key.clone());
            }
        }

        if !missing.is_empty() {
            app.set_system_message(ChatMessage {
                role: MessageRole::System,
                content: format!(
                    "Cannot add panel: runtime env key(s) not found: {}",
                    missing.join(", ")
                ),
            });
            return;
        }
    }

    // Set model selection.
    panel.model = model.map(String::from);

    // Credentials are not validated up front: the agent's own error output is
    // surfaced in the panel (see the TerminalDisconnected handler), which is a more
    // accurate reason than a pre-flight hint, and avoids a blocking popup.

    // Build sandbox config.
    // Compute defaults are loaded from built-in agent profiles (and optional
    // user overrides in ~/.nanosandbox/agent_defaults.yaml).
    let project_path = project
        .map(std::path::PathBuf::from)
        .or_else(|| app.project_path.clone());

    // Resolve agent-type-aware compute defaults for cpus and memory.
    let parsed_agent_type = agent.parse::<sandbox::AgentType>().ok();
    let compute = parsed_agent_type.map(sandbox::agent_compute_for).unwrap_or(
        sandbox::AgentComputeDefaults {
            cpus: 2,
            memory_mb: 2048,
        },
    );

    let mut builder = SandboxConfig::builder()
        .image(&image_name)
        .cpus(compute.cpus)
        .memory_mb(compute.memory_mb)
        .run_as_root(run_as_root);

    // Set agent type on panel (not on SandboxConfig builder).
    if let Some(agent_type) = parsed_agent_type {
        panel.agent_type = Some(agent_type);
    }

    // A sandbox needs a name of its own: always resolve one when it is omitted.
    let resolved_name = match name {
        Some(n) => n.to_string(),
        None => generate_sandbox_name(agent),
    };
    builder = builder.name(&resolved_name);

    if let Some(t) = timeout {
        builder = builder.timeout_secs(t.min(u32::MAX as u64) as u32);
    }

    if let Some(ref pp) = project_path {
        builder = builder.project(pp, branch);
    }

    let mut config = builder.build();

    if let Some(p) = parsed_permissions {
        config.permissions = p;
    }

    // Propagate the resolved agent type onto the config so downstream deploy
    // planning (`deploy_plan_for` -> `has_agent`) actually builds the agent
    // command. Without this the VM boots with no command (sleep hold).
    if let Some(agent_type) = panel.agent_type {
        config.agent_type = Some(agent_type);
    }
    config.interactive = panel.interactive;

    // Propagate the selected model onto the config: deploy planning reads
    // `config.model` (not the panel field) to emit `--model` / `GOOSE_MODEL`.
    config.model = panel.model.clone();

    // Pass auto_sync setting to project config so sandbox creation
    // knows whether to use setup() or setup_deferred().
    if let Some(ref mut proj) = config.sandbox.project {
        proj.auto_sync = app.settings.gitsync.auto_sync;
    }

    // Copy the resolved panel env into the sandbox config so the deploy planner
    // receives it: deploy planning reads `config.sandbox.env`, not `panel.env`.
    // Panel values win over any builder defaults.
    config.sandbox.env.extend(panel.env.clone());

    // A project that is not a git repository is worked on in place (its copy
    // would be the only copy of the work, deleted at /kill): say so.
    if let Some(note) = works_in_folder_note(&mut config.sandbox) {
        app.set_system_message(ChatMessage {
            role: MessageRole::System,
            content: note.to_string(),
        });
    }

    // The panel title keeps the
    // user-supplied name when present, otherwise the agent name; the unique
    // sandbox name stays internal so two panels never collide on disk.
    panel.display_name = Some(
        name.map(str::to_string)
            .unwrap_or_else(|| agent.to_string()),
    );

    launch(app, panel, config, tx);
}

/// Start the new panel of `/add`, or ask first when the home volume of its project is
/// in use.
fn launch(
    app: &mut App,
    panel: super::app::AgentPanel,
    mut config: sandbox::AgentSandboxConfig,
    tx: &mpsc::UnboundedSender<AppEvent>,
) {
    match home_of(&mut config) {
        Ok(home) => show_and_start(app, panel, config, home, tx),
        Err(e) => {
            let (content, used) = match e.downcast::<nanosb_host::home_volume::InUse>() {
                Ok(used) => (
                    format!(
                        "{used}.\nStart with a copy of it? What changes there stays in the copy.\n\
                         (y: with a copy, n: with an empty home that ends with the sandbox, Esc: not at all)"
                    ),
                    true,
                ),
                Err(e) => (format!("Not started: {e}"), false),
            };
            app.set_system_message_persistent(ChatMessage {
                role: MessageRole::System,
                content: content.clone(),
            });
            if used {
                app.offered_home = Some(super::app::OfferedHome {
                    panel: Box::new(panel),
                    config: Box::new(config),
                    question: content,
                });
            }
        }
    }
}

/// The home volume of a new sandbox of `config`, claimed for its start.
type ClaimedHome = (
    nanosb_host::home_volume::Home,
    nanosb_host::home_volume::Claim,
);

fn home_of(config: &mut sandbox::AgentSandboxConfig) -> anyhow::Result<Option<ClaimedHome>> {
    let volumes = nanosb_host::volumes::VolumeRegistry::new();
    let dir = nanosb_host::supervisor::sandbox_dir(&config.sandbox.name);
    let home = nanosb_host::home_volume::attach(config, &dir, &volumes)?;
    home.map(|home| {
        let claim = home.claim(&volumes)?;
        Ok((home, claim))
    })
    .transpose()
}

fn show_and_start(
    app: &mut App,
    mut panel: super::app::AgentPanel,
    config: sandbox::AgentSandboxConfig,
    home: Option<ClaimedHome>,
    tx: &mpsc::UnboundedSender<AppEvent>,
) {
    // Store the runtime config for session persistence.
    panel.original_config = Some(config.clone());
    if let Some(notice) = home.as_ref().and_then(|(home, _)| home.notice()) {
        let _ = tx.send(AppEvent::StayingNotice(format!(
            "{}: {notice}.",
            config.sandbox.name
        )));
    }

    let panel_idx = app.push_panel(panel);
    let panel_id = app.panels[panel_idx].panel_id;
    app.focused_panel = panel_idx;
    app.show_welcome = false;
    app.focus_panel_input();

    // Spawn sandbox creation in the background so the event loop stays responsive.
    start_panel_as(app, config, panel_id, false, home, tx);
}

/// The `/add --project` note for a folder that is not a git repository.
pub(crate) const NOT_A_GIT_REPO: &str =
    "Not a git repository — the agent works in the folder directly.";

/// The note for a `sandbox.yml` project with `workspace.mode: shared` (a git
/// repository mounted as is, no clone).
pub(crate) const SHARED_WORKSPACE: &str =
    "Shared workspace — the agent works in the folder directly.";

/// The note for a panel whose project is worked on in place, or `None` when
/// it gets a clone. A plain folder (no git repository) is made `Shared`, as
/// the create path treats it ([`nanosb_host::agent::works_in_folder`]), so
/// the saved session says so too.
fn works_in_folder_note(cfg: &mut runtime::config::SandboxConfig) -> Option<&'static str> {
    let project = cfg.project.as_ref()?;
    if nanosb_host::agent::is_plain_folder(&project.path) {
        cfg.workspace_mode = sandbox::WorkspaceMode::Shared;
        return Some(NOT_A_GIT_REPO);
    }
    (cfg.workspace_mode == sandbox::WorkspaceMode::Shared).then_some(SHARED_WORKSPACE)
}

/// Add an agent panel from a resolved AgentSandboxConfig (from sandbox.yml).
// Visibility: pub(crate) so the #[cfg(test)] vm_test module can call it.
pub(crate) fn add_agent_from_config(
    app: &mut App,
    key: &str,
    mut config: AgentSandboxConfig,
    tx: &mpsc::UnboundedSender<AppEvent>,
) {
    let display_name = config.sandbox.name.clone();

    // Detect the base agent type: explicit config.agent_type > image name > key.
    let agent_type = config
        .agent_type
        .map(|t| t.to_string())
        .or_else(|| detect_agent_type_from_image(&config.sandbox.image))
        .unwrap_or_else(|| key.to_string());

    let mut panel = AgentPanel::new(&agent_type);
    panel.display_name = Some(display_name.clone());
    panel.auto_mode = config.auto_mode;
    // Interactive is the config/tui default; auto_mode (headless) wins.
    panel.interactive = config.interactive && !config.auto_mode;
    panel.permissions = config.permissions;
    panel.model = config.model.clone();
    if config.auto_mode {
        let task = config.prompt.as_deref().unwrap_or("(no prompt)");
        panel.headless_state = Some(super::app::HeadlessState::new(task));
    }

    // Propagate the detected agent type onto the config so deploy planning
    // builds the agent command (see add_agent for the same fix).
    if config.agent_type.is_none() {
        if let Ok(at) = agent_type.parse::<sandbox::AgentType>() {
            config.agent_type = Some(at);
        }
    }

    // Copy env vars from config to panel.
    for (k, v) in &config.sandbox.env {
        panel.set_env(k, v, EnvFrom::SandboxYml);
    }

    // Import startup runtime env pool as fallback only (config keys win).
    for (key, value) in &app.runtime_env_pool {
        panel.default_env(key, value, EnvFrom::Startup);
    }

    // Auto-detect API keys from host environment (if not already in config env).
    for (api_key, _) in &required_api_keys(&agent_type) {
        if let Ok(value) = std::env::var(api_key) {
            panel.default_env(api_key, &value, EnvFrom::Host);
        }
    }

    if agent_type == "goose" {
        resolve_goose_env(&mut panel.env, config.model.as_deref());
        for key in ["GOOSE_PROVIDER", "GOOSE_MODEL"] {
            if let Some(val) = panel.env.get(key) {
                config.sandbox.env.insert(key.to_string(), val.clone());
            }
        }
    }

    // Reject the panel before creating a sandbox if the agent has no credentials.
    // Agents that can sign in or set up keys inside the agent are advisory:
    // the hint is shown but the panel is allowed to start and be set up there
    // (sign-in URLs are auto-opened).
    let mut advisory_shown = false;
    match super::validation::validate_agent(&agent_type, &panel.env) {
        super::validation::ValidationResult::Ok => {}
        super::validation::ValidationResult::Advisory(msg) => {
            app.set_system_message(ChatMessage {
                role: MessageRole::System,
                content: msg,
            });
            advisory_shown = true;
        }
        super::validation::ValidationResult::Blocking(msg) => {
            app.set_system_message(ChatMessage {
                role: MessageRole::System,
                content: msg,
            });
            return;
        }
    }

    // The deploy planner reads `config.sandbox.env`, not `panel.env`: carry
    // the startup env (`-e`, `--env-file`, `.env`) and the auto-detected API
    // keys over, as `/add` does. Keys from the config file win.
    for (k, v) in &panel.env {
        config
            .sandbox
            .env
            .entry(k.clone())
            .or_insert_with(|| v.clone());
    }

    // If config doesn't have a project but --project flag was set,
    // inject it into the config so the sandbox mounts it.
    if config.sandbox.project.is_none() {
        if let Some(ref project_path) = app.project_path {
            config.sandbox.project = Some(sandbox::ProjectConfig {
                path: project_path.clone(),
                branch: None,
                mount_point: String::new(),
                auto_sync: app.settings.gitsync.auto_sync,
            });
            config.sandbox.place_project();
        }
    } else {
        // Config has a project — just set auto_sync from settings.
        if let Some(ref mut proj) = config.sandbox.project {
            proj.auto_sync = app.settings.gitsync.auto_sync;
        }
    }

    // A project worked on in place (a plain folder, or `workspace.mode:
    // shared`) gets the same note as `/add`, next to any credential hint.
    if let Some(note) = works_in_folder_note(&mut config.sandbox) {
        let msg = ChatMessage {
            role: MessageRole::System,
            content: note.to_string(),
        };
        if advisory_shown {
            app.system_messages.push(msg);
        } else {
            app.set_system_message(msg);
        }
    }

    // Nobody is asked about the agents of a file: the others of a project start as they
    // did before there were home volumes.
    let home = match home_of(&mut config) {
        Ok(home) => home,
        Err(e) => {
            let _ = tx.send(AppEvent::StayingNotice(format!(
                "{}: {e}. It has a home that ends with it; `home_volume: copy` in the file starts it with a copy.",
                config.sandbox.name
            )));
            None
        }
    };
    show_and_start(app, panel, config, home, tx);
}
fn normalize_agent_name(agent_name: &str) -> &str {
    match agent_name {
        "claude-code" => "claude",
        "cursor-agent" => "cursor",
        "open-code" => "opencode",
        "gemini-cli" => "gemini",
        _ => agent_name,
    }
}

/// Generate a unique, valid sandbox name for an agent panel.
///
/// The name is the sandbox directory, so it must be a lowercase
/// alphanumeric-with-hyphens slug and must be unique: an empty or repeated
/// name would make two panels share state, logs, and a control socket. The
/// short UUID suffix keeps names unique while the panel title stays readable.
fn generate_sandbox_name(agent: &str) -> String {
    let base = sanitize_sandbox_name(agent);
    let uuid = uuid::Uuid::new_v4().to_string();
    format!("{base}-{}", &uuid[..8])
}

/// Reduce an agent name to a valid sandbox-name slug (max 55 chars, leaving
/// room for the 9-char `-<uuid8>` suffix within the 64-char limit).
fn sanitize_sandbox_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' {
            out.push(ch);
        } else if ch.is_ascii_uppercase() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    let trimmed = if trimmed.is_empty() {
        "sandbox"
    } else {
        trimmed
    };
    let truncated: String = trimmed.chars().take(55).collect();
    let final_name = truncated.trim_end_matches('-');
    if final_name.is_empty() {
        "sandbox".to_string()
    } else {
        final_name.to_string()
    }
}

fn extract_json_string_field(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{}\"", key);
    let idx = text.find(&needle)?;
    let after_key = text.get(idx + needle.len()..)?;
    let colon_idx = after_key.find(':')?;
    let after_colon = after_key.get(colon_idx + 1..)?.trim_start();
    if !after_colon.starts_with('"') {
        return None;
    }
    let mut out = String::new();
    let mut escaped = false;
    for c in after_colon[1..].chars() {
        if escaped {
            out.push(c);
            escaped = false;
            continue;
        }
        if c == '\\' {
            escaped = true;
            continue;
        }
        if c == '"' {
            break;
        }
        out.push(c);
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn collect_state_files(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file() {
                files.push(path);
            }
        }
    }

    files.sort_by(|a, b| {
        let ma = std::fs::metadata(a)
            .ok()
            .and_then(|m| m.modified().ok())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        let mb = std::fs::metadata(b)
            .ok()
            .and_then(|m| m.modified().ok())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        mb.cmp(&ma)
    });
    files
}

fn detect_goose_session_id_from_state(
    state_root: &std::path::Path,
) -> std::result::Result<Option<String>, String> {
    let db_path = state_root.join(".config_goose/data/sessions/sessions.db");
    if !db_path.exists() {
        return Ok(None);
    }

    let conn = rusqlite::Connection::open_with_flags(
        &db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| {
        format!(
            "failed to open goose sessions DB ({}): {}",
            db_path.display(),
            e
        )
    })?;

    match conn.query_row(
        "SELECT id FROM sessions ORDER BY created_at DESC LIMIT 1",
        [],
        |row| row.get::<_, String>(0),
    ) {
        Ok(id) => Ok(Some(id)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(format!(
            "failed to query goose sessions DB ({}): {}",
            db_path.display(),
            e
        )),
    }
}

fn query_newest_opencode_session_id(
    conn: &rusqlite::Connection,
    table: &str,
    db_path: &std::path::Path,
) -> std::result::Result<Option<String>, String> {
    let sql = format!(
        "SELECT id FROM {} ORDER BY time_updated DESC LIMIT 1",
        table
    );
    match conn.query_row(&sql, [], |row| row.get::<_, String>(0)) {
        Ok(id) if !id.is_empty() => Ok(Some(id)),
        Ok(_) => Ok(None),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(format!(
            "failed to query opencode session DB ({}): {}",
            db_path.display(),
            e
        )),
    }
}

fn detect_opencode_session_id_from_state(
    state_root: &std::path::Path,
) -> std::result::Result<Option<String>, String> {
    let db_path = state_root.join(".local_share_opencode/opencode.db");
    if !db_path.exists() {
        return Ok(None);
    }

    let conn = rusqlite::Connection::open_with_flags(
        &db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| {
        format!(
            "failed to open opencode session DB ({}): {}",
            db_path.display(),
            e
        )
    })?;

    // Prefer the current `session_v2` table; fall back to the legacy `session`
    // table when the query errors (e.g. table missing) or returns no rows.
    match query_newest_opencode_session_id(&conn, "session_v2", &db_path) {
        Ok(Some(id)) => Ok(Some(id)),
        Ok(None) | Err(_) => query_newest_opencode_session_id(&conn, "session", &db_path),
    }
}

fn detect_codex_session_id_from_state(
    state_root: &std::path::Path,
) -> std::result::Result<Option<String>, String> {
    let sessions_dir = state_root.join(".codex/sessions");
    if !sessions_dir.exists() {
        return Ok(None);
    }

    for path in collect_state_files(&sessions_dir) {
        let name = match path.file_name().and_then(|n| n.to_str()) {
            Some(n) => n,
            None => continue,
        };
        if !name.starts_with("rollout-") || !name.ends_with(".jsonl") {
            continue;
        }

        let file = match std::fs::File::open(&path) {
            Ok(f) => f,
            Err(_) => continue,
        };
        let mut reader = std::io::BufReader::new(file);
        let mut first_line = String::new();
        if reader.read_line(&mut first_line).is_err() || first_line.is_empty() {
            continue;
        }

        let id = extract_json_string_field(&first_line, "session_id")
            .or_else(|| extract_json_string_field(&first_line, "id"));
        if let Some(id) = id {
            return Ok(Some(id));
        }
    }

    Ok(None)
}

fn detect_agent_session_id_from_state(
    agent_name: &str,
    state_root: &std::path::Path,
) -> std::result::Result<Option<String>, String> {
    if normalize_agent_name(agent_name) == "goose" {
        return detect_goose_session_id_from_state(state_root);
    }
    if normalize_agent_name(agent_name) == "opencode" {
        return detect_opencode_session_id_from_state(state_root);
    }
    if normalize_agent_name(agent_name) == "codex" {
        return detect_codex_session_id_from_state(state_root);
    }

    if !state_root.exists() {
        return Ok(None);
    }

    let agent_dir = match normalize_agent_name(agent_name) {
        "claude" => state_root.join(".claude"),
        "codex" => state_root.join(".codex"),
        "cursor" => state_root.join(".cursor"),
        "opencode" => state_root.join(".config_opencode"),
        "aider" => state_root.join(".aider"),
        "gemini" => state_root.join(".gemini"),
        "crush" => state_root.join(".config_crush"),
        "oh-my-openagent" => state_root.join(".omo"),
        "oh-my-codex" => state_root.join(".codex"),
        "oh-my-claude" => state_root.join(".claude"),
        _ => state_root.to_path_buf(),
    };

    if !agent_dir.exists() {
        return Ok(None);
    }

    let files = collect_state_files(&agent_dir);
    for path in files.iter().take(250) {
        let content = std::fs::read_to_string(path).unwrap_or_default();
        if content.is_empty() {
            continue;
        }

        let by_json = match normalize_agent_name(agent_name) {
            "claude" => extract_json_string_field(&content, "session_id")
                .or_else(|| extract_json_string_field(&content, "sessionId")),
            "cursor" => extract_json_string_field(&content, "chatId")
                .or_else(|| extract_json_string_field(&content, "session_id"))
                .or_else(|| extract_json_string_field(&content, "sessionId")),
            _ => extract_json_string_field(&content, "session_id")
                .or_else(|| extract_json_string_field(&content, "sessionId")),
        };
        if by_json.is_some() {
            return Ok(by_json);
        }
    }

    Ok(None)
}

/// Whether the sandbox at `dir` has the conversations of its agent in its home volume.
fn in_home(agent_name: &str, dir: &std::path::Path) -> bool {
    let agent = normalize_agent_name(agent_name).parse();
    agent.is_ok_and(|agent| nanosb_host::conversations::in_home(dir, agent))
}

/// Note which conversation each panel had, where only its running sandbox can tell: in the
/// home volume. For the saved session, so before the sandboxes stop. What the user should
/// know of those that could not say.
fn note_home_conversations(app: &mut super::app::App) -> Vec<String> {
    let mut failed = Vec::new();
    for panel in &mut app.panels {
        let Some(name) = panel.supervisor_name() else {
            continue;
        };
        let dir = supervisor_sandbox_dir(name);
        if panel.selected_agent_session_id.is_some() || !in_home(&panel.agent_name, &dir) {
            continue;
        }
        let guest = nanosb_host::conversations::Running::in_dir(&dir);
        match guest.and_then(|guest| home_conversation(&panel.agent_name, &dir, &guest)) {
            Ok(id) => panel.selected_agent_session_id = id,
            Err(why) => failed.push(format!(
                "{name}: its last conversation is not known, so a resumed session starts a new \
                 one ({why}). It is kept in the project's home volume."
            )),
        }
    }
    failed
}

/// The id of the last conversation of the agent in the home volume of the sandbox at
/// `dir`, asked of `guest`, which is that sandbox.
fn home_conversation(
    agent_name: &str,
    dir: &std::path::Path,
    guest: &dyn nanosb_host::conversations::Guest,
) -> std::result::Result<Option<String>, String> {
    use nanosb_host::conversations::{stores, workdir, Copy, Extent};
    let cwd = workdir(dir);
    let agent: sandbox::AgentType = normalize_agent_name(agent_name).parse()?;
    let mut copy = Copy::new(&cwd).map_err(|e| e.to_string())?;
    copy.update(guest, &stores(agent, &cwd), Extent::Newest)?;
    detect_agent_session_id_from_state(agent_name, &copy.dir().join("state"))
}

/// The id of the last conversation in the `state/` of the sandbox `name`, `None` where the
/// conversations are not there but in its home volume ([`note_home_conversations`]).
fn conversation_in_state(
    agent_name: &str,
    name: &str,
) -> std::result::Result<Option<String>, String> {
    if in_home(agent_name, &supervisor_sandbox_dir(name)) {
        return Ok(None);
    }
    let state_root = sandbox_state_dir(name);
    detect_agent_session_id_from_state(agent_name, &state_root).map_err(|e| {
        format!(
            "failed to detect session id for agent '{agent_name}' from '{}': {e}",
            state_root.display()
        )
    })
}

fn should_resume_panel(had_interaction: bool, selected_agent_session_id: Option<&str>) -> bool {
    had_interaction && selected_agent_session_id.is_some()
}

/// The project of the saved panel `sp`, and its mount if its `clone` is there.
fn resumed_project(
    sp: &sandbox::session::SessionPanel,
    clone: &std::path::Path,
) -> Result<(std::path::PathBuf, Option<sandbox::ProjectMount>), String> {
    let project = sp.project()?;
    if !clone.exists() {
        return Ok((project, None));
    }
    let mut mount = sandbox::ProjectMount::detect(&project)?;
    mount.resume(clone, sp.branches.clone())?;
    Ok((project, Some(mount)))
}

/// For the resumed panels `lines` ("  <title>: <project>") whose sandbox worked in
/// the project's own folder ([`sandbox::session::SessionPanel::worked_in_the_folder`]).
fn work_in_folder_message(lines: &[String]) -> String {
    format!(
        "Panels whose earlier work is in the project's own folder:\n{}\nnanosb v0.3.0 let the \
         agent work there. Now it goes on in a clone, which does not have that work. Nothing \
         was moved or lost. To go on with it: commit it in that folder, then /kill the panel \
         and /add the agent again; its new clone starts at your last commit.",
        lines.join("\n")
    )
}

/// As [`work_in_folder_message`], for panels whose sandbox still runs so.
pub(crate) fn joined_in_folder_message(lines: &[String], ends: &[String]) -> String {
    format!(
        "Panels that joined a sandbox which nanosb v0.3.0 started, and which still works in the \
         project's own folder:\n{}\nWhat it did in the project is there, and not in the panel's \
         clone: /diff and /sync do not show it. To go on in a clone: commit it in that folder, \
         then /kill the panel and /add the agent again; its new clone starts at your last \
         commit.{}",
        lines.join("\n"),
        ends.iter().map(|n| format!("\n{n}")).collect::<String>()
    )
}

/// Resume panels from a saved session.
///
/// For each panel in the session, this creates a fresh sandbox with the saved config
/// but reuses the existing project clone (if still present). The agent is launched
/// with an explicit native session id when available.
///
/// A session holds no values of variables: they come from `configs` (the
/// sandbox.yml loaded this time), the startup env and the host's, as at a first
/// start, and what is not set is named.
// Visibility: pub(crate) so the #[cfg(test)] TUI tests can call it.
pub(crate) fn resume_session(
    app: &mut App,
    session: &sandbox::session::Session,
    configs: &[(String, sandbox::AgentSandboxConfig)],
    tx: &mpsc::UnboundedSender<AppEvent>,
) -> std::result::Result<(), String> {
    let (mut not_set, mut no_servers) = (Vec::<String>::new(), Vec::<String>::new());
    let (mut elsewhere, mut refused) = (Vec::<String>::new(), Vec::<String>::new());
    let (mut in_folder, mut joined) = (Vec::<String>::new(), Vec::<String>::new());
    let mut ends = Vec::<String>::new();
    for sp in &session.panels {
        let mut config = sp.config.clone();
        // Values that an older nanosb saved.
        let saved_values = std::mem::take(&mut config.sandbox.env);
        let name = &config.sandbox.name;
        let same = configs.iter().find(|(_, c)| c.sandbox.name == *name);
        let lacking = sandbox::session::give_back(&mut config, same.map(|(_, c)| c));

        // Normalize the image in case the session was saved with a bare name.
        config.sandbox.image = sandbox::normalize_image(&config.sandbox.image);

        // Set up the agent panel.
        let agent_type = detect_agent_type_from_image(&config.sandbox.image)
            .unwrap_or_else(|| sp.agent_name.clone());

        let mut panel = AgentPanel::new(&agent_type);
        panel.display_name = sp.display_name.clone();
        panel.auto_mode = sp.auto_mode;
        panel.permissions = sp.permissions;
        if sp.auto_mode {
            let task = sp.prompt.as_deref().unwrap_or("(no prompt)");
            panel.headless_state = Some(super::app::HeadlessState::new(task));
        }
        panel.visible = sp.visible;
        panel.agent_type = sp.agent_type;
        panel.model = sp.model.clone();

        // Sessions saved before the model was propagated onto the config carry
        // `panel.model` but `config.model == None`; restore it so resume
        // rebuilds the same agent command.
        if let Some(m) = &sp.model {
            config.model = Some(m.clone());
        }

        // In the order of a first start: the config file, the startup env, the
        // host. The host's only for what came from there, and for the agent's keys:
        // it has a `PATH` of its own, for one.
        for (key, value) in &config.sandbox.env {
            panel.set_env(key, value, EnvFrom::SandboxYml);
        }
        for (key, value) in &app.runtime_env_pool {
            panel.default_env(key, value, EnvFrom::Startup);
        }
        let came_from = |key: &str| sp.env_from.as_ref().and_then(|f| f.get(key)).copied();
        let of_host =
            |key: &&String| sp.env_from.is_none() || came_from(key) == Some(EnvFrom::Host);
        let detected = required_api_keys(&agent_type);
        for (key, _) in &detected {
            if let Ok(value) = std::env::var(key) {
                panel.default_env(key, &value, EnvFrom::Host);
            }
        }
        // Another name's value of the host may mean something else.
        for (key, value) in saved_values {
            panel.env.entry(key).or_insert(value);
        }
        for key in sp.env_keys.iter().filter(of_host) {
            if let Ok(value) = std::env::var(key) {
                panel.default_env(key, &value, EnvFrom::Host);
            }
        }
        if agent_type == "goose" {
            resolve_goose_env(&mut panel.env, config.model.as_deref());
        }
        config.sandbox.env = panel.env.clone();

        let title = panel.display_name.as_ref().unwrap_or(&agent_type);
        let missing = sp.env_keys.iter().filter(|k| !panel.env.contains_key(*k));
        let missing: Vec<&str> = missing.map(String::as_str).collect();
        if !missing.is_empty() {
            not_set.push(format!("  {title}: {}", missing.join(", ")));
        }
        if !missing.is_empty() || !lacking.is_empty() {
            let env = missing.iter().map(|k| (k.to_string(), came_from(k)));
            panel.lacks = Some(super::app::Lacks {
                env: env.collect(),
                servers: lacking.clone(),
                config: Box::new(sp.config.clone()),
            });
        }
        if !lacking.is_empty() {
            no_servers.push(format!("  {title}: {}", lacking.join(", ")));
        }
        for key in &sp.env_keys {
            // Of an older session only the host's may be another one.
            let from = panel.env_from.get(key).copied();
            let other = match came_from(key) {
                Some(then) => from.filter(|now| *now != then),
                None => from.filter(|now| *now == EnvFrom::Host),
            };
            if let Some(now) = other {
                let then = came_from(key).map(|then| format!(", before from {then}"));
                let then = then.unwrap_or_default();
                elsewhere.push(format!("  {title}: {key} from {now}{then}"));
            }
        }

        // The session may name no clone: a sandbox that works on its own disk has none.
        let its_dir = nanosb_host::supervisor::sandbox_dir(&config.sandbox.name);
        let on_disk = nanosb_host::deploy::project_on_its_disk(&its_dir, app.windows);
        // The panel goes on in its clone, as one that has it already (see
        // `kept_clone`). A clone that is gone is made again from the branch.
        if let Some(clone) = &sp.clone_path {
            // An older nanosb saved it among the mounts, without the project.
            let mounts = &mut config.sandbox.mounts;
            mounts.retain(|m| !sandbox::project::same_place(&m.host_path, clone));
            match resumed_project(sp, clone) {
                Ok((path, mount)) => {
                    // Its start writes the mounts anew: asked before that.
                    let dir = nanosb_host::supervisor::sandbox_dir(&config.sandbox.name);
                    if mount.is_some() && sp.worked_in_the_folder(&path, &dir) {
                        let title = panel.display_name.as_ref().unwrap_or(&agent_type);
                        // (A panel joins a sandbox that runs, as it is.)
                        let lines = match goes_on(&config.sandbox.name) {
                            true => {
                                ends.extend(nanosb_host::agent::ends_with_run(&dir));
                                &mut joined
                            }
                            false => &mut in_folder,
                        };
                        lines.push(format!("  {title}: {}", path.display()));
                    }
                    let branch = sp.branches.first().map(|(_, b)| b.clone());
                    let saved = sp.config.sandbox.project.as_ref();
                    let home = sandbox::deploy::GUEST_HOME.to_string();
                    config.sandbox.project = Some(sandbox::ProjectConfig {
                        path,
                        branch,
                        mount_point: saved.map_or(home, |p| p.mount_point.clone()),
                        auto_sync: app.settings.gitsync.auto_sync,
                    });
                    panel.made_elsewhere = sp.made_elsewhere && mount.is_some();
                    panel.project_mount = mount;
                }
                Err(why) => {
                    let title = panel.display_name.as_ref().unwrap_or(&agent_type);
                    let at = clone.display();
                    let name = &config.sandbox.name;
                    refused.push(match (&on_disk, clone.exists()) {
                        (Some(project), _) => format!(
                            "  {title}: {why}. The work is on the own disk of its sandbox \
                             '{name}', which stays as it is. Put the project back at {} and \
                             resume again: it goes on with that work",
                            project.display()
                        ),
                        (None, true) => format!(
                            "  {title}: {why}. Its clone stays as it is. To save its work and \
                             remove it: `{} --project <the project's folder>`",
                            nanosb_host::clone_ops::cleanup_command(&at.to_string())
                        ),
                        (None, false) => format!(
                            "  {title}: {why}. Its clone {at} is gone; what was saved of it is \
                             in the project, under refs/nanosb"
                        ),
                    });
                    panel.loading_error = Some(format!("Not resumed: {why}."));
                    panel.not_resumed = Some(Box::new(sp.clone()));
                    app.push_panel(panel);
                    app.show_welcome = false;
                    continue;
                }
            }
        }

        let project = config.sandbox.project.as_ref().map(|p| &p.path);
        panel.own_disk = on_disk
            .zip(project)
            .is_some_and(|(on_disk, project)| sandbox::project::same_place(&on_disk, project));

        let detected_session_id = if let Some(clone) = panel
            .project_mount
            .as_ref()
            .and_then(|pm| pm.worktree_base.as_ref())
        {
            // Agent session state lives in the sandbox's dedicated state mounts
            // (`<sandbox_dir>/state`), outside the untrusted workspace clone.
            let _ = clone;
            conversation_in_state(&agent_type, &sp.config.sandbox.name)?
        } else {
            None
        };

        panel.selected_agent_session_id =
            sp.selected_agent_session_id.clone().or(detected_session_id);

        // Resume only when we have a deterministic agent-native session id.
        // This avoids generic continue flags resuming an unrelated conversation.
        panel.is_resumed = should_resume_panel(
            sp.had_interaction,
            panel.selected_agent_session_id.as_deref(),
        );

        // Persist the resume id on the config so the spawned agent command
        // carries it and the saved session records it.
        config.resume_session_id = if panel.is_resumed {
            panel.selected_agent_session_id.clone()
        } else {
            None
        };
        panel.original_config = Some(config.clone());

        let panel_idx = app.push_panel(panel);
        let panel_id = app.panels[panel_idx].panel_id;
        app.focused_panel = panel_idx;
        app.show_welcome = false;
        app.focus_panel_input();

        // Spawn sandbox creation in background.
        start_panel(app, config, panel_id, tx);
    }

    let mut said = Vec::new();
    for (heading, lines, advice) in [
        (
            "Variables that are not set this time:",
            not_set,
            "Set one with /env KEY=VALUE, or quit and resume with the same sandbox.yml, \
             .env, --env-file or --env.",
        ),
        (
            "Variables with a value from another place than before:",
            elsewhere,
            "/env KEY=VALUE changes one.",
        ),
        (
            "MCP servers that lack a value:",
            no_servers,
            "Quit and resume with the sandbox.yml that has them (--config).",
        ),
    ] {
        if !lines.is_empty() {
            said.push(format!("{heading}\n{}\n{advice}", lines.join("\n")));
        }
    }
    if !said.is_empty() {
        said.insert(0, "A saved session holds no values.".to_string());
    }
    if !refused.is_empty() {
        said.push(format!(
            "Panels that were not resumed (the session keeps them):\n{}",
            refused.join("\n")
        ));
    }
    if !in_folder.is_empty() {
        said.insert(0, work_in_folder_message(&in_folder));
    }
    if !joined.is_empty() {
        said.insert(0, joined_in_folder_message(&joined, &ends));
    }
    if !said.is_empty() {
        app.set_system_message_persistent(ChatMessage {
            role: MessageRole::System,
            content: said.join("\n\n"),
        });
    }
    Ok(())
}

/// Handle `/env` — set or list panel environment variables. A sandbox gets its
/// variables when it starts, so a new value comes with the offer to restart it.
fn handle_env(app: &mut App, assignment: Option<(String, String)>) {
    let Some(panel_id) = app.focused_panel_ref().map(|p| p.panel_id) else {
        app.set_system_message(ChatMessage {
            role: MessageRole::System,
            content: "No panel focused. Use /add <agent> first.".to_string(),
        });
        return;
    };
    let starts = app.starts.contains_key(&panel_id);
    let Some(panel) = app.focused_panel_mut() else {
        return;
    };
    let role = MessageRole::System;
    let Some((key, value)) = assignment else {
        // Any of them can be a secret, so no part of a value is shown.
        let mut names: Vec<_> = panel.env.keys().collect();
        names.sort();
        let mut lines: Vec<_> = names.iter().map(|key| format!("  {key}=****")).collect();
        if lines.is_empty() {
            lines.push("No environment variables set.\nUse /env KEY=VALUE to set one.".into());
        } else {
            lines.insert(0, "Environment variables:".into());
        }
        if panel.env_changed {
            let how = match can_rerun(panel) || !panel.supervisor_name().is_some_and(goes_on) {
                true => "/restart",
                false => "/stop, then /restart (in a new clone of the project)",
            };
            lines.push(format!(
                "Changed since the sandbox started; it gets them by {how}."
            ));
            lines.extend(panel.supervisor_name().and_then(ends_with_run));
        }
        let content = lines.join("\n");
        panel.chat_history.push(ChatMessage { role, content });
        return;
    };

    panel.set_env(&key, &value, EnvFrom::Typed);
    if let Some(config) = panel.original_config.as_mut() {
        config.sandbox.env.insert(key.clone(), value);
    }
    let has_sandbox = panel.supervisor_name().is_some();
    panel.env_changed = starts || has_sandbox;
    let runs = panel.supervisor_name().is_some_and(goes_on);
    let ends = panel.supervisor_name().and_then(ends_with_run);
    let ends = ends.map(|n| format!("\n{n}")).unwrap_or_default();
    let content = if starts {
        format!("Set {key}. The sandbox is being started without it: /restart it once it runs.")
    } else if !has_sandbox {
        format!(
            "Set {key}, but this panel has no sandbox to restart. Start nanosb with \
             {key} set, or give /add an --env-file with it."
        )
    } else if runs && !can_rerun(panel) {
        format!(
            "Set {key}. This panel joined a sandbox that ran already: /stop it, then \
             /restart starts it with {key}, in a new clone. The one it has stays, and \
             you are told how to save it.{ends}"
        )
    } else {
        let what = match &panel.headless_state {
            None => "ends what it is doing",
            Some(h) if h.completed_at.is_none() => "runs its task again from the start",
            Some(_) => "runs its task, which has ended, again from the start",
        };
        let question = format!(
            "Set {key}. The agent gets it when its sandbox starts again, which {what}.{ends}\n\
             Restart it now? (y/n)\nLater: /restart."
        );
        app.offered_restart = Some((panel_id, question.clone()));
        question
    };
    app.set_system_message_persistent(ChatMessage { role, content });
}

/// Handle `/mcp list` — show MCP servers from sandbox.yml config.
async fn handle_mcp_list(app: &mut App) {
    let panel = match app.focused_panel_ref() {
        Some(p) => p,
        None => {
            app.set_system_message_persistent(ChatMessage {
                role: MessageRole::System,
                content: "No panel focused.".to_string(),
            });
            return;
        }
    };

    let config = match panel.original_config.as_ref() {
        Some(c) => c,
        None => {
            app.set_system_message_persistent(ChatMessage {
                role: MessageRole::System,
                content: "No sandbox config available.".to_string(),
            });
            return;
        }
    };

    let servers = &config.mcp_servers;
    let content = if servers.is_empty() {
        "No MCP servers configured in sandbox.yml.\n\
         Add them to sandbox.yml and redeploy (nanosb apply)."
            .to_string()
    } else {
        let mut lines = vec!["MCP Servers (from sandbox.yml):".to_string()];
        let mut sorted: Vec<_> = servers.iter().collect();
        sorted.sort_by_key(|(n, _)| n.as_str());
        for (name, cfg) in sorted {
            let status = if cfg.enabled { "enabled" } else { "disabled" };
            lines.push(format!("  {} [{}]  {}", name, status, cfg.summary()));
        }
        lines.push(String::new());
        lines.push("Changes require redeploy: edit sandbox.yml and run nanosb apply.".to_string());
        lines.join("\n")
    };
    app.set_system_message_persistent(ChatMessage {
        role: MessageRole::System,
        content,
    });
}

// ========== Agents Registry Loader ==========

/// Try to load the agents registry from well-known locations.
///
/// Search order:
/// 1. `NANOSB_REGISTRY_PATH` environment variable
/// 2. `~/.nanosandbox/registries/`
/// 3. `../registries/` (sibling directory — dev setup)
///
/// Build a session snapshot from the current TUI application state.
///
/// This replaces `Session::from_app()` which lived in the runtime crate and
/// depended on TUI types. Since `Session` fields are all public, we construct
/// it directly.
fn build_session_from_app(
    app: &super::app::App,
    project_path: &std::path::Path,
    sandbox_config_content: &str,
) -> std::result::Result<sandbox::session::Session, String> {
    use chrono::Utc;
    use sandbox::session::{config_hash, Session, SessionPanel, SESSION_VERSION};

    let mut panels: Vec<SessionPanel> = Vec::new();
    for panel in &app.panels {
        if let Some(saved) = &panel.not_resumed {
            panels.push((**saved).clone());
            continue;
        }
        let Some(mut config) = panel.original_config.clone() else {
            continue;
        };

        let clone_path = panel
            .project_mount
            .as_ref()
            .and_then(|pm| pm.worktree_base.clone());

        let branches = panel
            .project_mount
            .as_ref()
            .map(|pm| pm.created_branches.clone())
            .unwrap_or_default();

        let mut env_keys: Vec<String> = panel.env.keys().cloned().collect();
        let mut env_from = panel.env_from.clone();
        if let Some(lacks) = &panel.lacks {
            for (key, from) in &lacks.env {
                if !panel.env.contains_key(key) {
                    env_keys.push(key.clone());
                    env_from.extend(from.map(|from| (key.clone(), from)));
                }
            }
            let saved = (*lacks.config).clone();
            sandbox::session::keep_lacking(&mut config, saved, &lacks.servers);
        }

        let selected_agent_session_id =
            if let Some(existing) = panel.selected_agent_session_id.clone() {
                Some(existing)
            } else {
                // Agent session state lives in the sandbox's dedicated state
                // mounts, not the untrusted workspace clone.
                conversation_in_state(&panel.agent_name, &config.sandbox.name)?
            };

        panels.push(SessionPanel {
            agent_name: panel.agent_name.clone(),
            display_name: panel.display_name.clone(),
            sandbox_short_id: panel.sandbox_id_short.clone(),
            config,
            clone_path,
            branches,
            made_elsewhere: panel.made_elsewhere,
            auto_mode: panel.auto_mode,
            permissions: panel.permissions,
            agent_type: panel.agent_type,
            model: panel.model.clone(),
            prompt: panel.headless_state.as_ref().map(|h| h.task.clone()),
            env_keys,
            env_from: Some(env_from),
            visible: panel.visible,
            had_interaction: panel.had_interaction,
            selected_agent_session_id,
        });
    }

    Ok(Session {
        version: SESSION_VERSION,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        project_path: project_path.to_path_buf(),
        config_hash: config_hash(sandbox_config_content),
        panels,
    })
}

/// Resolve agent definitions + skills from the registry for every sandbox
/// config. Moved to [`nanosb_host::apply::resolve_agent_configs`] (shared with
/// `nanosb apply` and the desktop app's import); re-exported for existing
/// callers.
pub use nanosb_host::apply::resolve_agent_configs;

/// The agents registry the TUI uses. Moved to
/// [`sandbox::AgentsRegistryClient::load_default`] (shared with the desktop
/// app); kept here for existing callers.
pub fn load_agents_registry() -> Option<sandbox::AgentsRegistryClient> {
    Some(sandbox::AgentsRegistryClient::load_default())
}

// ========== Skills Handlers ==========

fn push_skills_feedback(app: &mut App, content: String, persistent: bool) {
    let msg = ChatMessage {
        role: MessageRole::System,
        content,
    };
    if persistent {
        app.set_system_message_persistent(msg);
    } else {
        app.set_system_message(msg);
    }
}

/// Handle `/skills list` — show skills from sandbox.yml config.
async fn handle_skills_list(app: &mut App) {
    let panel = match app.focused_panel_ref() {
        Some(p) => p,
        None => {
            push_skills_feedback(app, "No panel focused.".to_string(), true);
            return;
        }
    };

    let config = match panel.original_config.as_ref() {
        Some(c) => c,
        None => {
            push_skills_feedback(app, "No sandbox config available.".to_string(), true);
            return;
        }
    };

    let skills = &config.skills;
    let content = if skills.is_empty() {
        "No skills configured in sandbox.yml.\n\
         Add them to sandbox.yml and redeploy (nanosb apply)."
            .to_string()
    } else {
        let mut lines = vec!["Skills (from sandbox.yml):".to_string()];
        let mut sorted: Vec<_> = skills.iter().collect();
        sorted.sort();
        for name in sorted {
            lines.push(format!("  {}", name));
        }
        lines.push(String::new());
        lines.push("Changes require redeploy: edit sandbox.yml and run nanosb apply.".to_string());
        lines.join("\n")
    };
    push_skills_feedback(app, content, true);
}

/// Handle `/skills show <name>` — show skill content from the registry.
fn handle_skills_show(app: &mut App, name: &str) {
    app.set_status_message(format!("Showing skill '{}'.", name));
    let content = match &app.registry {
        Some(registry) => match registry.resolve_skill(name) {
            Ok(skill) => {
                let mut lines = Vec::new();
                lines.push(format!("Skill: {}", skill.name));
                if !skill.description.is_empty() {
                    lines.push(format!("Description: {}", skill.description));
                }
                if !skill.version.is_empty() {
                    lines.push(format!("Version: {}", skill.version));
                }
                if !skill.tags.is_empty() {
                    lines.push(format!("Tags: {}", skill.tags.join(", ")));
                }
                lines.push(String::new());
                lines.push(skill.content);
                lines.join("\n")
            }
            Err(e) => format!("Skill '{}' not found: {}", name, e),
        },
        None => "No agents registry loaded. Set NANOSB_REGISTRY_PATH or place registry at ~/.nanosandbox/registries/.".to_string(),
    };

    app.set_system_message_persistent(ChatMessage {
        role: MessageRole::System,
        content,
    });
}

// ========== Agent Handlers ==========

/// Handle `/agent` — show current agent info and usage hints.
async fn handle_agent_show(app: &mut App) {
    let panel = match app.focused_panel_mut() {
        Some(p) => p,
        None => return,
    };

    let mut lines = vec![
        "Agent commands:".to_string(),
        "  /agent list        - list available agents".to_string(),
        "  /agent show <name> - show agent details".to_string(),
        "".to_string(),
        "Note: Agent config is declarative in sandbox.yml and only changes via redeploy (nanosb apply).".to_string(),
    ];

    // Show current sandbox config agent if set
    if let Some(sb) = panel.sandbox() {
        let sb = sb.lock().await;
        if let Some(resolved) = sb.config().resolved_agent.as_ref() {
            let summary = if resolved.agent_name.is_empty() && !resolved.skills.is_empty() {
                format!(
                    "Skills from sandbox config (no registry agent): {} skills, {} MCPs",
                    resolved.skills.len(),
                    resolved.mcp_servers.len(),
                )
            } else {
                format!(
                    "Current agent: {} ({} skills, {} MCPs)",
                    resolved.agent_name,
                    resolved.skills.len(),
                    resolved.mcp_servers.len(),
                )
            };
            lines.insert(0, summary);
        }
    }

    panel.chat_history.push(ChatMessage {
        role: MessageRole::System,
        content: lines.join("\n"),
    });
}

/// Handle `/agent list` — list agents from the registry (no sandbox needed).
fn handle_agent_list(app: &mut App) {
    let content = match &app.registry {
        Some(registry) => {
            let agents = registry.list_agents();
            if agents.is_empty() {
                "No agents in registry.".to_string()
            } else {
                let mut lines = Vec::new();
                lines.push("Available agents:".to_string());
                for entry in &agents {
                    let desc = if entry.description.is_empty() {
                        String::new()
                    } else {
                        format!(" - {}", entry.description)
                    };
                    let tags = if entry.tags.is_empty() {
                        String::new()
                    } else {
                        format!(" [{}]", entry.tags.join(", "))
                    };
                    lines.push(format!("  {}{}{}", entry.name, desc, tags));
                }
                lines.join("\n")
            }
        }
        None => "No agents registry loaded. Set NANOSB_REGISTRY_PATH or place registry at ~/.nanosandbox/registries/.".to_string(),
    };

    app.set_system_message(ChatMessage {
        role: MessageRole::System,
        content,
    });
}

/// Handle `/agent show <name>` — show agent details from the registry.
fn handle_agent_info(app: &mut App, name: &str) {
    let content = match &app.registry {
        Some(registry) => match registry.resolve_agent(name) {
            Ok(agent) => {
                let mut lines = Vec::new();
                lines.push(format!("Agent: {}", agent.name));
                if !agent.description.is_empty() {
                    lines.push(format!("Description: {}", agent.description));
                }
                if !agent.tags.is_empty() {
                    lines.push(format!("Tags: {}", agent.tags.join(", ")));
                }
                if !agent.skills.is_empty() {
                    lines.push(format!("Skills: {}", agent.skills.join(", ")));
                }
                if !agent.mcps.is_empty() {
                    let mcp_names: Vec<&str> = agent.mcps.iter().map(|m| m.name.as_str()).collect();
                    lines.push(format!("MCPs: {}", mcp_names.join(", ")));
                }
                if !agent.prompt.is_empty() {
                    let truncated = truncate_str(&agent.prompt, 300);
                    lines.push(format!("\nPrompt:\n{}", truncated));
                }
                lines.join("\n")
            }
            Err(e) => format!("Agent '{}' not found: {}", name, e),
        },
        None => "No agents registry loaded. Set NANOSB_REGISTRY_PATH or place registry at ~/.nanosandbox/registries/.".to_string(),
    };

    app.set_system_message(ChatMessage {
        role: MessageRole::System,
        content,
    });
}

/// Encrypt and send ALL env vars to the gateway.
///
/// This is called for EVERY sandbox after start(). All env vars (from .env,
/// sandbox.yml env:, --env flags, auto-detected API keys, agent-specific vars)
/// are encrypted and sent to the gateway's SSH env store + secrets_store.
///
/// The gateway injects these into every SSH session and exec call via cmd.Env —
/// no shell export, no .env files inside the VM.
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time went backwards")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("nanosb-{}-{}", name, nonce));
        fs::create_dir_all(&dir).expect("failed to create temp dir");
        dir
    }

    #[test]
    fn test_detect_agent_type_localhost_registry() {
        assert_eq!(
            detect_agent_type_from_image("localhost:5050/agent-claude:latest"),
            Some("claude".to_string())
        );
        assert_eq!(
            detect_agent_type_from_image("localhost:5050/agent-codex:latest"),
            Some("codex".to_string())
        );
        assert_eq!(
            detect_agent_type_from_image("localhost:5050/agent-goose:latest"),
            Some("goose".to_string())
        );
        assert_eq!(
            detect_agent_type_from_image("localhost:5050/agent-cursor:latest"),
            Some("cursor".to_string())
        );
    }

    #[test]
    fn test_detect_agent_type_ghcr() {
        assert_eq!(
            detect_agent_type_from_image("ghcr.io/nanosandboxai/nanosandbox/claude:v1.0"),
            Some("claude".to_string())
        );
        assert_eq!(
            detect_agent_type_from_image("ghcr.io/nanosandboxai/nanosandbox/codex:latest"),
            Some("codex".to_string())
        );
    }

    #[test]
    fn test_detect_agent_type_nanosb_prefix() {
        assert_eq!(
            detect_agent_type_from_image("nanosb-claude:latest"),
            Some("claude".to_string())
        );
        assert_eq!(
            detect_agent_type_from_image("nanosb-goose:v2"),
            Some("goose".to_string())
        );
    }

    #[test]
    fn test_detect_agent_type_bare_name() {
        assert_eq!(
            detect_agent_type_from_image("claude"),
            Some("claude".to_string())
        );
        assert_eq!(
            detect_agent_type_from_image("codex:latest"),
            Some("codex".to_string())
        );
    }

    #[test]
    fn test_detect_agent_type_oh_my_agents_exact_match() {
        // Regression: "oh-my-codex" must not fall through to "codex", and
        // "oh-my-claude" must not fall through to "claude".
        assert_eq!(
            detect_agent_type_from_image("oh-my-codex:latest"),
            Some("oh-my-codex".to_string())
        );
        assert_eq!(
            detect_agent_type_from_image("oh-my-openagent:latest"),
            Some("oh-my-openagent".to_string())
        );
        assert_eq!(
            detect_agent_type_from_image("oh-my-claude:latest"),
            Some("oh-my-claude".to_string())
        );
        assert_eq!(
            detect_agent_type_from_image("ghcr.io/nanosandboxai/nanosandbox/oh-my-codex:v1"),
            Some("oh-my-codex".to_string())
        );
    }

    #[test]
    fn test_detect_agent_type_new_agents() {
        assert_eq!(
            detect_agent_type_from_image("localhost:5050/agent-opencode:latest"),
            Some("opencode".to_string())
        );
        assert_eq!(
            detect_agent_type_from_image("localhost:5050/agent-aider:latest"),
            Some("aider".to_string())
        );
        assert_eq!(
            detect_agent_type_from_image("localhost:5050/agent-gemini:latest"),
            Some("gemini".to_string())
        );
        assert_eq!(
            detect_agent_type_from_image("localhost:5050/agent-crush:latest"),
            Some("crush".to_string())
        );
        assert_eq!(
            detect_agent_type_from_image("ghcr.io/nanosandboxai/nanosandbox/opencode:latest"),
            Some("opencode".to_string())
        );
        assert_eq!(
            detect_agent_type_from_image("nanosb-gemini:v2"),
            Some("gemini".to_string())
        );
        assert_eq!(
            detect_agent_type_from_image("crush"),
            Some("crush".to_string())
        );
    }

    #[test]
    fn test_detect_agent_type_unknown() {
        assert_eq!(detect_agent_type_from_image("alpine:3.19"), None);
        assert_eq!(detect_agent_type_from_image("my-custom-image:latest"), None);
        assert_eq!(detect_agent_type_from_image("ubuntu"), None);
    }

    #[test]
    fn test_detect_agent_session_id_from_claude_session_id_camel_case() {
        let clone_dir = make_temp_dir("claude-session-detect");
        let sessions_dir = clone_dir.join(".claude/sessions");
        fs::create_dir_all(&sessions_dir).expect("failed to create claude sessions dir");

        let session_file = sessions_dir.join("280.json");
        fs::write(
            &session_file,
            r#"{"sessionId":"8df83130-8dbe-4f28-8dff-52e44405e77d","kind":"interactive"}"#,
        )
        .expect("failed to write session file");

        let detected = detect_agent_session_id_from_state("claude", &clone_dir)
            .expect("claude session id detection should not fail");
        assert_eq!(
            detected,
            Some("8df83130-8dbe-4f28-8dff-52e44405e77d".to_string())
        );

        let _ = fs::remove_dir_all(&clone_dir);
    }

    /// Of a sandbox with its conversations in the home volume, the running sandbox is
    /// asked, and its `state/` is not looked into.
    #[test]
    fn test_the_conversation_in_a_home_volume_is_asked_for() {
        struct Sandbox;
        impl nanosb_host::conversations::Guest for Sandbox {
            fn run(&self, script: &str, _: usize) -> Result<String, String> {
                assert!(script.contains("/.claude/projects/-home-developer-shop'"));
                let line = |id: &str, at| {
                    format!("99|{at}|2026-12-28 10:00:00.0 +0000|1|{at}|./{id}.jsonl\n")
                };
                let lines = [line("old", 5), line("new", 9)].concat();
                Ok(format!("STORE\n{lines}END\n"))
            }
            fn read(&self, path: &str, _: u64, _: u64) -> Result<Vec<u8>, String> {
                let id = path.rsplit('/').next().unwrap().trim_end_matches(".jsonl");
                Ok(format!(r#"{{"type":"user","sessionId":"{id}"}}"#).into())
            }
            fn remove(&self, _: &str) -> Result<(), String> {
                panic!("nothing is removed")
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let config = r#"{"workdir":"/home/developer/shop"}"#;
        std::fs::write(dir.path().join("config.json"), config).unwrap();
        let found = home_conversation("claude-code", dir.path(), &Sandbox).unwrap();
        assert_eq!(found.as_deref(), Some("new"));
    }

    #[test]
    fn test_should_resume_panel_requires_explicit_session_id() {
        assert!(!should_resume_panel(false, Some("sess-1")));
        assert!(!should_resume_panel(true, None));
        assert!(should_resume_panel(true, Some("sess-1")));
    }

    #[test]
    fn test_detect_goose_session_id_from_sqlite_db() {
        let clone_dir = make_temp_dir("goose-session-db");
        let db_dir = clone_dir.join(".config_goose/data/sessions");
        fs::create_dir_all(&db_dir).expect("failed to create goose sessions dir");
        let db_path = db_dir.join("sessions.db");

        let conn = rusqlite::Connection::open(&db_path).expect("failed to open sqlite db");
        conn.execute_batch(
            "
            CREATE TABLE sessions (
                id TEXT PRIMARY KEY,
                name TEXT,
                created_at TEXT
            );
            INSERT INTO sessions (id, name, created_at) VALUES
                ('20260520_1', 'older', '2026-05-20T10:00:00Z'),
                ('20260520_2', 'newer', '2026-05-20T11:00:00Z');
            ",
        )
        .expect("failed to seed sessions db");

        let detected = detect_goose_session_id_from_state(&clone_dir)
            .expect("goose sqlite detection should not fail");
        assert_eq!(detected, Some("20260520_2".to_string()));

        let _ = fs::remove_dir_all(&clone_dir);
    }

    #[test]
    fn test_detect_goose_session_id_no_db_returns_none() {
        let clone_dir = make_temp_dir("goose-no-db");
        let detected =
            detect_goose_session_id_from_state(&clone_dir).expect("missing db should not fail");
        assert_eq!(detected, None);
        let _ = fs::remove_dir_all(&clone_dir);
    }

    #[test]
    fn test_detect_opencode_session_id_from_sqlite_db() {
        let clone_dir = make_temp_dir("opencode-session-db");
        let db_dir = clone_dir.join(".local_share_opencode");
        fs::create_dir_all(&db_dir).expect("failed to create opencode state dir");
        let db_path = db_dir.join("opencode.db");

        let conn = rusqlite::Connection::open(&db_path).expect("failed to open sqlite db");
        conn.execute_batch(
            "
            CREATE TABLE session_v2 (
                id TEXT PRIMARY KEY,
                time_updated INTEGER
            );
            INSERT INTO session_v2 (id, time_updated) VALUES
                ('older-session', 1000),
                ('newest-session', 2000);
            ",
        )
        .expect("failed to seed session_v2");

        let detected = detect_opencode_session_id_from_state(&clone_dir)
            .expect("opencode sqlite detection should not fail");
        assert_eq!(detected, Some("newest-session".to_string()));

        let _ = fs::remove_dir_all(&clone_dir);
    }

    #[test]
    fn test_detect_opencode_session_id_no_db_returns_none() {
        let clone_dir = make_temp_dir("opencode-no-db");
        let detected =
            detect_opencode_session_id_from_state(&clone_dir).expect("missing db should not fail");
        assert_eq!(detected, None);
        let _ = fs::remove_dir_all(&clone_dir);
    }

    #[test]
    fn test_detect_opencode_session_id_falls_back_to_legacy_session_table() {
        let clone_dir = make_temp_dir("opencode-legacy-db");
        let db_dir = clone_dir.join(".local_share_opencode");
        fs::create_dir_all(&db_dir).expect("failed to create opencode state dir");
        let db_path = db_dir.join("opencode.db");

        let conn = rusqlite::Connection::open(&db_path).expect("failed to open sqlite db");
        conn.execute_batch(
            "
            CREATE TABLE session (
                id TEXT PRIMARY KEY,
                time_updated INTEGER
            );
            INSERT INTO session (id, time_updated) VALUES
                ('legacy-1', 1000),
                ('legacy-2', 3000);
            ",
        )
        .expect("failed to seed session table");

        let detected = detect_opencode_session_id_from_state(&clone_dir)
            .expect("opencode fallback detection should not fail");
        assert_eq!(detected, Some("legacy-2".to_string()));

        let _ = fs::remove_dir_all(&clone_dir);
    }

    #[test]
    fn test_detect_agent_session_id_opencode_uses_state_db() {
        let clone_dir = make_temp_dir("opencode-agent-detect");
        let db_dir = clone_dir.join(".local_share_opencode");
        fs::create_dir_all(&db_dir).expect("failed to create opencode state dir");
        let db_path = db_dir.join("opencode.db");

        let conn = rusqlite::Connection::open(&db_path).expect("failed to open sqlite db");
        conn.execute_batch(
            "
            CREATE TABLE session_v2 (
                id TEXT PRIMARY KEY,
                time_updated INTEGER
            );
            INSERT INTO session_v2 (id, time_updated) VALUES ('s1', 100), ('s2', 200);
            ",
        )
        .expect("failed to seed session_v2");

        let detected = detect_agent_session_id_from_state("opencode", &clone_dir)
            .expect("opencode session id detection should not fail");
        assert_eq!(detected, Some("s2".to_string()));

        let _ = fs::remove_dir_all(&clone_dir);
    }

    #[test]
    fn test_detect_agent_session_id_opencode_open_code_alias() {
        let clone_dir = make_temp_dir("opencode-alias-detect");
        let db_dir = clone_dir.join(".local_share_opencode");
        fs::create_dir_all(&db_dir).expect("failed to create opencode state dir");
        let db_path = db_dir.join("opencode.db");

        let conn = rusqlite::Connection::open(&db_path).expect("failed to open sqlite db");
        conn.execute_batch(
            "
            CREATE TABLE session_v2 (
                id TEXT PRIMARY KEY,
                time_updated INTEGER
            );
            INSERT INTO session_v2 (id, time_updated) VALUES ('alias-1', 100);
            ",
        )
        .expect("failed to seed session_v2");

        let detected = detect_agent_session_id_from_state("open-code", &clone_dir)
            .expect("open-code alias detection should not fail");
        assert_eq!(detected, Some("alias-1".to_string()));

        let _ = fs::remove_dir_all(&clone_dir);
    }

    #[test]
    fn test_detect_codex_session_id_from_state() {
        let tmp = tempfile::tempdir().expect("failed to create temp dir");
        let sessions_dir = tmp.path().join(".codex/sessions/2026/11/09");
        fs::create_dir_all(&sessions_dir).expect("failed to create codex sessions dir");

        let session_file = sessions_dir
            .join("rollout-2026-11-09T00-00-00-11111111-2222-3333-4444-555555555555.jsonl");
        fs::write(
            &session_file,
            r#"{"timestamp":"2026-11-09T00:00:00Z","type":"session_meta","payload":{"session_id":"11111111-2222-3333-4444-555555555555","id":"11111111-2222-3333-4444-555555555555","worktree":"/home/developer"}}
{"timestamp":"2026-11-09T00:00:01Z","type":"turn_start","payload":{}}"#,
        )
        .expect("failed to write codex session file");

        let detected = detect_codex_session_id_from_state(tmp.path())
            .expect("codex session id detection should not fail");
        assert_eq!(
            detected,
            Some("11111111-2222-3333-4444-555555555555".to_string())
        );
    }

    #[test]
    fn test_detect_codex_session_id_no_sessions_returns_none() {
        let tmp = tempfile::tempdir().expect("failed to create temp dir");
        let detected = detect_codex_session_id_from_state(tmp.path())
            .expect("missing codex sessions dir should not fail");
        assert_eq!(detected, None);
    }

    #[test]
    fn test_detect_opencode_session_id_schema_error_fails() {
        let clone_dir = make_temp_dir("opencode-bad-schema");
        let db_dir = clone_dir.join(".local_share_opencode");
        fs::create_dir_all(&db_dir).expect("failed to create opencode state dir");
        let db_path = db_dir.join("opencode.db");

        let conn = rusqlite::Connection::open(&db_path).expect("failed to open sqlite db");
        conn.execute_batch(
            "CREATE TABLE not_sessions (id TEXT PRIMARY KEY, time_updated INTEGER);",
        )
        .expect("failed to create incompatible schema");

        let detected = detect_opencode_session_id_from_state(&clone_dir);
        assert!(detected.is_err(), "schema mismatch must fail");

        let _ = fs::remove_dir_all(&clone_dir);
    }

    #[test]
    fn test_detect_goose_session_id_schema_error_fails() {
        let clone_dir = make_temp_dir("goose-bad-schema");
        let db_dir = clone_dir.join(".config_goose/data/sessions");
        fs::create_dir_all(&db_dir).expect("failed to create goose sessions dir");
        let db_path = db_dir.join("sessions.db");

        let conn = rusqlite::Connection::open(&db_path).expect("failed to open sqlite db");
        conn.execute_batch("CREATE TABLE not_sessions (id TEXT PRIMARY KEY);")
            .expect("failed to create incompatible schema");

        let detected = detect_goose_session_id_from_state(&clone_dir);
        assert!(detected.is_err(), "schema mismatch must fail");

        let _ = fs::remove_dir_all(&clone_dir);
    }

    #[test]
    fn goose_env_uses_requested_openrouter_model() {
        let mut env = HashMap::new();
        env.insert("OPENROUTER_API_KEY".to_string(), "k".to_string());
        resolve_goose_env(&mut env, Some("aihubmix/deepseek-v4-pro"));
        assert_eq!(
            env.get("GOOSE_PROVIDER").map(String::as_str),
            Some("openrouter")
        );
        assert_eq!(
            env.get("GOOSE_MODEL").map(String::as_str),
            Some("aihubmix/deepseek-v4-pro")
        );
    }

    #[test]
    fn goose_env_strips_prefix_for_first_party_providers() {
        let mut env = HashMap::new();
        env.insert("ANTHROPIC_API_KEY".to_string(), "k".to_string());
        resolve_goose_env(&mut env, Some("anthropic/claude-sonnet-4-5-20250929"));
        assert_eq!(
            env.get("GOOSE_PROVIDER").map(String::as_str),
            Some("anthropic")
        );
        assert_eq!(
            env.get("GOOSE_MODEL").map(String::as_str),
            Some("claude-sonnet-4-5-20250929")
        );
    }

    #[test]
    fn goose_env_infers_provider_from_available_key() {
        let mut env = HashMap::new();
        env.insert("OPENROUTER_API_KEY".to_string(), "k".to_string());
        resolve_goose_env(&mut env, None);
        assert_eq!(
            env.get("GOOSE_PROVIDER").map(String::as_str),
            Some("openrouter")
        );
        assert!(env.contains_key("GOOSE_MODEL"));
    }

    #[test]
    fn goose_env_respects_explicit_provider() {
        let mut env = HashMap::new();
        env.insert("GOOSE_PROVIDER".to_string(), "openai".to_string());
        env.insert("ANTHROPIC_API_KEY".to_string(), "k".to_string());
        resolve_goose_env(&mut env, Some("anthropic/claude-sonnet-4-5-20250929"));
        assert_eq!(
            env.get("GOOSE_PROVIDER").map(String::as_str),
            Some("openai")
        );
        assert!(!env.contains_key("GOOSE_MODEL"));
    }

    #[test]
    fn goose_env_noop_without_matching_key() {
        let mut env = HashMap::new();
        resolve_goose_env(&mut env, Some("aihubmix/deepseek-v4-pro"));
        assert!(!env.contains_key("GOOSE_PROVIDER"));
        assert!(!env.contains_key("GOOSE_MODEL"));
    }
}
