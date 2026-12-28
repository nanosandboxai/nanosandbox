#![cfg(test)]

//! Headless TUI test suite: frames, handlers, and synthetic event loop.
//!
//! All tests use `ratatui::backend::TestBackend` — no TTY, no VM, no real terminal.
//! Handler tests use `#[tokio::test]` for async `handle_command` / `handle_event`.

use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::Terminal;
use tokio::sync::mpsc;

use super::app::{AgentPanel, App, ChatMessage, MessageRole, PanelMode};
use super::commands::{self, Command, ParseResult};
use super::event::AppEvent;
use super::run::{
    booting_message, detect_agent_type_from_image, handle_command, handle_event, plan_reconnect,
    prelaunch_report, resolve_agent_configs, shut_down, spawn_supervisor_panel, ReconnectPlan,
};
use super::terminal::PanelTerminal;
use super::theme::ThemeName;

// ── Helpers ──────────────────────────────────────────────────────────────────

/// Render the current app state into a TestBackend and return the backend,
/// so tests can inspect both text and per-cell styles.
fn render_backend(app: &mut App, w: u16, h: u16) -> TestBackend {
    let backend = TestBackend::new(w, h);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| super::renderer::render(f, app)).unwrap();
    terminal.backend().clone()
}

/// Render the current app state into a TestBackend and return the screen text.
fn render_screen(app: &mut App, w: u16, h: u16) -> String {
    screen_text(render_backend(app, w, h).buffer())
}

/// Concatenate every cell symbol row by row (respecting width).
fn screen_text(buf: &Buffer) -> String {
    let area = buf.area;
    let mut out = String::new();
    for row in 0..area.height {
        for col in 0..area.width {
            let cell = buf.cell((col, row)).unwrap();
            out.push_str(cell.symbol());
        }
        if row + 1 < area.height {
            out.push('\n');
        }
    }
    out
}

/// Foreground colour of a panel's top-left border corner.
///
/// `panel_areas` stores each panel's INNER area, so the border corner sits one
/// cell up-left of it (`x-1, y-1`).
fn border_fg(buf: &Buffer, inner: ratatui::layout::Rect) -> Option<ratatui::style::Color> {
    let x = inner.x.checked_sub(1)?;
    let y = inner.y.checked_sub(1)?;
    buf.cell((x, y)).map(|c| c.fg)
}

// ── T8 — Frame tests (TestBackend, no TTY) ───────────────────────────────────

#[test]
fn frame_welcome() {
    let mut app = App::new();
    let text = render_screen(&mut app, 80, 40);
    // The welcome screen shows "No agent panels are open." or "Getting Started"
    // depending on the theme. Both are valid welcome markers.
    assert!(
        text.contains("No agent panels") || text.contains("Getting Started"),
        "welcome screen should contain a welcome marker, got: {text:?}"
    );
    assert!(
        text.contains("/add"),
        "welcome screen should contain '/add', got: {text:?}"
    );
}

#[test]
fn frame_panel_loading() {
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Loading;
    panel.loading_message = Some("Booting microVM...".into());
    app.panels.push(panel);
    app.focused_panel = 0;
    app.show_welcome = false;

    let text = render_screen(&mut app, 80, 40);
    assert!(
        text.contains("Booting microVM"),
        "loading message should appear, got: {text:?}"
    );
}

/// While the supervisor boots, the loading message names its boot phase
/// (shared `nanosb_host` labels) and detail, and each new phase replaces it.
#[tokio::test]
async fn loading_message_follows_the_boot_phases() {
    use nanosb_host::agent::CreateProgress;
    use nanosb_host::supervisor::BootProgress;
    let admission = booting_message(&CreateProgress::booting("admission", None, None));
    assert_eq!(admission, "Booting microVM: Checking resources...");
    let pull = BootProgress {
        phase: "image".into(),
        detail: Some("pulling ghcr.io/x/claude:1 45/120 MB".into()),
        phase_started_at: "t".into(),
        bytes_done: Some(45),
        bytes_total: Some(120),
    };
    let pulling = booting_message(&CreateProgress::from_boot(&pull));
    assert_eq!(
        pulling,
        "Booting microVM: Image (pulling ghcr.io/x/claude:1 45/120 MB)..."
    );

    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Loading;
    let panel_id = panel.panel_id;
    app.panels.push(panel);
    app.focused_panel = 0;
    app.show_welcome = false;
    let (tx, _rx) = mpsc::unbounded_channel();
    for message in [admission, pulling] {
        let _ = handle_event(
            &mut app,
            AppEvent::SandboxCreating { panel_id, message },
            &tx,
        )
        .await;
    }
    let text = render_screen(&mut app, 120, 40);
    assert!(
        text.contains("Booting microVM: Image (pulling"),
        "got: {text:?}"
    );
    assert!(!text.contains("Checking resources"), "got: {text:?}");
}

/// A VM that exits during boot: the supervisor records the failure in
/// `state.json`, the panel's wait ends at once (not after the 30 s guest
/// wait or the 300 s start timeout) and its loading view shows the VM's reason.
#[tokio::test]
async fn an_early_vm_exit_fails_the_loading_panel_at_once_with_its_reason() {
    use nanosb_host::supervisor::{SandboxState, StartFailure, SupervisorState};
    let dir = std::env::temp_dir().join(format!("nsb-tui-vm-exit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let state = SupervisorState {
        sandbox_name: "claude-early".into(),
        state: SandboxState::Error,
        pid: None,
        exit_code: Some(1),
        started_at: "t0".into(),
        config_hash: "h".into(),
        exited_at_ms: Some(1),
        supervisor_pid: None,
        supervisor_created: None,
        boot: None,
        failure: Some(StartFailure {
            phase: "guest".into(),
            reason: "the VM exited (code 1) before its guest agent answered: Couldn't find or load libkrunfw.5.dylib".into(), disk_damaged: None }),
        workload_ended: false,
        notices: Vec::new(),
        exec_ready: false,
        ending: false,
        ended_unseen: false,
        stop_asked: false,
    };
    std::fs::write(
        dir.join("state.json"),
        serde_json::to_string(&state).unwrap(),
    )
    .unwrap();
    let client = nanosb_host::supervisor::client::SupervisorClient::at(dir.clone());
    let t0 = std::time::Instant::now();
    let spawned = crate::deploy::Spawned::new(std::process::id(), None);
    let err = crate::deploy::wait_supervisor_running_progress(&client, &spawned, 300, |_| {})
        .await
        .unwrap_err();
    assert!(t0.elapsed() < std::time::Duration::from_secs(1));
    let _ = std::fs::remove_dir_all(&dir);

    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Loading;
    let panel_id = panel.panel_id;
    app.panels.push(panel);
    app.focused_panel = 0;
    app.show_welcome = false;
    let (tx, _rx) = mpsc::unbounded_channel();
    let _ = handle_event(
        &mut app,
        AppEvent::SandboxFailed {
            panel_id,
            error: format!("Supervisor did not start: {err}"),
        },
        &tx,
    )
    .await;
    let text = render_screen(&mut app, 220, 40);
    assert!(text.contains("libkrunfw.5.dylib"), "got: {text:?}");
    assert!(
        text.contains("before its guest agent answered"),
        "got: {text:?}"
    );
}

#[test]
fn frame_panel_error() {
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Loading;
    panel.loading_error = Some("boom".into());
    app.panels.push(panel);
    app.focused_panel = 0;
    app.show_welcome = false;

    let text = render_screen(&mut app, 80, 40);
    assert!(
        text.contains("boom"),
        "error message should appear, got: {text:?}"
    );
}

#[test]
fn frame_panel_terminal() {
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Terminal;
    let mut term = PanelTerminal::new(80, 24);
    term.process_bytes(b"hello-term");
    panel.terminal = Some(term);
    app.panels.push(panel);
    app.focused_panel = 0;
    app.show_welcome = false;

    let text = render_screen(&mut app, 80, 40);
    assert!(
        text.contains("hello-term"),
        "terminal content should appear, got: {text:?}"
    );
}

#[test]
fn terminal_panel_default_background_is_theme_black() {
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Terminal;
    let mut term = PanelTerminal::new(80, 24);
    term.process_bytes(b"hello-term");
    panel.terminal = Some(term);
    app.panels.push(panel);
    app.focused_panel = 0;
    app.show_welcome = false;

    let bg = app.theme.background;
    let backend = render_backend(&mut app, 80, 40);
    let buf = backend.buffer();

    let mut first_terminal_cell = None;
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            if let Some(c) = buf.cell((x, y)) {
                assert_ne!(
                    c.bg,
                    ratatui::style::Color::Reset,
                    "cell at ({x},{y}) uses the host default bg"
                );
                if c.symbol() == "h" && first_terminal_cell.is_none() {
                    first_terminal_cell = Some(c.bg);
                }
            }
        }
    }
    assert_eq!(
        first_terminal_cell,
        Some(bg),
        "terminal default bg should be the theme background"
    );
}

#[test]
fn frame_agent_tabs() {
    let mut app = App::new();
    // Distinct multi-char names so a title match cannot be a substring of
    // unrelated screen text.
    for name in &["alpha-panel", "beta-panel", "gamma-panel"] {
        let mut panel = AgentPanel::new(name);
        panel.mode = PanelMode::Terminal;
        let mut term = PanelTerminal::new(40, 12);
        term.process_bytes(b"active-term-content");
        panel.terminal = Some(term);
        app.panels.push(panel);
    }
    app.focused_panel = 0;
    app.show_welcome = false;

    let text = render_screen(&mut app, 80, 40);
    assert_eq!(
        app.panel_areas.len(),
        1,
        "only the active panel should be drawn as a panel"
    );
    for name in ["alpha-panel", "beta-panel", "gamma-panel"] {
        assert!(
            text.contains(name),
            "each agent tab should render, missing {name:?} in: {text:?}"
        );
    }
    assert!(
        text.contains("active-term-content"),
        "active panel terminal content should render, got: {text:?}"
    );
}

#[test]
fn frame_mcp_sidebar() {
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Loading;
    app.panels.push(panel);
    app.focused_panel = 0;
    app.show_welcome = false;
    app.show_sandbox_sidebar = false;
    app.show_mcp_sidebar = true;

    let text = render_screen(&mut app, 80, 40);
    assert!(
        text.contains("MCP Servers"),
        "MCP sidebar should show 'MCP Servers', got: {text:?}"
    );
}

#[test]
fn frame_sandbox_sidebar() {
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Loading;
    app.panels.push(panel);
    app.focused_panel = 0;
    app.show_welcome = false;
    app.show_sandbox_sidebar = true;

    let text = render_screen(&mut app, 80, 40);
    assert!(
        text.contains("Sandboxes"),
        "sandbox sidebar should show 'Sandboxes', got: {text:?}"
    );
}

#[test]
fn sandbox_sidebar_open_by_default() {
    let app = App::new();
    assert!(
        app.show_sandbox_sidebar,
        "sandbox sidebar must be open by default"
    );
}

#[test]
fn frame_sandbox_sidebar_shows_metrics() {
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Terminal;
    panel.metrics = Some(super::app::SandboxMetrics {
        cpu_percent: 12.0,
        memory_used_bytes: 1_500_000_000,
        memory_limit_bytes: 4 * 1024 * 1024 * 1024,
        disk_used_bytes: 820 * 1024 * 1024,
    });
    app.panels.push(panel);
    app.focused_panel = 0;
    app.show_welcome = false;
    app.show_sandbox_sidebar = true;

    let text = render_screen(&mut app, 120, 40);
    assert!(
        text.contains("cpu 12%"),
        "sidebar should render CPU percent, got: {text:?}"
    );
    assert!(
        text.contains("disk"),
        "sidebar should render disk usage, got: {text:?}"
    );
}

#[test]
fn frame_sandbox_sidebar_shows_host_capacity() {
    let mut app = App::new();
    app.host_capacity = Some(super::host_capacity::HostCapacity {
        cpu_count: 8,
        memory_total_bytes: Some(16 * 1024 * 1024 * 1024),
        memory_available_bytes: None,
        disk_free_bytes: Some(120 * 1024 * 1024 * 1024),
    });
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Loading;
    app.panels.push(panel);
    app.focused_panel = 0;
    app.show_welcome = false;
    app.show_sandbox_sidebar = true;

    let text = render_screen(&mut app, 120, 40);
    assert!(
        text.contains("8cpu"),
        "sidebar should render host CPU count, got: {text:?}"
    );
    assert!(
        text.contains("16G ram"),
        "sidebar should render host RAM, got: {text:?}"
    );
    assert!(
        text.contains("120G free"),
        "sidebar should render full host disk-free text without truncation, got: {text:?}"
    );
}

#[test]
fn frame_sandbox_sidebar_flags_over_budget() {
    let mut app = App::new();
    app.host_capacity = Some(super::host_capacity::HostCapacity {
        cpu_count: 4,
        memory_total_bytes: Some(2 * 1024 * 1024 * 1024),
        memory_available_bytes: Some(1024 * 1024 * 1024),
        disk_free_bytes: None,
    });
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Loading;
    panel.original_config = Some(
        sandbox::SandboxConfig::builder()
            .image("claude")
            .cpus(2)
            .memory_mb(4096)
            .build(),
    );
    app.panels.push(panel);
    app.focused_panel = 0;
    app.show_welcome = false;
    app.show_sandbox_sidebar = true;

    let text = render_screen(&mut app, 120, 40);
    assert!(
        text.contains("OVER RAM"),
        "sidebar should flag over-budget memory, got: {text:?}"
    );
}

#[test]
fn frame_sandbox_sidebar_shows_configured_limits_without_metrics() {
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Loading;
    panel.original_config = Some(
        sandbox::SandboxConfig::builder()
            .image("claude")
            .cpus(2)
            .memory_mb(4096)
            .build(),
    );
    app.panels.push(panel);
    app.focused_panel = 0;
    app.show_welcome = false;
    app.show_sandbox_sidebar = true;

    let text = render_screen(&mut app, 120, 40);
    assert!(
        text.contains("mem -/4.0G"),
        "sidebar should show configured limit when live metrics are absent, got: {text:?}"
    );
}

#[tokio::test]
async fn metrics_updated_applies_to_matching_panel() {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.set_supervisor("sbx-1".to_string());
    app.panels.push(panel);
    app.metrics_poll_in_flight = true;

    let sample = super::app::SandboxMetrics {
        cpu_percent: 5.0,
        memory_used_bytes: 100,
        memory_limit_bytes: 200,
        disk_used_bytes: 300,
    };
    handle_event(
        &mut app,
        AppEvent::MetricsUpdated {
            samples: vec![("sbx-1".to_string(), sample)],
        },
        &tx,
    )
    .await;

    assert_eq!(app.panels[0].metrics, Some(sample));
    assert!(
        !app.metrics_poll_in_flight,
        "in-flight guard must clear after samples arrive"
    );
}

#[tokio::test]
async fn sandbox_and_mcp_sidebars_are_mutually_exclusive() {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new();

    handle_command(&mut app, Command::McpToggle, &tx).await;
    assert!(app.show_mcp_sidebar);
    assert!(!app.show_sandbox_sidebar);

    handle_command(&mut app, Command::Sandboxes, &tx).await;
    assert!(app.show_sandbox_sidebar);
    assert!(!app.show_mcp_sidebar);
}

#[tokio::test]
async fn mcp_list_shows_local_command_and_remote_url() {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    let mut config = sandbox::SandboxConfig::builder().image("claude").build();
    config.mcp_servers.insert(
        "fetch".to_string(),
        sandbox::McpServerConfig {
            command: "uvx".to_string(),
            args: vec!["mcp-server-fetch".to_string()],
            ..Default::default()
        },
    );
    config.mcp_servers.insert(
        "linear".to_string(),
        sandbox::McpServerConfig {
            transport: sandbox::McpTransport::Http,
            url: Some("https://mcp.linear.app/mcp".to_string()),
            enabled: false,
            ..Default::default()
        },
    );
    panel.original_config = Some(config);
    app.panels.push(panel);
    app.focused_panel = 0;

    handle_command(&mut app, Command::McpList, &tx).await;

    let text = app
        .system_messages
        .last()
        .map(|m| m.content.clone())
        .unwrap_or_default();
    assert!(
        text.contains("fetch [enabled]  uvx mcp-server-fetch"),
        "{text}"
    );
    assert!(
        text.contains("linear [disabled]  https://mcp.linear.app/mcp (http)"),
        "{text}"
    );
}

#[test]
fn frame_focus_border() {
    let mut app = App::new();
    for name in &["alpha", "beta"] {
        let mut panel = AgentPanel::new(name);
        panel.mode = PanelMode::Terminal;
        let mut term = PanelTerminal::new(40, 12);
        term.process_bytes(b"content");
        panel.terminal = Some(term);
        app.panels.push(panel);
    }
    app.focused_panel = 0;
    app.show_welcome = false;

    // With tabs there is a single panel area; its border is always accent.
    let backend0 = render_backend(&mut app, 80, 40);
    let buf0 = backend0.buffer();
    assert_eq!(app.panel_areas.len(), 1);
    let (_, area0) = app.panel_areas[0];
    assert_eq!(border_fg(buf0, area0), Some(app.theme.accent));

    // Switching focus keeps the single panel border accent and both tabs.
    app.focused_panel = 1;
    let backend1 = render_backend(&mut app, 80, 40);
    let buf1 = backend1.buffer();
    assert_eq!(app.panel_areas.len(), 1);
    let (_, area1) = app.panel_areas[0];
    assert_eq!(border_fg(buf1, area1), Some(app.theme.accent));

    let text = screen_text(buf1);
    assert!(
        text.contains("alpha"),
        "tab strip should still list alpha, got: {text:?}"
    );
    assert!(
        text.contains("beta"),
        "tab strip should still list beta, got: {text:?}"
    );
}

#[test]
fn frame_tab_switches_active_panel() {
    let mut app = App::new();
    for (name, content) in [("alpha", "AAA-content"), ("beta", "BBB-content")] {
        let mut panel = AgentPanel::new(name);
        panel.mode = PanelMode::Terminal;
        let mut term = PanelTerminal::new(40, 12);
        term.process_bytes(content.as_bytes());
        panel.terminal = Some(term);
        app.panels.push(panel);
    }
    app.show_welcome = false;

    app.focused_panel = 0;
    let text0 = render_screen(&mut app, 80, 40);
    assert!(
        text0.contains("AAA-content"),
        "panel 0 content should render, got: {text0:?}"
    );
    assert!(
        !text0.contains("BBB-content"),
        "panel 1 content must not render while tab 0 is active, got: {text0:?}"
    );

    app.focused_panel = 1;
    let text1 = render_screen(&mut app, 80, 40);
    assert!(
        text1.contains("BBB-content"),
        "panel 1 content should render, got: {text1:?}"
    );
    assert!(
        !text1.contains("AAA-content"),
        "panel 0 content must not render while tab 1 is active, got: {text1:?}"
    );
    assert!(
        text1.contains("alpha"),
        "tab strip should list alpha, got: {text1:?}"
    );
    assert!(
        text1.contains("beta"),
        "tab strip should list beta, got: {text1:?}"
    );
}

#[test]
fn frame_sandbox_sidebar_still_present_with_tabs() {
    let mut app = App::new();
    for name in &["alpha-panel", "beta-panel"] {
        let mut panel = AgentPanel::new(name);
        panel.mode = PanelMode::Loading;
        app.panels.push(panel);
    }
    app.focused_panel = 0;
    app.show_welcome = false;
    app.show_sandbox_sidebar = true;

    let text = render_screen(&mut app, 120, 40);
    assert!(
        text.contains("Sandboxes"),
        "sandbox sidebar should show 'Sandboxes', got: {text:?}"
    );
    assert!(
        text.contains("alpha-panel"),
        "tab strip should list alpha-panel, got: {text:?}"
    );
    assert!(
        text.contains("beta-panel"),
        "tab strip should list beta-panel, got: {text:?}"
    );
}

#[test]
fn frame_tab_strip_top_padding() {
    let mut app = App::new();
    for name in &["alpha-panel", "beta-panel"] {
        let mut panel = AgentPanel::new(name);
        panel.mode = PanelMode::Terminal;
        let mut term = PanelTerminal::new(40, 12);
        term.process_bytes(b"content");
        panel.terminal = Some(term);
        app.panels.push(panel);
    }
    app.focused_panel = 0;
    app.show_welcome = false;
    app.show_sandbox_sidebar = false;

    let backend = render_backend(&mut app, 80, 40);
    let buf = backend.buffer();

    // Row 0 is the blank top padding: no tab names, no box-drawing borders.
    let row0: String = (0..buf.area.width)
        .map(|x| buf.cell((x, 0)).unwrap().symbol())
        .collect();
    assert!(
        row0.trim().is_empty(),
        "row 0 should be blank padding, got: {row0:?}"
    );
    for ch in ['┌', '└', '│', '─'] {
        assert!(
            !row0.contains(ch),
            "row 0 must not contain box-drawing char {ch:?}, got: {row0:?}"
        );
    }

    // Tab names appear on row 1.
    let row1: String = (0..buf.area.width)
        .map(|x| buf.cell((x, 1)).unwrap().symbol())
        .collect();
    assert!(
        row1.contains("alpha-panel"),
        "tab strip should be on row 1, got: {row1:?}"
    );
    assert!(
        row1.contains("beta-panel"),
        "tab strip should be on row 1, got: {row1:?}"
    );
}

#[test]
fn frame_sidebar_aligns_with_active_panel() {
    let mut app = App::new();
    for name in &["alpha-panel", "beta-panel"] {
        let mut panel = AgentPanel::new(name);
        panel.mode = PanelMode::Loading;
        app.panels.push(panel);
    }
    app.focused_panel = 0;
    app.show_welcome = false;
    app.show_sandbox_sidebar = true;

    let backend = render_backend(&mut app, 120, 40);
    let buf = backend.buffer();

    // The active panel's border row must equal the sidebar's border row (row 2).
    assert_eq!(app.panel_areas.len(), 1);
    let panel_top = app.panel_areas[0].1.y - 1;
    assert_eq!(panel_top, 2, "panel border should start on row 2");

    // Sidebar left column = 70% of 120 = 84; its top border sits on the same row.
    let sidebar_x = 84;
    let corner = buf.cell((sidebar_x, panel_top)).unwrap().symbol();
    assert!(
        corner == "┌" || corner == "│",
        "sidebar border should start at ({sidebar_x}, {panel_top}), got {corner:?}"
    );

    // The sidebar title must not appear on the padding or tab rows.
    let row0: String = (0..buf.area.width)
        .map(|x| buf.cell((x, 0)).unwrap().symbol())
        .collect();
    let row1: String = (0..buf.area.width)
        .map(|x| buf.cell((x, 1)).unwrap().symbol())
        .collect();
    assert!(
        !row0.contains("Sandboxes"),
        "sidebar title must not be on row 0, got: {row0:?}"
    );
    assert!(
        !row1.contains("Sandboxes"),
        "sidebar title must not be on row 1, got: {row1:?}"
    );
}

#[tokio::test]
async fn frame_help_overlay() {
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Loading;
    app.panels.push(panel);
    app.focused_panel = 0;
    app.show_welcome = false;

    let (tx, _rx) = mpsc::unbounded_channel();
    handle_command(&mut app, Command::Help, &tx).await;

    let text = render_screen(&mut app, 80, 40);
    assert!(
        text.contains("Available commands"),
        "help overlay should contain 'Available commands', got: {text:?}"
    );
}

#[test]
fn frame_status_message() {
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Loading;
    app.panels.push(panel);
    app.focused_panel = 0;
    app.show_welcome = false;

    app.set_status_message("saved!");

    let text = render_screen(&mut app, 80, 40);
    assert!(
        text.contains("saved!"),
        "status message should appear, got: {text:?}"
    );
}

#[test]
fn frame_system_popup() {
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Loading;
    app.panels.push(panel);
    app.focused_panel = 0;
    app.show_welcome = false;

    app.set_system_message_persistent(ChatMessage {
        role: MessageRole::System,
        content: "POPUP-MARKER".into(),
    });

    let text = render_screen(&mut app, 80, 40);
    assert!(
        text.contains("POPUP-MARKER"),
        "system popup should contain 'POPUP-MARKER', got: {text:?}"
    );
}

// ── T9 — Handler state tests (no TTY) ────────────────────────────────────────

/// Provide the provider credentials the `/add` validation layer requires so
/// the handler tests can create panels. The mutation is process-global and
/// applied once; tests run in parallel, so every reader expects these to exist.
fn ensure_test_agent_env() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        std::env::set_var("ANTHROPIC_API_KEY", "test-anthropic");
        std::env::set_var("OPENAI_API_KEY", "test-openai");
        std::env::set_var("GEMINI_API_KEY", "test-gemini");
        std::env::set_var("CURSOR_API_KEY", "test-cursor");
        std::env::set_var("GOOSE_PROVIDER", "anthropic");
        std::env::set_var("GOOSE_MODEL", "claude-sonnet-4-5-20250929");
    });
}

#[tokio::test]
async fn handler_add_pushes_panel() {
    ensure_test_agent_env();
    let mut app = App::new();
    let (tx, _rx) = mpsc::unbounded_channel();

    handle_command(
        &mut app,
        Command::AddAgent {
            agent: "claude".into(),
            image: None,
            tag: None,
            project: None,
            branch: None,
            name: None,
            auto_mode: false,
            interactive: true,
            prompt: None,
            model: None,
            use_env: vec![],
            env_file: None,
            run_as_root: false,
            timeout: None,
            permissions: None,
        },
        &tx,
    )
    .await;

    assert_eq!(app.panels.len(), 1, "should have 1 panel");
    // Panel stays in Loading mode (no console available)
    assert_eq!(app.panels[0].mode, PanelMode::Loading);
}

/// A `/add --project` sandbox works in its clone: the supervisor's
/// workspace mount (`/home/developer`) is the project clone, so the agent's
/// writes land on its `nanosb/<id>` branch and never in the source folder.
#[test]
fn panel_spawn_mounts_the_project_clone_not_the_source() {
    let tmp = std::env::temp_dir().join(format!("nanosb-tui-clone-mount-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let src = tmp.join("project");
    std::fs::create_dir_all(&src).unwrap();
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .current_dir(&src)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q"]);
    std::fs::write(src.join("README"), "hi").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "init"]);

    // The config `/add claude --project <src>` builds, headless here so no
    // exec agent is staged.
    let mut config = sandbox::AgentSandboxConfig::builder()
        .image("claude")
        .name("tui-clone-mount")
        .project(&src, None)
        .build();
    config.agent_type = Some(sandbox::AgentType::Claude);
    config.interactive = false;

    // The clone, under the test's own clones dir (never $HOME).
    let mut pm = sandbox::ProjectMount::detect(&src).unwrap();
    let clone = pm
        .setup_in(
            &tmp.join("clones"),
            "tuiclone",
            &sandbox::BranchStrategy::Auto,
        )
        .unwrap();
    let sandbox_dir = tmp.join("sandbox");
    let starting = nanosb_host::starting::claim(&sandbox_dir).unwrap();
    let spawn =
        crate::tui::run::prepare_panel_spawn(&config, "tui-clone-mount", &starting, Some(&pm))
            .unwrap()
            .spawn;
    let mounts: Vec<runtime::ExtraMount> = serde_json::from_str(&spawn.extra_mounts_json).unwrap();
    let ws = mounts
        .iter()
        .find(|m| m.target == sandbox::deploy::GUEST_HOME)
        .expect("a workspace mount");
    assert_eq!(std::path::PathBuf::from(&ws.host_path), clone);
    assert_ne!(std::path::PathBuf::from(&ws.host_path), src);
    // On Windows the config says so too: no clone of the guest's own.
    let on_windows = crate::tui::run::prepare_panel_spawn_on(
        &config,
        "tui-clone-mount",
        &starting,
        Some(&pm),
        true,
    )
    .unwrap()
    .spawn;
    let rc: runtime::SandboxConfig = serde_json::from_str(&on_windows.config_json).unwrap();
    assert_eq!(rc.workspace_mode, sandbox::WorkspaceMode::Shared);
    assert_eq!(on_windows.extra_mounts_json, spawn.extra_mounts_json);
    // What the agent writes at its home lands in the clone only.
    std::fs::write(
        std::path::Path::new(&ws.host_path).join("agent.txt"),
        "work",
    )
    .unwrap();
    assert!(clone.join("agent.txt").exists());
    assert!(!src.join("agent.txt").exists());
    // `/mounts` (the panel's ProjectMount) names that same clone.
    assert_eq!(pm.worktree_base.as_deref(), Some(clone.as_path()));

    let _ = pm.teardown();
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn handler_add_propagates_model_into_deploy_plan() {
    ensure_test_agent_env();
    let mut app = App::new();
    let (tx, _rx) = mpsc::unbounded_channel();

    handle_command(
        &mut app,
        Command::AddAgent {
            agent: "claude".into(),
            image: None,
            tag: None,
            project: None,
            branch: None,
            name: None,
            auto_mode: false,
            interactive: true,
            prompt: None,
            model: Some("claude-sonnet-4-5-20250929".into()),
            use_env: vec![],
            env_file: None,
            run_as_root: false,
            timeout: None,
            permissions: None,
        },
        &tx,
    )
    .await;

    assert_eq!(app.panels.len(), 1, "should have 1 panel");
    assert_eq!(
        app.panels[0].model.as_deref(),
        Some("claude-sonnet-4-5-20250929"),
        "panel must record the requested model"
    );

    let config = app.panels[0]
        .original_config
        .clone()
        .expect("add_agent must persist the built sandbox config");
    assert_eq!(
        config.model.as_deref(),
        Some("claude-sonnet-4-5-20250929"),
        "/add --model must reach the deploy config, not only the panel"
    );

    let sandbox_dir = std::env::temp_dir().join(format!(
        "nanosb-tui-model-propagation-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&sandbox_dir);
    let (plan, _rc) = crate::deploy::deploy_plan_for(&config, &sandbox_dir)
        .expect("deploy plan must build for the /add config");
    assert!(
        plan.agent_command.args.iter().any(|a| a == "--model"),
        "claude must receive --model, got {:?}",
        plan.agent_command.args
    );
    assert!(
        plan.agent_command
            .args
            .iter()
            .any(|a| a == "claude-sonnet-4-5-20250929"),
        "deploy plan must forward the model id to the agent CLI, got {:?}",
        plan.agent_command.args
    );
    let _ = std::fs::remove_dir_all(&sandbox_dir);
}

#[tokio::test]
async fn handler_add_propagates_env_into_sandbox_config() {
    ensure_test_agent_env();
    let mut app = App::new();
    let (tx, _rx) = mpsc::unbounded_channel();

    // Sentinel key in the runtime env pool must reach the sandbox config env.
    app.runtime_env_pool.insert(
        "OPENROUTER_API_KEY".to_string(),
        "sk-or-test-sentinel".to_string(),
    );

    handle_command(
        &mut app,
        Command::AddAgent {
            agent: "claude".into(),
            image: None,
            tag: None,
            project: None,
            branch: None,
            name: None,
            auto_mode: false,
            interactive: true,
            prompt: None,
            model: None,
            use_env: vec![],
            env_file: None,
            run_as_root: false,
            timeout: None,
            permissions: None,
        },
        &tx,
    )
    .await;

    assert_eq!(app.panels.len(), 1, "should have 1 panel");
    let config = app.panels[0]
        .original_config
        .as_ref()
        .expect("add_agent must persist the built sandbox config");
    assert_eq!(
        config
            .sandbox
            .env
            .get("OPENROUTER_API_KEY")
            .map(String::as_str),
        Some("sk-or-test-sentinel"),
        "panel env must be copied into config.sandbox.env"
    );

    let sandbox_dir =
        std::env::temp_dir().join(format!("nanosb-tui-env-propagation-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&sandbox_dir);
    let (plan, _rc) = crate::deploy::deploy_plan_for(config, &sandbox_dir)
        .expect("deploy plan must build for the /add config");
    assert_eq!(
        plan.env.get("OPENROUTER_API_KEY").map(String::as_str),
        Some("sk-or-test-sentinel"),
        "deploy plan env must carry the sentinel key to the VM"
    );
    let _ = std::fs::remove_dir_all(&sandbox_dir);
}

#[tokio::test]
async fn resume_restores_model_onto_config() {
    let mut app = App::new();
    let (tx, _rx) = mpsc::unbounded_channel();

    // Simulate a session saved before the fix: the panel recorded the model,
    // but the persisted config lost it.
    let mut config = sandbox::AgentSandboxConfig::default();
    config.sandbox.name = format!("resume-model-{}", std::process::id());
    config.sandbox.image = "claude".to_string();
    config.agent_type = Some(sandbox::AgentType::Claude);
    config.model = None;

    let session = sandbox::session::Session {
        version: sandbox::session::SESSION_VERSION,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        project_path: std::env::temp_dir(),
        config_hash: "test".to_string(),
        panels: vec![sandbox::session::SessionPanel {
            agent_name: "claude".to_string(),
            display_name: None,
            sandbox_short_id: "abcd1234".to_string(),
            config,
            clone_path: None,
            made_elsewhere: false,
            branches: vec![],
            auto_mode: false,
            permissions: sandbox::Permissions::Default,
            agent_type: Some(sandbox::AgentType::Claude),
            model: Some("claude-sonnet-4-5-20250929".to_string()),
            prompt: None,
            env_keys: vec![],
            env_from: None,
            visible: true,
            had_interaction: false,
            selected_agent_session_id: None,
        }],
    };

    super::run::resume_session(&mut app, &session, &[], &tx)
        .expect("resume_session must accept a saved panel");

    assert_eq!(app.panels.len(), 1, "should resume 1 panel");
    let resumed = app.panels[0]
        .original_config
        .as_ref()
        .expect("resume must persist the rebuilt config");
    assert_eq!(
        resumed.model.as_deref(),
        Some("claude-sonnet-4-5-20250929"),
        "resume must restore the saved model onto the config"
    );
}

// ── Sign-in pages ────────────────────────────────────────────────────────────

/// What the terminal shows opens a page once for each host, and only so many.
#[tokio::test]
async fn sign_in_pages_are_opened_once_and_not_without_end() {
    use super::run::{due_sign_ins, scan_dirty_panel_urls, MAX_SIGN_INS, SIGN_IN_WINDOW};
    use std::time::{Duration, Instant};
    let start = Instant::now();
    let mut app = App::new();
    app.push_panel(AgentPanel::new("claude"));
    let show_in = |app: &mut App, url: &str, at: Instant| {
        let mut terminal = PanelTerminal::new(200, 5);
        terminal.process_bytes(format!("{url}\r\n\r\nPrompt >").as_bytes());
        app.panels[0].terminal = Some(terminal);
        app.panels[0].url_scan_dirty = true;
        scan_dirty_panel_urls(app, at);
        let early = due_sign_ins(&mut app.panels[0], at + Duration::from_secs(1));
        assert!(early.0.is_empty(), "it may still grow");
        due_sign_ins(&mut app.panels[0], at + Duration::from_secs(2))
    };
    let mut refused = Vec::new();
    let mut show = |url: &str, at: Instant| {
        let (open, not) = show_in(&mut app, url, at);
        refused.extend(not);
        open
    };
    let port = |p| format!("https://claude.ai/a?redirect_uri=http://localhost:{p}/");
    assert_eq!(show(&port(2001), start), [port(2001)]);
    assert!(show(&port(2002), start).is_empty(), "another port");
    let upper = port(2003).replace("claude", "CLAUDE");
    assert!(show(&upper, start).is_empty(), "another spelling");

    let hosts = [
        "claude.com",
        "cursor.com",
        "github.com",
        "goose.ai",
        "charm.sh",
        "cursor.sh",
    ];
    let shown = hosts.map(|h| show(&format!("https://{h}/a?x=1"), start).len());
    assert_eq!(1 + shown.iter().sum::<usize>(), MAX_SIGN_INS);
    let later = start + SIGN_IN_WINDOW + Duration::from_secs(5);
    assert_eq!(show("https://opencode.ai/a?x=1", later).len(), 1);
    assert_eq!(refused.last().unwrap(), "https://cursor.sh/a?x=1");
    assert_eq!(1 + hosts.len() - MAX_SIGN_INS, refused.len());
}

/// The address of a page that was not opened is shown, and `/reconnect` allows it.
#[tokio::test]
async fn a_sign_in_page_past_the_limit_can_be_opened() {
    use super::run::{MAX_SIGN_INS, SIGN_IN_WINDOW};
    use std::time::{Duration, Instant};
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.set_supervisor("sign-in-limit".into());
    app.push_panel(panel);
    let now = Instant::now();
    let (tx, _rx) = mpsc::unbounded_channel();
    for host in ["claude.ai", "cursor.com"] {
        app.panels[0].sign_ins = vec![now; MAX_SIGN_INS];
        let url = format!("https://{host}/a?x=1");
        let seen = now - Duration::from_secs(3);
        let pending = &mut app.panels[0].pending_urls;
        pending.insert(format!("https://{host}"), (url, seen));
        let _ = handle_event(&mut app, AppEvent::Tick, &tx).await;
    }
    let said: Vec<_> = app.system_messages.iter().map(|m| &m.content).collect();
    assert_eq!(said.len(), 1, "only the last: {said:?}");
    assert!(said[0].ends_with("\nhttps://cursor.com/a?x=1"), "{said:?}");
    assert!(said[0].contains("/reconnect"), "{said:?}");
    assert!(now.elapsed() < SIGN_IN_WINDOW);

    handle_command(&mut app, Command::Reconnect, &tx).await;
    let panel = &app.panels[0];
    assert!(panel.sign_ins.is_empty() && panel.opened_urls.is_empty());
}

// ── Saved sessions ───────────────────────────────────────────────────────────

/// Forget the starts under way before they do anything (nothing has awaited).
fn drop_starts(app: &mut App) {
    for (_, start) in app.starts.drain() {
        start.task.abort();
    }
}

fn add_claude(env_file: Option<String>) -> Command {
    Command::AddAgent {
        agent: "claude".into(),
        image: None,
        tag: None,
        project: None,
        branch: None,
        name: None,
        auto_mode: false,
        interactive: true,
        prompt: None,
        model: None,
        use_env: vec![],
        env_file,
        run_as_root: false,
        timeout: None,
        permissions: None,
    }
}

/// `/quit` saves the session without the value of any variable, whatever it
/// came from, and says which ones a resume needs.
#[tokio::test]
async fn a_saved_session_holds_no_values_of_variables() {
    let _env = crate::deploy::SPAWN_ENV.lock().await;
    ensure_fake_running_supervisor();
    ensure_test_agent_env();
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().canonicalize().unwrap();
    let env_file = project.join("panel.env");
    std::fs::write(&env_file, "FROM_FILE=marker-file\n").unwrap();
    let mut app = App::new();
    app.project_path = Some(project.clone());
    app.runtime_env_pool
        .insert("FROM_START".into(), "marker-start".into());
    let (tx, mut rx) = mpsc::unbounded_channel();

    let add = add_claude(Some(env_file.display().to_string()));
    handle_command(&mut app, add, &tx).await;
    let mut config = sandbox::AgentSandboxConfig::builder()
        .name("from-yml")
        .image("alpine:latest")
        .env("FROM_YML", "marker-yml")
        .build();
    let server = sandbox::McpServerConfig {
        env: [("TOKEN".to_string(), "marker-mcp".to_string())].into(),
        command: "server".into(),
        ..Default::default()
    };
    config.mcp_servers.insert("tools".into(), server);
    super::run::add_agent_from_config(&mut app, "from-yml", config, &tx);
    app.focused_panel = 0;
    let set = Some(("TYPED".to_string(), "marker-typed".to_string()));
    handle_command(&mut app, Command::Env { assignment: set }, &tx).await;
    drop_starts(&mut app);
    shut_down(&mut app, &mut rx, None).await;

    let dir = sandbox::session::session_dir(&project);
    let files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    let saved = sandbox::session::Session::list(&project);
    let text = std::fs::read_to_string(&files[0]).unwrap();
    let _ = sandbox::session::Session::delete(&project, true);
    assert_eq!(files.len(), 1, "{files:?}");
    assert!(!text.contains("marker-"), "a value was saved");
    assert!(!text.contains("test-anthropic"), "a detected key was saved");
    let panels = &saved[0].session.panels;
    for key in ["FROM_FILE", "FROM_START", "TYPED", "ANTHROPIC_API_KEY"] {
        assert!(panels[0].env_keys.iter().any(|k| k == key), "{key}");
    }
    assert!(panels[1].env_keys.iter().any(|k| k == "FROM_YML"));
    use sandbox::session::EnvFrom;
    let from = |i: usize, key: &str| panels[i].env_from.as_ref().unwrap().get(key).copied();
    assert_eq!(from(0, "FROM_FILE"), Some(EnvFrom::PanelFile));
    assert_eq!(from(0, "FROM_START"), Some(EnvFrom::Startup));
    assert_eq!(from(0, "TYPED"), Some(EnvFrom::Typed));
    assert_eq!(from(0, "ANTHROPIC_API_KEY"), Some(EnvFrom::Host));
    assert_eq!(from(1, "FROM_YML"), Some(EnvFrom::SandboxYml));
}

fn resume_t(key: &str) -> String {
    format!("RESUME_T_{key}")
}

fn resume_config(keys: &[&str], value: &str) -> sandbox::AgentSandboxConfig {
    let mut c = sandbox::AgentSandboxConfig::builder()
        .name("resume-values")
        .image("alpine:latest")
        .build();
    let env = keys.iter().map(|k| (resume_t(k), value.to_string()));
    c.sandbox.env = env.collect();
    c
}

/// A session with a panel whose variables `RESUME_T_*` came `from` those places;
/// `None`: an older nanosb saved it, with the values `old`.
fn resumable(
    from: Option<&[(&str, sandbox::session::EnvFrom)]>,
    keys: &[&str],
    old: &[&str],
) -> sandbox::session::Session {
    sandbox::session::Session {
        version: sandbox::session::SESSION_VERSION,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        project_path: std::env::temp_dir(),
        config_hash: "test".to_string(),
        panels: vec![sandbox::session::SessionPanel {
            agent_name: "shell".to_string(),
            display_name: None,
            sandbox_short_id: "abcd1234".to_string(),
            config: resume_config(old, "old"),
            clone_path: None,
            made_elsewhere: false,
            branches: vec![],
            auto_mode: false,
            permissions: sandbox::Permissions::Default,
            agent_type: None,
            model: None,
            prompt: None,
            env_keys: keys.iter().map(|k| resume_t(k)).collect(),
            env_from: from.map(|f| f.iter().map(|(k, from)| (resume_t(k), *from)).collect()),
            visible: true,
            had_interaction: false,
            selected_agent_session_id: None,
        }],
    }
}

/// Resume [`resumable`]. Every name but `GONE` has a value on the host; `yml` and
/// `start` say what else has one now.
async fn resumed(
    from: Option<&[(&str, sandbox::session::EnvFrom)]>,
    keys: &[&str],
    old: &[&str],
    yml: &[&str],
    start: &[&str],
) -> App {
    for key in keys.iter().filter(|k| **k != "GONE") {
        std::env::set_var(resume_t(key), "host");
    }
    let session = resumable(from, keys, old);
    let mut app = App::new();
    let start = start.iter().map(|k| (resume_t(k), "start".to_string()));
    app.runtime_env_pool.extend(start);
    let (tx, _rx) = mpsc::unbounded_channel();
    let yml = vec![("s".to_string(), resume_config(yml, "yml"))];
    super::run::resume_session(&mut app, &session, &yml, &tx).unwrap();
    drop_starts(&mut app);
    app
}

fn resumed_values(app: &App, keys: &[&str]) -> Vec<String> {
    let env = &app.panels[0].original_config.as_ref().unwrap().sandbox.env;
    let value = |k: &&str| env.get(&format!("RESUME_T_{k}")).cloned();
    keys.iter().map(|k| value(k).unwrap_or_default()).collect()
}

/// A resume looks the values up again. The host's value of a name that came from
/// elsewhere is another one: it is not taken, and the name is said.
#[tokio::test]
async fn a_resume_gets_the_values_again_or_names_them() {
    use sandbox::session::EnvFrom::*;
    let from = [
        ("YML", SandboxYml),
        ("START", Startup),
        ("HOST", Host),
        ("FILE", PanelFile),
        ("TYPED", Typed),
        ("MOVED", Typed),
    ];
    let keys = from.map(|(k, _)| k);
    let app = resumed(Some(&from), &keys, &[], &["YML"], &["START", "MOVED"]).await;
    let got = resumed_values(&app, &keys);
    assert_eq!(got, ["yml", "start", "host", "", "", "start"]);
    let said = &app.system_messages[0].content;
    assert!(
        said.contains("shell: RESUME_T_FILE, RESUME_T_TYPED\n"),
        "{said}"
    );
    let moved = "RESUME_T_MOVED from the startup env, before from /env\n";
    assert!(said.contains(moved), "{said}");
    assert!(
        !said.contains("RESUME_T_HOST") && !said.contains("MCP"),
        "{said}"
    );
}

/// A session of an older nanosb: its own values are used if nothing nearer has
/// them, and the host's for a name without one, which is said.
#[tokio::test]
async fn a_resume_of_an_older_session_says_what_the_host_gave() {
    let keys = ["OLDYML", "OLD", "OLDHOST", "GONE"];
    let old = ["OLDYML", "OLD"];
    let app = resumed(None, &keys, &old, &["OLDYML"], &[]).await;
    assert_eq!(resumed_values(&app, &keys), ["yml", "old", "host", ""]);
    let said = &app.system_messages[0].content;
    assert!(said.contains("shell: RESUME_T_GONE\n"), "{said}");
    let host = "RESUME_T_OLDHOST from the host's environment\n";
    assert!(said.contains(host), "{said}");
}

/// The agent's key is the host's now, not the one an older nanosb saved, and it
/// is said.
#[tokio::test]
async fn the_hosts_key_wins_over_one_in_an_older_session() {
    ensure_test_agent_env();
    let mut session = resumable(None, &[], &[]);
    let panel = &mut session.panels[0];
    panel.config.sandbox.image = "claude".into();
    let old = ("ANTHROPIC_API_KEY".to_string(), "old".to_string());
    panel.env_keys = vec![old.0.clone()];
    panel.config.sandbox.env = [old].into();
    let mut app = App::new();
    let (tx, _rx) = mpsc::unbounded_channel();
    super::run::resume_session(&mut app, &session, &[], &tx).unwrap();
    drop_starts(&mut app);
    assert_eq!(app.panels[0].env["ANTHROPIC_API_KEY"], "test-anthropic");
    let said = &app.system_messages[0].content;
    assert!(said.contains("ANTHROPIC_API_KEY from the host"), "{said}");
}

/// What a resume lacks is in the session that is saved next: a later one, with
/// the value there again, gets it.
#[tokio::test]
async fn what_a_resume_lacks_is_saved_again() {
    use sandbox::session::EnvFrom::Typed;
    let _env = crate::deploy::SPAWN_ENV.lock().await;
    ensure_fake_running_supervisor();
    let mut session = resumable(Some(&[("GONE", Typed)]), &["GONE"], &[]);
    let server: sandbox::McpServerConfig =
        serde_json::from_value(serde_json::json!({"type": "http"})).unwrap();
    let servers = &mut session.panels[0].config.mcp_servers;
    servers.insert("remote".into(), server);
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().canonicalize().unwrap();
    let mut app = App::new();
    app.project_path = Some(project.clone());
    let (tx, mut rx) = mpsc::unbounded_channel();
    super::run::resume_session(&mut app, &session, &[], &tx).unwrap();
    drop_starts(&mut app);
    let config = app.panels[0].original_config.as_ref().unwrap();
    assert!(config.mcp_servers.is_empty(), "the agent does not get it");
    shut_down(&mut app, &mut rx, None).await;
    let saved = sandbox::session::Session::list(&project);
    let _ = sandbox::session::Session::delete(&project, true);
    let panel = &saved[0].session.panels[0];
    assert_eq!(panel.env_keys, ["RESUME_T_GONE"]);
    let from = panel.env_from.as_ref().unwrap();
    assert_eq!(from.get("RESUME_T_GONE"), Some(&Typed));
    assert!(panel.config.mcp_servers.contains_key("remote"));
}

#[tokio::test]
async fn add_agent_does_not_show_validation_popup() {
    ensure_test_agent_env();
    let mut app = App::new();
    let (tx, _rx) = mpsc::unbounded_channel();

    handle_command(
        &mut app,
        Command::AddAgent {
            agent: "claude".into(),
            image: None,
            tag: None,
            project: None,
            branch: None,
            name: None,
            auto_mode: false,
            interactive: true,
            prompt: None,
            model: None,
            use_env: vec![],
            env_file: None,
            run_as_root: false,
            timeout: None,
            permissions: None,
        },
        &tx,
    )
    .await;

    assert!(
        app.system_messages.is_empty(),
        "add must not raise a validation popup, got {:?}",
        app.system_messages
    );
    assert_eq!(app.panels.len(), 1, "the panel should still be created");
}

/// `/add --project <folder that is not a git repository>`: the agent works
/// in the folder directly (no copy that `/kill` would delete), and the TUI
/// says so in one plain line.
#[tokio::test]
async fn add_with_a_plain_folder_works_in_the_folder_and_says_so() {
    ensure_test_agent_env();
    let folder = std::env::temp_dir().join(format!("nanosb-tui-plain-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("notes.md"), "mine").unwrap();
    let mut app = App::new();
    let (tx, _rx) = mpsc::unbounded_channel();
    handle_command(
        &mut app,
        Command::AddAgent {
            agent: "claude".into(),
            image: None,
            tag: None,
            project: Some(folder.display().to_string()),
            branch: None,
            name: None,
            auto_mode: false,
            interactive: true,
            prompt: None,
            model: None,
            use_env: vec![],
            env_file: None,
            run_as_root: false,
            timeout: None,
            permissions: None,
        },
        &tx,
    )
    .await;

    assert_eq!(app.panels.len(), 1);
    let texts: Vec<&str> = app
        .system_messages
        .iter()
        .map(|m| m.content.as_str())
        .collect();
    assert_eq!(
        texts,
        vec!["Not a git repository — the agent works in the folder directly."]
    );
    let config = app.panels[0].original_config.clone().unwrap();
    assert_eq!(
        config.sandbox.workspace_mode,
        sandbox::WorkspaceMode::Shared
    );
    // No clone: the plan mounts the folder itself at the guest home.
    let sandbox_dir = folder.with_extension("sandbox");
    let starting = nanosb_host::starting::claim(&sandbox_dir).unwrap();
    let mount = nanosb_host::agent::create_project_mount(&config.sandbox, false, &starting);
    assert!(mount.unwrap().is_none());
    // Headless for the plan, so no exec agent is staged.
    let mut headless = config.clone();
    headless.interactive = false;
    let spawn = crate::tui::run::prepare_panel_spawn(&headless, "tui-plain", &starting, None)
        .unwrap()
        .spawn;
    let mounts: Vec<runtime::ExtraMount> = serde_json::from_str(&spawn.extra_mounts_json).unwrap();
    let ws = mounts
        .iter()
        .find(|m| m.target == sandbox::deploy::GUEST_HOME)
        .unwrap();
    assert_eq!(std::path::PathBuf::from(&ws.host_path), folder);
    // The line shows on screen.
    let screen = render_screen(&mut app, 120, 40);
    assert!(screen.contains("Not a git repository"), "{screen}");
    // The folder is untouched.
    assert_eq!(
        std::fs::read_to_string(folder.join("notes.md")).unwrap(),
        "mine"
    );
    let _ = std::fs::remove_dir_all(&sandbox_dir);
    let _ = std::fs::remove_dir_all(&folder);
}

/// A `sandbox.yml` panel worked on in place gets the same note as `/add`:
/// "Not a git repository" for a plain folder (made Shared), a shared-workspace
/// note for `workspace.mode: shared`, and nothing for a cloned git repo.
#[tokio::test]
async fn sandbox_yml_panels_in_the_folder_say_so() {
    ensure_test_agent_env();
    let root = std::env::temp_dir().join(format!("nanosb-tui-yml-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let plain = root.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::write(plain.join("notes.md"), "mine").unwrap();
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [
        &["init", "-q"][..],
        &[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "i",
        ][..],
    ] {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());
    }

    let config_for = |path: &std::path::Path, mode: sandbox::WorkspaceMode| {
        let mut c = sandbox::AgentSandboxConfig::default();
        c.sandbox.name = "yml-folder".into();
        c.sandbox.image = "nanosandbox/claude:latest".into();
        c.sandbox.project = Some(runtime::config::ProjectConfig {
            path: path.to_path_buf(),
            branch: None,
            mount_point: sandbox::deploy::GUEST_HOME.to_string(),
            auto_sync: false,
        });
        c.sandbox.workspace_mode = mode;
        c
    };
    let notes = |config| {
        let mut app = App::new();
        let (tx, _rx) = mpsc::unbounded_channel();
        crate::tui::run::add_agent_from_config(&mut app, "claude", config, &tx);
        assert_eq!(app.panels.len(), 1);
        let texts: Vec<String> = app
            .system_messages
            .iter()
            .map(|m| m.content.clone())
            .collect();
        let saved = app.panels[0].original_config.clone().unwrap();
        (texts, saved.sandbox.workspace_mode, app)
    };

    let (texts, mode, mut app) = notes(config_for(&plain, sandbox::WorkspaceMode::Isolated));
    assert_eq!(texts, vec![crate::tui::run::NOT_A_GIT_REPO.to_string()]);
    assert_eq!(mode, sandbox::WorkspaceMode::Shared);
    let screen = render_screen(&mut app, 120, 40);
    assert!(screen.contains("Not a git repository"), "{screen}");

    let (texts, mode, _) = notes(config_for(&repo, sandbox::WorkspaceMode::Shared));
    assert_eq!(texts, vec![crate::tui::run::SHARED_WORKSPACE.to_string()]);
    assert_eq!(mode, sandbox::WorkspaceMode::Shared);

    let (texts, mode, _) = notes(config_for(&repo, sandbox::WorkspaceMode::Isolated));
    assert!(texts.is_empty(), "{texts:?}");
    assert_eq!(mode, sandbox::WorkspaceMode::Isolated);

    assert_eq!(
        std::fs::read_to_string(plain.join("notes.md")).unwrap(),
        "mine"
    );
    let _ = std::fs::remove_dir_all(&root);
}

const ALL_AGENTS: &[&str] = &[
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

#[tokio::test]
async fn handler_add_all_agents_interactive_panel_state() {
    ensure_test_agent_env();
    for agent in ALL_AGENTS {
        let mut app = App::new();
        let (tx, _rx) = mpsc::unbounded_channel();

        handle_command(
            &mut app,
            Command::AddAgent {
                agent: agent.to_string(),
                image: None,
                tag: None,
                project: None,
                branch: None,
                name: None,
                auto_mode: false,
                interactive: true,
                prompt: None,
                model: None,
                use_env: vec![],
                env_file: None,
                run_as_root: false,
                timeout: None,
                permissions: None,
            },
            &tx,
        )
        .await;

        assert_eq!(app.panels.len(), 1, "{}: should have 1 panel", agent);
        let panel = &app.panels[0];
        assert!(panel.interactive, "{}: interactive should be true", agent);
        assert!(!panel.auto_mode, "{}: auto_mode should be false", agent);
        assert!(
            panel.headless_state.is_none(),
            "{}: headless_state should be None",
            agent
        );
    }
}

#[tokio::test]
async fn handler_add_all_agents_headless_panel_state() {
    ensure_test_agent_env();
    for agent in ALL_AGENTS {
        let mut app = App::new();
        let (tx, _rx) = mpsc::unbounded_channel();

        handle_command(
            &mut app,
            Command::AddAgent {
                agent: agent.to_string(),
                image: None,
                tag: None,
                project: None,
                branch: None,
                name: None,
                auto_mode: true,
                interactive: false,
                prompt: Some("x".into()),
                model: None,
                use_env: vec![],
                env_file: None,
                run_as_root: false,
                timeout: None,
                permissions: None,
            },
            &tx,
        )
        .await;

        assert_eq!(app.panels.len(), 1, "{}: should have 1 panel", agent);
        let panel = &app.panels[0];
        assert!(panel.auto_mode, "{}: auto_mode should be true", agent);
        assert!(!panel.interactive, "{}: interactive should be false", agent);
        assert!(
            panel.headless_state.is_some(),
            "{}: headless_state should be Some",
            agent
        );
    }
}

#[tokio::test]
async fn handler_close_hides_panel() {
    let mut app = App::new();
    app.panels.push(AgentPanel::new("claude"));
    app.focused_panel = 0;
    let (tx, _rx) = mpsc::unbounded_channel();

    handle_command(&mut app, Command::Close { target: None }, &tx).await;

    assert!(!app.panels[0].visible, "panel should be hidden");
}

#[tokio::test]
async fn handler_open_shows_panel() {
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.visible = false;
    app.panels.push(panel);
    let (tx, _rx) = mpsc::unbounded_channel();

    handle_command(&mut app, Command::Open { target: None }, &tx).await;

    assert!(app.panels[0].visible, "panel should be visible");
}

#[tokio::test]
async fn handler_focus_sets_index() {
    let mut app = App::new();
    app.panels.push(AgentPanel::new("a"));
    app.panels.push(AgentPanel::new("b"));
    app.focused_panel = 0;
    let (tx, _rx) = mpsc::unbounded_channel();

    handle_command(&mut app, Command::Focus { panel: 1 }, &tx).await;

    assert_eq!(app.focused_panel, 1, "focused panel should be 1");
}

#[tokio::test]
async fn handler_kill_removes_panel() {
    let mut app = App::new();
    app.panels.push(AgentPanel::new("claude"));
    app.focused_panel = 0;
    let (tx, _rx) = mpsc::unbounded_channel();

    handle_command(
        &mut app,
        Command::Kill {
            panel: None,
            keep_clone: false,
        },
        &tx,
    )
    .await;

    assert!(app.panels.is_empty(), "all panels should be removed");
}

/// `/kill` on a sandbox that does not stop: its agent may still write to the
/// clone, so the panel and the clone stay and the message says so.
#[tokio::test]
async fn a_kill_keeps_the_clone_while_the_sandbox_still_runs() {
    ensure_fake_running_supervisor();
    let clone = tempfile::tempdir().unwrap();
    std::fs::write(clone.path().join("work"), "w").unwrap();
    let src = tempfile::tempdir().unwrap();
    let mut app = App::new();
    let mut panel = panel_with_review(src.path(), clone.path(), "sbx", "base");
    panel.set_supervisor("sbox-1".into());
    app.panels.push(panel);
    app.focused_panel = 0;
    app.panels.push(AgentPanel::new("next"));
    let (tx, mut rx) = mpsc::unbounded_channel();
    handle_command(
        &mut app,
        Command::Kill {
            panel: None,
            keep_clone: false,
        },
        &tx,
    )
    .await;
    // Meanwhile it says what it does, and an Enter reaches no other agent.
    let shown = app.status_message.clone().map(|m| m.0).unwrap_or_default();
    assert!(shown.contains("Stopping 'claude'"), "{shown}");
    let next = app.panels[1].panel_id;
    app.focused_panel = 1;
    use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    for code in [KeyCode::Char('y'), KeyCode::Enter] {
        let key = Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        handle_event(&mut app, AppEvent::Terminal(key), &tx).await;
    }
    let idx = app.panel_index_by_id(next).unwrap();
    assert!(app.panels[idx].input.text().is_empty() && app.global_input.text().is_empty());
    let down = rx.recv().await.unwrap();
    handle_event(&mut app, down, &tx).await;
    assert!(app.killing.is_none() && app.panels.len() == 2);
    assert!(app.panels[0].project_mount.is_some());
    assert!(clone.path().join("work").exists());
    let said = &app.system_messages.last().unwrap().content;
    assert!(
        said.contains("still stopping") && said.contains("were kept"),
        "{said}"
    ); // The panel says so too.
    let exited = app.panels[0].exited.clone().unwrap_or_default();
    assert!(exited.contains("did not stop"), "{exited}");
}

/// `/kill` on a panel whose clone the agent moved off its branch: the
/// teardown saves that HEAD under a `-moved-` ref and the kill message says
/// where; a kill with nothing to report keeps the plain message.
#[tokio::test]
async fn kill_says_where_a_moved_clone_was_saved() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("project");
    std::fs::create_dir_all(&src).unwrap();
    let git = |dir: &std::path::Path, args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .current_dir(dir)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&src, &["init", "-q", "-b", "main"]);
    std::fs::write(src.join("README"), "hi").unwrap();
    git(&src, &["add", "."]);
    git(&src, &["commit", "-qm", "init"]);

    let (tx, mut rx) = mpsc::unbounded_channel();
    for (id, moved) in [("tuimove1", true), ("tuikeep1", false)] {
        let mut pm = sandbox::ProjectMount::detect(&src).unwrap();
        let clone = pm
            .setup_in(
                &tmp.path().join("clones"),
                id,
                &sandbox::BranchStrategy::Auto,
            )
            .unwrap();
        if moved {
            git(&clone, &["checkout", "-q", "--detach"]);
            std::fs::write(clone.join("work.txt"), "w").unwrap();
        }
        let mut app = App::new();
        let mut panel = AgentPanel::new("claude");
        panel.original_config = config_of("moved-clone");
        panel.project_mount = Some(pm);
        app.panels.push(panel);
        app.focused_panel = 0;

        handle_command(
            &mut app,
            Command::Kill {
                panel: None,
                keep_clone: false,
            },
            &tx,
        )
        .await;
        saved(&mut app, &tx, &mut rx).await;

        assert!(app.panels.is_empty());
        assert!(!clone.exists(), "everything saved, clone removed");
        let texts: Vec<&str> = app
            .system_messages
            .iter()
            .map(|m| m.content.as_str())
            .collect();
        if moved {
            assert_eq!(
                texts,
                vec![
                    "Killed 'claude'.\nproject: the clone was on a detached HEAD, not nanosb/tuimove1; its work was saved as refs/nanosb/tuimove1-moved-1"
                ]
            );
            git(
                &src,
                &["cat-file", "-e", "refs/nanosb/tuimove1-moved-1:work.txt"],
            );
        } else {
            assert_eq!(texts, vec!["Killed 'claude'."]);
        }
    }
}

/// Wait for the background save of a kill and handle it.
async fn saved(
    app: &mut App,
    tx: &mpsc::UnboundedSender<AppEvent>,
    rx: &mut mpsc::UnboundedReceiver<AppEvent>,
) {
    loop {
        let e = rx.recv().await.unwrap();
        if matches!(e, AppEvent::PanelSaved { .. }) {
            handle_event(app, e, tx).await;
            return;
        }
    }
}

/// A config of the sandbox `name`: every panel with a clone has one.
fn config_of(name: &str) -> Option<sandbox::AgentSandboxConfig> {
    ensure_fake_running_supervisor();
    let config = sandbox::AgentSandboxConfig::builder().name(name).build();
    Some(config)
}

/// A project `project` in `tmp` with a clone `id` that has work in it.
fn worked_project(tmp: &std::path::Path, id: &str) -> (std::path::PathBuf, AgentPanel) {
    let src = tmp.join("project");
    if !src.exists() {
        std::fs::create_dir_all(&src).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["commit", "-q", "--allow-empty", "-m", "init"],
        ] {
            let git = std::process::Command::new("git")
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(args)
                .current_dir(&src)
                .status();
            assert!(git.unwrap().success());
        }
    }
    let mut pm = sandbox::ProjectMount::detect(&src).unwrap();
    let auto = sandbox::BranchStrategy::Auto;
    let clone = pm.setup_in(&tmp.join("clones"), id, &auto).unwrap();
    std::fs::write(clone.join("work"), "w").unwrap();
    let mut panel = AgentPanel::new("claude");
    panel.original_config = config_of(id);
    panel.project_mount = Some(pm);
    (clone, panel)
}

/// The project was moved: `/kill` can't save the work, so the panel and its
/// clone stay and it can be tried again; `/kill --keep-clone` removes the
/// panel and leaves the clone, marked as kept.
#[tokio::test]
async fn a_kill_that_cannot_save_offers_to_keep_the_clone() {
    let tmp = tempfile::tempdir().unwrap();
    let (clone, panel) = worked_project(tmp.path(), "tuilost1");
    std::fs::rename(tmp.path().join("project"), tmp.path().join("away")).unwrap();
    let mut app = App::new();
    app.panels.push(panel);
    app.focused_panel = 0;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let kill = |keep_clone| Command::Kill {
        panel: None,
        keep_clone,
    };

    handle_command(&mut app, kill(false), &tx).await;
    saved(&mut app, &tx, &mut rx).await;

    assert!(app.panels.len() == 1 && app.panels[0].project_mount.is_some());
    let said = app.system_messages.last().unwrap().content.clone();
    let path = clone.display().to_string();
    for part in ["could not be saved", path.as_str(), "/kill --keep-clone"] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert!(!sandbox::project::is_kept_clone(&clone));
    // All of it is on the screen, and stays there until Esc.
    assert!(app.system_message_ticks.is_none());
    let screen: String = render_screen(&mut app, 100, 40)
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '│')
        .collect();
    let end = "/kill--keep-cloneremovesthepanelandleavestheclone.";
    assert!(screen.contains(end), "{screen}");

    handle_command(&mut app, kill(true), &tx).await;

    assert!(app.panels.is_empty() && clone.join("work").exists());
    assert!(sandbox::project::is_kept_clone(&clone));
    let said = &app.system_messages.last().unwrap().content;
    let command = sandbox::project::cleanup_command(&path);
    assert!(said.contains(&command), "{said}");
}

/// Its sandbox was started again while the kill saved: that is what the user is told,
/// not that it is stopped.
#[tokio::test]
async fn a_kill_says_when_the_sandbox_was_started_again() {
    for again in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let name = format!("tuiagain{}", u8::from(again));
        let (clone, panel) = worked_project(tmp.path(), &name);
        std::fs::rename(tmp.path().join("project"), tmp.path().join("away")).unwrap();
        let mut app = App::new();
        app.panels.push(panel);
        app.focused_panel = 0;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let kill = Command::Kill {
            panel: None,
            keep_clone: false,
        };
        handle_command(&mut app, kill, &tx).await;
        let dir = nanosb_host::supervisor::sandbox_dir(&name);
        if again {
            std::fs::create_dir_all(&dir).unwrap();
            write_no_clone(&dir);
            let state = serde_json::json!({
                "sandbox_name": name, "state": "running", "pid": null, "exit_code": null,
                "started_at": "t", "config_hash": "h", "supervisor_pid": std::process::id(),
            });
            std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
        }
        saved(&mut app, &tx, &mut rx).await;
        let _ = std::fs::remove_dir_all(&dir);
        let said = &app.system_messages.last().unwrap().content;
        let but = match again {
            true => "was started again, so its project work could not be saved",
            false => "is stopped, but its project work could not be saved",
        };
        assert!(said.contains(but), "{said}");
        assert!(clone.join("work").exists());
    }
}

/// `/restart` of a stopped sandbox whose own disk has work its project lacks: made
/// again only with `--discard-unsaved`, which keeps the disk and the agent's state.
#[tokio::test]
async fn restart_gives_up_work_on_a_disk_only_when_told_to() {
    let _env = crate::deploy::SPAWN_ENV.lock().await;
    ensure_fake_running_supervisor();
    let name = "tui-restart-disk";
    let dir = nanosb_host::supervisor::sandboxes_root().join(name);
    std::fs::create_dir_all(dir.join("state")).unwrap();
    for file in ["rw.ext4", "state/talk"] {
        std::fs::write(dir.join(file), "kept").unwrap();
    }
    let state = serde_json::json!({
        "sandbox_name": name, "state": "stopped", "pid": null, "exit_code": 0,
        "started_at": "t1", "config_hash": "",
    });
    std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
    let why = Err(("the disk was full".to_string(), false));
    nanosb_host::deploy::record_work(&dir, "t1", why).unwrap();
    let mut config = sandbox::AgentSandboxConfig::default();
    config.sandbox.name = name.into();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (_give_up, cancelled) = tokio::sync::watch::channel(false);
    super::run::spawn_supervisor_panel(config, 1, &tx, cancelled, None).await;
    let failed = loop {
        match rx.recv().await.unwrap() {
            AppEvent::SandboxFailed { error, .. } => break error,
            _ => continue,
        }
    };
    assert!(failed.contains("the disk was full"), "{failed}");
    assert!(failed.contains("/restart --discard-unsaved"), "{failed}");
    assert!(dir.join("work.json").exists());

    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    // (With no config to start from it goes no further than that.)
    panel.set_supervisor(name.into());
    app.panels.push(panel);
    app.focused_panel = 0;
    let restart = Command::Restart {
        target: None,
        discard_unsaved: true,
    };
    handle_command(&mut app, restart, &tx).await;
    assert!(nanosb_host::deploy::asked_work(&dir).is_none());
    // Until it runs again a remove still asks.
    assert!(nanosb_host::deploy::kept_work(&dir).is_some());
    for file in ["rw.ext4", "state/talk"] {
        assert_eq!(std::fs::read(dir.join(file)).unwrap(), b"kept");
    }
}

/// Work that is on the sandbox's own disk alone (Windows): `/kill` does not say
/// that it was saved, and the panel and its clone stay; leaving the TUI with
/// `/destroy` keeps the clone too.
#[tokio::test]
async fn a_kill_checks_that_the_work_was_saved_before_it_says_so() {
    let _env = crate::deploy::SPAWN_ENV.lock().await;
    ensure_fake_running_supervisor();
    let tmp = tempfile::tempdir().unwrap();
    let (clone, mut panel) = worked_project(tmp.path(), "tuidisk1");
    let name = "tui-unsaved-disk";
    let dir = nanosb_host::supervisor::sandboxes_root().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let state = serde_json::json!({
        "sandbox_name": name, "state": "stopped", "pid": null, "exit_code": 0,
        "started_at": "t1", "config_hash": "",
    });
    std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
    let why = Err(("no progress for 20 s".to_string(), false));
    nanosb_host::deploy::record_work(&dir, "t1", why).unwrap();
    panel.set_supervisor(name.into());
    let mut app = App::new();
    app.panels.push(panel);
    app.focused_panel = 0;
    let (tx, mut rx) = mpsc::unbounded_channel();

    let kill = Command::Kill {
        panel: None,
        keep_clone: false,
    };
    handle_command(&mut app, kill, &tx).await;
    let down = rx.recv().await.unwrap();
    handle_event(&mut app, down, &tx).await;
    saved(&mut app, &tx, &mut rx).await;

    let said = app.system_messages.last().unwrap().content.clone();
    assert!(
        said.contains("could not be saved") && said.contains("no progress for 20 s"),
        "{said}"
    );
    assert!(app.panels.len() == 1 && app.panels[0].project_mount.is_some());
    assert!(clone.join("work").exists());

    // `/quit` keeps clones and says nothing of them: this it does say.
    let told = crate::tui::run::left_on_disks(&app).join("\n");
    assert!(
        told.contains("no progress for 20 s") && told.contains(&format!("`nanosb stop {name}`")),
        "{told}"
    );
    app.destroy_on_quit = true;
    shut_down(&mut app, &mut rx, None).await;
    assert!(clone.join("work").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// While a kill saves in the background, the event loop is free, and Esc keeps
/// the clone: the panel goes, the clone stays as it is, marked as kept. (That
/// the save itself stops is `tests/clone_worker.rs`.)
#[tokio::test]
async fn esc_keeps_the_clone_while_a_kill_saves() {
    let tmp = tempfile::tempdir().unwrap();
    let (clone, panel) = worked_project(tmp.path(), "tuiesc01");
    // It can't be saved: without Esc the panel would stay.
    std::fs::rename(tmp.path().join("project"), tmp.path().join("away")).unwrap();
    let mut app = App::new();
    app.panels.push(panel);
    app.focused_panel = 0;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let kill = Command::Kill {
        panel: None,
        keep_clone: false,
    };
    handle_command(&mut app, kill, &tx).await;
    assert!(!app.saving.is_empty(), "it saves in the background");
    let shown = app.status_message.clone().map(|m| m.0).unwrap_or_default();
    assert!(shown.contains("Esc keeps the clone"), "{shown}");
    use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    let esc = || AppEvent::Terminal(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    // Typed in another agent's panel, Esc is that agent's.
    let mut other = AgentPanel::new("codex");
    other.panel_id = app.panels[0].panel_id + 1;
    app.panels.push(other);
    app.focused_panel = 1;
    app.input_focus = super::app::InputFocus::Panel;
    handle_event(&mut app, esc(), &tx).await;
    assert!(!app.killing.as_ref().unwrap().keep_clone);
    // In the bar with its suggestions open, Esc closes those.
    app.input_focus = super::app::InputFocus::Global;
    for c in "/he".chars() {
        app.handle_char(c);
    }
    handle_event(&mut app, esc(), &tx).await;
    assert!(!app.killing.as_ref().unwrap().keep_clone);
    app.global_input.clear();
    app.input_focus = super::app::InputFocus::Panel;
    app.focused_panel = 0;
    handle_event(&mut app, esc(), &tx).await;
    saved(&mut app, &tx, &mut rx).await;
    assert!(app.panels.len() == 1 && app.saving.is_empty());
    assert!(clone.join("work").exists());
    assert!(sandbox::project::is_kept_clone(&clone));
}

/// While a panel is being killed: its terminal's end is no news, another
/// panel that dies waits for its turn, and Ctrl+C quits.
#[tokio::test]
async fn other_events_during_a_kill_are_not_lost() {
    ensure_fake_running_supervisor();
    let tmp = tempfile::tempdir().unwrap();
    let (_clone, mut panel) = worked_project(tmp.path(), "tuibusy1");
    panel.set_supervisor("sbox-1".into());
    let mut app = App::new();
    app.push_panel(panel);
    let mut dying = AgentPanel::new("codex");
    // It runs, but its console can't be read, however often it is tried.
    dying.set_supervisor("sbox-1".into());
    dying.reconnecting = true;
    dying.reconnect_attempts = super::run::MAX_RECONNECT_ATTEMPTS;
    app.push_panel(dying);
    let (first, second) = (app.panels[0].panel_id, app.panels[1].panel_id);
    app.focused_panel = 0;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let kill = Command::Kill {
        panel: None,
        keep_clone: false,
    };
    handle_command(&mut app, kill, &tx).await;
    let shown = app.status_message.clone().map(|m| m.0).unwrap_or_default();
    assert!(shown.contains("Ctrl+C quits"), "{shown}");

    let ended = AppEvent::TerminalDisconnected {
        panel_id: first,
        error: None,
    };
    handle_event(&mut app, ended, &tx).await;
    assert!(app.panels[0].exited.is_none());
    for _ in 0..2 {
        let died = AppEvent::ConsoleReadError {
            panel_id: second,
            error: "gone".into(),
        };
        handle_event(&mut app, died, &tx).await;
    }
    assert_eq!((app.panels.len(), app.kill_next.len()), (2, 1));

    let down = rx.recv().await.unwrap();
    assert!(matches!(down, AppEvent::PanelDown { .. }));
    handle_event(&mut app, down, &tx).await;
    // The first one still runs (the stand-in never stops); the second went.
    assert_eq!(app.panels.len(), 1);
    assert_eq!(app.panels[0].panel_id, first);
    let said = &app.system_messages.last().unwrap().content;
    assert!(said.contains("'codex' dropped after"), "{said}");

    let kill = Command::Kill {
        panel: None,
        keep_clone: false,
    };
    handle_command(&mut app, kill, &tx).await;
    use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    let quit = Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    handle_event(&mut app, AppEvent::Terminal(quit), &tx).await;
    assert!(app.should_quit);
}

/// A panel that is removed because its sandbox failed does not stop the
/// typing in another one.
#[tokio::test]
async fn an_automatic_removal_leaves_other_panels_usable() {
    ensure_fake_running_supervisor();
    let tmp = tempfile::tempdir().unwrap();
    let (_clone, mut panel) = worked_project(tmp.path(), "tuiauto1");
    panel.set_supervisor("sbox-1".into());
    panel.reconnecting = true;
    panel.reconnect_attempts = super::run::MAX_RECONNECT_ATTEMPTS;
    let mut app = App::new();
    app.push_panel(panel);
    app.push_panel(AgentPanel::new("codex"));
    let failing = app.panels[0].panel_id;
    app.focused_panel = 1;
    app.focus_panel_input();
    let (tx, _rx) = mpsc::unbounded_channel();
    let failed = AppEvent::ConsoleReadError {
        panel_id: failing,
        error: "gone".into(),
    };
    handle_event(&mut app, failed, &tx).await;
    assert!(app.killing.is_some());
    use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    let key = |c| AppEvent::Terminal(Event::Key(KeyEvent::new(c, KeyModifiers::NONE)));
    assert!(!super::run::drops_keys(&app), "codex takes keys");
    app.focus_global();
    handle_event(&mut app, key(KeyCode::Char('y')), &tx).await;
    assert_eq!(app.global_input.text(), "y");
    // But nothing goes to the one that is on its way out.
    app.focused_panel = 0;
    app.focus_panel_input();
    assert!(super::run::drops_keys(&app));
}

fn env_app() -> App {
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.original_config = Some(sandbox::AgentSandboxConfig::default());
    app.push_panel(panel);
    app.focused_panel = 0;
    app
}

async fn set_env(app: &mut App, key: &str, value: &str) {
    let (tx, _rx) = mpsc::unbounded_channel();
    let assignment = Some((key.to_string(), value.to_string()));
    handle_command(app, Command::Env { assignment }, &tx).await;
}

/// The next start reads the panel's config, so the value is there too.
#[tokio::test]
async fn handler_env_set() {
    let mut app = env_app();
    set_env(&mut app, "K", "V").await;
    let panel = &app.panels[0];
    let config = panel.original_config.as_ref().unwrap();
    assert_eq!(panel.env.get("K"), Some(&"V".into()));
    assert_eq!(config.sandbox.env.get("K"), Some(&"V".into()));
    // It has no sandbox, so no restart is offered.
    let said = &app.system_messages[0].content;
    assert!(said.contains("no sandbox"), "{said}");
    assert!(app.offered_restart.is_none());
}

/// `n` leaves the sandbox alone, and says how it is done later.
#[tokio::test]
async fn a_restart_for_env_can_wait() {
    let mut app = env_app();
    app.panels[0].set_supervisor("env-later".into());
    set_env(&mut app, "K", "V").await;
    let text = render_screen(&mut app, 100, 40);
    assert!(text.contains("Restart it now? (y/n)"), "{text}");

    let (tx, _rx) = mpsc::unbounded_channel();
    let key = |c| {
        AppEvent::Terminal(ratatui::crossterm::event::Event::Key(
            ratatui::crossterm::event::KeyCode::Char(c).into(),
        ))
    };
    let _ = handle_event(&mut app, key('x'), &tx).await;
    assert!(app.offered_restart.is_some(), "any other key: still asked");
    let _ = handle_event(&mut app, key('n'), &tx).await;
    assert!(app.offered_restart.is_none() && app.system_messages.is_empty());
    assert!(app.starts.is_empty() && !app.panels[0].reconnecting);
    handle_command(&mut app, Command::Env { assignment: None }, &tx).await;
    let list = &app.panels[0].chat_history.last().unwrap().content;
    assert!(list.contains("/restart"), "{list}");

    // Another message took the question's place: keys are typed again.
    set_env(&mut app, "K", "W").await;
    app.set_system_message(ChatMessage {
        role: MessageRole::System,
        content: "other".into(),
    });
    app.focus_global();
    let _ = handle_event(&mut app, key('x'), &tx).await;
    assert_eq!(app.global_input.text(), "x");
}

/// While the question shows, only a plain `y` is a yes: with Ctrl or Alt a key is
/// what it always is.
#[tokio::test]
async fn keys_with_ctrl_do_not_answer_the_question() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mut app = env_app();
    app.panels[0].set_supervisor("env-ctrl".into());
    set_env(&mut app, "K", "V").await;
    app.focus_global();
    app.global_input.set_text("typed before".into());
    let (tx, _rx) = mpsc::unbounded_channel();
    for (key, with) in [('y', KeyModifiers::CONTROL), ('y', KeyModifiers::ALT)] {
        let key = KeyEvent::new(KeyCode::Char(key), with);
        super::run::handle_key_event(&mut app, key, &tx).await;
        assert!(app.starts.is_empty() && app.offered_restart.is_some());
    }
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    super::run::handle_key_event(&mut app, ctrl_c, &tx).await;
    assert_eq!(app.global_input.text(), "", "Ctrl+C clears the bar");
    assert!(app.offered_restart.is_some());
}

/// The history that Up brings back has the command without the value.
#[tokio::test]
async fn the_command_history_holds_no_value() {
    use ratatui::crossterm::event::KeyCode;
    let mut app = env_app();
    app.focus_global();
    app.global_input.set_text("/env KEY=a secret".into());
    let (tx, _rx) = mpsc::unbounded_channel();
    super::run::handle_key_event(&mut app, KeyCode::Enter.into(), &tx).await;
    assert_eq!(app.panels[0].env.get("KEY").unwrap(), "a secret");
    assert_eq!(app.command_history.navigate_up(""), Some("/env KEY="));
    assert_eq!(app.command_history.navigate_up(""), None);
}

/// What must be read stays until Esc; what comes later is added to it.
#[tokio::test]
async fn a_later_notice_leaves_a_message_that_stays() {
    let mut app = App::new();
    let message = |content: &str| ChatMessage {
        role: MessageRole::System,
        content: content.into(),
    };
    app.set_system_message_persistent(message("not set: A"));
    let (tx, _rx) = mpsc::unbounded_channel();
    let notice = AppEvent::Notice("a notice".into());
    let _ = handle_event(&mut app, notice, &tx).await;
    let shown: Vec<_> = app.system_messages.iter().map(|m| &m.content).collect();
    assert_eq!(shown, ["not set: A", "a notice"]);
    assert_eq!(app.system_message_ticks, None);

    // One that goes by itself is replaced.
    app.set_system_message(message("short"));
    let notice = AppEvent::Notice("a notice".into());
    let _ = handle_event(&mut app, notice, &tx).await;
    assert_eq!(app.system_messages.len(), 1);

    let failed = AppEvent::StayingNotice("https://claude.ai/login?x=1".into());
    let _ = handle_event(&mut app, failed, &tx).await;
    let said = &app.system_messages.last().unwrap().content;
    assert!(said.contains("https://claude.ai/login?x=1"), "{said}");
    assert_eq!(
        app.system_message_ticks, None,
        "it stays: it is to be copied"
    );
}

/// A headless agent would run its task again: the question says so, also when it
/// is done, and a new run shows nothing of the one before.
#[tokio::test]
async fn a_restart_of_a_headless_panel_runs_its_task_again() {
    use super::app::HeadlessState;
    for (status, says) in [
        ("running", "runs its task again from the start"),
        (
            "completed",
            "runs its task, which has ended, again from the start",
        ),
    ] {
        let mut app = env_app();
        let panel = &mut app.panels[0];
        panel.auto_mode = true;
        panel.set_supervisor("env-headless".into());
        let mut state = HeadlessState::new("the task");
        state.status = status.into();
        state.agent_text = "earlier".into();
        if status == "completed" {
            state.finish(status);
        }
        panel.headless_state = Some(state);
        set_env(&mut app, "K", "V").await;
        let said = &app.system_messages[0].content;
        assert!(said.contains(says), "{said}");

        // Down by now, as nothing runs it: the start is a new one.
        let (tx, _rx) = mpsc::unbounded_channel();
        let y = ratatui::crossterm::event::KeyCode::Char('y').into();
        super::run::handle_key_event(&mut app, y, &tx).await;
        assert_eq!(app.starts.len(), 1);
        drop_starts(&mut app);
        let state = app.panels[0].headless_state.as_ref().unwrap();
        assert_eq!(
            (state.task.as_str(), state.status.as_str()),
            ("the task", "starting")
        );
        assert!(state.agent_text.is_empty() && state.completed_at.is_none());
    }
}

/// No part of a value is shown, in whatever script it is.
#[tokio::test]
async fn handler_env_list_shows_no_value() {
    let mut app = env_app();
    let env = &mut app.panels[0].env;
    env.insert(
        "WIDE".into(),
        "\u{e9}\u{4e16}\u{754c}\u{1f511}-long-value".into(),
    );
    env.insert("KEY".into(), "sk-secret1".into());
    let (tx, _rx) = mpsc::unbounded_channel();
    handle_command(&mut app, Command::Env { assignment: None }, &tx).await;
    let list = &app.panels[0].chat_history[0].content;
    assert_eq!(list, "Environment variables:\n  KEY=****\n  WIDE=****");

    // A panel that joined a sandbox, which runs in a clone it does not know.
    ensure_fake_running_supervisor();
    let name = format!("env-joined-{}", std::process::id());
    let dir = nanosb_host::supervisor::sandbox_dir(&name);
    std::fs::create_dir_all(&dir).unwrap();
    write_no_clone(&dir);
    let state = serde_json::json!({
        "sandbox_name": name, "state": "running", "pid": null, "exit_code": null,
        "started_at": "t", "config_hash": "h", "supervisor_pid": std::process::id(),
    });
    std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    new_repository(tmp.path());
    let panel = &mut app.panels[0];
    let config = panel.original_config.as_mut().unwrap();
    config.sandbox.project = Some(runtime::config::ProjectConfig {
        path: tmp.path().to_path_buf(),
        branch: None,
        mount_point: "/home/developer".into(),
        auto_sync: false,
    });
    panel.set_supervisor(name);
    panel.env_changed = true;
    handle_command(&mut app, Command::Env { assignment: None }, &tx).await;
    let _ = std::fs::remove_dir_all(&dir);
    let list = &app.panels[0].chat_history[1].content;
    assert!(list.contains("/stop, then /restart"), "{list}");
}

/// v0.3.0 has a sandbox's root only while it runs: whatever in the TUI tells the user to
/// end that run says so, and what ends it asks first. One of this version has a disk of
/// its own.
#[tokio::test]
async fn a_run_of_v0_3_0_ends_after_a_yes_only() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    ensure_fake_running_supervisor();
    const ENDS: &str = "(/root, installed packages) end with that run";
    let name = format!("old-run-{}", std::process::id());
    let dir = nanosb_host::supervisor::sandbox_dir(&name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.json"), "{}").unwrap();
    let state = serde_json::json!({
        "sandbox_name": name, "state": "running", "pid": null, "exit_code": null,
        "started_at": "t", "config_hash": "h", "supervisor_pid": std::process::id(),
    });
    std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let project = tempfile::tempdir().unwrap();
    new_repository(project.path());
    for old in [true, false] {
        if !old {
            std::fs::write(dir.join("rw.ext4"), "").unwrap();
        }
        // The panel started it, or joined it; its variables; and its end.
        for joined in [false, true] {
            let mut app = env_app();
            app.panels[0].set_supervisor(name.clone());
            if joined {
                let config = app.panels[0].original_config.as_mut().unwrap();
                config.sandbox.project = Some(runtime::config::ProjectConfig {
                    path: project.path().to_path_buf(),
                    branch: None,
                    mount_point: "/home/developer".into(),
                    auto_sync: false,
                });
            }
            set_env(&mut app, "K", "V").await;
            let said = app.system_messages.last().unwrap().content.clone();
            assert_eq!(app.offered_restart.is_some(), !joined, "{said}");
            assert_eq!(said.contains(ENDS), old, "{said}");
            handle_command(&mut app, Command::Env { assignment: None }, &tx).await;
            let list = &app.panels[0].chat_history.last().unwrap().content;
            assert_eq!(list.contains(ENDS), old, "{list}");
        }
        // What ends it is asked about first, and done after a yes only.
        let kill = Command::Kill {
            panel: None,
            keep_clone: false,
        };
        let stop = Command::Stop { target: None };
        let restart = Command::Restart {
            target: None,
            discard_unsaved: false,
        };
        for command in [stop, kill, Command::Quit, Command::Destroy, restart] {
            for answer in ['n', 'y'] {
                let what = format!("old: {old}, {command:?}, {answer}");
                let mut app = env_app();
                app.panels[0].set_supervisor(name.clone());
                // (Else a restart is one in place, which keeps the files.)
                let restarts = matches!(command, Command::Restart { .. });
                app.panels[0].env_changed = restarts;
                let done = |app: &App| {
                    let panel = app.panels.first();
                    let panel = panel.is_none_or(|p| p.stop_asked || p.reconnecting);
                    app.should_quit || panel
                };
                handle_command(&mut app, command.clone(), &tx).await;
                assert_eq!(app.offered_end.is_some(), old, "{what}");
                assert_eq!(done(&app), !old, "{what}");
                if !old {
                    continue;
                }
                let asked = app.system_messages.last().unwrap().content.clone();
                assert!(asked.contains(ENDS) && asked.ends_with("(y/n)"), "{asked}");
                for key in ['x', answer] {
                    assert!(
                        app.offered_end.is_some(),
                        "{what}: another key is no answer"
                    );
                    let key = KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE);
                    super::run::handle_key_event(&mut app, key, &tx).await;
                }
                assert!(app.offered_end.is_none(), "{what}");
                assert_eq!(done(&app), answer == 'y', "{what}");
                assert_eq!(
                    app.should_quit,
                    answer == 'y' && matches!(command, Command::Quit | Command::Destroy),
                    "{what}"
                );
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A yes ends the sandbox that was asked about, whatever the panels are by then.
#[tokio::test]
async fn a_yes_reaches_no_other_sandbox_than_the_one_asked_about() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    ensure_fake_running_supervisor();
    let old = |tag: &str| {
        let name = format!("{tag}-{}", std::process::id());
        let dir = nanosb_host::supervisor::sandbox_dir(&name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.json"), "{}").unwrap();
        let state = serde_json::json!({
            "sandbox_name": name, "state": "running", "pid": null, "exit_code": null,
            "started_at": "t", "config_hash": "h", "supervisor_pid": std::process::id(),
        });
        std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
        name
    };
    let (asked, later) = (old("asked"), old("later"));
    let (tx, _rx) = mpsc::unbounded_channel();
    let yes = || KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
    let panel = |sandbox: &str| {
        let mut panel = AgentPanel::new("claude");
        panel.set_supervisor(sandbox.to_string());
        panel
    };
    // Panel 1 is asked about, by its number or as the one with the focus; panel 0 closes.
    let ask = |target: Option<&str>| Command::Stop {
        target: target.map(str::to_string),
    };
    let of = |target| {
        let mut app = App::new();
        app.push_panel(panel("sbox-1"));
        app.push_panel(panel(&asked));
        app.push_panel(panel("sbox-1"));
        app.focused_panel = 1;
        (app, ask(target))
    };
    let stopped = |app: &App| -> Vec<bool> { app.panels.iter().map(|p| p.stop_asked).collect() };
    for target in [Some("1"), None] {
        let (mut app, stop) = of(target);
        handle_command(&mut app, stop, &tx).await;
        assert!(app.offered_end.is_some());
        app.panels.remove(0);
        super::run::handle_key_event(&mut app, yes(), &tx).await;
        assert_eq!(stopped(&app), [true, false], "{target:?}");

        // It closes itself, or its panel has another sandbox now.
        for closes in [true, false] {
            let (mut app, stop) = of(target);
            handle_command(&mut app, stop, &tx).await;
            match closes {
                true => drop(app.panels.remove(1)),
                false => app.panels[1].set_supervisor("sbox-1".into()),
            }
            super::run::handle_key_event(&mut app, yes(), &tx).await;
            assert!(!stopped(&app).contains(&true), "{target:?}, {closes}");
            let said = app.status_message.clone().map(|m| m.0).unwrap_or_default();
            assert!(said.contains("Nothing was stopped"), "{said}");
        }
    }
    // One that came meanwhile, with files of its own that end: /quit asks again.
    let (mut app, _) = of(None);
    handle_command(&mut app, Command::Quit, &tx).await;
    app.push_panel(panel(&later));
    super::run::handle_key_event(&mut app, yes(), &tx).await;
    let said = app.system_messages.last().unwrap().content.clone();
    assert!(!app.should_quit && said.contains(&later), "{said}");
    super::run::handle_key_event(&mut app, yes(), &tx).await;
    assert!(app.should_quit);
    for name in [asked, later] {
        let _ = std::fs::remove_dir_all(nanosb_host::supervisor::sandbox_dir(&name));
    }
}

/// A panel that joins a sandbox of v0.3.0: only what it did in the project is there.
#[test]
fn a_joined_sandbox_of_v0_3_0_says_what_its_end_deletes() {
    let ends = ["its files end".to_string()];
    let said = super::run::joined_in_folder_message(&["  web: /app".to_string()], &ends);
    assert!(said.contains("/kill the panel"), "{said}");
    assert!(said.ends_with("\nits files end"), "{said}");
    assert!(!said.contains("All of its work"), "{said}");
}

/// A git repository with a commit (without one it is a plain folder).
fn new_repository(dir: &std::path::Path) {
    for args in [
        &["init", "-q"][..],
        &["commit", "-q", "--allow-empty", "-m", "init"],
    ] {
        let done = std::process::Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .current_dir(dir)
            .status();
        assert!(done.unwrap().success());
    }
}

#[tokio::test]
async fn handler_theme_switch() {
    let mut app = App::new();
    let (tx, _rx) = mpsc::unbounded_channel();

    handle_command(
        &mut app,
        Command::Theme {
            name: Some("dracula".into()),
        },
        &tx,
    )
    .await;

    assert_eq!(
        app.theme_name,
        ThemeName::Dracula,
        "theme should be Dracula"
    );
}

#[tokio::test]
async fn handler_zoom_toggles() {
    let mut app = App::new();
    app.panels.push(AgentPanel::new("claude"));
    let (tx, _rx) = mpsc::unbounded_channel();

    handle_command(&mut app, Command::Zoom, &tx).await;
    assert!(app.zoomed, "zoom should be true after first toggle");

    handle_command(&mut app, Command::Zoom, &tx).await;
    assert!(!app.zoomed, "zoom should be false after second toggle");
}

#[tokio::test]
async fn handler_reconnect_sets_reconnecting() {
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.set_supervisor("sbox".into());
    app.panels.push(panel);
    app.focused_panel = 0;
    let (tx, _rx) = mpsc::unbounded_channel();

    handle_command(&mut app, Command::Reconnect, &tx).await;

    assert!(app.panels[0].reconnecting, "panel should be reconnecting");
    assert_eq!(
        app.panels[0].mode,
        PanelMode::Loading,
        "panel mode should be Loading"
    );
}

#[test]
fn plan_reconnect_without_supervisor_is_no_sandbox() {
    let panel = AgentPanel::new("claude");
    assert!(matches!(plan_reconnect(&panel), ReconnectPlan::NoSandbox));
}

#[test]
fn plan_reconnect_stopped_sandbox_with_saved_config_restarts() {
    let mut panel = AgentPanel::new("claude");
    panel.set_supervisor(format!("reconnect-restart-{}", std::process::id()));
    let mut config = sandbox::AgentSandboxConfig::default();
    config.sandbox.name = format!("reconnect-restart-{}", std::process::id());
    config.sandbox.image = "claude".to_string();
    panel.original_config = Some(config);

    assert!(
        matches!(plan_reconnect(&panel), ReconnectPlan::Restart(_)),
        "a stopped sandbox must be redeployed, not re-attached"
    );
}

/// Nobody attaches to a sandbox that was told to stop and is not down yet.
#[test]
fn plan_reconnect_of_a_sandbox_that_is_ending_restarts() {
    ensure_fake_running_supervisor();
    let name = format!("reconnect-ending-{}", std::process::id());
    let dir = nanosb_host::supervisor::sandbox_dir(&name);
    std::fs::create_dir_all(&dir).unwrap();
    write_no_clone(&dir);
    let mut panel = AgentPanel::new("claude");
    panel.set_supervisor(name.clone());
    panel.original_config = Some(sandbox::AgentSandboxConfig::default());
    let restarts = [false, true].map(|ending| {
        let state = serde_json::json!({
            "sandbox_name": name, "state": "running", "ending": ending, "pid": null,
            "exit_code": null, "started_at": "t", "config_hash": "h",
            "supervisor_pid": std::process::id(),
        });
        std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
        matches!(plan_reconnect(&panel), ReconnectPlan::Restart(_))
    });
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(restarts, [false, true]);
}

#[test]
fn plan_reconnect_stopped_sandbox_without_saved_config_attaches() {
    let mut panel = AgentPanel::new("claude");
    panel.set_supervisor(format!("reconnect-noconfig-{}", std::process::id()));

    assert!(matches!(plan_reconnect(&panel), ReconnectPlan::Attach));
}

#[tokio::test]
async fn handler_clearhistory_clears() {
    let mut app = App::new();
    app.command_history.push("/help");
    app.command_history.push("/quit");
    let (tx, _rx) = mpsc::unbounded_channel();

    handle_command(&mut app, Command::ClearHistory, &tx).await;

    assert!(
        app.command_history.navigate_up("").is_none(),
        "history should be empty"
    );
}

#[test]
fn handler_deprecated_subcommands_do_not_parse() {
    assert!(
        matches!(
            commands::parse_command_verbose("/mcp add x"),
            ParseResult::Err(_)
        ),
        "/mcp add should be Err"
    );
    assert!(
        matches!(
            commands::parse_command_verbose("/skills add x"),
            ParseResult::Err(_)
        ),
        "/skills add should be Err"
    );
    assert!(
        matches!(
            commands::parse_command_verbose("/agent set x"),
            ParseResult::Err(_)
        ),
        "/agent set should be Err"
    );
}

// ── T10 — Synthetic event loop test (AC5) ────────────────────────────────────

#[tokio::test]
async fn event_loop_100_synthetic_events() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};

    let mut app = App::new();
    let (tx, _rx) = mpsc::unbounded_channel();

    // Build 100+ synthetic events.
    let mut events: Vec<AppEvent> = Vec::new();

    // 20 Tick events
    for _ in 0..20 {
        events.push(AppEvent::Tick);
    }

    // 20 key-press events (typing 'x')
    for _ in 0..20 {
        events.push(AppEvent::Terminal(ratatui::crossterm::event::Event::Key(
            KeyEvent {
                code: KeyCode::Char('x'),
                modifiers: KeyModifiers::NONE,
                kind: KeyEventKind::Press,
                state: KeyEventState::NONE,
            },
        )));
    }

    // 10 resize events
    for _ in 0..10 {
        events.push(AppEvent::Terminal(
            ratatui::crossterm::event::Event::Resize(120, 40),
        ));
    }

    // 10 focus events
    for _ in 0..10 {
        events.push(AppEvent::Terminal(
            ratatui::crossterm::event::Event::FocusGained,
        ));
        events.push(AppEvent::Terminal(
            ratatui::crossterm::event::Event::FocusLost,
        ));
    }

    // Type "/help" into the global input via keystrokes
    for c in "/help".chars() {
        events.push(AppEvent::Terminal(ratatui::crossterm::event::Event::Key(
            KeyEvent {
                code: KeyCode::Char(c),
                modifiers: KeyModifiers::NONE,
                kind: KeyEventKind::Press,
                state: KeyEventState::NONE,
            },
        )));
    }
    // Press Enter to submit
    events.push(AppEvent::Terminal(ratatui::crossterm::event::Event::Key(
        KeyEvent {
            code: KeyCode::Enter,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        },
    )));

    // More ticks to fill up to 100+
    while events.len() < 100 {
        events.push(AppEvent::Tick);
    }

    // Process all events.
    for ev in events {
        let _ = handle_event(&mut app, ev, &tx).await;
    }

    // Render and verify the frame actually painted content.
    let text = render_screen(&mut app, 80, 40);
    assert!(
        text.contains("No agent panels")
            || text.contains("Getting Started")
            || text.contains("Available commands"),
        "render after 100 events should paint a known screen: {text:?}"
    );

    // At least one state mutation occurred.
    assert!(
        app.sidebar_tick_counter != 0 || !app.system_messages.is_empty(),
        "state should have mutated: tick_counter={}, system_messages={}",
        app.sidebar_tick_counter,
        app.system_messages.len(),
    );
}

// ── New command handlers (security refactor) ─────────────────────────────────

#[tokio::test]
async fn handler_diff_no_project_reports() {
    let mut app = App::new();
    app.panels.push(AgentPanel::new("claude"));
    app.focused_panel = 0;
    let (tx, _rx) = mpsc::unbounded_channel();
    handle_command(&mut app, Command::Diff { stat: false }, &tx).await;
    assert!(
        app.status_message.is_some(),
        "/diff should report when no clone"
    );
}

#[tokio::test]
async fn handler_status_no_project_reports() {
    let mut app = App::new();
    app.panels.push(AgentPanel::new("claude"));
    app.focused_panel = 0;
    let (tx, _rx) = mpsc::unbounded_channel();
    handle_command(&mut app, Command::Status, &tx).await;
    assert!(
        app.status_message.is_some(),
        "/status should report when no clone"
    );
}

#[tokio::test]
async fn handler_mounts_lists_without_panic() {
    let mut app = App::new();
    app.panels.push(AgentPanel::new("claude"));
    app.focused_panel = 0;
    let (tx, _rx) = mpsc::unbounded_channel();
    handle_command(&mut app, Command::Mounts, &tx).await;
    assert!(
        !app.panels[0].chat_history.is_empty(),
        "/mounts should push a message"
    );
}

#[tokio::test]
async fn handler_logs_no_supervisor_reports() {
    let mut app = App::new();
    app.panels.push(AgentPanel::new("claude"));
    app.focused_panel = 0;
    let (tx, _rx) = mpsc::unbounded_channel();
    handle_command(&mut app, Command::Logs { count: Some(10) }, &tx).await;
    assert!(
        app.status_message.is_some(),
        "/logs should report with no sandbox"
    );
}

#[tokio::test]
async fn handler_exec_no_channel_reports() {
    let mut app = App::new();
    app.panels.push(AgentPanel::new("claude"));
    app.focused_panel = 0;
    let (tx, _rx) = mpsc::unbounded_channel();
    handle_command(
        &mut app,
        Command::Exec {
            args: vec!["echo".into(), "hi".into()],
        },
        &tx,
    )
    .await;
    assert!(
        app.status_message.is_some(),
        "/exec should report with no exec channel"
    );
}

#[tokio::test]
async fn handler_stop_no_supervisor_reports() {
    let mut app = App::new();
    app.panels.push(AgentPanel::new("claude"));
    app.focused_panel = 0;
    let (tx, _rx) = mpsc::unbounded_channel();
    handle_command(&mut app, Command::Stop { target: None }, &tx).await;
    assert!(
        app.status_message.is_some(),
        "/stop should report with no supervisor"
    );
}

/// When a multi-repo sandbox is ready, one line names each top-level file
/// left out of its clone with the real reason.
#[tokio::test]
async fn skipped_loose_files_are_named_with_their_reason() {
    use sandbox::{LooseSkipReason, SkippedLooseItem};
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Loading;
    let panel_id = panel.panel_id;
    app.panels.push(panel);
    app.focused_panel = 0;
    app.show_welcome = false;
    let skipped = |path: &str, reason| SkippedLooseItem {
        path: std::path::PathBuf::from(path),
        reason,
    };
    let pm = sandbox::ProjectMount {
        source_path: std::path::PathBuf::from("/src"),
        layout: sandbox::ProjectLayout::MultiRepo {
            repos: Vec::new(),
            loose_items: Vec::new(),
        },
        worktree_base: Some(std::path::PathBuf::from("/clones/x")),
        created_branches: Vec::new(),
        deferred_branch: None,
        skipped_loose: vec![
            skipped("big.bin", LooseSkipReason::TooLarge),
            skipped("link.txt", LooseSkipReason::Symlink),
            skipped("pipe", LooseSkipReason::NotRegular),
            skipped("late.iso", LooseSkipReason::OverTotal),
            skipped(
                "locked",
                LooseSkipReason::CopyFailed("Permission denied".into()),
            ),
        ],
    };
    handle_event(
        &mut app,
        AppEvent::SupervisorReady {
            panel_id,
            name: "loose-note".into(),
            short_id: "loose1".into(),
            project_mount: Some(pm),
            joined: false,
            exec_pty: None,
        },
        &tx,
    )
    .await;
    let note = app.system_messages.first().map(|m| m.content.clone());
    assert_eq!(
        note.as_deref(),
        Some(
            "Not copied into the sandbox: big.bin (over 50 MB), link.txt (a symlink), \
             pipe (not a regular file), late.iso (over the 200 MB total for top-level files), \
             locked (copy failed: Permission denied)"
        )
    );
}

#[tokio::test]
async fn nothing_skipped_says_nothing() {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Loading;
    let panel_id = panel.panel_id;
    app.panels.push(panel);
    handle_event(
        &mut app,
        AppEvent::SupervisorReady {
            panel_id,
            name: "loose-none".into(),
            short_id: "loose2".into(),
            project_mount: None,
            joined: false,
            exec_pty: None,
        },
        &tx,
    )
    .await;
    assert!(app.system_messages.is_empty());
}

/// `/restart` re-uses the sandbox's saved mounts: when its project clone was
/// removed it says so (recreate) instead of asking the runtime.
#[tokio::test]
async fn restart_with_a_removed_clone_says_to_recreate() {
    ensure_fake_running_supervisor();
    let root = nanosb_host::supervisor::sandboxes_root();
    let name = "restart-gone-clone";
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let clone = root.join("../.nanosandbox/clones/ffff/restart1");
    let mounts = serde_json::json!([{
        "tag": "ws", "host_path": clone.display().to_string(),
        "target": "/home/developer", "readonly": false
    }]);
    std::fs::write(
        dir.join("deploy.json"),
        serde_json::json!({"config_json": "{}", "extra_mounts_json": mounts.to_string()})
            .to_string(),
    )
    .unwrap();
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.set_supervisor(name.to_string());
    app.panels.push(panel);
    app.focused_panel = 0;
    let (tx, _rx) = mpsc::unbounded_channel();
    handle_command(
        &mut app,
        Command::Restart {
            target: None,
            discard_unsaved: false,
        },
        &tx,
    )
    .await;
    // It stays until Esc: what to do can take longer than a status line does.
    let shown = app.system_messages.last().unwrap().content.clone();
    assert!(app.system_message_ticks.is_none(), "{shown}");
    assert!(
        shown.contains("This sandbox's project clone was removed; recreate the sandbox."),
        "{shown}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `/restart` of a fork that v0.3.0 has running: it is not stopped, and the steps are
/// there to be read.
#[tokio::test]
async fn a_restart_that_an_older_run_can_not_do_says_what_to_do() {
    ensure_fake_running_supervisor();
    let root = nanosb_host::supervisor::sandboxes_root();
    let name = format!("old-fork-{}", std::process::id());
    let dir = root.join(&name);
    std::fs::create_dir_all(&dir).unwrap();
    let config = serde_json::json!({
        "name": "old-source", "vsock_socket": root.join("old-source").join("exec.sock"),
    });
    std::fs::write(dir.join("config.json"), config.to_string()).unwrap();
    let state = serde_json::json!({
        "sandbox_name": name, "state": "running", "pid": null, "exit_code": null,
        "started_at": "2026-01-01T00:00:00Z", "config_hash": "h",
        "supervisor_pid": std::process::id(),
    });
    std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.set_supervisor(name.clone());
    app.panels.push(panel);
    app.focused_panel = 0;
    let (tx, _rx) = mpsc::unbounded_channel();
    let restart = Command::Restart {
        target: None,
        discard_unsaved: false,
    };
    handle_command(&mut app, restart, &tx).await;
    let _ = std::fs::remove_dir_all(&dir);
    let shown = app.system_messages.last().unwrap().content.clone();
    assert!(app.system_message_ticks.is_none(), "{shown}");
    assert!(shown.contains("Nothing was stopped"), "{shown}");
    assert!(shown.contains(&format!("nanosb stop {name}")), "{shown}");
}

/// A session of another home goes on in a copy: that is said, with both places.
#[test]
fn a_session_that_goes_on_in_a_copy_says_so() {
    assert_eq!(super::run::in_a_copy_message(&[]), None);
    let said = super::run::in_a_copy_message(&[("/u/clones/a".into(), "/n/clones/a".into())]);
    let said = said.unwrap();
    for part in [
        "in a copy",
        "/u/clones/a",
        "now /n/clones/a",
        "originals stay",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
}

#[tokio::test]
async fn handler_restart_pause_resume_report_without_supervisor() {
    for command in [
        Command::Restart {
            target: None,
            discard_unsaved: false,
        },
        Command::Pause { target: None },
        Command::Resume { target: None },
    ] {
        let mut app = App::new();
        app.panels.push(AgentPanel::new("claude"));
        app.focused_panel = 0;
        let (tx, _rx) = mpsc::unbounded_channel();
        handle_command(&mut app, command, &tx).await;
        assert!(
            app.status_message.is_some(),
            "lifecycle command should report with no supervisor"
        );
    }
}

#[tokio::test]
async fn handler_restart_pause_resume_without_panel_reports() {
    for command in [
        Command::Restart {
            target: None,
            discard_unsaved: false,
        },
        Command::Pause { target: None },
        Command::Resume { target: None },
    ] {
        let mut app = App::new();
        let (tx, _rx) = mpsc::unbounded_channel();
        handle_command(&mut app, command, &tx).await;
        assert!(app.status_message.is_some());
    }
}

#[test]
fn format_help_lists_restart_pause_resume() {
    let help = commands::format_help();
    for command in ["/restart", "/pause", "/resume"] {
        assert!(help.contains(command), "help text missing {command}");
    }
}

#[tokio::test]
async fn handler_discard_no_project_reports() {
    let mut app = App::new();
    app.panels.push(AgentPanel::new("claude"));
    app.focused_panel = 0;
    let (tx, _rx) = mpsc::unbounded_channel();
    handle_command(&mut app, Command::Discard, &tx).await;
    assert!(
        app.status_message.is_some(),
        "/discard should report when no clone"
    );
}

#[tokio::test]
async fn handler_sync_dry_run_reports() {
    let mut app = App::new();
    app.panels.push(AgentPanel::new("claude"));
    app.focused_panel = 0;
    let (tx, _rx) = mpsc::unbounded_channel();
    handle_command(
        &mut app,
        Command::Sync {
            dry_run: true,
            action: None,
        },
        &tx,
    )
    .await;
    assert!(
        !app.panels[0].chat_history.is_empty(),
        "/sync --dry-run should push a message"
    );
}

/// `/sync now` on a multi-repo project fetches every sub-clone to its own
/// `refs/nanosb/<id>` (it used to fetch only one, from the base dir) and
/// reports per repo; one that cannot be fetched does not stop the others.
#[tokio::test]
async fn sync_now_fetches_every_sub_repo_and_reports_each() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    let git = |dir: &std::path::Path, args: &[&str]| -> String {
        let out = std::process::Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    for r in ["repo-a", "repo-b", "repo-c"] {
        let dir = project.join(r);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("README"), r).unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
    }
    let mut pm = sandbox::ProjectMount::detect(&project).unwrap();
    let base = pm
        .setup_in(
            &tmp.path().join("clones"),
            "tuisync1",
            &sandbox::BranchStrategy::Auto,
        )
        .unwrap();
    for r in ["repo-a", "repo-b"] {
        let clone = base.join(r);
        std::fs::write(clone.join("work.txt"), r).unwrap();
        git(&clone, &["add", "work.txt"]);
        git(&clone, &["commit", "-qm", "work"]);
    }
    // repo-c's clone lost its branch: its fetch fails.
    let c = base.join("repo-c");
    git(&c, &["checkout", "-q", "--detach"]);
    git(&c, &["branch", "-D", "nanosb/tuisync1"]);

    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.project_mount = Some(pm);
    app.panels.push(panel);
    app.focused_panel = 0;
    let (tx, _rx) = mpsc::unbounded_channel();
    handle_command(
        &mut app,
        Command::Sync {
            dry_run: false,
            action: Some("now".into()),
        },
        &tx,
    )
    .await;

    let last = &app.panels[0].chat_history.last().unwrap().content;
    let synced = "Synced to 'refs/nanosb/tuisync1'.";
    assert_eq!(
        last,
        &format!(
            "2 of 3 synced.\nrepo-a: {synced}\nrepo-b: {synced}\nrepo-c: Sync failed: its clone has no branch nanosb/tuisync1."
        )
    );
    for r in ["repo-a", "repo-b"] {
        assert_eq!(
            git(&project.join(r), &["rev-parse", "refs/nanosb/tuisync1"]),
            git(&base.join(r), &["rev-parse", "HEAD"])
        );
    }
}

#[tokio::test]
async fn handler_project_lists_or_reports() {
    let mut app = App::new();
    let (tx, _rx) = mpsc::unbounded_channel();
    // No target => list registered projects (system message) or a notice.
    handle_command(&mut app, Command::Project { target: None }, &tx).await;
    assert!(
        !app.system_messages.is_empty() || app.status_message.is_some(),
        "/project with no target should list or notice"
    );
}

#[tokio::test]
async fn handler_project_missing_path_reports() {
    let mut app = App::new();
    let (tx, _rx) = mpsc::unbounded_channel();
    handle_command(
        &mut app,
        Command::Project {
            target: Some("/nonexistent/xyz".into()),
        },
        &tx,
    )
    .await;
    assert!(
        app.status_message.is_some(),
        "/project <bad path> should report"
    );
}

// ── /diff + /discard against host-owned review state (no VM, no TTY) ────────

/// Build a source repo with a base commit plus an agent commit reachable via
/// `refs/nanosb/<id>`, and a clone of the source. Returns (source, clone, base).
fn make_review_fixture(
    root: &std::path::Path,
    id: &str,
) -> (std::path::PathBuf, std::path::PathBuf, String) {
    let git = |dir: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git spawn");
        assert!(
            out.status.success(),
            "git {:?}: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        out
    };
    let src = root.join("src");
    std::fs::create_dir_all(&src).unwrap();
    git(&src, &["init", "-q"]);
    git(&src, &["config", "user.email", "a@b.c"]);
    git(&src, &["config", "user.name", "t"]);
    std::fs::write(src.join("f.txt"), "one\n").unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-qm", "base"]);
    let base = String::from_utf8(git(&src, &["rev-parse", "HEAD"]).stdout)
        .unwrap()
        .trim()
        .to_string();

    std::fs::write(src.join("f.txt"), "two\n").unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-qm", "agent change"]);
    git(&src, &["update-ref", &format!("refs/nanosb/{id}"), "HEAD"]);
    git(&src, &["reset", "--hard", &base]);

    let clone = root.join("clone");
    git(
        root,
        &[
            "clone",
            "-q",
            src.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    (src, clone, base)
}

fn panel_with_review(
    src: &std::path::Path,
    clone: &std::path::Path,
    id: &str,
    base: &str,
) -> AgentPanel {
    let mut panel = AgentPanel::new("claude");
    panel.sandbox_id_short = id.to_string();
    panel.base_commit = Some(base.to_string());
    panel.project_mount = Some(sandbox::ProjectMount {
        source_path: src.to_path_buf(),
        layout: sandbox::ProjectLayout::SingleRepo {
            repo_path: src.to_path_buf(),
            current_branch: "main".to_string(),
        },
        worktree_base: Some(clone.to_path_buf()),
        created_branches: vec![(src.to_path_buf(), format!("nanosb/{id}"))],
        deferred_branch: None,
        skipped_loose: Vec::new(),
    });
    panel
}

/// The sidebar's file lists are read off the event loop, one look at a time,
/// for the panel that is focused then; and they say why there are none.
#[tokio::test]
async fn sidebar_files_are_looked_at_one_at_a_time_in_the_background() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, clone, base) = make_review_fixture(tmp.path(), "sbx");
    std::fs::write(clone.join("dirty.txt"), "d").unwrap();
    let mut app = App::new();
    let (tx, mut rx) = mpsc::unbounded_channel::<AppEvent>();
    app.push_panel(panel_with_review(&src, &clone, "sbx", &base));
    app.push_panel(AgentPanel::new("claude"));
    app.focused_panel = 1;
    app.show_sandbox_sidebar = true;
    let files = |rx: &mut mpsc::UnboundedReceiver<AppEvent>| {
        let mut n = Vec::new();
        while let Ok(e) = rx.try_recv() {
            if matches!(e, AppEvent::SidebarFilesUpdated { .. }) {
                n.push(e);
            }
        }
        n
    };

    // A look runs: the focus change waits for it, however many ticks pass.
    let running = app.files_look.begin().unwrap();
    app.focus_next();
    assert_eq!(app.focused_panel, 0);
    assert!(app.sidebar_modified_files.is_empty(), "not read by itself");
    for _ in 0..20 {
        handle_event(&mut app, AppEvent::Tick, &tx).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(files(&mut rx).is_empty());
    drop(running);
    handle_event(&mut app, AppEvent::Tick, &tx).await;
    let event = loop {
        let e = rx.recv().await.unwrap();
        if matches!(e, AppEvent::SidebarFilesUpdated { .. }) {
            break e;
        }
    };
    handle_event(&mut app, event, &tx).await;
    assert!(app
        .sidebar_modified_files
        .iter()
        .any(|f| f.ends_with("dirty.txt")));
    assert!(!app.sidebar_files_due);

    // The answer for a panel that is not focused any more is dropped.
    let first = app.panels[0].panel_id;
    app.focus_next();
    assert!(app.sidebar_modified_files.is_empty());
    let late = Ok((vec!["?? late".to_string()], Vec::new()));
    app.show_files(first, late);
    assert!(app.sidebar_modified_files.is_empty());

    // Why git was stopped stays in the place of the list.
    app.focus_next();
    let why = "git: it took too long; it is looked at again in 5 min".to_string();
    app.show_files(first, Err(why));
    let text = render_screen(&mut app, 160, 40);
    assert!(text.contains("Files not read:"), "{text}");
    assert!(text.contains("again in 5 min"), "{text}");
}

/// A pass for new commits does not start while the last one runs.
#[tokio::test]
async fn commit_passes_do_not_pile_up() {
    let mut app = App::new();
    let (tx, mut rx) = mpsc::unbounded_channel::<AppEvent>();
    let running = app.commits_look.begin().unwrap();
    for _ in 0..40 {
        handle_event(&mut app, AppEvent::Tick, &tx).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    while let Ok(e) = rx.try_recv() {
        assert!(!matches!(e, AppEvent::CommitSyncResult(_)));
    }
    drop(running);
    for _ in 0..8 {
        handle_event(&mut app, AppEvent::Tick, &tx).await;
    }
    loop {
        if matches!(rx.recv().await.unwrap(), AppEvent::CommitSyncResult(_)) {
            break;
        }
    }
}

#[tokio::test]
async fn handler_diff_reads_host_owned_review_ref() {
    let tmp = tempfile::tempdir().unwrap();
    let id = "sbx";
    let (src, clone, base) = make_review_fixture(tmp.path(), id);
    let mut app = App::new();
    let (tx, mut rx) = mpsc::unbounded_channel::<AppEvent>();
    app.panels.push(panel_with_review(&src, &clone, id, &base));
    app.focused_panel = 0;

    handle_command(&mut app, Command::Diff { stat: false }, &tx).await;
    // Off the event loop: its answer comes as an event.
    let text = rx.recv().await.unwrap();
    assert!(matches!(text, AppEvent::PanelText { .. }));
    handle_event(&mut app, text, &tx).await;

    let msg = app.panels[0]
        .chat_history
        .last()
        .map(|m| m.content.clone())
        .unwrap_or_default();
    assert!(
        msg.contains("f.txt"),
        "expected the host-owned review diff to list f.txt, got: {msg:?}"
    );
}

#[tokio::test]
async fn handler_discard_falls_back_to_host_reset() {
    let tmp = tempfile::tempdir().unwrap();
    let id = "sbx";
    let (src, clone, base) = make_review_fixture(tmp.path(), id);
    std::fs::write(clone.join("f.txt"), "dirty\n").unwrap();

    let mut app = App::new();
    let (tx, mut rx) = mpsc::unbounded_channel::<AppEvent>();
    app.panels.push(panel_with_review(&src, &clone, id, &base));
    app.focused_panel = 0;

    handle_command(&mut app, Command::Discard, &tx).await;
    // Beside the event loop, which it can take long for: its answer is an event.
    assert!(app.panels[0].chat_history.is_empty() && app.status_message.is_none());
    let text = rx.recv().await.unwrap();
    assert!(matches!(text, AppEvent::PanelText { .. }));
    handle_event(&mut app, text, &tx).await;

    let msg = app.panels[0]
        .chat_history
        .last()
        .map(|m| m.content.clone())
        .unwrap_or_default()
        .to_lowercase();
    assert!(
        msg.contains("discard") || msg.contains("reset"),
        "unexpected /discard message: {msg:?}, status: {:?}",
        app.status_message
    );
    let status = std::process::Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(&clone)
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&status.stdout).trim().is_empty(),
        "clone working tree should be clean after /discard"
    );
}

/// One in the guest of a sandbox that goes on (its panel was closed) holds nobody up.
#[tokio::test]
async fn leaving_does_not_wait_for_ever_for_a_guest() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let mut app = App::new();
    let (_tx, mut rx) = mpsc::unbounded_channel::<AppEvent>();
    let hangs = std::sync::Arc::new(AtomicBool::new(true));
    let on = hangs.clone();
    let task = tokio::task::spawn_blocking(move || {
        while on.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Err("cut off".to_string())
    });
    app.discards.push(super::app::Discard {
        panel_id: None,
        stop: Default::default(),
        by_host: Default::default(),
        task,
    });
    let leaves = shut_down(&mut app, &mut rx, None);
    let left = tokio::time::timeout(std::time::Duration::from_secs(20), leaves).await;
    hangs.store(false, Ordering::SeqCst);
    assert!(left.is_ok() && app.discards.len() == 1);
}

/// Who leaves waits for a `/discard` that was begun: a reset that is cut short leaves
/// half of the files. One that has not begun gives up, and changes nothing.
#[tokio::test]
async fn leaving_does_not_cut_a_discard_short() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::new();
    let (tx, mut rx) = mpsc::unbounded_channel::<AppEvent>();
    let done = tmp.path().join("done");
    let (stop, at) = (std::sync::Arc::new(AtomicBool::new(false)), done.clone());
    let asked = stop.clone();
    let by_host = std::sync::Arc::new(AtomicBool::new(true));
    let task = tokio::task::spawn_blocking(move || {
        while !asked.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        // Longer than one in a guest is waited for.
        std::thread::sleep(Duration::from_millis(1500));
        std::fs::write(at, "").unwrap();
        Ok("reset".to_string())
    });
    app.discards.push(super::app::Discard {
        panel_id: None,
        stop,
        by_host,
        task,
    });

    // This one waits for a save of the clone, so nothing of it was begun.
    let (src, clone, base) = make_review_fixture(tmp.path(), "sbx");
    std::fs::write(clone.join("f.txt"), "dirty\n").unwrap();
    let marker = clone.with_file_name(format!(
        ".saving-{}",
        clone.file_name().unwrap().to_string_lossy()
    ));
    let saves = nanosb_platform::sys::try_lock_exclusive(&marker).unwrap();
    assert!(saves.is_some());
    app.panels
        .push(panel_with_review(&src, &clone, "sbx", &base));
    app.focused_panel = 0;
    handle_command(&mut app, Command::Discard, &tx).await;
    assert_eq!(app.discards.len(), 2);
    // (Its clone is not what leaving is asked to save here.)
    app.panels.clear();

    shut_down(&mut app, &mut rx, None).await;
    assert!(done.exists() && app.discards.is_empty());
    let said = rx.recv().await.unwrap();
    let AppEvent::PanelText { text: Err(why), .. } = said else {
        panic!("it was reset");
    };
    assert!(why.contains("given up"), "{why}");
    assert_eq!(
        std::fs::read_to_string(clone.join("f.txt")).unwrap(),
        "dirty\n"
    );
    drop(saves);
}

/// `/kill` counts as leaving for the `/discard` of its own panel, as `/quit` does: what
/// the guest did not finish, the host does before the kill saves the clone.
#[tokio::test]
async fn a_kill_tells_the_discard_of_its_panel() {
    use std::sync::atomic::Ordering;
    let mut app = App::new();
    let (tx, _rx) = mpsc::unbounded_channel::<AppEvent>();
    for (panel_id, name) in [(1, "claude"), (2, "next")] {
        let mut panel = AgentPanel::new(name);
        panel.panel_id = panel_id;
        app.panels.push(panel);
        app.discards.push(super::app::Discard {
            panel_id: Some(panel_id),
            stop: Default::default(),
            by_host: Default::default(),
            task: tokio::spawn(std::future::pending()),
        });
    }
    app.focused_panel = 0;
    let kill = Command::Kill {
        panel: None,
        keep_clone: false,
    };
    handle_command(&mut app, kill, &tx).await;
    let told = |i: usize| app.discards[i].stop.load(Ordering::SeqCst);
    assert_eq!((told(0), told(1)), (true, false));
}

#[test]
fn docker_variant_images_detect_their_agent() {
    for (img, agent) in [
        (
            "ghcr.io/nanosandboxai/nanosandbox/claude-docker:latest",
            "claude",
        ),
        ("oh-my-codex-docker:latest", "oh-my-codex"),
        ("localhost:5050/codex-docker", "codex"),
        ("goose-docker:1.2", "goose"),
        ("cursor-docker:latest", "cursor"),
        ("nanosb-codex-docker:latest", "codex"),
    ] {
        assert_eq!(
            detect_agent_type_from_image(img).as_deref(),
            Some(agent),
            "{img}"
        );
    }
    // The suffix is only stripped as a variant marker, not matched loosely.
    assert_eq!(detect_agent_type_from_image("unknown-docker"), None);
}

// ── Stable panel_id routing (sandbox-mixing regression) ──────────────────────

#[tokio::test]
async fn event_routes_to_surviving_panel_after_middle_removal() {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new();
    // Three panels get stable ids 1, 2, 3.
    app.push_panel(AgentPanel::new("claude"));
    app.push_panel(AgentPanel::new("codex"));
    app.push_panel(AgentPanel::new("opencode"));
    assert_eq!(app.panels.len(), 3);

    // Remove the middle panel (id 2). Later panels shift down one index.
    app.panels.remove(1);
    assert_eq!(app.panels.len(), 2);
    assert_eq!(app.panels[0].panel_id, 1);
    assert_eq!(app.panels[1].panel_id, 3);

    // Deliver an event for the surviving panel id 3 (now at index 1).
    handle_event(
        &mut app,
        AppEvent::SandboxFailed {
            panel_id: 3,
            error: "boom".to_string(),
        },
        &tx,
    )
    .await;

    // It must land on the panel with id 3 (index 1), not the shifted one.
    assert_eq!(app.panels[1].loading_error.as_deref(), Some("boom"));
    assert_eq!(app.panels[0].loading_error, None);
}

#[tokio::test]
async fn event_for_removed_panel_id_is_dropped() {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new();
    app.push_panel(AgentPanel::new("claude"));
    app.push_panel(AgentPanel::new("codex"));
    app.push_panel(AgentPanel::new("opencode"));

    // Remove the middle panel (id 2).
    app.panels.remove(1);
    assert_eq!(app.panels.len(), 2);

    // Deliver an event for the removed panel's id (2). It must be dropped
    // without affecting any surviving panel.
    handle_event(
        &mut app,
        AppEvent::SandboxFailed {
            panel_id: 2,
            error: "boom".to_string(),
        },
        &tx,
    )
    .await;

    assert!(
        app.panels.iter().all(|p| p.loading_error.is_none()),
        "event for a removed panel id must not affect any surviving panel"
    );
}

#[tokio::test]
async fn terminal_data_routes_to_surviving_panel_after_middle_removal() {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new();
    app.push_panel(AgentPanel::new("claude"));
    app.push_panel(AgentPanel::new("codex"));
    app.push_panel(AgentPanel::new("opencode"));

    // Give each panel a terminal so TerminalData is processed.
    for p in app.panels.iter_mut() {
        p.mode = PanelMode::Terminal;
        p.terminal = Some(PanelTerminal::new(80, 24));
    }

    // Remove the middle panel (id 2).
    app.panels.remove(1);
    assert_eq!(app.panels.len(), 2);

    // Send data to the surviving panel id 3 (now at index 1).
    handle_event(
        &mut app,
        AppEvent::TerminalData {
            panel_id: 3,
            data: b"hello".to_vec(),
        },
        &tx,
    )
    .await;

    // The panel with id 3 must have received the data.
    let screen1 = app.panels[1].terminal.as_ref().unwrap().screen();
    assert!(
        screen1.contents_between(0, 0, 1, 5).contains("hello"),
        "panel id 3 should receive its own terminal data"
    );
    // The panel with id 1 must NOT have received it.
    let screen0 = app.panels[0].terminal.as_ref().unwrap().screen();
    assert!(
        !screen0.contents_between(0, 0, 1, 5).contains("hello"),
        "panel id 1 must not receive another panel's terminal data"
    );
}

// ── Transient console read errors (retry, don't kill) ────────────────────────

/// The records of the stand-in for a sandbox in `dir`, in the home the tests share,
/// before its state says that it runs: it works in no clone. One that does not say counts
/// for every clone, also for another test's.
fn write_no_clone(dir: &std::path::Path) {
    std::fs::write(dir.join("config.json"), r#"{"mounts":[]}"#).unwrap();
}

/// Create (once per process) a fake "running" supervisor state under a temp
/// `NANOSB_HOME` so `SupervisorClient::is_running()` reports true for the
/// sandbox name `sbox-1` without a real VM. Kept for the process lifetime so
/// tests can run in parallel without racing on the env var.
pub(crate) fn ensure_fake_running_supervisor() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let home =
            std::env::temp_dir().join(format!("nanosb-tui-reconnect-{}", std::process::id()));
        let sbox = home.join("sandboxes").join("sbox-1");
        let _ = std::fs::create_dir_all(&sbox);
        let state = serde_json::json!({
            "sandbox_name": "sbox-1",
            "state": "running",
            "pid": null,
            "exit_code": null,
            "started_at": "0",
            "config_hash": "",
            "supervisor_pid": std::process::id() as i32,
        });
        // (As every sandbox that runs has: what it works in is known.)
        let _ = std::fs::write(sbox.join("config.json"), "{}");
        // (A disk of its own, as this version gives it.)
        let _ = std::fs::write(sbox.join("rw.ext4"), "");
        let _ = std::fs::write(sbox.join("state.json"), state.to_string());
        let _ = std::fs::write(sbox.join("config.json"), r#"{"mounts":[]}"#);
        std::env::set_var("NANOSB_HOME", home);
    });
}

/// A sandbox that stopped before its `/restart` came gets what its panel has, and what
/// it had but nobody has is named, with the command that takes it.
#[test]
fn a_restart_of_one_that_stopped_has_its_environment() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("web");
    std::fs::create_dir(&dir).unwrap();
    let origin = nanosb_host::deploy::Origin::given(r#"{"NSB_T_KEY":"","NSB_T_OTHER":""}"#);
    std::fs::write(dir.join("origin.json"), origin.to_json()).unwrap();
    let vars = |vars: &[(&str, &str)]| -> std::collections::HashMap<String, String> {
        let owned = vars.iter().map(|(k, v)| (k.to_string(), v.to_string()));
        owned.collect()
    };
    let restart = |panel: &[(&str, &str)]| super::run::restart_env(&dir, "web", &vars(panel));
    let all = [("NSB_T_KEY", "k"), ("NSB_T_OTHER", "o")];
    let more = [all[0], all[1], ("NSB_T_LATER", "x")];
    assert_eq!(restart(&more), Ok(Some(vars(&all))));
    let why = restart(&all[..1]).unwrap_err();
    assert!(why.contains("no value for NSB_T_OTHER"), "{why}");
    assert!(why.contains("nanosb restart -e NAME=VALUE web"), "{why}");
}

/// `/gc` scans `$NANOSB_HOME/sandboxes` and checks each supervisor's
/// liveness in that same directory: the running fixture (`sbox-1`, see
/// [`ensure_fake_running_supervisor`]) is kept, a stopped one is removed
/// only by the real run, one without `state.json` is never removed
/// (fail-safe liveness), and `$HOME/.nanosandbox` is never scanned.
#[tokio::test]
async fn gc_scans_and_checks_liveness_under_nanosb_home() {
    // It removes any stopped sandbox of the home the tests share.
    let _env = crate::deploy::SPAWN_ENV.lock().await;
    ensure_fake_running_supervisor();
    let root = nanosb_host::supervisor::nanosb_home();
    let home = std::env::var("HOME").unwrap_or_default();
    assert_ne!(
        root,
        std::path::Path::new(&home).join(".nanosandbox"),
        "the fixture root differs from HOME's"
    );
    let running = root.join("sandboxes").join("sbox-1");
    let stopped = root.join("sandboxes").join("gc-stopped-fixture");
    std::fs::create_dir_all(&stopped).unwrap();
    std::fs::write(
        stopped.join("state.json"),
        serde_json::json!({
            "sandbox_name": "gc-stopped-fixture",
            "state": "stopped",
            "pid": null,
            "exit_code": 0,
            "started_at": "0",
            "config_hash": "",
            "supervisor_pid": null,
        })
        .to_string(),
    )
    .unwrap();

    // Fail-safe liveness: no state.json (a supervisor still starting) is no
    // evidence it stopped, so even the real run keeps it.
    let unproven = root.join("sandboxes").join("gc-no-state-fixture");
    std::fs::create_dir_all(&unproven).unwrap();

    let scan = nanosb_host::disk::gc_scan(&root);
    assert!(scan.dead_dirs.contains(&stopped), "{scan:?}");
    assert!(!scan.dead_dirs.contains(&running), "{scan:?}");
    assert!(!scan.dead_dirs.contains(&unproven), "{scan:?}");

    let mut app = App::new();
    app.panels.push(AgentPanel::new("claude"));
    app.focused_panel = 0;
    let (tx, _rx) = mpsc::unbounded_channel();
    handle_command(&mut app, Command::Gc { dry_run: true }, &tx).await;
    assert!(stopped.is_dir(), "a dry run removes nothing");
    handle_command(&mut app, Command::Gc { dry_run: false }, &tx).await;
    assert!(!stopped.exists(), "the stopped sandbox dir is reclaimed");
    assert!(running.is_dir(), "the running sandbox dir is kept");
    assert!(unproven.is_dir(), "a dir without state.json is kept");
    let last = app.panels[0].chat_history.last().unwrap();
    assert!(
        last.content.contains("dead supervisor dir(s) removed"),
        "{}",
        last.content
    );
}

/// `/gc` counts what it removed, and names what it could not.
#[cfg(unix)]
#[tokio::test]
async fn gc_says_what_it_could_not_remove() {
    use std::os::unix::fs::PermissionsExt;
    let _env = crate::deploy::SPAWN_ENV.lock().await;
    ensure_fake_running_supervisor();
    let dir = nanosb_host::supervisor::sandboxes_root().join("gc-stuck-fixture");
    let stuck = dir.join("stuck");
    std::fs::create_dir_all(&stuck).unwrap();
    std::fs::write(stuck.join("file"), "").unwrap();
    let state = r#"{"sandbox_name":"s","state":"stopped","pid":null,"exit_code":0,"started_at":"0","config_hash":""}"#;
    std::fs::write(dir.join("state.json"), state).unwrap();
    let mode = |m| std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o500);
    let mut app = App::new();
    app.panels.push(AgentPanel::new("claude"));
    let (tx, _rx) = mpsc::unbounded_channel();
    handle_command(&mut app, Command::Gc { dry_run: false }, &tx).await;
    mode(0o700);
    // root ignores the permissions: nothing to see there.
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
        let said = &app.panels[0].chat_history.last().unwrap().content;
        assert!(said.contains("gc-stuck-fixture"), "{said}");
    }
}

#[tokio::test]
async fn console_read_error_keeps_panel_and_reconnects() {
    ensure_fake_running_supervisor();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.set_supervisor("sbox-1".into());
    panel.mode = PanelMode::Terminal;
    panel.terminal = Some(PanelTerminal::new(80, 24));
    app.push_panel(panel);
    let panel_id = app.panels[0].panel_id;

    handle_event(
        &mut app,
        AppEvent::ConsoleReadError {
            panel_id,
            error: "read: connection reset".into(),
        },
        &tx,
    )
    .await;

    assert_eq!(
        app.panels.len(),
        1,
        "a transient read error must not remove the panel"
    );
    assert!(
        app.panels[0].reconnecting,
        "panel should be marked as reconnecting after a transient read error"
    );
    assert_eq!(
        app.panels[0].reconnect_attempts, 1,
        "the first transient read error counts one reconnect attempt"
    );
    assert_eq!(
        app.panels[0].mode,
        PanelMode::Terminal,
        "panel stays in terminal mode while reconnecting"
    );
}

#[tokio::test]
async fn terminal_disconnected_keeps_panel_with_reason_when_supervisor_dead() {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.set_supervisor("sbox-dead".into());
    panel.mode = PanelMode::Terminal;
    app.push_panel(panel);
    let panel_id = app.panels[0].panel_id;

    handle_event(
        &mut app,
        AppEvent::TerminalDisconnected {
            panel_id,
            error: Some("agent exited with code 1".into()),
        },
        &tx,
    )
    .await;

    assert_eq!(
        app.panels.len(),
        1,
        "a dead sandbox must keep the panel so the failure stays visible"
    );
    let exited = app.panels[0].exited.as_deref().unwrap_or("");
    assert!(
        exited.contains("agent exited with code 1"),
        "the exit reason must be recorded on the panel, got {exited:?}"
    );
}

#[tokio::test]
async fn agent_exit_keeps_frozen_screen_and_records_reason() {
    ensure_fake_running_supervisor();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Terminal;
    let mut term = PanelTerminal::new(40, 12);
    term.process_bytes(b"Error: OPENAI_API_KEY is not set\r\n");
    panel.terminal = Some(term);
    panel.set_supervisor("sbox-1".into());
    app.push_panel(panel);
    let panel_id = app.panels[0].panel_id;

    handle_event(
        &mut app,
        AppEvent::TerminalDisconnected {
            panel_id,
            error: Some("agent exited with code 1".into()),
        },
        &tx,
    )
    .await;

    assert_eq!(app.panels.len(), 1, "panel must be kept");
    assert!(
        app.panels[0].terminal.is_some(),
        "the frozen terminal screen must be retained so the error stays visible"
    );
    assert_eq!(
        app.panels[0].exited.as_deref(),
        Some("agent exited with code 1"),
        "the exit reason must be recorded"
    );

    let text = render_screen(&mut app, 80, 40);
    assert!(
        text.contains("OPENAI_API_KEY"),
        "the agent's real error output must render in the panel, got: {text:?}"
    );
    assert!(
        text.contains("agent exited with code 1"),
        "the exit reason banner must render, got: {text:?}"
    );
}

#[tokio::test]
async fn terminal_disconnected_keeps_panel_when_supervisor_alive() {
    ensure_fake_running_supervisor();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new();
    let mut panel = AgentPanel::new("goose");
    panel.set_supervisor("sbox-1".into());
    panel.mode = PanelMode::Terminal;
    app.push_panel(panel);
    let panel_id = app.panels[0].panel_id;

    handle_event(
        &mut app,
        AppEvent::TerminalDisconnected {
            panel_id,
            error: None,
        },
        &tx,
    )
    .await;

    assert_eq!(
        app.panels.len(),
        1,
        "a clean agent exit on a healthy supervisor must keep the sandbox panel"
    );
    assert_eq!(app.panels[0].mode, PanelMode::Loading);
    assert!(
        app.panels[0].loading_error.is_some(),
        "the panel should surface the agent exit reason"
    );
}

#[tokio::test]
async fn console_read_error_exhausted_attempts_closes_panel() {
    ensure_fake_running_supervisor();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.set_supervisor("sbox-1".into());
    panel.mode = PanelMode::Terminal;
    app.push_panel(panel);
    let panel_id = app.panels[0].panel_id;

    // Even a healthy sandbox only gets a bounded retry budget.
    for _ in 0..super::run::MAX_RECONNECT_ATTEMPTS {
        handle_event(
            &mut app,
            AppEvent::ConsoleReadError {
                panel_id,
                error: "read: connection reset".into(),
            },
            &tx,
        )
        .await;
    }
    assert_eq!(
        app.panels.len(),
        1,
        "retries within the budget must keep the panel"
    );

    // One more transient read error exhausts the budget and closes the panel.
    handle_event(
        &mut app,
        AppEvent::ConsoleReadError {
            panel_id,
            error: "read: connection reset".into(),
        },
        &tx,
    )
    .await;

    assert!(
        app.panels.is_empty(),
        "exhausted reconnect attempts must close the panel"
    );
}

#[test]
fn frame_zoomed_still_shows_tabs() {
    let mut app = App::new();
    for name in &["alpha-panel", "beta-panel"] {
        let mut panel = AgentPanel::new(name);
        panel.mode = PanelMode::Loading;
        app.panels.push(panel);
    }
    app.focused_panel = 1;
    app.show_welcome = false;
    app.zoomed = true;

    let text = render_screen(&mut app, 100, 30);
    assert!(
        text.contains("alpha-panel"),
        "zoom must keep the tab strip (alpha-panel), got: {text:?}"
    );
    assert!(
        text.contains("beta-panel"),
        "zoom must keep the tab strip (beta-panel), got: {text:?}"
    );
}

#[test]
fn frame_panel_card_has_no_title_duplicate() {
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Terminal;
    let mut term = PanelTerminal::new(40, 12);
    term.process_bytes(b"hello-body");
    panel.terminal = Some(term);
    app.panels.push(panel);
    app.focused_panel = 0;
    app.show_welcome = false;
    app.show_sandbox_sidebar = false;

    let text = render_screen(&mut app, 80, 40);
    assert_eq!(
        text.matches("Claude Code").count(),
        1,
        "the agent name must appear once (in the tab strip), not on the panel card border, got: {text:?}"
    );
}

/// A prompt is cut at a character, wherever its 300th byte is.
#[tokio::test]
async fn agent_show_cuts_a_prompt_between_characters() {
    let dir = tempfile::TempDir::new().unwrap();
    let index = r#"{"version": "1.0", "skills": [], "agents": [
        {"name": "a", "description": "", "tags": [], "path": "a.yaml"}
    ]}"#;
    std::fs::write(dir.path().join("index.json"), index).unwrap();
    for before in ["", "x", "xx"] {
        let prompt = format!("{before}{}", "\u{4e16}".repeat(150));
        let agent = format!("metadata:\n  name: a\nspec:\n  prompt: \"{prompt}\"\n");
        std::fs::write(dir.path().join("a.yaml"), agent).unwrap();
        let mut app = App::new();
        app.registry = Some(sandbox::AgentsRegistryClient::from_path(dir.path()).unwrap());
        let (tx, _rx) = mpsc::unbounded_channel();
        let show = Command::AgentInfo { name: "a".into() };
        handle_command(&mut app, show, &tx).await;
        let said = &app.system_messages[0].content;
        assert!(
            said.contains("\u{4e16}...") && !said.contains(&prompt),
            "{said}"
        );
    }
}

/// What a start says, its error and a headless task are cut to a panel's width, not to
/// a number of bytes.
#[test]
fn long_wide_texts_are_cut_between_characters() {
    let wide = "\u{4e16}\u{754c}".repeat(60);
    for before in ["", "x", "xx"] {
        let text = format!("{before}{wide}");
        let mut app = App::new();
        let mut loading = AgentPanel::new("claude");
        loading.mode = PanelMode::Loading;
        loading.loading_message = Some(text.clone());
        loading.loading_error = Some(text.clone());
        app.push_panel(loading);
        let shown = render_screen(&mut app, 80, 40);
        assert!(shown.matches("...").count() >= 2, "{shown}");

        let mut app = App::new();
        let mut headless = AgentPanel::new("claude");
        headless.mode = PanelMode::Headless;
        headless.headless_state = Some(super::app::HeadlessState::new(&text));
        app.push_panel(headless);
        assert!(render_screen(&mut app, 80, 40).contains("..."));
    }
}

#[test]
fn resolve_agent_configs_errors_on_unknown_skill_with_registry() {
    let dir = tempfile::TempDir::new().unwrap();
    let base = dir.path();
    std::fs::write(
        base.join("index.json"),
        r#"{
            "version": "1.0",
            "agents": [],
            "skills": [
                { "name": "tdd", "description": "TDD", "tags": [], "path": "skills/tdd.md" }
            ]
        }"#,
    )
    .unwrap();
    std::fs::create_dir_all(base.join("skills")).unwrap();
    std::fs::write(
        base.join("skills/tdd.md"),
        "---\nname: tdd\ndescription: TDD\nversion: \"1.0\"\ntags: []\n---\n\n# TDD\n",
    )
    .unwrap();

    let registry = sandbox::AgentsRegistryClient::from_path(base).unwrap();
    let config = sandbox::AgentSandboxConfig {
        agent: None,
        skills: vec!["definitely-not-a-skill".to_string()],
        ..Default::default()
    };

    let result = resolve_agent_configs(Some(&registry), vec![("s".to_string(), config)]);
    assert!(result.is_err());
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("definitely-not-a-skill"));
}

// ── Supervisor spawn path (shared nanosb_host::agent create path) ────────────

/// The TUI's spawn flow runs on the shared `nanosb_host::agent` pieces; a
/// project-mount failure must still emit "Planning deploy..." first, then the
/// unchanged `SandboxFailed` text, and never reach the supervisor spawn.
#[tokio::test]
async fn spawn_supervisor_panel_reports_project_mount_failure() {
    ensure_fake_running_supervisor();
    let missing =
        std::env::temp_dir().join(format!("nanosb-tui-missing-project-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&missing);
    let mut config = sandbox::AgentSandboxConfig::default();
    config.sandbox.name = "tui-project-mount-fail".to_string();
    config.sandbox.image = "claude".to_string();
    config.agent_type = Some(sandbox::AgentType::Claude);
    config.sandbox.project = Some(runtime::config::ProjectConfig {
        path: missing,
        branch: None,
        mount_point: sandbox::deploy::GUEST_HOME.to_string(),
        auto_sync: false,
    });

    let (tx, mut rx) = mpsc::unbounded_channel();
    let (_cancel, cancelled) = tokio::sync::watch::channel(false);
    spawn_supervisor_panel(config, 7, &tx, cancelled, None).await;
    drop(tx);

    let mut events = Vec::new();
    while let Some(ev) = rx.recv().await {
        events.push(ev);
    }
    assert_eq!(events.len(), 2, "expected Creating + Failed only");
    match &events[0] {
        AppEvent::SandboxCreating { panel_id, message } => {
            assert_eq!(*panel_id, 7);
            assert_eq!(message, "Planning deploy...");
        }
        _ => panic!("first event must be SandboxCreating"),
    }
    match &events[1] {
        AppEvent::SandboxFailed { panel_id, error } => {
            assert_eq!(*panel_id, 7);
            assert!(
                error.starts_with("Failed to set up project mount: Failed to create sandbox: "),
                "unexpected error text: {error}"
            );
        }
        _ => panic!("second event must be SandboxFailed"),
    }
}

/// A panel whose start still waits for the last run to end can be given up: at
/// once, with nothing started, and no message of a failure.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_that_waits_can_be_given_up() {
    ensure_fake_running_supervisor();
    let name = "tui-ending-run";
    let dir = nanosb_host::supervisor::sandbox_dir(name);
    std::fs::create_dir_all(&dir).unwrap();
    // This process stands for its supervisor.
    let state = serde_json::json!({
        "sandbox_name": name, "state": "running", "ending": true, "pid": null,
        "exit_code": null, "started_at": "t", "config_hash": "h",
        "supervisor_pid": std::process::id(),
    });
    // (Other tests ask what every sandbox works in.)
    std::fs::write(dir.join("config.json"), r#"{"mounts":[]}"#).unwrap();
    std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
    let config = sandbox::AgentSandboxConfig::builder()
        .name(name)
        .image("alpine:latest")
        .build();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (cancel, cancelled) = tokio::sync::watch::channel(false);
    let start =
        tokio::spawn(async move { spawn_supervisor_panel(config, 7, &tx, cancelled, None).await });
    let mut said = String::new();
    while !said.contains("Waiting for the last run") {
        match rx.recv().await {
            Some(AppEvent::SandboxCreating { message, .. }) => said = message,
            _ => panic!("it did not wait: {said}"),
        }
    }
    cancel.send(true).unwrap();
    let ended = tokio::time::timeout(std::time::Duration::from_secs(2), start).await;
    std::fs::remove_dir_all(&dir).unwrap();
    let ended = ended.expect("it waits on").unwrap();
    assert!(matches!(ended, super::app::StartEnd::Undone));
    assert!(rx.recv().await.is_none());
}

/// A name that is a path (`/add --name`) is refused with the rule for names.
#[tokio::test]
async fn a_panel_whose_name_is_no_name_is_not_started() {
    ensure_fake_running_supervisor();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let config = sandbox::AgentSandboxConfig::builder()
        .name("../x")
        .image("alpine:latest")
        .build();
    let (_stop, stopped) = tokio::sync::watch::channel(false);
    spawn_supervisor_panel(config, 7, &tx, stopped, None).await;
    drop(tx);
    let mut failed = None;
    while let Some(event) = rx.recv().await {
        if let AppEvent::SandboxFailed { error, .. } = event {
            failed = Some(error);
        }
    }
    let error = failed.expect("it is refused");
    assert!(error.contains("is not a sandbox name"), "{error}");
}

/// `/stop`, then `/restart`: the panel starts the sandbox again, and the state
/// its last run left says nothing about this start.
#[cfg(unix)]
#[tokio::test]
async fn a_restart_after_a_stop_does_not_fail_on_the_last_runs_state() {
    use std::os::unix::fs::PermissionsExt;
    let _env = crate::deploy::SPAWN_ENV.lock().await;
    ensure_fake_running_supervisor();
    let name = format!("restart-{}", std::process::id());
    let dir = nanosb_host::supervisor::sandboxes_root().join(&name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("state.json"),
        r#"{"sandbox_name":"b","state":"stopped","pid":null,"exit_code":0,"started_at":"old","config_hash":"x"}"#,
    )
    .unwrap();
    // A supervisor that takes a moment before its first state.
    let stub = dir.join("stub-supervisor.sh");
    let script = format!(
        "#!/bin/sh\nsleep 0.3\ncd '{}' || exit 1\nprintf '%s' '{}' > s.tmp && mv s.tmp state.json\n",
        dir.display(),
        r#"{"sandbox_name":"b","state":"running","pid":1,"exit_code":null,"started_at":"new","config_hash":"x"}"#
    );
    std::fs::write(&stub, script).unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("NANOSB_BINARY_PATH", &stub);

    let mut config = sandbox::AgentSandboxConfig::builder()
        .name(&name)
        .image("alpine:latest")
        .cpus(1)
        .memory_mb(64)
        .build();
    config.sandbox.command = Some("/bin/sh".into());
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.backend = Some(super::app::PanelBackend::Supervisor { name: name.clone() });
    panel.original_config = Some(config);
    app.panels.push(panel);
    app.focused_panel = 0;
    let (tx, mut rx) = mpsc::unbounded_channel();
    handle_command(
        &mut app,
        Command::Restart {
            target: None,
            discard_unsaved: false,
        },
        &tx,
    )
    .await;
    let outcome = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(20), rx.recv()).await {
            Ok(Some(AppEvent::SupervisorReady { name, .. })) => break Ok(name),
            Ok(Some(AppEvent::SandboxFailed { error, .. })) => break Err(error),
            Ok(Some(_)) => {}
            other => panic!("no outcome: {}", other.is_err()),
        }
    };
    std::env::remove_var("NANOSB_BINARY_PATH");
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(outcome, Ok(name));
}

/// A panel whose sandbox is still being started when the user leaves or kills it.
#[cfg(unix)]
mod a_start_under_way {
    use super::*;
    use crate::tui::run::add_agent_from_config;
    use ratatui::crossterm::event::{Event, KeyCode};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    struct Case {
        _env: tokio::sync::MutexGuard<'static, ()>,
        tmp: tempfile::TempDir,
        name: String,
        app: App,
        tx: mpsc::UnboundedSender<AppEvent>,
        rx: mpsc::UnboundedReceiver<AppEvent>,
    }

    /// A panel on a git project, whose supervisor says that the sandbox is
    /// `state` and goes no further. As nobody can ask it to end, it does so by
    /// itself: after 3 s (also "runs", which is "running"), one that is "running"
    /// at once, and one that "hangs" (running too) after a minute. The start has
    /// not begun yet.
    async fn case(tag: &str, state: &str) -> Case {
        let env = crate::deploy::SPAWN_ENV.lock().await;
        ensure_fake_running_supervisor();
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        std::fs::create_dir(&project).unwrap();
        git(&project, &["init", "-q", "-b", "main"]);
        git(&project, &["commit", "-q", "--allow-empty", "-m", "init"]);
        let name = format!("under-way-{tag}-{}", std::process::id());
        let stub = tmp.path().join("stub.sh");
        let script = format!(
            "#!/bin/sh\necho $$ > '{}'\nprintf '%s' \"$NANOSB_BOOT_ENV\" > '{}'\ncd '{}' || exit 1\n: > rw.ext4\nprintf '%s' '{}'$$'}}' > s.tmp && mv s.tmp state.json\nexec sleep {}\n",
            tmp.path().join("pid").display(),
            tmp.path().join("env").display(),
            sandbox_dir(&name).display(),
            r#"{"sandbox_name":"b","state":"STATE","pid":null,"exit_code":null,"started_at":"'$$'","config_hash":"x","supervisor_pid":"#
                .replace("STATE", if ["runs", "hangs"].contains(&state) { "running" } else { state }),
            match state {
                "running" => 0,
                "hangs" => 60,
                _ => 3,
            }
        );
        std::fs::write(&stub, script).unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("NANOSB_BINARY_PATH", &stub);
        let mut config = sandbox::AgentSandboxConfig::builder()
            .name(&name)
            .image("alpine:latest")
            .cpus(1)
            .memory_mb(64)
            .build();
        config.sandbox.command = Some("/bin/sh".into());
        config.sandbox.project = Some(runtime::config::ProjectConfig {
            path: project.clone(),
            branch: None,
            mount_point: sandbox::deploy::GUEST_HOME.to_string(),
            auto_sync: false,
        });
        let mut app = App::new();
        app.project_path = Some(project);
        let (tx, rx) = mpsc::unbounded_channel();
        add_agent_from_config(&mut app, &name, config, &tx);
        Case {
            _env: env,
            tmp,
            name,
            app,
            tx,
            rx,
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let done = std::process::Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(done.success(), "git {args:?}");
    }

    fn sandbox_dir(name: &str) -> PathBuf {
        nanosb_host::supervisor::sandboxes_root().join(name)
    }

    impl Case {
        fn supervisor(&self) -> Option<i32> {
            let pid = std::fs::read_to_string(self.tmp.path().join("pid")).ok()?;
            pid.trim().parse().ok()
        }

        /// Until its supervisor wrote its state; with `told`, the app hears of
        /// all that happens meanwhile. On a busy computer that takes as long as it
        /// does; a start that is over without it, or that hangs, says how far it came.
        async fn booting(&mut self, told: bool) {
            let state = sandbox_dir(&self.name).join("state.json");
            let until = Instant::now() + Duration::from_secs(180);
            loop {
                // (In this order: a start that is over has written it before.)
                let over = self.app.starts.values().all(|s| s.task.is_finished());
                if state.exists() {
                    break;
                }
                assert!(!over, "it started nothing: {}", self.shown());
                assert!(Instant::now() < until, "it hangs: {}", self.shown());
                match told {
                    true => self.pump(Duration::from_millis(20)).await,
                    false => tokio::time::sleep(Duration::from_millis(20)).await,
                }
            }
            if !told {
                // Its start ends, and only its event is left.
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }

        /// How far its start is: what its panel shows, whether its supervisor was
        /// started, what is in its folder, and what the app has not heard yet.
        fn shown(&mut self) -> String {
            let panels = self.app.panels.iter();
            let panels: Vec<_> = panels
                .map(|p| (&p.loading_message, &p.loading_error))
                .collect();
            let files = std::fs::read_dir(sandbox_dir(&self.name));
            let files = files.into_iter().flatten().flatten();
            let files: Vec<_> = files.map(|f| f.file_name()).collect();
            let of_start = (self.supervisor(), files, self.clones());
            let said = |ev| match ev {
                AppEvent::SandboxFailed { error, .. } => format!("failed: {error}"),
                AppEvent::SandboxCreating { message, .. } => message,
                AppEvent::SupervisorReady { .. } => "ready".to_string(),
                _ => "another event".to_string(),
            };
            let unheard = std::iter::from_fn(|| self.rx.try_recv().ok());
            let unheard: Vec<_> = unheard.map(said).collect();
            format!("{panels:?}, supervisor, files, clones: {of_start:?}, unheard: {unheard:?}")
        }

        async fn pump(&mut self, within: Duration) {
            if let Ok(Some(ev)) = tokio::time::timeout(within, self.rx.recv()).await {
                let _ = handle_event(&mut self.app, ev, &self.tx).await;
            }
        }

        fn clones(&self) -> Vec<PathBuf> {
            let project = self.tmp.path().join("project").canonicalize().unwrap();
            sandbox::project::clones_in(&sandbox::project::clones_dir(&project)).unwrap_or_default()
        }

        /// Nothing of the start is left, and another one can be made.
        fn nothing_left(&self) {
            use nanosb_platform::process::ProcessHandle;
            if let Some(pid) = self.supervisor() {
                assert!(
                    ProcessHandle::open(pid).is_err(),
                    "its supervisor still runs"
                );
            }
            assert_eq!(self.clones(), Vec::<PathBuf>::new());
            let dir: &Path = &sandbox_dir(&self.name);
            nanosb_host::starting::claim(dir).unwrap();
        }
    }

    impl Drop for Case {
        fn drop(&mut self) {
            std::env::remove_var("NANOSB_BINARY_PATH");
            if let Some(pid) = self.supervisor() {
                let force = nanosb_platform::process::StopKind::Force;
                let _ = nanosb_platform::process::terminate(pid, force);
            }
            let _ = std::fs::remove_dir_all(sandbox_dir(&self.name));
        }
    }

    #[tokio::test]
    async fn destroy_leaves_nothing_of_it() {
        // Not begun, booting, and ready with nobody told yet.
        for state in ["", "starting", "running"] {
            let mut c = case("destroy", state).await;
            if !state.is_empty() {
                c.booting(state == "starting").await;
                assert_eq!(c.clones().len(), 1);
            }
            handle_command(&mut c.app, Command::Destroy, &c.tx).await;
            shut_down(&mut c.app, &mut c.rx, None).await;
            // A start that goes on by itself would show up by now.
            tokio::time::sleep(Duration::from_millis(700)).await;
            c.nothing_left();
        }
    }

    /// `/quit` stops it and saves the session, which starts it anew.
    #[tokio::test]
    async fn quit_stops_it_and_saves_the_session() {
        let mut c = case("quit", "starting").await;
        c.booting(true).await;
        c.app.should_quit = true;
        shut_down(&mut c.app, &mut c.rx, None).await;
        c.nothing_left();
        let project = c.app.project_path.clone().unwrap();
        let saved = sandbox::session::Session::list(&project);
        assert_eq!(saved.len(), 1);
        let panel = &saved[0].session.panels[0];
        assert_eq!(panel.clone_path, None);
        assert!(panel.config.sandbox.project.is_some(), "it is cloned again");
        let _ = sandbox::session::Session::delete(&project, true);
    }

    impl Case {
        /// Until `done`, for 30 s at most.
        async fn until(&mut self, what: &str, done: impl Fn(&Case) -> bool) {
            let until = Instant::now() + Duration::from_secs(30);
            while !done(self) {
                assert!(Instant::now() < until, "{what}");
                self.pump(Duration::from_millis(20)).await;
            }
        }

        fn error(&self) -> Option<&str> {
            self.app.panels[0].loading_error.as_deref()
        }

        /// A sandbox that runs, with work that is only in its clone, and `/env`
        /// just asked for a restart.
        async fn with_work_and_env(tag: &str, state: &str) -> (Case, PathBuf) {
            let mut c = case(tag, state).await;
            c.until("it runs", |c| c.app.panels[0].supervisor_name().is_some())
                .await;
            let clone = c.clones().remove(0);
            std::fs::write(clone.join("work"), "by the agent").unwrap();
            set_env(&mut c.app, "TYPED", "v").await;
            (c, clone)
        }

        async fn restart(&mut self) {
            let restart = Command::Restart {
                target: None,
                discard_unsaved: false,
            };
            handle_command(&mut self.app, restart, &self.tx).await;
        }

        /// The work is in the one clone there is, which the panel has.
        fn goes_on_in(&self, clone: &Path) {
            assert_eq!(self.clones(), [clone]);
            assert!(clone.join("work").exists());
            let mount = self.app.panels[0].project_mount.as_ref().unwrap();
            assert_eq!(mount.worktree_base.as_deref(), Some(clone));
        }

        /// What the project's refs of saved work have of it.
        fn saved_work(&self) -> String {
            let git = |args: &[&str]| {
                let out = std::process::Command::new("git")
                    .args(args)
                    .current_dir(self.tmp.path().join("project"))
                    .output()
                    .unwrap();
                String::from_utf8_lossy(&out.stdout).into_owned()
            };
            let refs = git(&["for-each-ref", "--format=%(refname)", "refs/nanosb/"]);
            let shown = refs.lines().map(|r| git(&["show", &format!("{r}:work")]));
            shown.collect()
        }

        fn env_has_it(&self) -> bool {
            let env = std::fs::read_to_string(self.tmp.path().join("env"));
            env.is_ok_and(|env| env.contains("TYPED"))
        }
    }

    /// A restart whose stop takes too long, and one whose start fails, leave the
    /// work in a clone that the panel has; the next one goes on in it.
    #[tokio::test]
    async fn a_failed_restart_keeps_the_clone() {
        let (mut c, clone) = Case::with_work_and_env("env-hang", "hangs").await;
        c.restart().await;
        c.until("the stop is given up", |c| c.app.starts.is_empty())
            .await;
        let error = c.error().unwrap();
        assert!(
            error.contains("still stopping") && error.contains("/restart"),
            "{error}"
        );
        c.goes_on_in(&clone);
        let force = nanosb_platform::process::StopKind::Force;
        nanosb_platform::process::terminate(c.supervisor().unwrap(), force).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;

        // Stopped by now; this start fails.
        let stub = std::env::var_os("NANOSB_BINARY_PATH").unwrap();
        std::env::set_var("NANOSB_BINARY_PATH", "/usr/bin/false");
        c.restart().await;
        c.until("the start fails", |c| c.app.starts.is_empty())
            .await;
        let error = c.error().unwrap();
        assert!(error.contains("/kill saves it"), "{error}");
        c.goes_on_in(&clone);

        std::env::set_var("NANOSB_BINARY_PATH", stub);
        c.restart().await;
        c.until("it is started", |c| c.app.starts.is_empty()).await;
        assert_eq!(c.error(), None);
        assert!(c.env_has_it());
        c.goes_on_in(&clone);
    }

    /// The same with a sandbox that runs until it is asked: the stop works, the
    /// start does not.
    #[tokio::test]
    async fn a_start_that_fails_after_the_stop_keeps_the_clone() {
        let (mut c, clone) = Case::with_work_and_env("env-fail", "runs").await;
        std::env::set_var("NANOSB_BINARY_PATH", "/usr/bin/false");
        c.restart().await;
        c.until("the start fails", |c| c.app.starts.is_empty())
            .await;
        assert!(c.error().is_some());
        c.goes_on_in(&clone);
        // `/kill` saves it to the project.
        let kill = Command::Kill {
            panel: None,
            keep_clone: false,
        };
        handle_command(&mut c.app, kill, &c.tx).await;
        c.until("it is killed", |c| c.app.panels.is_empty()).await;
        assert!(c.clones().is_empty());
        assert_eq!(c.saved_work(), "by the agent");
    }

    impl Case {
        async fn down(&mut self) {
            let name = self.name.clone();
            let down =
                move |_: &Case| super::super::run::kill_and_wait(&name, Duration::ZERO).is_ok();
            self.until("it ended", down).await;
        }

        /// Start another sandbox of this name, on `project`.
        async fn again_on(&mut self, project: &Path) {
            let mut config = sandbox::AgentSandboxConfig::builder()
                .name(&self.name)
                .image("alpine:latest")
                .cpus(1)
                .memory_mb(64)
                .project(project, None)
                .build();
            config.sandbox.command = Some("/bin/sh".into());
            add_agent_from_config(&mut self.app, &self.name, config, &self.tx);
            self.until("it is started", |c| c.app.starts.is_empty())
                .await;
            assert_eq!(self.error(), None);
        }

        /// The clone and its work are there, and the user is told once how to
        /// save it to `project`.
        fn kept_and_named(&self, clone: &Path, project: &Path) {
            assert_eq!(
                std::fs::read_to_string(clone.join("work")).unwrap(),
                "by the agent"
            );
            let clone = clone.display().to_string();
            let said = self.app.system_messages.iter().map(|m| &m.content);
            let said: Vec<_> = said.filter(|m| m.contains(&clone)).collect();
            assert_eq!(said.len(), 1, "{said:?}");
            let how = sandbox::project::cleanup_command(&clone);
            assert!(said[0].contains(&how), "{said:?}");
            let project = project.canonicalize().unwrap().display().to_string();
            assert!(said[0].contains(&project), "{said:?}");
            assert_eq!(self.app.system_message_ticks, None, "it stays");
        }
    }

    /// Two projects have a sandbox of one name: the start of the second leaves the
    /// clone of the first alone.
    #[tokio::test]
    async fn a_start_keeps_the_clone_of_another_project() {
        let (mut c, clone) = Case::with_work_and_env("same-name", "runs").await;
        c.down().await;
        let first = c.app.project_path.clone().unwrap();
        // Moved meanwhile: it is named where it was.
        let was = first.canonicalize().unwrap().display().to_string();
        let away = first.with_file_name("away");
        std::fs::rename(&first, &away).unwrap();
        let left = super::super::run::clones_left(&c.name, &sandbox_dir(&c.name));
        assert!(left[0].contains(&format!(" of {was}.")), "{left:?}");
        std::fs::rename(&away, &first).unwrap();

        let other = c.tmp.path().join("other");
        std::fs::create_dir(&other).unwrap();
        new_repository(&other);
        c.app = App::new();
        c.again_on(&other).await;
        c.kept_and_named(&clone, &first);
        let refs = std::process::Command::new("git")
            .args(["for-each-ref", "refs/nanosb/"])
            .current_dir(&other)
            .output();
        assert!(
            refs.unwrap().stdout.is_empty(),
            "nothing of it is saved here"
        );
    }

    /// A saved session's clone stays, also one of another project than the
    /// session's.
    #[tokio::test]
    async fn a_start_keeps_the_clone_of_a_saved_session() {
        let (mut c, clone) = Case::with_work_and_env("in-session", "runs").await;
        let project = c.app.project_path.clone().unwrap();
        let elsewhere = c.tmp.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        c.app.project_path = Some(elsewhere.clone());
        c.app.should_quit = true;
        shut_down(&mut c.app, &mut c.rx, None).await;
        let saved = sandbox::session::Session::list(&elsewhere);
        let of = saved[0].session.panels[0].clone_path.as_deref();
        assert_eq!(of, Some(clone.as_path()));

        c.down().await;
        c.app = App::new();
        c.again_on(&project).await;
        let _ = sandbox::session::Session::delete(&elsewhere, true);
        assert!(clone.join("work").exists());
        assert_eq!(c.names(&clone), 1);
        let said = &c.app.system_messages.last().unwrap().content;
        assert!(
            said.contains(&format!("--session {}", saved[0].id)),
            "{said}"
        );
    }

    impl Case {
        /// `/quit`, for a session of the project `of`, which is returned.
        async fn quit(&mut self, of: &Path) -> sandbox::session::Session {
            self.app.project_path = Some(of.to_path_buf());
            self.app.should_quit = true;
            shut_down(&mut self.app, &mut self.rx, None).await;
            self.down().await;
            self.app = App::new();
            let saved = sandbox::session::Session::list(of);
            let _ = sandbox::session::Session::delete(of, true);
            saved[0].session.clone()
        }

        async fn resume(&mut self, session: &sandbox::session::Session) {
            super::super::run::resume_session(&mut self.app, session, &[], &self.tx).unwrap();
            self.until("its start is over", |c| c.app.starts.is_empty())
                .await;
        }

        fn names(&self, clone: &Path) -> usize {
            let clone = clone.display().to_string();
            let said = self.app.system_messages.iter();
            said.filter(|m| m.content.contains(&clone)).count()
        }

        /// Another git project, in which nobody works.
        fn other_project(&self) -> PathBuf {
            let other = self.tmp.path().join("other");
            std::fs::create_dir(&other).unwrap();
            new_repository(&other);
            other
        }
    }

    /// The form in which a session was saved after a first resume.
    fn as_saved_before(session: &mut sandbox::session::Session, clone: &Path) {
        let config = &mut session.panels[0].config.sandbox;
        config.project = None;
        let home = sandbox::deploy::GUEST_HOME;
        config.mounts.push(sandbox::Mount::virtiofs(clone, home));
    }

    fn saved_refs(project: &Path) -> String {
        let refs = std::process::Command::new("git")
            .args(["for-each-ref", "refs/nanosb/"])
            .current_dir(project)
            .output();
        String::from_utf8(refs.unwrap().stdout).unwrap()
    }

    /// The clone a panel was resumed in is in use: nobody is told to clean it up,
    /// and `/restart` goes on in it.
    #[tokio::test]
    async fn a_resumed_panel_works_in_its_clone() {
        for before in [false, true] {
            let (mut c, clone) = Case::with_work_and_env("resumed", "runs").await;
            let project = c.app.project_path.clone().unwrap();
            let mut session = c.quit(&project).await;
            if before {
                as_saved_before(&mut session, &clone);
            }
            c.resume(&session).await;
            assert_eq!((c.error(), c.names(&clone)), (None, 0));
            c.goes_on_in(&clone);
            c.down().await;
            c.restart().await;
            c.until("it is started", |c| c.app.starts.is_empty()).await;
            assert_eq!((c.error(), c.names(&clone)), (None, 0));
            c.goes_on_in(&clone);
            // The clone is mounted once.
            let deploy = sandbox_dir(&c.name).join("deploy.json");
            let deploy = std::fs::read_to_string(deploy).unwrap();
            let deploy: serde_json::Value = serde_json::from_str(&deploy).unwrap();
            let all = format!("{}{}", deploy["config_json"], deploy["extra_mounts_json"]);
            assert_eq!(
                all.matches(&clone.display().to_string()).count(),
                1,
                "{all}"
            );
        }
    }

    /// A panel on another project than its session's: its work goes to its own,
    /// however often it was resumed.
    #[tokio::test]
    async fn a_panel_resumed_twice_keeps_its_own_project() {
        for before in [false, true] {
            let (mut c, clone) = Case::with_work_and_env("two-projects", "runs").await;
            let own = c.app.project_path.clone().unwrap();
            let of_session = c.other_project();
            let mut session = c.quit(&of_session).await;
            if before {
                as_saved_before(&mut session, &clone);
            }
            for time in ["one", "two"] {
                c.resume(&session).await;
                assert_eq!(c.error(), None);
                std::fs::write(clone.join("work"), time).unwrap();
                session = c.quit(&of_session).await;
                assert_eq!(c.saved_work(), time, "saved by /quit");
                assert_eq!(saved_refs(&of_session), "");
                let saved = session.panels[0].config.sandbox.project.as_ref();
                let real = |p: &Path| p.canonicalize().unwrap();
                assert_eq!(saved.map(|p| real(&p.path)), Some(real(&own)));
            }
            c.resume(&session).await;
            std::fs::write(clone.join("work"), "last").unwrap();
            c.down().await;
            let kill = Command::Kill {
                panel: None,
                keep_clone: false,
            };
            handle_command(&mut c.app, kill, &c.tx).await;
            c.until("it is killed", |c| c.app.panels.is_empty()).await;
            assert!(!clone.exists());
            assert_eq!(c.saved_work(), "last", "saved by /kill");
            assert_eq!(saved_refs(&of_session), "");
        }
    }

    /// A clone whose project is not known is not resumed, nor touched, and the
    /// session goes on naming it.
    #[tokio::test]
    async fn a_clone_of_an_unknown_project_is_left_alone() {
        let (mut c, clone) = Case::with_work_and_env("unknown", "runs").await;
        let of_session = c.other_project();
        let mut session = c.quit(&of_session).await;
        let stray = c.tmp.path().join("stray");
        std::fs::rename(&clone, &stray).unwrap();
        as_saved_before(&mut session, &stray);
        session.panels[0].clone_path = Some(stray.clone());
        c.resume(&session).await;
        assert!(c.error().unwrap().contains("project is not known"));
        assert_eq!(c.names(&stray), 1);
        let said = c.app.system_messages.last().unwrap().content.clone();
        assert!(said.contains("stays as it is") && said.contains("--project"));
        let again = c.quit(&of_session).await;
        assert_eq!(again.panels[0].clone_path.as_ref(), Some(&stray));
        assert!(stray.join("work").exists());
        assert_eq!(saved_refs(&of_session), "");
    }

    /// The sandbox of v0.3.0's TUI worked in the project's folder, not in the clone
    /// that its session names. The resume moves nothing and says where the work is.
    #[tokio::test]
    async fn work_of_v0_3_0_in_the_projects_folder_is_named() {
        let (mut c, clone) = Case::with_work_and_env("folder", "runs").await;
        let project = c.app.project_path.clone().unwrap();
        let session = c.quit(&project).await;
        std::fs::write(project.join("by-the-agent"), "work").unwrap();
        // As that version left its sandbox.
        let deploy = sandbox_dir(&c.name).join("deploy.json");
        let text = std::fs::read_to_string(&deploy).unwrap();
        let (of_clone, of_project) = (clone.to_str().unwrap(), project.to_str().unwrap());
        assert!(text.contains(of_clone), "{text}");
        std::fs::write(&deploy, text.replace(of_clone, of_project)).unwrap();

        c.resume(&session).await;
        assert_eq!(c.error(), None);
        let said = c.app.system_messages.last().unwrap().content.clone();
        let real = project.canonicalize().unwrap();
        let place = format!(
            "in the project's own folder:\n  {}: {}\n",
            c.name,
            real.display()
        );
        assert!(said.contains(&place), "{said}");
        assert!(
            said.contains("commit it in that folder, then /kill"),
            "{said}"
        );
        assert!(said.contains("Nothing was moved or lost"), "{said}");
        assert_eq!(
            std::fs::read(project.join("by-the-agent")).unwrap(),
            b"work"
        );
        assert!(!clone.join("by-the-agent").exists());

        // Its sandbox works in the clone now: that is said once.
        let session = c.quit(&project).await;
        c.resume(&session).await;
        let again = c.app.system_messages.iter();
        assert!(!again.map(|m| &m.content).any(|m| m.contains("own folder")));
    }

    /// A sandbox that has the session's work on its own disk (0.4.0-rc1 to rc5 on
    /// Windows) is started from its records: nothing is made again, and the clone that
    /// it never worked in stays. Only the user's word gives that disk up.
    #[tokio::test]
    async fn a_resume_goes_on_with_the_work_on_the_sandboxs_own_disk() {
        let (mut c, clone) = Case::with_work_and_env("own-disk", "runs").await;
        let project = c.app.project_path.clone().unwrap();
        let session = c.quit(&project).await;
        let dir = sandbox_dir(&c.name);
        let state: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join("state.json")).unwrap()).unwrap();
        let run = state["started_at"].as_str().unwrap();
        // (The stub's disk has no size, which would be another one than the config's.)
        std::fs::remove_file(dir.join("rw.ext4")).unwrap();
        let why = Err(("its last commit did not come".to_string(), false));
        nanosb_host::deploy::record_work(&dir, run, why).unwrap();
        // Its records are not what the panel's config would make.
        let read = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap();
        let (was, own) = (r#"\"memory_mb\":64"#, r#"\"memory_mb\":65"#);
        let deploy = read("deploy.json");
        assert!(deploy.contains(was), "{deploy}");
        std::fs::write(dir.join("deploy.json"), deploy.replace(was, own)).unwrap();

        // Elsewhere than on Windows no sandbox is known to be one: it is refused.
        c.resume(&session).await;
        let refused = c.error().unwrap().to_string();
        assert!(
            refused.contains("its last commit did not come"),
            "{refused}"
        );
        c.app.panels[0].own_disk = true;
        c.app.panels[0].loading_error = None;
        let config = c.app.panels[0].original_config.clone().unwrap();
        let id = c.app.panels[0].panel_id;
        super::super::run::start_panel(&mut c.app, config, id, &c.tx);
        c.until("its start is over", |c| c.app.starts.is_empty())
            .await;
        assert_eq!(c.error(), None);
        assert!(c.app.panels[0].supervisor_name().is_some(), "it runs");
        assert!(read("deploy.json").contains(own), "it was made again");
        assert_eq!(c.clones(), std::slice::from_ref(&clone));
        assert!(
            nanosb_host::deploy::kept_work(&dir).is_some(),
            "nothing says any more that the work is on its disk"
        );
        let _ = c.quit(&project).await;
    }

    /// The same, with the clone gone: that session has no clone to name from then on, and
    /// each later resume finds the disk by the project alone. A project that is not
    /// there any more is told where its work is.
    #[tokio::test]
    async fn each_resume_goes_on_with_the_work_on_the_sandboxs_own_disk() {
        let (mut c, clone) = Case::with_work_and_env("own-disk-2", "runs").await;
        let project = c.app.project_path.clone().unwrap();
        let mut session = c.quit(&project).await;
        let dir = sandbox_dir(&c.name);
        // As 0.4.0-rc1 to rc5 made it on Windows.
        let isolated = |json: &str| {
            let mut config: serde_json::Value = serde_json::from_str(json).unwrap();
            config["workspace_mode"] = "isolated".into();
            config["project"] = serde_json::json!({
                "path": project, "branch": null, "mount_point": "/home/developer", "auto_sync": false,
            });
            config.to_string()
        };
        let read = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap();
        std::fs::write(dir.join("config.json"), isolated(&read("config.json"))).unwrap();
        let mut deploy: serde_json::Value = serde_json::from_str(&read("deploy.json")).unwrap();
        deploy["config_json"] = isolated(deploy["config_json"].as_str().unwrap()).into();
        // (That clone is no mount of an isolated workspace there.)
        let deploy = deploy.to_string();
        let its = |path: &Path| path.display().to_string();
        assert!(deploy.contains(&its(&clone)), "{deploy}");
        let deploy = deploy.replace(&its(&clone), &its(&project));
        std::fs::write(dir.join("deploy.json"), deploy).unwrap();
        std::fs::remove_dir_all(&clone).unwrap();
        for time in ["first", "second", "third"] {
            let state: serde_json::Value = serde_json::from_str(&read("state.json")).unwrap();
            let run = state["started_at"].as_str().unwrap();
            std::fs::remove_file(dir.join("rw.ext4")).unwrap();
            let why = Err(("its last commit did not come".to_string(), false));
            nanosb_host::deploy::record_work(&dir, run, why).unwrap();
            c.app.windows = true;
            c.resume(&session).await;
            assert_eq!(c.error(), None, "{time}");
            assert!(c.app.panels[0].supervisor_name().is_some(), "{time}");
            assert_eq!(c.clones(), Vec::<PathBuf>::new(), "{time}");
            session = c.quit(&project).await;
            assert!(session.panels[0].clone_path.is_none(), "{time}");
        }
        // (An earlier session of it, which names the clone.)
        session.panels[0].clone_path = Some(clone);
        let moved = project.with_file_name("moved");
        std::fs::rename(&project, &moved).unwrap();
        c.app.windows = true;
        c.resume(&session).await;
        let said = c.app.system_messages.last().unwrap().content.clone();
        for part in ["own disk", &c.name, &project.display().to_string()] {
            assert!(said.contains(part), "{part}: {said}");
        }
        assert!(!said.contains("refs/nanosb"), "{said}");
        std::fs::rename(&moved, &project).unwrap();
    }

    /// The older form of a session, with the clone and its folder's record gone: it is
    /// cloned again from the project that the branches are of, also when one of
    /// several repositories has another name now. While the clone is there it is
    /// not resumed then, as it is not sure where its work would go.
    #[tokio::test]
    async fn a_clone_that_is_gone_is_made_again() {
        for (several, there) in [(false, false), (true, false), (true, true)] {
            let mut c = case("gone", "runs").await;
            let mut project = c.app.project_path.clone().unwrap();
            if several {
                drop_starts(&mut c.app);
                c.app = App::new();
                let all = c.tmp.path().join("all");
                for repo in ["a", "b"] {
                    std::fs::create_dir_all(all.join(repo)).unwrap();
                    new_repository(&all.join(repo));
                }
                project = all;
                c.again_on(&project).await;
            } else {
                c.until("it runs", |c| c.app.panels[0].supervisor_name().is_some())
                    .await;
            }
            let mount = c.app.panels[0].project_mount.as_ref().unwrap();
            let clone = mount.worktree_base.clone().unwrap();
            let mut session = c.quit(&project).await;
            as_saved_before(&mut session, &clone);
            session.project_path = c.tmp.path().to_path_buf();
            let _ = std::fs::remove_file(clone.with_file_name(".source"));
            if !there {
                std::fs::remove_dir_all(&clone).unwrap();
            }
            if several {
                std::fs::rename(project.join("b"), project.join("renamed")).unwrap();
            }
            c.resume(&session).await;
            let said = c.names(&clone);
            if there {
                assert!(c.error().unwrap().contains("not all of its project"));
                assert_eq!(said, 1);
                assert!(clone.join("a/.git").exists() && clone.join("b/.git").exists());
                continue;
            }
            assert_eq!((c.error(), said), (None, 0), "{several}");
            let panel = &c.app.panels[0];
            let new = panel.project_mount.as_ref().unwrap();
            assert!(new.worktree_base.as_ref().unwrap().exists());
            let config = panel.original_config.as_ref().unwrap();
            let real = |p: &Path| p.canonicalize().unwrap();
            let of = &config.sandbox.project.as_ref().unwrap().path;
            assert_eq!(real(of), real(&project));
        }
    }

    /// A clone that is gone is not said to stay.
    #[tokio::test]
    async fn a_missing_clone_is_said_to_be_gone() {
        let (mut c, clone) = Case::with_work_and_env("gone-all", "runs").await;
        let project = c.app.project_path.clone().unwrap();
        let session = c.quit(&project).await;
        std::fs::remove_dir_all(&clone).unwrap();
        std::fs::rename(&project, project.with_file_name("away")).unwrap();
        c.resume(&session).await;
        assert!(c.error().is_some());
        let said = &c.app.system_messages.last().unwrap().content;
        assert!(
            said.contains("is gone") && !said.contains("stays"),
            "{said}"
        );
    }

    /// A clone that a fork works in too stays, also when the panel's sandbox was
    /// never started.
    #[tokio::test]
    async fn the_clone_of_a_fork_stays_when_the_start_failed() {
        for destroy in [false, true] {
            let (mut c, clone) = Case::with_work_and_env("forked", "runs").await;
            let project = c.app.project_path.clone().unwrap();
            let session = c.quit(&project).await;
            let fork = format!("{}-fork", c.name);
            let records = sandbox_dir(&fork);
            std::fs::create_dir_all(&records).unwrap();
            for file in ["config.json", "deploy.json"] {
                let copy = std::fs::read(sandbox_dir(&c.name).join(file)).unwrap();
                std::fs::write(records.join(file), copy).unwrap();
            }
            let state = serde_json::json!({
                "sandbox_name": fork, "state": "stopped", "pid": null, "exit_code": 0,
                "started_at": "t", "config_hash": "h",
            });
            std::fs::write(records.join("state.json"), state.to_string()).unwrap();

            std::env::set_var("NANOSB_BINARY_PATH", "/usr/bin/false");
            c.resume(&session).await;
            assert!(c.error().is_some());
            assert_eq!(c.app.panels[0].supervisor_name(), None);
            if destroy {
                c.app.project_path = Some(project);
                handle_command(&mut c.app, Command::Destroy, &c.tx).await;
                shut_down(&mut c.app, &mut c.rx, None).await;
            } else {
                let kill = Command::Kill {
                    panel: None,
                    keep_clone: false,
                };
                handle_command(&mut c.app, kill, &c.tx).await;
                c.until("it is killed", |c| c.app.panels.is_empty()).await;
            }
            let there = clone.join("work").exists();
            let _ = std::fs::remove_dir_all(&records);
            assert!(there, "the fork's clone is gone (destroy: {destroy})");
        }
    }

    /// A panel that joined a sandbox does not know its clone. A start that failed
    /// can be tried again, and the clone stays.
    #[tokio::test]
    async fn a_joined_panel_can_try_a_failed_start_again() {
        let (mut c, clone) = Case::with_work_and_env("env-joined", "runs").await;
        c.app.panels[0].project_mount = None;
        c.app.offered_restart = None;
        c.app.system_messages.clear();
        let project = c.app.project_path.clone().unwrap();
        c.down().await;
        let stub = std::env::var_os("NANOSB_BINARY_PATH").unwrap();
        std::env::set_var("NANOSB_BINARY_PATH", "/usr/bin/false");
        c.restart().await;
        c.until("the start fails", |c| c.app.starts.is_empty())
            .await;
        assert!(c.error().is_some());
        c.kept_and_named(&clone, &project);

        std::env::set_var("NANOSB_BINARY_PATH", stub);
        c.restart().await;
        assert_eq!(c.app.starts.len(), 1, "{:?}", c.app.status_message);
        c.until("it is started", |c| c.app.starts.is_empty()).await;
        assert_eq!(c.error(), None);
        assert!(c.env_has_it());
        assert_eq!(c.clones().len(), 2);
        c.kept_and_named(&clone, &project);
    }

    /// `/restart` after `/stop` goes on in the same clone, whenever the end of the
    /// terminal is heard of.
    #[tokio::test]
    async fn a_restart_after_a_stop_goes_on_in_the_clone() {
        for (at_once, read_error) in [(true, false), (false, false), (false, true)] {
            let (mut c, clone) = Case::with_work_and_env("stop-order", "runs").await;
            c.app.offered_restart = None;
            handle_command(&mut c.app, Command::Stop { target: None }, &c.tx).await;
            if !at_once {
                c.down().await;
            }
            let panel_id = c.app.panels[0].panel_id;
            let end = match read_error {
                true => AppEvent::ConsoleReadError {
                    panel_id,
                    error: "gone".into(),
                },
                false => AppEvent::TerminalDisconnected {
                    panel_id,
                    error: None,
                },
            };
            let _ = handle_event(&mut c.app, end, &c.tx).await;
            // Whatever that began.
            for _ in 0..20 {
                c.pump(Duration::from_millis(10)).await;
            }
            assert_eq!(c.app.panels.len(), 1, "{at_once} {read_error}");
            c.restart().await;
            assert_eq!(c.app.starts.len(), 1, "{:?}", c.app.status_message);
            c.until("it is started", |c| c.app.starts.is_empty()).await;
            assert_eq!(c.error(), None);
            c.goes_on_in(&clone);
        }
    }

    /// The same for a sandbox that ends by itself, whether `/restart` comes before the
    /// TUI hears of the end or after it, and however it hears of it.
    #[tokio::test]
    async fn a_restart_of_an_ended_sandbox_goes_on_in_the_clone() {
        for (heard, read_error) in [(false, false), (true, false), (true, true)] {
            let (mut c, clone) = Case::with_work_and_env("end-order", "runs").await;
            c.app.offered_restart = None;
            c.down().await;
            let panel_id = c.app.panels[0].panel_id;
            if heard {
                let end = match read_error {
                    true => AppEvent::ConsoleReadError {
                        panel_id,
                        error: "gone".into(),
                    },
                    false => AppEvent::TerminalDisconnected {
                        panel_id,
                        error: None,
                    },
                };
                let _ = handle_event(&mut c.app, end, &c.tx).await;
                // Whatever that began.
                for _ in 0..20 {
                    c.pump(Duration::from_millis(10)).await;
                }
                assert_eq!(c.app.panels.len(), 1, "{read_error}");
                c.goes_on_in(&clone);
                let panel = &c.app.panels[0];
                assert!(panel.exited.as_ref().unwrap().contains("sandbox ended"));
                let said = &c.app.status_message.as_ref().unwrap().0;
                assert!(said.contains("/restart goes on there"), "{said}");
                // The project has the work already, should the TUI crash.
                c.backed_up().await;
                assert_eq!(c.saved_work(), "by the agent");
                c.goes_on_in(&clone);
            }
            c.restart().await;
            assert_eq!(c.app.starts.len(), 1, "{:?}", c.app.status_message);
            c.until("it is started", |c| c.app.starts.is_empty()).await;
            assert_eq!(c.error(), None);
            c.goes_on_in(&clone);
        }
    }

    impl Case {
        async fn backed_up(&mut self) {
            self.until("its work is saved", |c| {
                c.app.backups.values().all(|b| b.task.is_finished())
            })
            .await;
        }

        /// The panel hears that its sandbox ended.
        async fn ends(&mut self) {
            self.down().await;
            let panel_id = self.app.panels[0].panel_id;
            let end = AppEvent::TerminalDisconnected {
                panel_id,
                error: None,
            };
            let _ = handle_event(&mut self.app, end, &self.tx).await;
        }

        /// A TUI that joined a sandbox which another program started and that is down
        /// by now, with work in its clone, and files there that git ignores.
        async fn joined(tag: &str) -> (Case, PathBuf) {
            let (mut c, clone) = Case::with_work_and_env(tag, "hangs").await;
            let config = c.app.panels[0].original_config.clone().unwrap();
            let project = c.app.project_path.clone();
            c.app = App::new();
            c.app.project_path = project;
            let name = c.name.clone();
            add_agent_from_config(&mut c.app, &name, config, &c.tx);
            c.until("it joined", |c| c.app.panels[0].project_mount.is_some())
                .await;
            assert!(c.app.panels[0].made_elsewhere);
            std::fs::write(clone.join(".gitignore"), ".env\nnode_modules/\n").unwrap();
            std::fs::write(clone.join(".env"), "KEY=1").unwrap();
            std::fs::create_dir(clone.join("node_modules")).unwrap();
            std::fs::write(clone.join("node_modules/x"), "x").unwrap();
            c.ended().await;
            (c, clone)
        }

        /// It ends, however long it would run.
        async fn ended(&mut self) {
            let force = nanosb_platform::process::StopKind::Force;
            nanosb_platform::process::terminate(self.supervisor().unwrap(), force).unwrap();
            self.down().await;
        }

        fn untouched(&self, clone: &Path) {
            for file in ["work", ".env", "node_modules/x"] {
                assert!(clone.join(file).exists(), "{file}");
            }
            assert_eq!(self.saved_work(), "");
        }
    }

    /// `/quit` and `/destroy` leave the clone of a sandbox that the panel only joined,
    /// and name it. A session keeps in mind whose it is.
    #[tokio::test]
    async fn leaving_leaves_a_clone_that_was_made_elsewhere() {
        for (destroy, project) in [(false, true), (false, false), (true, true)] {
            let (mut c, clone) = Case::joined("joined-leave").await;
            let of = c.app.project_path.clone().unwrap();
            let left = |session| {
                let said = super::super::run::left_elsewhere(&c.app.panels[0], session);
                let said = said.unwrap();
                assert!(said.contains("was not saved to the project"), "{said}");
                said
            };
            // Cleanup skips a clone that a saved session goes on in.
            let said = left(Some("id-1"));
            assert!(
                said.contains("nanosb --session id-1") && said.contains("/kill"),
                "{said}"
            );
            assert!(!said.contains("nanosb cleanup"), "{said}");
            let said = left(None);
            let how = sandbox::project::cleanup_command(&clone.to_string_lossy());
            assert!(
                said.contains("made elsewhere") && said.contains(&how),
                "{said}"
            );
            if !project {
                c.app.project_path = None;
            }
            if destroy {
                handle_command(&mut c.app, Command::Destroy, &c.tx).await;
            }
            c.app.should_quit = true;
            shut_down(&mut c.app, &mut c.rx, None).await;
            c.untouched(&clone);
            if destroy || !project {
                continue;
            }
            let saved = sandbox::session::Session::list(&of);
            let session = saved[0].session.clone();
            assert!(session.panels[0].made_elsewhere);
            let _ = sandbox::session::Session::delete(&of, true);
            c.app = App::new();
            c.app.project_path = Some(of);
            c.resume(&session).await;
            c.goes_on_in(&clone);
            c.ended().await;
            handle_command(&mut c.app, Command::Destroy, &c.tx).await;
            shut_down(&mut c.app, &mut c.rx, None).await;
            c.untouched(&clone);
        }
    }

    /// `/kill` saves and removes such a clone, and says whose it was and what git
    /// ignored in it. `/kill --keep-clone` and a panel that goes by itself leave it.
    #[tokio::test]
    async fn only_kill_removes_a_clone_that_was_made_elsewhere() {
        let kill = |keep_clone| Command::Kill {
            panel: None,
            keep_clone,
        };
        let key = |code: KeyCode| AppEvent::Terminal(Event::Key(code.into()));
        for (asked, again) in [(true, false), (true, true), (false, false)] {
            let (mut c, clone) = Case::joined("joined-kill").await;
            if !asked {
                std::fs::remove_file(clone.join(".env")).unwrap();
                std::fs::remove_dir_all(clone.join("node_modules")).unwrap();
            }
            handle_command(&mut c.app, kill(false), &c.tx).await;
            if asked {
                c.until("it is asked", |c| c.app.offered_kill.is_some())
                    .await;
                assert!(c.app.killing.is_none());
                c.untouched(&clone);
                let said = c.app.system_messages.last().unwrap().content.clone();
                for part in ["made elsewhere", ".env, node_modules/", "(y/n)"] {
                    assert!(said.contains(part), "{said}");
                }
                let code = KeyCode::Char(if again { 'n' } else { 'y' });
                let _ = handle_event(&mut c.app, key(code), &c.tx).await;
                assert!(c.app.offered_kill.is_none());
            }
            if again {
                c.untouched(&clone);
                assert_eq!(c.app.panels.len(), 1);
                handle_command(&mut c.app, kill(false), &c.tx).await;
            }
            c.until("it is killed", |c| c.app.panels.is_empty()).await;
            assert!(!clone.exists());
            assert_eq!(c.saved_work(), "by the agent");
            let said = &c.app.system_messages.last().unwrap().content;
            assert!(said.contains("made elsewhere"), "{said}");
            assert_eq!(said.contains(".env, node_modules/"), asked, "{said}");
        }

        let (mut c, clone) = Case::joined("joined-keep").await;
        handle_command(&mut c.app, kill(true), &c.tx).await;
        c.until("it is killed", |c| c.app.panels.is_empty()).await;
        c.untouched(&clone);
        drop(c);

        // Its console can't be read any more, though it runs.
        let (mut c, clone) = Case::joined("joined-drop").await;
        let panel_id = c.app.panels[0].panel_id;
        c.app.panels[0].set_supervisor("sbox-1".into());
        ensure_fake_running_supervisor();
        c.app.panels[0].reconnecting = true;
        c.app.panels[0].reconnect_attempts = super::super::run::MAX_RECONNECT_ATTEMPTS;
        let error = "gone".to_string();
        let end = AppEvent::ConsoleReadError { panel_id, error };
        let _ = handle_event(&mut c.app, end, &c.tx).await;
        c.app.panels[0].set_supervisor(c.name.clone());
        let down = AppEvent::PanelDown {
            panel_id,
            down: Ok(()),
        };
        let _ = handle_event(&mut c.app, down, &c.tx).await;
        assert!(c.app.panels.is_empty());
        c.untouched(&clone);
        let said = &c.app.system_messages.last().unwrap().content;
        assert!(said.contains("stays as it is"), "{said}");
    }

    /// A TUI that crashed after its sandbox ended left the clone: the next start of that
    /// name says where the project has the work.
    #[tokio::test]
    async fn the_next_start_says_where_the_work_of_an_ended_sandbox_is() {
        let (mut c, clone) = Case::with_work_and_env("end-next", "runs").await;
        let project = c.app.project_path.clone().unwrap();
        c.ends().await;
        c.backed_up().await;
        c.app = App::new();
        c.again_on(&project).await;
        c.kept_and_named(&clone, &project);
        let id = clone.file_name().unwrap().to_string_lossy();
        let said = c.app.system_messages.iter().map(|m| m.content.as_str());
        let said: String = said.collect();
        assert!(said.contains(&format!("as refs/nanosb/{id}.")), "{said}");
    }

    /// Nobody starts a sandbox while the work of its last run is saved, and `/quit` during
    /// a `/restart` that waits for that save makes no second one beside it.
    #[tokio::test]
    async fn a_start_waits_for_the_save_of_the_last_run() {
        for quits in [false, true] {
            let (mut c, clone) = Case::with_work_and_env("end-save", "runs").await;
            c.app.offered_restart = None;
            // Another program saves the clone just now, so this save takes a while.
            let id = clone.file_name().unwrap().to_string_lossy().into_owned();
            let marker = clone.with_file_name(format!(".saving-{id}"));
            let other = nanosb_platform::sys::try_lock_exclusive(&marker).unwrap();
            assert!(other.is_some());
            c.ends().await;
            let dir = sandbox_dir(&c.name);
            c.until("the save began", |_| nanosb_host::starting::under_way(&dir))
                .await;
            assert_eq!(c.saved_work(), "");
            c.until("it says what for", |_| {
                let why = nanosb_host::starting::claim(&dir).unwrap_err().to_string();
                why.contains("is being saved")
            })
            .await;
            c.restart().await;
            let start = c.app.starts.values().next().unwrap();
            let backup = start.backup.clone().unwrap();
            assert_eq!(backup.clone, clone);
            let release = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(500));
                let _ = std::fs::remove_file(&marker);
                drop(other);
            });
            if quits {
                c.app.should_quit = true;
                shut_down(&mut c.app, &mut c.rx, None).await;
                assert!(backup.asked.load(std::sync::atomic::Ordering::SeqCst));
                let project = c.app.project_path.clone().unwrap();
                let _ = sandbox::session::Session::delete(&project, true);
            } else {
                c.until("it is started", |c| c.app.starts.is_empty()).await;
                assert_eq!(c.error(), None);
            }
            release.join().unwrap();
            // Once: a second save beside it would have put the first one's aside.
            assert_eq!(c.saved_work(), "by the agent");
            c.goes_on_in(&clone);
        }
    }

    /// Nobody is told to go on in a clone that is gone, and a new one is named as new.
    #[tokio::test]
    async fn a_new_clone_for_one_that_is_gone_is_said() {
        let (mut c, clone) = Case::with_work_and_env("end-gone", "runs").await;
        c.app.offered_restart = None;
        c.down().await;
        std::fs::remove_dir_all(&clone).unwrap();
        c.ends().await;
        let said = c.app.status_message.as_ref().unwrap().0.clone();
        assert!(
            said.contains("is gone") && !said.contains("goes on"),
            "{said}"
        );
        c.app.system_messages.clear();
        handle_command(&mut c.app, Command::Reconnect, &c.tx).await;
        c.until("it is started", |c| c.app.starts.is_empty()).await;
        assert_eq!(c.error(), None);
        c.until("it is told", |c| {
            let mut said = c.app.system_messages.iter();
            said.any(|m| m.content.contains("is gone, so it works in a new clone"))
        })
        .await;
        assert_eq!(c.clones().len(), 1);
    }

    /// A panel that joins a sandbox which runs in a clone learns of it from the
    /// sandbox's records: `/env` offers the restart, which goes on in the clone.
    #[tokio::test]
    async fn a_joined_panel_knows_the_clone() {
        let (mut c, clone) = Case::with_work_and_env("env-joins", "hangs").await;
        let made = c.app.panels[0].project_mount.clone().unwrap();
        let mut config = c.app.panels[0].original_config.clone().unwrap();
        config.sandbox.env.remove("TYPED");
        c.app = App::new();
        let name = c.name.clone();
        add_agent_from_config(&mut c.app, &name, config, &c.tx);
        c.until("it joined", |c| c.app.starts.is_empty()).await;
        c.until("it is told", |c| {
            c.app.panels[0].supervisor_name().is_some()
        })
        .await;
        c.goes_on_in(&clone);
        let mount = c.app.panels[0].project_mount.as_ref().unwrap();
        let (project, branch) = &mount.created_branches[0];
        let own = made.source_path.canonicalize().unwrap();
        assert_eq!(project.canonicalize().unwrap(), own);
        assert_eq!(branch, &made.deferred_branch.unwrap().1);

        set_env(&mut c.app, "TYPED", "v").await;
        assert!(c.app.offered_restart.is_some());
        let force = nanosb_platform::process::StopKind::Force;
        nanosb_platform::process::terminate(c.supervisor().unwrap(), force).unwrap();
        c.down().await;
        c.restart().await;
        c.until("it is started", |c| c.app.starts.is_empty()).await;
        assert_eq!(c.error(), None);
        assert!(c.env_has_it());
        c.goes_on_in(&clone);
    }

    /// `/env` offers a restart; the sandbox then starts with the value, in the
    /// clone it had.
    #[tokio::test]
    async fn the_restart_that_env_offers_gives_the_agent_the_value() {
        let mut c = case("env", "runs").await;
        let until = Instant::now() + Duration::from_secs(20);
        while c.app.panels[0].supervisor_name().is_none() {
            assert!(Instant::now() < until, "it never ran");
            c.pump(Duration::from_millis(20)).await;
        }
        let clones = c.clones();
        assert_eq!(clones.len(), 1);
        let first = c.supervisor();
        let assignment = Some(("TYPED".to_string(), "v 1".to_string()));
        handle_command(&mut c.app, Command::Env { assignment }, &c.tx).await;
        let said = c.app.system_messages[0].content.clone();
        assert!(said.contains("Restart it now? (y/n)"), "{said}");
        assert_eq!(c.supervisor(), first, "not before the user says so");

        let y = AppEvent::Terminal(Event::Key(KeyCode::Char('y').into()));
        let _ = handle_event(&mut c.app, y, &c.tx).await;
        assert!(c.app.system_messages.is_empty());
        let until = Instant::now() + Duration::from_secs(30);
        while c.supervisor() == first || !c.app.starts.is_empty() {
            assert!(Instant::now() < until, "it was not restarted");
            c.pump(Duration::from_millis(20)).await;
            assert_eq!(c.app.panels[0].loading_error, None);
        }
        let env = std::fs::read_to_string(c.tmp.path().join("env")).unwrap();
        let env: std::collections::HashMap<String, String> = serde_json::from_str(&env).unwrap();
        assert_eq!(env.get("TYPED").map(String::as_str), Some("v 1"));
        assert_eq!(c.clones(), clones);
        let mount = c.app.panels[0].project_mount.as_ref().unwrap();
        assert_eq!(mount.worktree_base.as_ref(), clones.first());
        drop_starts(&mut c.app);
    }

    #[tokio::test]
    async fn kill_ends_it() {
        for booting in [false, true] {
            let mut c = case("kill", "starting").await;
            if booting {
                c.booting(true).await;
            }
            let kill = Command::Kill {
                panel: None,
                keep_clone: false,
            };
            handle_command(&mut c.app, kill, &c.tx).await;
            let until = Instant::now() + Duration::from_secs(30);
            while !c.app.panels.is_empty() {
                assert!(Instant::now() < until, "the panel stays");
                c.pump(Duration::from_millis(50)).await;
            }
            tokio::time::sleep(Duration::from_millis(700)).await;
            c.nothing_left();
        }
    }

    /// Ctrl+C is the way out while a `/kill` runs, and the program ends right
    /// after it: the start is undone by then, wherever it was.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn leaving_during_a_kill_waits_until_it_is_undone() {
        for at in ["not begun", "being prepared", "booting"] {
            let mut c = case("kill-leave", "starting").await;
            let dir = sandbox_dir(&c.name);
            match at {
                "being prepared" => {
                    let until = Instant::now() + Duration::from_secs(20);
                    while !dir.join("start.lock").exists() {
                        assert!(Instant::now() < until, "it never started");
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                }
                "booting" => c.booting(true).await,
                _ => {}
            }
            let kill = Command::Kill {
                panel: None,
                keep_clone: false,
            };
            handle_command(&mut c.app, kill, &c.tx).await;
            c.app.should_quit = true;
            shut_down(&mut c.app, &mut c.rx, None).await;
            println!("{at}");
            c.nothing_left();
            let _ = sandbox::session::Session::delete(&c.app.project_path.clone().unwrap(), true);
        }
    }
}

#[test]
fn theme_names_match_parser_theme_names() {
    assert_eq!(super::theme::ALL_THEME_NAMES, commands::THEME_NAMES);
    for n in commands::THEME_NAMES {
        assert!(n.parse::<super::theme::ThemeName>().is_ok(), "{n}");
    }
}

// ── TTY-3 (#291): split exec PTY reader/writer ───────────────────────────────

mod exec_pty_split {
    use std::time::{Duration, Instant};

    use tokio::sync::mpsc;

    use super::super::event::AppEvent;
    use super::super::terminal::connect_exec_pty;
    use super::super::test_support::{spawn_fake_exec_agent, FakeScript, Histogram};

    async fn connect(
        path: std::path::PathBuf,
    ) -> (
        super::super::terminal::TerminalHandle,
        mpsc::UnboundedReceiver<AppEvent>,
    ) {
        let (tx, rx) = mpsc::unbounded_channel();
        let h = connect_exec_pty(path, "sh".into(), vec![], 80, 24, 7, tx)
            .await
            .expect("connect");
        (h, rx)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exec_pty_keystroke_reaches_silent_agent_fast() {
        let agent = spawn_fake_exec_agent(FakeScript::Silent);
        let (h, _rx) = connect(agent.path.clone()).await;
        let mut hist = Histogram::default();
        for i in 0..50 {
            let before = agent.received_len();
            let t0 = Instant::now();
            h.write_tx.send(vec![b'x']).unwrap();
            assert!(agent.wait_for_frames(before + 1, Duration::from_secs(2)));
            hist.push(agent.received.lock().unwrap()[before].0 - t0);
            tokio::time::sleep(Duration::from_millis(1 + i % 7)).await;
        }
        assert!(
            hist.p50() < Duration::from_millis(5),
            "median keystroke latency {:?} (must not wait on a read timeout)",
            hist.p50()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exec_pty_resize_while_streaming_and_idle() {
        let agent = spawn_fake_exec_agent(FakeScript::Burst {
            total: 2 << 20,
            chunk: 4096,
        });
        let (h, mut rx) = connect(agent.path.clone()).await;
        // While the burst is streaming.
        h.resize_tx.send((100, 30)).unwrap();
        loop {
            match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
                Ok(Some(AppEvent::TerminalData { data, .. })) if data == b"END-MARKER" => break,
                Ok(Some(_)) => {}
                other => panic!("stream ended early: {:?}", other.is_ok()),
            }
        }
        // While idle.
        h.resize_tx.send((120, 40)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while agent.resizes().len() < 2 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        assert_eq!(agent.resizes(), vec![(100, 30), (120, 40)]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exec_pty_paste_1mib_in_order() {
        let agent = spawn_fake_exec_agent(FakeScript::Silent);
        let (h, _rx) = connect(agent.path.clone()).await;
        let mut expected = String::new();
        for i in 0..256 {
            let piece: String =
                std::iter::repeat_n(char::from(b'a' + (i % 26) as u8), 4096).collect();
            expected.push_str(&piece);
            h.write_tx.send(piece.into_bytes()).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while agent.stdin_data().len() < expected.len() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(agent.stdin_data(), expected);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exec_pty_threads_exit_when_handle_dropped() {
        let agent = spawn_fake_exec_agent(FakeScript::Silent);
        let (h, mut rx) = connect(agent.path.clone()).await;
        drop(h);
        let deadline = Instant::now() + Duration::from_secs(1);
        while !agent.eof.load(std::sync::atomic::Ordering::SeqCst) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        assert!(
            agent.eof.load(std::sync::atomic::Ordering::SeqCst),
            "agent never saw EOF after the panel dropped its handle"
        );
        // The reader reports the end of the session and its task finishes.
        let ev = tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .expect("reader did not finish");
        assert!(matches!(
            ev,
            Some(AppEvent::TerminalDisconnected { .. }) | None
        ));
    }

    /// TTY-9 (#297) item 1: a hostile guest announcing a 4 GiB frame is
    /// rejected from the header alone; the attach fails with an error the
    /// panel can show, and nothing is allocated.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exec_pty_oversized_frame_is_rejected() {
        let agent = spawn_fake_exec_agent(FakeScript::OversizedLen);
        let (tx, _rx) = mpsc::unbounded_channel();
        let t0 = Instant::now();
        let err = connect_exec_pty(agent.path.clone(), "sh".into(), vec![], 80, 24, 7, tx)
            .await
            .err()
            .expect("attach must fail");
        assert!(err.contains("too large"), "{err}");
        assert!(t0.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exec_pty_split_frame_does_not_desync() {
        let agent = spawn_fake_exec_agent(FakeScript::SplitFrame {
            delay: Duration::from_millis(200),
        });
        let (_h, mut rx) = connect(agent.path.clone()).await;
        let mut got = Vec::new();
        while got.len() < 2 {
            match tokio::time::timeout(Duration::from_secs(3), rx.recv()).await {
                Ok(Some(AppEvent::TerminalData { data, .. })) => got.push(data),
                Ok(Some(AppEvent::TerminalDisconnected { error, .. })) => {
                    panic!("session lost: {:?}", error)
                }
                Ok(Some(_)) => {}
                other => panic!("no data: timed out = {}", other.is_err()),
            }
        }
        assert_eq!(got, vec![b"first".to_vec(), b"second".to_vec()]);
    }
}

// ── TTY-2 (#290): redraw on terminal output with frame pacing ────────────────

mod frame_pacing {
    use std::time::Duration;

    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use tokio::sync::mpsc;

    use super::super::app::{AgentPanel, App, PanelMode};
    use super::super::event::AppEvent;
    use super::super::frame_pacer::FramePacer;
    use super::super::run::drive;
    use super::super::terminal::PanelTerminal;
    use super::screen_text;

    struct Rig {
        app: App,
        terminal: Terminal<TestBackend>,
        tx: mpsc::UnboundedSender<AppEvent>,
        rx: mpsc::UnboundedReceiver<AppEvent>,
        pacer: FramePacer,
        panel_id: u64,
    }

    impl Rig {
        fn new() -> Self {
            let mut app = App::new();
            let mut panel = AgentPanel::new("claude");
            panel.mode = PanelMode::Terminal;
            panel.terminal = Some(PanelTerminal::new(100, 20));
            let panel_id = panel.panel_id;
            app.panels.push(panel);
            app.focused_panel = 0;
            app.show_welcome = false;
            let (tx, rx) = mpsc::unbounded_channel();
            Rig {
                app,
                terminal: Terminal::new(TestBackend::new(120, 40)).unwrap(),
                tx,
                rx,
                pacer: FramePacer::default(),
                panel_id,
            }
        }

        fn data(&self, bytes: &[u8]) {
            self.tx
                .send(AppEvent::TerminalData {
                    panel_id: self.panel_id,
                    data: bytes.to_vec(),
                })
                .unwrap();
        }

        /// Run the real main loop for `ms` of (paused) time.
        async fn run_for(&mut self, ms: u64) {
            let fut = drive(
                &mut self.terminal,
                &mut self.app,
                &mut self.rx,
                &self.tx,
                &mut self.pacer,
            );
            let r = tokio::time::timeout(Duration::from_millis(ms), fut).await;
            assert!(r.is_err(), "drive exited early: {:?}", r.ok());
        }

        fn draws(&mut self) -> usize {
            self.terminal.get_frame().count()
        }

        fn screen(&self) -> String {
            screen_text(self.terminal.backend().buffer())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn terminal_data_triggers_draw_without_tick() {
        let mut rig = Rig::new();
        rig.run_for(50).await; // settle: initial frame
        let before = rig.draws();
        rig.data(b"echo-x");
        // Well under the 250 ms Tick; no Tick task exists in this test at all.
        rig.run_for(20).await;
        assert!(
            rig.draws() > before,
            "terminal output did not trigger a draw"
        );
        assert!(rig.screen().contains("echo-x"), "{}", rig.screen());
    }

    #[tokio::test(start_paused = true)]
    async fn burst_of_1000_chunks_bounded_draws() {
        let mut rig = Rig::new();
        rig.run_for(50).await;
        let before = rig.draws();
        for _ in 0..999 {
            rig.data(b".");
        }
        rig.data(b"\r\nEND-MARKER");
        rig.run_for(100).await;
        let draws = rig.draws() - before;
        assert!(
            (1..=3).contains(&draws),
            "1000 queued chunks caused {draws} draws"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn last_chunk_of_burst_is_rendered() {
        let mut rig = Rig::new();
        rig.run_for(50).await;
        // Two bursts inside one frame interval: the second lands while the
        // pacer defers, and must still be drawn with no further event.
        rig.data(b"first-burst ");
        rig.run_for(1).await;
        rig.data(b"END-MARKER");
        rig.run_for(100).await;
        assert!(rig.screen().contains("END-MARKER"), "{}", rig.screen());
    }

    #[tokio::test(start_paused = true)]
    async fn url_split_across_chunks_detected_once() {
        let mut rig = Rig::new();
        rig.run_for(50).await;
        rig.data(b"Open https://claude.ai/oauth/auth");
        rig.data(b"orize?client_id=abc&state=");
        // Agents print a prompt after the URL; a URL that ends the screen is
        // deferred as possibly incomplete (existing extractor behavior).
        rig.data(b"xyz\r\n\r\nPaste code here if prompted >");
        rig.run_for(50).await;
        let panel = &rig.app.panels[0];
        assert_eq!(panel.pending_urls.len(), 1, "{:?}", panel.pending_urls);
        let (url, _) = panel.pending_urls.values().next().unwrap();
        assert_eq!(
            url,
            "https://claude.ai/oauth/authorize?client_id=abc&state=xyz"
        );
        assert!(!panel.url_scan_dirty);
    }
}

// ── TTY-8 (#296) / TTY-6 (#294): persistent exec sessions, exact bytes ─────

mod exec_sessions {
    use std::sync::Arc;
    use std::time::Duration;

    use tokio::sync::mpsc;

    use super::super::app::{AgentPanel, App, PanelMode};
    use super::super::event::AppEvent;
    use super::super::run::handle_event;
    use super::super::terminal::{
        connect_exec_pty, connect_exec_pty_resume, ExecSessionTrack, TerminalHandle,
    };
    use super::super::test_support::{spawn_fake_exec_agent, spawn_fake_session_agent, FakeScript};

    /// Collect `TerminalData` until `needle` shows up (or 3 s pass).
    async fn read_until(rx: &mut mpsc::UnboundedReceiver<AppEvent>, needle: &[u8]) -> Vec<u8> {
        let mut seen = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while !seen.windows(needle.len()).any(|w| w == needle) {
            let ev = tokio::time::timeout_at(deadline, rx.recv())
                .await
                .unwrap_or_else(|_| panic!("never saw {:?}; got {:?}", needle, seen))
                .expect("channel open");
            if let AppEvent::TerminalData { data, .. } = ev {
                seen.extend_from_slice(&data);
            }
        }
        seen
    }

    async fn open(
        path: std::path::PathBuf,
        resume: Option<Arc<ExecSessionTrack>>,
    ) -> (TerminalHandle, mpsc::UnboundedReceiver<AppEvent>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let h = connect_exec_pty_resume(path, "claude".into(), vec![], 80, 24, 3, tx, resume)
            .await
            .expect("connect");
        (h, rx)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn new_panel_opens_a_persistent_session() {
        let agent = spawn_fake_session_agent();
        let (h, mut rx) = open(agent.path.clone(), None).await;
        let track = h.exec_session.clone().expect("session-capable guest");
        assert_eq!(track.id, "s1");
        h.write_tx.send(b"abc".to_vec()).unwrap();
        read_until(&mut rx, b"abc").await;
        assert_eq!(agent.opens(), 1);
        assert!(agent.wait(Duration::from_secs(2), |_| track.offset() == 3));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reconnect_attaches_by_id_and_replays_only_missed_output() {
        let agent = spawn_fake_session_agent();
        let (h, mut rx) = open(agent.path.clone(), None).await;
        let track = h.exec_session.clone().unwrap();
        h.write_tx.send(b"abc".to_vec()).unwrap();
        read_until(&mut rx, b"abc").await;
        assert!(agent.wait(Duration::from_secs(2), |_| track.offset() == 3));

        drop(h); // connection lost; the agent keeps running in the guest
        assert!(agent.wait(Duration::from_secs(2), |a| !a.is_attached()));
        agent.inject(b"late-output");

        let (h2, mut rx2) = open(agent.path.clone(), Some(track.clone())).await;
        let seen = read_until(&mut rx2, b"late-output").await;
        assert!(!seen.windows(3).any(|w| w == b"abc"), "old output replayed");
        assert_eq!(agent.opens(), 1, "no second agent process");
        assert_eq!(agent.attaches(), vec![("s1".to_string(), 3)]);
        assert_eq!(h2.exec_session.unwrap().id, "s1");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reconnect_falls_back_when_session_gone() {
        let agent = spawn_fake_session_agent();
        let (h, _rx) = open(agent.path.clone(), None).await;
        let track = h.exec_session.clone().unwrap();
        drop(h);
        assert!(agent.wait(Duration::from_secs(2), |a| !a.is_attached()));
        agent.forget_session();

        let (h2, _rx2) = open(agent.path.clone(), Some(track)).await;
        assert!(h2.exec_session.is_some());
        assert_eq!(agent.opens(), 2, "a fresh agent is started");
        assert!(agent.attaches().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fresh_attach_adopts_detached_session_with_full_replay() {
        // A TUI that was killed left its agent running detached.
        let agent = spawn_fake_session_agent();
        let (h, mut rx) = open(agent.path.clone(), None).await;
        h.write_tx.send(b"screen-state".to_vec()).unwrap();
        read_until(&mut rx, b"screen-state").await;
        drop(h);
        assert!(agent.wait(Duration::from_secs(2), |a| !a.is_attached()));

        let (h2, mut rx2) = open(agent.path.clone(), None).await;
        read_until(&mut rx2, b"screen-state").await;
        assert_eq!(agent.opens(), 1);
        assert_eq!(agent.attaches(), vec![("s1".to_string(), 0)]);
        assert_eq!(h2.exec_session.unwrap().offset(), 12);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn old_guest_runs_agent_without_session() {
        let agent = spawn_fake_exec_agent(FakeScript::EchoStdin);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let h = connect_exec_pty(agent.path.clone(), "sh".into(), vec![], 80, 24, 3, tx)
            .await
            .expect("connect");
        assert!(h.exec_session.is_none());
        h.write_tx.send(b"v1-ok".to_vec()).unwrap();
        read_until(&mut rx, b"v1-ok").await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exec_pty_non_utf8_input_reaches_agent_exact() {
        let agent = spawn_fake_session_agent();
        let (h, _rx) = open(agent.path.clone(), None).await;
        let bytes = vec![0xff, 0x1b, b'[', 0x80, 0xc3];
        h.write_tx.send(bytes.clone()).unwrap();
        assert!(agent.wait(Duration::from_secs(2), |a| a.stdin() == bytes));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exec_pty_non_utf8_input_reaches_v1_agent_as_b64() {
        let agent = spawn_fake_exec_agent(FakeScript::Silent);
        let (tx, _rx) = mpsc::unbounded_channel();
        let h = connect_exec_pty(agent.path.clone(), "sh".into(), vec![], 80, 24, 3, tx)
            .await
            .expect("connect");
        h.write_tx.send(vec![0xff, b'q']).unwrap();
        assert!(agent.wait_for_frames(1, Duration::from_secs(2)));
        let frame = agent.received.lock().unwrap()[0].1.clone();
        assert_eq!(
            nanosb_protocol::base64_decode(frame["data_b64"].as_str().unwrap()).unwrap(),
            vec![0xff, b'q']
        );
    }

    #[tokio::test]
    async fn terminal_connected_records_exec_session() {
        let mut app = App::new();
        let mut panel = AgentPanel::new("claude");
        panel.mode = PanelMode::Loading;
        let panel_id = panel.panel_id;
        app.panels.push(panel);
        let (write_tx, _w) = mpsc::unbounded_channel();
        let (resize_tx, _r) = mpsc::unbounded_channel();
        let (tx, _rx) = mpsc::unbounded_channel();
        let handle = TerminalHandle {
            write_tx,
            resize_tx,
            exec_session: Some(Arc::new(ExecSessionTrack::new("s7", 99))),
        };
        let _ = handle_event(
            &mut app,
            AppEvent::TerminalConnected { panel_id, handle },
            &tx,
        )
        .await;
        let track = app.panels[0].exec_session.clone().expect("recorded");
        assert_eq!((track.id.as_str(), track.offset()), ("s7", 99));
        assert_eq!(app.panels[0].mode, PanelMode::Terminal);
    }

    /// TTY-4 (#292): the first attach goes out immediately once the
    /// supervisor reports ready (was a fixed 300 ms sleep, then 1 s steps).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn attach_attempts_immediately_on_supervisor_ready() {
        let agent = spawn_fake_session_agent();
        let mut app = App::new();
        let panel = AgentPanel::new("claude");
        let panel_id = panel.panel_id;
        app.panels.push(panel);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let t0 = tokio::time::Instant::now();
        let _ = handle_event(
            &mut app,
            AppEvent::SupervisorReady {
                panel_id,
                name: "sb-test".into(),
                short_id: "abc".into(),
                project_mount: None,
                joined: false,
                exec_pty: Some((agent.path.clone(), "claude".into(), vec![])),
            },
            &tx,
        )
        .await;
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
                .await
                .expect("attach within 2 s")
                .expect("channel open");
            if let AppEvent::TerminalConnected { handle, .. } = ev {
                assert_eq!(handle.exec_session.unwrap().id, "s1");
                break;
            }
        }
        assert!(
            t0.elapsed() < Duration::from_millis(200),
            "attach took {:?}",
            t0.elapsed()
        );
    }
}

// ── TTY-10 (#298): no SSH wording for the exec-backed terminal ─────────────

#[test]
fn terminal_status_bar_and_help_do_not_mention_ssh() {
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Terminal;
    panel.terminal = Some(PanelTerminal::new(80, 20));
    app.panels.push(panel);
    app.focused_panel = 0;
    app.show_welcome = false;
    app.input_focus = super::app::InputFocus::Panel;
    let text = render_screen(&mut app, 120, 30);
    assert!(
        text.contains("Terminal"),
        "status bar shows the terminal mode:\n{text}"
    );
    assert!(!text.contains("SSH"), "no SSH wording on screen:\n{text}");

    let reconnect = commands::HELP_ENTRIES
        .iter()
        .find(|e| e.pattern.starts_with("/reconnect"))
        .expect("/reconnect help entry");
    assert_eq!(reconnect.description, "Reconnect the panel's terminal");
    assert!(!commands::format_help().contains("SSH"));
}

mod interactive_exec_wiring {
    use super::super::terminal::pty_exec_options;
    use nanosb_host::agent::wire_interactive_exec;
    use std::path::Path;

    #[test]
    fn interactive_docker_runs_agent_resident_with_idle_workload() {
        let mut rc = runtime::config::SandboxConfig {
            docker: Some(runtime::config::DockerConfig {
                enabled: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        wire_interactive_exec(
            &mut rc,
            "/agent/exec-agent".into(),
            Path::new("/s/exec.sock"),
        );
        assert_eq!(rc.vsock_socket.as_deref(), Some("/s/exec.sock"));
        assert_eq!(rc.vsock_port, Some(crate::deploy::EXEC_VSOCK_PORT));
        assert_eq!(rc.exec_agent.as_deref(), Some("/agent/exec-agent"));
        assert_eq!(rc.command.as_deref(), Some("/agent/exec-agent"));
        assert_eq!(rc.command_args, vec!["idle".to_string()]);
    }

    #[test]
    fn interactive_without_docker_keeps_agent_as_pid1() {
        let mut rc = runtime::config::SandboxConfig::default();
        wire_interactive_exec(
            &mut rc,
            "/agent/exec-agent".into(),
            Path::new("/s/exec.sock"),
        );
        assert_eq!(rc.vsock_socket.as_deref(), Some("/s/exec.sock"));
        assert_eq!(rc.exec_agent, None);
        assert_eq!(rc.command.as_deref(), Some("/agent/exec-agent"));
        assert_eq!(
            rc.command_args,
            vec![crate::deploy::EXEC_VSOCK_PORT.to_string()]
        );
    }

    #[test]
    fn pty_session_requests_workload_user() {
        let o = pty_exec_options(120, 40);
        assert!(o.tty);
        assert!(o.workload_user);
        assert_eq!((o.cols, o.rows), (120, 40));
        assert_eq!(
            o.env.get("TERM").map(String::as_str),
            Some("xterm-256color")
        );
        assert_eq!(
            o.env.get("COLORTERM").map(String::as_str),
            Some("truecolor")
        );
        assert_eq!(o.env.get("COLORFGBG").map(String::as_str), Some("15;0"));
        let z = pty_exec_options(0, 0);
        assert_eq!((z.cols, z.rows), (1, 1));
    }
}

#[tokio::test]
async fn panel_command_output_shows_over_a_terminal_panel() {
    // `/disk` reports through the panel; a terminal panel renders its PTY,
    // not chat history, so the report must show as a popup.
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Terminal;
    panel.terminal = Some(PanelTerminal::new(80, 24));
    app.panels.push(panel);
    app.focused_panel = 0;
    app.show_welcome = false;
    let (tx, _rx) = mpsc::unbounded_channel::<AppEvent>();
    handle_command(&mut app, Command::Disk, &tx).await;
    assert!(app.panels[0].chat_history.is_empty());
    assert!(
        app.system_messages
            .iter()
            .any(|m| m.content.contains("nanosb state disk usage")),
        "{:?}",
        app.system_messages
    );
    let text = render_screen(&mut app, 100, 40);
    assert!(text.contains("nanosb state disk usage"), "{text}");
}

#[tokio::test]
async fn unbound_ctrl_letter_is_not_text_but_altgr_is() {
    use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    let mut app = App::new();
    let (tx, _rx) = mpsc::unbounded_channel::<AppEvent>();
    let key = |c, m| AppEvent::Terminal(Event::Key(KeyEvent::new(KeyCode::Char(c), m)));
    // Ctrl+G with the global bar focused: no 'g' typed.
    handle_event(&mut app, key('g', KeyModifiers::CONTROL), &tx).await;
    assert_eq!(app.global_input.text(), "");
    // AltGr (Ctrl+Alt on Windows) types the character.
    let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
    handle_event(&mut app, key('@', altgr), &tx).await;
    handle_event(&mut app, key('x', KeyModifiers::NONE), &tx).await;
    assert_eq!(app.global_input.text(), "@x");
}

// ── Agent icons (profiles from registries/agents/agents.yaml) ───────────────

/// App with one Loading panel per agent name, sidebar shown, icons on.
fn app_with_agents(names: &[&str]) -> App {
    let mut app = App::new();
    for name in names {
        let mut panel = AgentPanel::new(name);
        panel.mode = PanelMode::Loading;
        app.panels.push(panel);
    }
    app.focused_panel = 0;
    app.show_welcome = false;
    app.show_sandbox_sidebar = true;
    app.settings.ui.agent_icons = true;
    app
}

/// First cell whose symbol is `glyph`, as (x, y).
fn find_glyph(buf: &Buffer, glyph: &str, min_x: u16) -> Option<(u16, u16)> {
    for y in 0..buf.area.height {
        for x in min_x..buf.area.width {
            if buf.cell((x, y)).unwrap().symbol() == glyph {
                return Some((x, y));
            }
        }
    }
    None
}

/// Text of screen row `y`.
fn row_text(buf: &Buffer, y: u16) -> String {
    (0..buf.area.width)
        .map(|x| buf.cell((x, y)).unwrap().symbol())
        .collect()
}

#[test]
fn sidebar_shows_agent_glyph() {
    let mut app = app_with_agents(&["claude"]);
    let text = render_screen(&mut app, 120, 40);
    // Sidebar row: "[0] ◌ ✻ Claude Code"
    let sidebar_has = text
        .lines()
        .any(|l| l.contains("[0]") && l.contains("✻ Claude Code"));
    assert!(sidebar_has, "sidebar should show '✻ Claude Code': {text}");
}

#[test]
fn sidebar_glyph_uses_brand_color() {
    let mut app = app_with_agents(&["claude"]);
    let backend = render_backend(&mut app, 120, 40);
    let buf = backend.buffer();
    let (x, y) = find_glyph(buf, "✻", 84).expect("glyph rendered");
    assert_eq!(
        buf.cell((x, y)).unwrap().fg,
        ratatui::style::Color::Rgb(0xD9, 0x77, 0x57)
    );
}

#[test]
fn codex_glyph_uses_theme_text() {
    let mut app = app_with_agents(&["codex"]);
    let backend = render_backend(&mut app, 120, 40);
    let buf = backend.buffer();
    let (x, y) = find_glyph(buf, "❂", 84).expect("glyph rendered");
    assert_eq!(buf.cell((x, y)).unwrap().fg, app.theme.text);
}

#[test]
fn tab_strip_shows_glyph_and_display_name() {
    let mut app = app_with_agents(&["claude", "gemini"]);
    let backend = render_backend(&mut app, 120, 40);
    let tabs = row_text(backend.buffer(), 1);
    assert!(tabs.contains("✻ Claude Code"), "tab row: {tabs:?}");
    assert!(tabs.contains("❈ Gemini CLI"), "tab row: {tabs:?}");
    // The active tab keeps the brand colour on its glyph.
    let x = (0..120u16)
        .find(|&x| backend.buffer().cell((x, 1)).unwrap().symbol() == "✻")
        .unwrap();
    assert_eq!(
        backend.buffer().cell((x, 1)).unwrap().fg,
        ratatui::style::Color::Rgb(0xD9, 0x77, 0x57)
    );
}

#[test]
fn agent_glyphs_do_not_clash_with_ui_symbols() {
    // The nanosandbox logo (✦) and panel status markers must stay distinct
    // from every agent glyph.
    for p in sandbox::agent_profiles::all() {
        for ui in ["\u{2726}", "●", "○", "◌", "◻", "▶", "✓", "✗"] {
            assert_ne!(p.glyph, ui, "{} glyph clashes with UI symbol", p.id);
        }
    }
}

#[test]
fn icons_off_hides_glyphs() {
    let mut app = app_with_agents(&["claude"]);
    app.settings.ui.agent_icons = false;
    let text = render_screen(&mut app, 120, 40);
    assert!(text.contains("Claude Code"), "name still shown: {text}");
    assert!(!text.contains('✻'), "no glyph when icons are off: {text}");
}

#[test]
fn custom_display_name_wins() {
    let mut app = app_with_agents(&["claude"]);
    app.panels[0].display_name = Some("reviewer".to_string());
    let text = render_screen(&mut app, 120, 40);
    assert!(
        text.contains("✻ reviewer"),
        "custom name with glyph: {text}"
    );
    assert!(!text.contains("Claude Code"), "{text}");
}

#[test]
fn image_panel_without_profile() {
    let mut app = app_with_agents(&["foo/bar"]);
    let backend = render_backend(&mut app, 120, 40);
    let text = screen_text(backend.buffer());
    assert!(text.contains("foo/bar"), "{text}");
    for p in sandbox::agent_profiles::all() {
        assert!(
            !text.contains(p.glyph.as_str()),
            "no glyph for unknown agent: {text}"
        );
    }
}

#[test]
fn narrow_many_tabs_renders() {
    let mut app = app_with_agents(&[
        "claude",
        "codex",
        "oh-my-openagent",
        "oh-my-codex",
        "oh-my-claude",
        "gemini",
    ]);
    app.show_sandbox_sidebar = false;
    let backend = render_backend(&mut app, 40, 20);
    let tabs = row_text(backend.buffer(), 1);
    assert!(
        tabs.contains("Claude"),
        "active tab label visible: {tabs:?}"
    );
}

#[test]
fn add_help_lists_glyphs() {
    assert!(commands::format_supported_agents(true).starts_with("✻ claude, ⟁ goose, ❂ codex"));
}

#[test]
fn add_help_without_glyphs() {
    assert!(commands::format_supported_agents(false).starts_with("claude, goose, codex"));
}

#[test]
fn add_unknown_agent_error_follows_icon_setting() {
    match commands::parse_command_with_icons("/add nope", true) {
        ParseResult::Err(msg) => assert!(msg.contains("✻ claude"), "{msg}"),
        _ => panic!("expected error"),
    }
    match commands::parse_command_with_icons("/add nope", false) {
        ParseResult::Err(msg) => {
            assert!(msg.contains("claude, goose"), "{msg}");
            assert!(!msg.contains('✻'), "{msg}");
        }
        _ => panic!("expected error"),
    }
}

// ── /icons ───────────────────────────────────────────────────────────────────

#[test]
fn parse_icons_variants() {
    assert!(matches!(
        commands::parse_command_verbose("/icons"),
        ParseResult::Ok(Command::Icons { enabled: None })
    ));
    assert!(matches!(
        commands::parse_command_verbose("/icons on"),
        ParseResult::Ok(Command::Icons {
            enabled: Some(true)
        })
    ));
    assert!(matches!(
        commands::parse_command_verbose("/icons off"),
        ParseResult::Ok(Command::Icons {
            enabled: Some(false)
        })
    ));
    match commands::parse_command_verbose("/icons maybe") {
        ParseResult::Err(msg) => assert!(msg.contains("/icons [on|off]"), "{msg}"),
        _ => panic!("expected usage error"),
    }
}

#[test]
fn help_lists_icons() {
    assert!(commands::HELP_ENTRIES
        .iter()
        .any(|e| e.pattern == "/icons [on|off]"));
}

#[tokio::test]
async fn icons_command_toggles_rendering() {
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut app = app_with_agents(&["claude"]);

    handle_command(
        &mut app,
        Command::Icons {
            enabled: Some(false),
        },
        &tx,
    )
    .await;
    assert!(!app.settings.ui.agent_icons);
    assert_eq!(
        app.status_message.as_ref().map(|(m, _)| m.as_str()),
        Some("Agent icons off.")
    );
    assert!(!render_screen(&mut app, 120, 40).contains('✻'));

    handle_command(
        &mut app,
        Command::Icons {
            enabled: Some(true),
        },
        &tx,
    )
    .await;
    assert_eq!(
        app.status_message.as_ref().map(|(m, _)| m.as_str()),
        Some("Agent icons on.")
    );
    assert!(render_screen(&mut app, 120, 40).contains("✻ Claude Code"));

    handle_command(&mut app, Command::Icons { enabled: None }, &tx).await;
    assert_eq!(
        app.status_message.as_ref().map(|(m, _)| m.as_str()),
        Some("Agent icons are on.")
    );
}

#[test]
fn add_default_display_name_shows_product_name() {
    // `/add claude` (no --name) stores display_name = "claude"; the label must
    // still be the profile's product name.
    let mut app = app_with_agents(&["claude"]);
    app.panels[0].display_name = Some("claude".to_string());
    let backend = render_backend(&mut app, 120, 40);
    let tabs = row_text(backend.buffer(), 1);
    assert!(tabs.contains("✻ Claude Code"), "tab row: {tabs:?}");
}

#[test]
fn focused_last_tab_stays_visible_when_tabs_overflow() {
    let mut app = app_with_agents(&[
        "claude",
        "codex",
        "oh-my-openagent",
        "oh-my-codex",
        "oh-my-claude",
        "gemini",
    ]);
    app.show_sandbox_sidebar = false;
    app.focused_panel = 5;
    for width in [60u16, 100] {
        let backend = render_backend(&mut app, width, 20);
        let tabs = row_text(backend.buffer(), 1);
        assert!(
            tabs.contains("❈ Gemini CLI"),
            "focused tab must be visible at width {width}: {tabs:?}"
        );
    }
}

#[test]
fn tabs_that_fit_are_all_shown() {
    let mut app = app_with_agents(&["claude", "codex"]);
    app.show_sandbox_sidebar = false;
    app.focused_panel = 1;
    let backend = render_backend(&mut app, 120, 20);
    let tabs = row_text(backend.buffer(), 1);
    assert!(
        tabs.contains("✻ Claude Code") && tabs.contains("❂ Codex"),
        "{tabs:?}"
    );
}

// ─── Pre-launch check (`run_tui`, the same checks as `nanosb doctor`) ───

mod prelaunch {
    use super::prelaunch_report;
    use nanosb_host::doctor::{Check, Status};

    fn check(id: &str, name: &str, status: Status, msg: &str) -> Check {
        Check {
            id: id.into(),
            name: name.into(),
            status,
            message: msg.into(),
            fix: None,
            command: None,
        }
    }

    #[test]
    fn all_ok_starts_the_tui() {
        let checks = vec![
            check("platform", "Platform", Status::Ok, "macOS 15.2 · arm64"),
            check(
                "libkrunfw",
                "VM firmware",
                Status::Ok,
                "found (/x/libkrunfw.5.dylib)",
            ),
        ];
        let (lines, ok) = prelaunch_report(&checks);
        assert!(ok);
        assert_eq!(lines[0], "  [v] Platform: macOS 15.2 · arm64");
        assert_eq!(lines[1], "  [v] VM firmware: found (/x/libkrunfw.5.dylib)");
        assert_eq!(lines.last().unwrap(), "Ready. Starting TUI...");
    }

    #[test]
    fn a_warning_shows_its_fix_and_still_starts() {
        let mut gv = check(
            "gvproxy",
            "Network helper",
            Status::Warn,
            "gvproxy not found.",
        );
        gv.fix = Some("Install it.".into());
        gv.command = Some("install-deps.sh".into());
        let (lines, ok) = prelaunch_report(&[gv]);
        assert!(ok);
        assert_eq!(
            &lines[..3],
            [
                "  [!] Network helper: gvproxy not found.",
                "      Fix: Install it.",
                "      install-deps.sh"
            ]
        );
    }

    #[test]
    fn a_failed_check_stops_the_launch_and_points_at_doctor() {
        let mut kvm = check("kvm", "KVM", Status::Fail, "You cannot use /dev/kvm.");
        kvm.command = Some("sudo usermod -aG kvm $USER".into());
        let ok_row = check("platform", "Platform", Status::Ok, "Linux 6.8 · x86_64");
        let (lines, ok) = prelaunch_report(&[ok_row, kvm]);
        assert!(!ok);
        assert!(lines.contains(&"  [x] KVM: You cannot use /dev/kvm.".to_string()));
        assert!(lines.contains(&"      sudo usermod -aG kvm $USER".to_string()));
        assert!(!lines.iter().any(|l| l.contains("Starting TUI")));
        assert_eq!(
            lines.last().unwrap(),
            "Run 'nanosb doctor' for full details."
        );
    }

    #[test]
    fn an_ok_check_never_prints_a_fix() {
        let mut c = check("platform", "Platform", Status::Ok, "ok");
        c.fix = Some("never shown".into());
        let (lines, _) = prelaunch_report(&[c]);
        assert!(!lines.iter().any(|l| l.contains("never shown")));
    }
    /// Windows: the runtime's machine checks reach the pre-launch report
    /// through `crate::doctor`, each failed one with its own fix.
    #[test]
    fn windows_machine_checks_stop_the_launch_with_their_fix() {
        use sandbox::validation::{CheckStatus, ValidationResult};
        let mut v = ValidationResult::default();
        v.push_check("arch", "Architecture", CheckStatus::Pass, "x64", None);
        v.push_check(
            "hypervisor_platform",
            "Windows Hypervisor Platform",
            CheckStatus::Fail,
            "not enabled",
            Some("Turn on Windows Hypervisor Platform, then restart Windows.".into()),
        );
        let (lines, ok) = prelaunch_report(&crate::doctor::checks_from_validation(&v));
        assert!(!ok);
        assert_eq!(lines[0], "  [v] Architecture: x64");
        assert_eq!(lines[1], "  [x] Windows Hypervisor Platform: not enabled");
        assert_eq!(
            lines[2],
            "      Fix: Turn on Windows Hypervisor Platform, then restart Windows."
        );
    }
}
