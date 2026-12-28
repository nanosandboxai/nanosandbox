//! Renderer that draws the TUI frames.

use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Clear, List, ListItem, Paragraph, Scrollbar, ScrollbarOrientation,
    ScrollbarState, Tabs, Wrap,
};
use ratatui::Frame;

use super::app::{AgentPanel, App, InputFocus, MouseSelection, PanelMode, SidebarFilesTab};
use super::commands::autocomplete;
use super::host_capacity::format_bytes;
use super::theme::{Theme, ThemeName};

/// Maximum number of visual lines the input area can grow to.
const MAX_INPUT_HEIGHT: u16 = 10;

/// Render a full TUI frame based on the current application state.
pub fn render(frame: &mut Frame, app: &mut App) {
    let theme = app.theme;

    // Paint the theme background on the entire frame.
    let bg = Block::default().style(Style::new().bg(theme.background).fg(theme.text));
    frame.render_widget(bg, frame.area());

    // Compute dynamic global input height.
    let global_content_width = (frame.area().width as usize).saturating_sub(3).max(1);
    let global_input_height = if app.input_focus == InputFocus::Global {
        (app.global_input.visual_line_count(global_content_width) as u16).clamp(1, MAX_INPUT_HEIGHT)
    } else {
        1
    };

    let show_header = app.visible_panel_count() == 0;
    let is_branded = matches!(
        app.theme_name,
        ThemeName::Nanosandbox | ThemeName::NanosandboxLight
    );

    let (body_area, global_input_area, status_area) = if show_header {
        let header_height = if is_branded { 7 } else { 5 };
        let [header_area, body_area, global_input_area, status_area] = Layout::vertical([
            Constraint::Length(header_height),
            Constraint::Fill(1),
            Constraint::Length(global_input_height),
            Constraint::Length(1),
        ])
        .areas(frame.area());
        if is_branded {
            render_branded_header(frame, header_area, theme);
        } else {
            render_header(frame, header_area, theme);
        }
        (body_area, global_input_area, status_area)
    } else {
        let [body_area, global_input_area, status_area] = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(global_input_height),
            Constraint::Length(1),
        ])
        .areas(frame.area());
        (body_area, global_input_area, status_area)
    };

    render_global_input(frame, global_input_area, app);
    render_status_bar(frame, status_area, app);

    if app.visible_panel_count() == 0 {
        if is_branded {
            render_branded_welcome(frame, body_area, app);
        } else {
            render_welcome(frame, body_area, app);
        }
    } else {
        let has_sidebar = app.show_mcp_sidebar || app.show_sandbox_sidebar;
        let render_sidebar = |frame: &mut Frame, area: Rect, app: &mut App| {
            if app.show_sandbox_sidebar {
                render_sandbox_sidebar(frame, area, app);
            } else {
                render_mcp_sidebar(frame, area, app.theme);
            }
        };

        // Always reserve a blank top-padding row and the tab-strip row, so the
        // agent tabs stay visible and switchable even in zoom mode (a newly
        // added agent must still appear as a tab).
        let [pad_area, after_pad] =
            Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(body_area);
        let _ = pad_area; // intentionally blank top padding
        let [tabs_area, content_area] =
            Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(after_pad);

        if has_sidebar {
            // Tabs span only the left 70%; the right 30% stays blank.
            let [tabs_left, _tabs_right] =
                Layout::horizontal([Constraint::Percentage(70), Constraint::Percentage(30)])
                    .areas(tabs_area);
            let [panels_area, sidebar_area] =
                Layout::horizontal([Constraint::Percentage(70), Constraint::Percentage(30)])
                    .areas(content_area);
            render_tabs_and_panel(frame, tabs_left, panels_area, app);
            render_sidebar(frame, sidebar_area, app);
        } else {
            render_tabs_and_panel(frame, tabs_area, content_area, app);
        }
    }

    // Render autocomplete popup for the global input bar (overlays on top of body).
    if app.input_focus == InputFocus::Global && app.global_input.text().starts_with('/') {
        render_autocomplete(
            frame,
            body_area,
            global_input_area,
            app.global_input.text(),
            app.autocomplete_index,
            theme,
        );
    }

    // Render system message popup overlay when panels are open.
    if !app.panels.is_empty() && !app.system_messages.is_empty() {
        render_system_popup(frame, body_area, app, theme);
    }
}

/// Render the header with a Unicode box logo matching the nanosandbox brand.
///
/// ```text
/// ╭─────────╮
/// │ ✦ ✦ ✦   │
/// │  ❯ ━━━  │
/// │ ❯ ──    │
/// ╰─────────╯
/// ```
fn render_header(frame: &mut Frame, area: Rect, theme: &Theme) {
    let b = Style::new().fg(theme.text_muted);
    let s = Style::new().fg(theme.accent);
    let w = Style::new().fg(theme.text).add_modifier(Modifier::BOLD);
    let header = Paragraph::new(vec![
        Line::from(vec![Span::styled("\u{256d}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}", s)]),
        Line::from(vec![
            Span::styled("\u{2502} ", s),
            Span::styled("\u{2726}", s),
            Span::styled(" ", b),
            Span::styled("\u{2726}", s),
            Span::styled(" ", b),
            Span::styled("\u{2726}", s),
            Span::styled("   \u{2502}", s),
        ]),
        Line::from(vec![
            Span::styled("\u{2502}  ", s),
            Span::styled("\u{276f}", w),
            Span::styled(" ", b),
            Span::styled("\u{2501}\u{2501}\u{2501}", s),
            Span::styled("  \u{2502}", s),
        ]),
        Line::from(vec![
            Span::styled("\u{2502} ", s),
            Span::styled("\u{276f}", w),
            Span::styled(" ", b),
            Span::styled("\u{2500}\u{2500}", b),
            Span::styled("    \u{2502}", s),
        ]),
        Line::from(vec![Span::styled("\u{2570}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256f}", s)]),
    ])
    .alignment(Alignment::Center);
    frame.render_widget(header, area);
}

/// Render the branded nanosandbox hero header with logo, title, and tagline.
///
/// ```text
///   ╭─────────╮
///   │ ✦ ✦ ✦   │
///   │  ❯ ━━━  │   NANOSANDBOX
///   │ ❯ ──    │   Sandboxes for AI Code Agents
///   ╰─────────╯
/// ```
fn render_branded_header(frame: &mut Frame, area: Rect, theme: &Theme) {
    let a = Style::new().fg(theme.accent).add_modifier(Modifier::BOLD);
    let b = Style::new().fg(theme.text_muted);
    let w = Style::new().fg(theme.text).add_modifier(Modifier::BOLD);

    let pad = "  ";
    let gap = "   ";
    let lines = vec![
        Line::from(vec![
            Span::raw(pad),
            Span::styled("\u{256d}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}", a),
        ]),
        Line::from(vec![
            Span::raw(pad),
            Span::styled("\u{2502} ", a),
            Span::styled("\u{2726} \u{2726} \u{2726}", a),
            Span::styled("   \u{2502}", a),
        ]),
        Line::from(vec![
            Span::raw(pad),
            Span::styled("\u{2502}  ", a),
            Span::styled("\u{276f}", w),
            Span::styled(" ", b),
            Span::styled("\u{2501}\u{2501}\u{2501}", a),
            Span::styled("  \u{2502}", a),
            Span::raw(gap),
            Span::styled("NANOSANDBOX", a),
        ]),
        Line::from(vec![
            Span::raw(pad),
            Span::styled("\u{2502} ", a),
            Span::styled("\u{276f}", w),
            Span::styled(" ", b),
            Span::styled("\u{2500}\u{2500}", b),
            Span::styled("    \u{2502}", a),
            Span::raw(gap),
            Span::styled("Sandboxes for AI Code Agents", w),
        ]),
        Line::from(vec![
            Span::raw(pad),
            Span::styled("\u{2570}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256f}", a),
        ]),
        Line::from(""),
    ];

    let header = Paragraph::new(lines);
    frame.render_widget(header, area);
}

/// Render the branded welcome / Getting Started section for nanosandbox themes.
fn render_branded_welcome(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;

    if !app.system_messages.is_empty() {
        // System messages override the welcome content (e.g. /help output).
        let lines: Vec<Line> = app
            .system_messages
            .iter()
            .flat_map(|msg| {
                let style = Style::new().fg(theme.warning);
                msg.content
                    .lines()
                    .map(|line_text| Line::from(Span::styled(line_text, style)))
                    .collect::<Vec<_>>()
            })
            .collect();

        let paragraph = Paragraph::new(lines)
            .block(Block::default().borders(Borders::NONE))
            .wrap(Wrap { trim: false });
        frame.render_widget(paragraph, area);
        return;
    }

    let a = Style::new().fg(theme.accent);
    let ab = Style::new().fg(theme.accent).add_modifier(Modifier::BOLD);
    let m = Style::new().fg(theme.text_muted);
    let s = Style::new().fg(theme.success);
    let w = Style::new().fg(theme.warning);
    let pad = "  ";

    let lines = vec![
        // ┌─ Getting Started ───────
        Line::from(vec![
            Span::raw(pad),
            Span::styled("\u{250c}\u{2500} ", a),
            Span::styled("Getting Started", ab),
        ]),
        Line::from(vec![Span::raw(pad), Span::styled("\u{2502}", a)]),
        Line::from(vec![
            Span::raw(pad),
            Span::styled("\u{2502}  ", a),
            Span::styled("Spawn a sandbox with an AI agent:", m),
        ]),
        Line::from(vec![Span::raw(pad), Span::styled("\u{2502}", a)]),
        Line::from(vec![
            Span::raw(pad),
            Span::styled("\u{2502}    ", a),
            Span::styled("/add claude", s),
        ]),
        Line::from(vec![
            Span::raw(pad),
            Span::styled("\u{2502}    ", a),
            Span::styled("/add codex", s),
        ]),
        Line::from(vec![
            Span::raw(pad),
            Span::styled("\u{2502}    ", a),
            Span::styled("/add goose", s),
        ]),
        Line::from(vec![Span::raw(pad), Span::styled("\u{2502}", a)]),
        // ├─ Quick Commands ───────
        Line::from(vec![
            Span::raw(pad),
            Span::styled("\u{251c}\u{2500} ", a),
            Span::styled("Quick Commands", ab),
        ]),
        Line::from(vec![Span::raw(pad), Span::styled("\u{2502}", a)]),
        Line::from(vec![
            Span::raw(pad),
            Span::styled("\u{2502}    ", a),
            Span::styled("/help", w),
            Span::styled("          full command list", m),
        ]),
        Line::from(vec![
            Span::raw(pad),
            Span::styled("\u{2502}    ", a),
            Span::styled("/theme", w),
            Span::styled("         switch colour theme", m),
        ]),
        Line::from(vec![
            Span::raw(pad),
            Span::styled("\u{2502}    ", a),
            Span::styled("/quit", w),
            Span::styled("          exit nanosandbox", m),
        ]),
        Line::from(vec![Span::raw(pad), Span::styled("\u{2502}", a)]),
        Line::from(vec![
            Span::raw(pad),
            Span::styled("\u{2514}\u{2500}\u{2500}\u{2500}", a),
        ]),
    ];

    let welcome = Paragraph::new(lines);
    frame.render_widget(welcome, area);
}

/// Render the persistent global input bar with multiline wrapping and real cursor.
fn render_global_input(frame: &mut Frame, area: Rect, app: &mut App) {
    let theme = app.theme;
    let is_focused = app.input_focus == InputFocus::Global;
    let prompt = "> ";
    let prompt_len = prompt.len() as u16;
    let content_width = (area.width.saturating_sub(prompt_len) as usize).max(1);

    // Cache width for key handler.
    app.last_global_input_width = content_width as u16;

    let visual_lines = app.global_input.visual_lines(content_width);

    // Compute scroll offset if content exceeds area height.
    let viewport_height = area.height as usize;
    let scroll_offset = if is_focused {
        let (cursor_row, _) = app.global_input.cursor_visual_position(content_width);
        if cursor_row >= viewport_height {
            cursor_row - viewport_height + 1
        } else {
            0
        }
    } else {
        0
    };

    let prompt_style = if is_focused {
        Style::new().fg(theme.accent)
    } else {
        Style::new().fg(theme.text_muted)
    };
    let text_style = if is_focused {
        Style::default()
    } else {
        Style::new().fg(theme.text_muted)
    };

    let mut lines: Vec<Line> = Vec::new();
    for (i, vl) in visual_lines
        .iter()
        .enumerate()
        .skip(scroll_offset)
        .take(viewport_height)
    {
        let text_slice = &app.global_input.text()[vl.byte_start..vl.byte_end];
        let prefix = if i == 0 {
            Span::styled(prompt, prompt_style)
        } else {
            Span::styled("  ", prompt_style)
        };
        lines.push(Line::from(vec![
            prefix,
            Span::styled(text_slice, text_style),
        ]));
    }

    // Handle empty input.
    if lines.is_empty() {
        if is_focused {
            lines.push(Line::from(vec![
                Span::styled(prompt, prompt_style),
                Span::styled("Type / for commands...", Style::new().fg(theme.text_muted)),
            ]));
        } else {
            lines.push(Line::from(Span::styled(prompt, prompt_style)));
        }
    }

    let paragraph = Paragraph::new(lines);
    frame.render_widget(paragraph, area);

    // Render software cursor when focused (steady, theme-aware block).
    if is_focused {
        let (cursor_row, cursor_col) = app.global_input.cursor_visual_position(content_width);
        let visual_row = cursor_row.saturating_sub(scroll_offset);
        let x = area.x
            + prompt_len
            + (cursor_col as u16).min(area.width.saturating_sub(prompt_len + 1));
        let y = area.y + visual_row as u16;
        if y < area.y + area.height && x < area.x + area.width {
            let buf = frame.buffer_mut();
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.bg = theme.accent;
                cell.fg = theme.background;
            }
        }
    }
}

/// Render the status bar with keybinding hints.
fn render_status_bar(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;
    let hints = if app.visible_panel_count() == 0 {
        Line::from(vec![
            Span::styled(" /add <agent>", Style::new().fg(theme.accent)),
            Span::raw(" new panel  "),
            Span::styled("/quit", Style::new().fg(theme.accent)),
            Span::raw(" exit"),
        ])
    } else if app.input_focus == InputFocus::Global {
        let mut spans = vec![
            Span::styled(" Tab", Style::new().fg(theme.accent)),
            Span::raw(" switch tab  "),
            Span::styled("/kill", Style::new().fg(theme.accent)),
            Span::raw(" destroy  "),
            Span::styled("/sb", Style::new().fg(theme.accent)),
            Span::raw(" sandboxes  "),
            Span::styled("/add", Style::new().fg(theme.accent)),
            Span::raw(" new  "),
            Span::styled("/quit", Style::new().fg(theme.accent)),
            Span::raw(" exit  "),
            Span::styled("^F", Style::new().fg(theme.accent)),
            Span::raw(if app.zoomed { " restore" } else { " maximize" }),
        ];
        if app.zoomed {
            spans.push(Span::styled(
                format!("  [{}/{}]", app.focused_panel, app.visible_panel_count()),
                Style::new().fg(theme.warning),
            ));
        }
        Line::from(spans)
    } else {
        // Check if focused panel is in terminal mode.
        let in_terminal = app
            .panels
            .get(app.focused_panel)
            .is_some_and(|p| p.mode == PanelMode::Terminal);

        if in_terminal {
            let mut spans = vec![
                Span::styled(" ^G", Style::new().fg(theme.accent)),
                Span::raw(" global bar  "),
                Span::styled("Tab", Style::new().fg(theme.accent)),
                Span::raw(" next tab  "),
                Span::styled("Terminal", Style::new().fg(theme.success)),
                Span::raw("  "),
                Span::styled("^F", Style::new().fg(theme.accent)),
                Span::raw(if app.zoomed { " restore" } else { " maximize" }),
            ];
            if app.zoomed {
                spans.push(Span::styled(
                    format!("  [{}/{}]", app.focused_panel, app.visible_panel_count()),
                    Style::new().fg(theme.warning),
                ));
            }
            Line::from(spans)
        } else {
            // Loading mode
            let mut spans = vec![
                Span::styled(" Esc", Style::new().fg(theme.accent)),
                Span::raw(" global bar  "),
                Span::styled("Tab", Style::new().fg(theme.accent)),
                Span::raw(" next tab  "),
                Span::styled("Loading...", Style::new().fg(theme.warning)),
                Span::raw("  "),
                Span::styled("^F", Style::new().fg(theme.accent)),
                Span::raw(if app.zoomed { " restore" } else { " maximize" }),
            ];
            if app.zoomed {
                spans.push(Span::styled(
                    format!("  [{}/{}]", app.focused_panel, app.visible_panel_count()),
                    Style::new().fg(theme.warning),
                ));
            }
            Line::from(spans)
        }
    };

    // If there's a temporary status message, show it instead of hints.
    let line = if let Some((ref msg, _)) = app.status_message {
        Line::from(Span::styled(
            format!(" {}", msg),
            Style::new().fg(theme.warning),
        ))
    } else {
        hints
    };

    let bar = Paragraph::new(line).style(Style::new().bg(theme.status_bar_bg));
    frame.render_widget(bar, area);
}

/// Render the welcome screen shown when no panels exist.
/// The global input bar is rendered separately by `render()`.
fn render_welcome(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;
    if app.system_messages.is_empty() {
        let lines = vec![
            Line::from(""),
            Line::from("No agent panels are open."),
            Line::from(""),
            Line::from(vec![
                Span::raw("Type "),
                Span::styled("/add <agent>", Style::new().fg(theme.success)),
                Span::raw(" to spawn a new sandbox panel."),
            ]),
            Line::from(""),
            Line::from(vec![
                Span::raw("Examples: "),
                Span::styled("/add claude", Style::new().fg(theme.warning)),
                Span::raw("  "),
                Span::styled("/add codex", Style::new().fg(theme.warning)),
            ]),
            Line::from(""),
            Line::from(vec![
                Span::raw("Type "),
                Span::styled("/help", Style::new().fg(theme.success)),
                Span::raw(" for a full list of commands."),
            ]),
        ];

        let welcome = Paragraph::new(lines)
            .alignment(Alignment::Center)
            .block(Block::default());
        frame.render_widget(welcome, area);
    } else {
        let lines: Vec<Line> = app
            .system_messages
            .iter()
            .flat_map(|msg| {
                let style = Style::new().fg(theme.warning);
                msg.content
                    .lines()
                    .map(|line_text| Line::from(Span::styled(line_text, style)))
                    .collect::<Vec<_>>()
            })
            .collect();

        let paragraph = Paragraph::new(lines)
            .block(Block::default().borders(Borders::NONE))
            .wrap(Wrap { trim: false });
        frame.render_widget(paragraph, area);
    }
}

/// Render the MCP management sidebar.
fn render_mcp_sidebar(frame: &mut Frame, area: Rect, theme: &Theme) {
    let lines = vec![
        Line::from(Span::styled(
            "MCP Servers",
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled("/mcp list", Style::new().fg(theme.success)),
            Span::raw("  list configured servers"),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Declarative: edit sandbox.yml, then nanosb apply.",
            Style::new().fg(theme.text_muted),
        )),
        Line::from(Span::styled(
            "Press /mcp to toggle this sidebar.",
            Style::new().fg(theme.text_muted),
        )),
    ];

    let sidebar = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::new().fg(theme.text_muted))
                .title(" MCP "),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(sidebar, area);
}

/// Render the sandbox sidebar with a sandboxes list and files section.
fn render_sandbox_sidebar(frame: &mut Frame, area: Rect, app: &App) {
    // Split sidebar into two sections: sandboxes (top) and files (bottom).
    let has_files = !app.sidebar_modified_files.is_empty()
        || !app.sidebar_committed_files.is_empty()
        || app.sidebar_files_note.is_some();
    let chunks = if has_files {
        Layout::vertical([Constraint::Percentage(40), Constraint::Percentage(60)]).split(area)
    } else {
        // No files: give all space to sandboxes
        Layout::vertical([Constraint::Percentage(100), Constraint::Min(0)]).split(area)
    };

    // ── Top section: Sandbox list ──
    render_sandbox_list(frame, chunks[0], app);

    // ── Bottom section: Files (Modified / Committed tabs) ──
    if has_files {
        render_files_section(frame, chunks[1], app);
    }
}

/// Render the sandbox list section of the sidebar.
fn render_sandbox_list(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;
    let inner_height = area.height.saturating_sub(2) as usize; // border top + bottom
    let inner_width = area.width.saturating_sub(2) as usize;
    let mut lines = Vec::new();

    if let Some(host) = app.host_capacity {
        let mut parts: Vec<String> = Vec::new();
        if host.cpu_count > 0 {
            parts.push(format!("{}cpu", host.cpu_count));
        }
        if let Some(total) = host.memory_total_bytes {
            parts.push(format!("{} ram", format_bytes(total)));
        }
        if let Some(free) = host.disk_free_bytes {
            parts.push(format!("{} free", format_bytes(free)));
        }
        if !parts.is_empty() {
            lines.push(Line::from(Span::styled(
                format!(" host {}", parts.join(" · ")),
                Style::new().fg(theme.text_muted),
            )));
        }
        let requested: u64 = app.panels.iter().map(|p| p.configured_memory_bytes()).sum();
        if requested > 0 {
            let over = host
                .memory_total_bytes
                .map(|t| requested > t)
                .unwrap_or(false);
            let tight = host
                .memory_available_bytes
                .map(|a| requested > a)
                .unwrap_or(false);
            let (label, color) = if over {
                (" OVER RAM", theme.error)
            } else if tight {
                (" tight", theme.warning)
            } else {
                ("", theme.text_muted)
            };
            lines.push(Line::from(vec![
                Span::styled(
                    format!(" req {}", format_bytes(requested)),
                    Style::new().fg(theme.text_muted),
                ),
                Span::styled(label, Style::new().fg(color)),
            ]));
        }
    }

    if app.panels.is_empty() {
        lines.push(Line::from(Span::styled(
            "No sandboxes running.",
            Style::new().fg(theme.text_muted),
        )));
    } else {
        for (i, panel) in app.panels.iter().enumerate() {
            let is_focused = i == app.focused_panel;

            let status = if !panel.visible {
                Span::styled("◻ ", Style::new().fg(theme.text_muted))
            } else if panel.mode == PanelMode::Terminal {
                Span::styled("● ", Style::new().fg(theme.success))
            } else if panel.sandbox().is_some() {
                Span::styled("◌ ", Style::new().fg(theme.warning))
            } else {
                Span::styled("○ ", Style::new().fg(theme.text_muted))
            };

            let name_style = if !panel.visible {
                Style::new().fg(theme.text_muted)
            } else if is_focused {
                Style::new().fg(theme.text).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(theme.text)
            };

            let sid = if panel.sandbox_id_short.is_empty() {
                String::new()
            } else {
                format!(" {}", panel.sandbox_id_short)
            };

            let focus_marker = if is_focused { " *" } else { "" };

            let sync_label = if panel.project_mount.is_some() {
                let is_syncing = panel
                    .sync_override
                    .unwrap_or(app.settings.gitsync.auto_sync);
                if is_syncing {
                    Span::styled(" [sync]", Style::new().fg(theme.success))
                } else {
                    Span::styled(" [clone]", Style::new().fg(theme.text_muted))
                }
            } else {
                Span::raw("")
            };

            let hidden_label = if !panel.visible {
                Span::styled(" [hidden]", Style::new().fg(theme.text_muted))
            } else {
                Span::raw("")
            };

            lines.push(Line::from(vec![
                Span::raw(format!(" [{}] ", i)),
                status,
                agent_badge(&panel.agent_name, theme, app.settings.ui.agent_icons)
                    .unwrap_or_else(|| Span::raw("")),
                Span::styled(agent_label(panel), name_style),
                Span::styled(sid, Style::new().fg(theme.text_muted)),
                sync_label,
                hidden_label,
                Span::styled(focus_marker, Style::new().fg(theme.accent)),
            ]));

            if let Some(m) = panel.metrics {
                let mem = if m.memory_limit_bytes == 0 {
                    format_bytes(m.memory_used_bytes)
                } else {
                    format!(
                        "{}/{}",
                        format_bytes(m.memory_used_bytes),
                        format_bytes(m.memory_limit_bytes)
                    )
                };
                let detail = format!(
                    "  cpu {:.0}% mem {} disk {}",
                    m.cpu_percent,
                    mem,
                    format_bytes(m.disk_used_bytes)
                );
                lines.push(Line::from(Span::styled(
                    truncate_to_width(&detail, inner_width),
                    Style::new().fg(theme.text_muted),
                )));
            } else if panel.configured_memory_bytes() > 0 {
                let detail = format!(
                    "  cpu {} mem -/{} disk -",
                    panel.configured_cpus(),
                    format_bytes(panel.configured_memory_bytes())
                );
                lines.push(Line::from(Span::styled(
                    truncate_to_width(&detail, inner_width),
                    Style::new().fg(theme.text_muted),
                )));
            }
        }
    }

    // Add help hint if there's space
    if lines.len() + 2 <= inner_height {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "/sb to toggle",
            Style::new().fg(theme.text_muted),
        )));
    }

    let total_lines = lines.len();
    let scroll = app
        .sidebar_sandbox_scroll
        .min(total_lines.saturating_sub(inner_height)) as u16;

    let border_style = if !app.sidebar_files_focused {
        Style::new().fg(theme.accent)
    } else {
        Style::new().fg(theme.text_muted)
    };

    let sidebar = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(border_style)
                .title(" Sandboxes "),
        )
        .scroll((scroll, 0));
    frame.render_widget(sidebar, area);
}

/// Truncate `s` to `width` display columns (Unicode-width aware).
fn truncate_to_width(s: &str, width: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for ch in s.chars() {
        let w = ch.width().unwrap_or(0);
        if used + w > width {
            break;
        }
        out.push(ch);
        used += w;
    }
    out
}

/// `s` in `width` columns: whole, or its beginning and `...`.
fn shorten(s: &str, width: usize) -> String {
    use unicode_width::UnicodeWidthStr;
    match s.width() <= width {
        true => s.to_string(),
        false => format!("{}...", truncate_to_width(s, width.saturating_sub(3))),
    }
}

/// Render the files section of the sidebar with Modified/Committed tabs.
fn render_files_section(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;
    if let Some(why) = &app.sidebar_files_note {
        let note = Paragraph::new(format!("Files not read: {why}."))
            .style(Style::new().fg(theme.warning))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::new().fg(theme.text_muted))
                    .title(" Files "),
            )
            .wrap(Wrap { trim: true });
        frame.render_widget(note, area);
        return;
    }
    let inner_height = area.height.saturating_sub(2) as usize; // border top + bottom

    // Build tab header line.
    let mod_count = app.sidebar_modified_files.len();
    let com_count = app.sidebar_committed_files.len();

    let mod_label = format!(" Modified ({}) ", mod_count);
    let com_label = format!(" Committed ({}) ", com_count);

    let (mod_style, com_style) = match app.sidebar_files_tab {
        SidebarFilesTab::Modified => (
            Style::new().fg(theme.warning).add_modifier(Modifier::BOLD),
            Style::new().fg(theme.text_muted),
        ),
        SidebarFilesTab::Committed => (
            Style::new().fg(theme.text_muted),
            Style::new().fg(theme.success).add_modifier(Modifier::BOLD),
        ),
    };

    let tab_line = Line::from(vec![
        Span::styled(mod_label, mod_style),
        Span::styled(com_label, com_style),
    ]);

    // Build file list based on active tab.
    let (files, scroll_offset) = match app.sidebar_files_tab {
        SidebarFilesTab::Modified => (&app.sidebar_modified_files, app.sidebar_files_scroll),
        SidebarFilesTab::Committed => (&app.sidebar_committed_files, app.sidebar_committed_scroll),
    };

    let mut lines: Vec<Line> = vec![tab_line];

    for entry in files.iter() {
        let line = match app.sidebar_files_tab {
            SidebarFilesTab::Modified => {
                // git status --porcelain format: "XY filename"
                let (status_str, filename) = if entry.len() > 3 {
                    (&entry[..2], entry[3..].trim())
                } else {
                    (entry.as_str(), "")
                };

                let status_color = match status_str.trim() {
                    "M" | " M" | "MM" => theme.warning,
                    "A" | " A" => theme.success,
                    "D" | " D" => theme.error,
                    "R" => theme.info,
                    "??" => theme.text_muted,
                    _ => theme.text,
                };

                Line::from(vec![
                    Span::styled(format!(" {} ", status_str), Style::new().fg(status_color)),
                    Span::styled(filename, Style::new().fg(theme.text)),
                ])
            }
            SidebarFilesTab::Committed => Line::from(Span::styled(
                format!("  {}", entry),
                Style::new().fg(theme.success),
            )),
        };
        lines.push(line);
    }

    // Total lines includes tab header.
    let total_content = files.len() + 1; // +1 for tab header
    let scroll = scroll_offset.min(total_content.saturating_sub(inner_height)) as u16;

    // Show scroll indicator if content overflows.
    if total_content > inner_height {
        let remaining = total_content.saturating_sub(inner_height + scroll_offset);
        if remaining > 0 {
            let hint = format!("  \u{2193} {} more", remaining);
            lines.push(Line::from(Span::styled(
                hint,
                Style::new().fg(theme.text_muted),
            )));
        }
    }

    let border_style = if app.sidebar_files_focused {
        Style::new().fg(theme.accent)
    } else {
        Style::new().fg(theme.text_muted)
    };

    let title = match app.sidebar_files_tab {
        SidebarFilesTab::Modified => " Files ",
        SidebarFilesTab::Committed => " Files ",
    };

    let widget = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(border_style)
                .title(title),
        )
        .scroll((scroll, 0));
    frame.render_widget(widget, area);
}

/// The agent's profile glyph followed by a space, in its brand colour (or the
/// theme text colour when the profile has none). `None` when icons are off or
/// the agent has no profile (e.g. a custom `--image` panel).
pub(crate) fn agent_badge(agent_name: &str, theme: &Theme, enabled: bool) -> Option<Span<'static>> {
    if !enabled {
        return None;
    }
    let p = sandbox::agent_profiles::profile(agent_name)?;
    let fg = match p.color {
        Some((r, g, b)) => Color::Rgb(r, g, b),
        None => theme.text,
    };
    Some(Span::styled(format!("{} ", p.glyph), Style::new().fg(fg)))
}

/// Name shown for a panel: its custom display name, else the agent profile's
/// display name, else the raw agent name. `/add` without `--name` stores the
/// agent id as the display name, so a display name equal to the agent id
/// counts as "no custom name".
pub(crate) fn agent_label(panel: &AgentPanel) -> &str {
    let profile_name =
        sandbox::agent_profiles::profile(&panel.agent_name).map(|p| p.display_name.as_str());
    match panel.display_name.as_deref() {
        Some(custom) if custom != panel.agent_name => custom,
        _ => profile_name.unwrap_or(&panel.agent_name),
    }
}

/// Render the agent tab strip and the single active agent panel.
fn render_tabs_and_panel(frame: &mut Frame, tabs_area: Rect, panel_area: Rect, app: &mut App) {
    // Collect visible panel indices.
    let visible_indices: Vec<usize> = app
        .panels
        .iter()
        .enumerate()
        .filter(|(_, p)| p.visible)
        .map(|(i, _)| i)
        .collect();

    if visible_indices.is_empty() {
        return;
    }

    // Clear cached panel areas before re-recording.
    app.panel_areas.clear();

    let theme = app.theme;
    let selection = app.mouse_selection.clone();
    let sel_ref = selection.as_ref();

    // Determine if panel indices should be shown (duplicate display names).
    let show_index = {
        let mut seen = std::collections::HashSet::new();
        visible_indices.iter().any(|&i| {
            let name = agent_label(&app.panels[i]);
            !seen.insert(name)
        })
    };

    // The active panel is the focused panel when visible, else the first visible.
    let active_idx = if visible_indices.contains(&app.focused_panel) {
        app.focused_panel
    } else {
        visible_indices[0]
    };

    render_agent_tabs(
        frame,
        tabs_area,
        app,
        &visible_indices,
        active_idx,
        show_index,
    );

    let is_input_focused = app.input_focus == InputFocus::Panel;
    let ac_idx = if is_input_focused {
        app.autocomplete_index
    } else {
        None
    };
    render_panel(
        frame,
        panel_area,
        &mut app.panels[active_idx],
        active_idx,
        true,
        is_input_focused,
        ac_idx,
        theme,
        &mut app.panel_areas,
        sel_ref,
        show_index,
    );
}

/// Render the horizontal tab strip, one tab per visible agent panel.
///
/// The active tab is highlighted with the theme accent + bold; inactive tabs
/// use the muted text style. Truncates gracefully on narrow widths.
fn render_agent_tabs(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    visible_indices: &[usize],
    active_idx: usize,
    show_index: bool,
) {
    let theme = app.theme;

    let titles: Vec<Line> = visible_indices
        .iter()
        .map(|&i| {
            let panel = &app.panels[i];
            // Same status indicator the panel title uses (includes trailing space).
            let status_indicator = if panel.mode == PanelMode::Headless {
                Span::styled("\u{25b6} ", Style::new().fg(theme.accent))
            } else if panel.mode == PanelMode::Loading {
                Span::styled("\u{25cc} ", Style::new().fg(theme.warning))
            } else if panel.sandbox().is_some() {
                Span::styled("\u{25cf} ", Style::new().fg(theme.success))
            } else {
                Span::styled("\u{25cb} ", Style::new().fg(theme.text_muted))
            };
            let mut spans = vec![Span::raw(" "), status_indicator];
            spans.extend(agent_badge(
                &panel.agent_name,
                theme,
                app.settings.ui.agent_icons,
            ));
            // The active label carries the accent itself (rather than via the
            // Tabs highlight style, which would also repaint the glyph and
            // lose the agent's brand colour).
            if i == active_idx {
                spans.push(Span::styled(
                    agent_label(panel),
                    Style::new().fg(theme.accent),
                ));
            } else {
                spans.push(Span::raw(agent_label(panel)));
            }
            if show_index {
                spans.push(Span::styled(
                    format!(" [{}]", i),
                    Style::new().fg(theme.text_muted),
                ));
            }
            Line::from(spans)
        })
        .collect();

    let active_pos = visible_indices
        .iter()
        .position(|&i| i == active_idx)
        .unwrap_or(0);

    // `Tabs` does not scroll: when the labels do not fit, show the window of
    // tabs around the active one so it is never clipped off the strip.
    let (start, end) = tab_window(&titles, active_pos, area.width as usize);
    let titles: Vec<Line> = titles.into_iter().skip(start).take(end - start).collect();

    let tabs = Tabs::new(titles)
        .select(active_pos - start)
        .highlight_style(Style::new().add_modifier(Modifier::BOLD))
        .style(Style::new().fg(theme.text_muted))
        .divider("|");
    frame.render_widget(tabs, area);
}

/// The `[start, end)` range of tab titles to draw in `width` cells: every tab
/// when they all fit, else the active tab plus as many neighbours as fit
/// (right first, then left). Each tab costs its label width plus the `Tabs`
/// padding (one cell each side) and the one-cell divider.
fn tab_window(titles: &[Line], active: usize, width: usize) -> (usize, usize) {
    let cost = |l: &Line| l.width() + 3;
    let total: usize = titles.iter().map(cost).sum();
    if total <= width + 1 || titles.is_empty() {
        return (0, titles.len());
    }
    let (mut start, mut end) = (active, active + 1);
    let mut used = cost(&titles[active]);
    while end < titles.len() && used + cost(&titles[end]) <= width + 1 {
        used += cost(&titles[end]);
        end += 1;
    }
    while start > 0 && used + cost(&titles[start - 1]) <= width + 1 {
        start -= 1;
        used += cost(&titles[start]);
    }
    (start, end)
}

/// Render a single agent panel.
#[allow(clippy::too_many_arguments)]
fn render_panel(
    frame: &mut Frame,
    area: Rect,
    panel: &mut AgentPanel,
    index: usize,
    is_focused: bool,
    _is_input_focused: bool,
    _autocomplete_index: Option<usize>,
    theme: &Theme,
    panel_areas: &mut Vec<(usize, Rect)>,
    selection: Option<&MouseSelection>,
    _show_index: bool,
) {
    // The active agent's identity is shown in the tab strip above, so the
    // panel/card border carries no title of its own (avoids a duplicate name).
    let border_color = if panel.exited.is_some() {
        theme.error
    } else if is_focused {
        theme.accent
    } else {
        theme.text_muted
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .style(Style::new().bg(theme.background))
        .border_style(Style::new().fg(border_color).bg(theme.background));

    let inner_area = block.inner(area);
    frame.render_widget(block, area);

    // Record inner area for mouse hit-testing.
    panel_areas.push((index, inner_area));

    if inner_area.height < 2 || inner_area.width < 2 {
        return;
    }

    // Track panel size unconditionally so last_terminal_size is correct
    // even during Loading mode (before the terminal attaches).
    let cols = inner_area.width;
    let rows = inner_area.height;
    if (cols, rows) != panel.last_terminal_size {
        panel.last_terminal_size = (cols, rows);
        if let Some(ref mut term) = panel.terminal {
            term.resize(cols, rows);
        }
        if let Some(ref handle) = panel.terminal_handle {
            let _ = handle.resize_tx.send((cols, rows));
        }
    }

    // Headless mode: render structured output from NDJSON stream.
    if panel.mode == PanelMode::Headless {
        render_headless_panel(frame, inner_area, panel, theme);
        return;
    }

    // Terminal mode: render PseudoTerminal widget for the entire inner area.
    if panel.mode == PanelMode::Terminal {
        if let Some(ref mut term) = panel.terminal {
            let pseudo_term = tui_term::widget::PseudoTerminal::new(term.screen());
            frame.render_widget(pseudo_term, inner_area);

            // The vt100 default colours (SGR reset) render as the host terminal's
            // default, which can be light. Force the panel's default background to
            // the theme's black (and default fg to the theme text) so agent UIs that
            // rely on the terminal default stay dark.
            {
                let buf = frame.buffer_mut();
                for y in inner_area.top()..inner_area.bottom() {
                    for x in inner_area.left()..inner_area.right() {
                        let cell = &mut buf[(x, y)];
                        if cell.bg == Color::Reset {
                            cell.bg = theme.background;
                        }
                        if cell.fg == Color::Reset {
                            cell.fg = theme.text;
                        }
                    }
                }
            }

            // Show scrollbar when scrolled up from live view.
            if term.is_scrolled_up() {
                let max = term.scrollback_max();
                render_scrollbar(frame, inner_area, term.scroll_offset(), max, theme);
            }

            // Overlay selection highlighting if this panel has an active selection.
            if let Some(sel) = selection {
                if sel.panel_idx == index {
                    let (start, end) = sel.normalized();
                    render_selection_overlay(frame, inner_area, start, end, theme);
                }
            }

            // When the agent has exited, show a persistent reason banner (the
            // frozen screen above it holds the agent's real error output).
            if let Some(ref reason) = panel.exited {
                render_panel_notification(frame, inner_area, reason, true, theme);
            } else if let Some((ref msg, is_error, _)) = panel.notification {
                render_panel_notification(frame, inner_area, msg, is_error, theme);
            }

            // Place cursor at the terminal's cursor position when focused.
            // Hide cursor when viewing scrollback (position is meaningless).
            if is_focused && !term.is_scrolled_up() {
                let cursor = term.screen().cursor_position();
                let x = inner_area.x + cursor.1;
                let y = inner_area.y + cursor.0;
                if x < inner_area.x + inner_area.width && y < inner_area.y + inner_area.height {
                    frame.set_cursor_position((x, y));
                }
            }
        }
        return;
    }

    // Loading mode: render centered logo with animated border sweep.
    render_loading_animation(frame, inner_area, panel, theme);
}

/// Render a headless panel with structured output from NDJSON stream events.
///
/// Layout (3 sections):
///   1. Header — task description + status + elapsed time
///   2. Tools  — scrollable list of tool call log entries
///   3. Output — scrollable agent text output
fn render_headless_panel(frame: &mut Frame, area: Rect, panel: &AgentPanel, theme: &Theme) {
    let state = match &panel.headless_state {
        Some(s) => s,
        None => {
            let msg = Paragraph::new("Waiting for headless stream...")
                .style(Style::new().fg(theme.text_muted))
                .alignment(Alignment::Center);
            frame.render_widget(msg, area);
            return;
        }
    };

    // Compute elapsed time. Freezes when the task finishes.
    let elapsed = state.elapsed();
    let mins = elapsed.as_secs() / 60;
    let secs = elapsed.as_secs() % 60;
    let elapsed_str = format!("{mins}:{secs:02}");

    // Divide area: header (3 lines), tools (dynamic), output (rest).
    let tool_height = if state.tool_calls.is_empty() {
        0
    } else {
        (state.tool_calls.len() as u16 + 2).min(area.height / 3) // +2 for border
    };

    let constraints = if tool_height > 0 {
        vec![
            Constraint::Length(3),
            Constraint::Length(tool_height),
            Constraint::Min(3),
        ]
    } else {
        vec![
            Constraint::Length(3),
            Constraint::Length(0),
            Constraint::Min(3),
        ]
    };

    let sections = Layout::vertical(constraints).split(area);

    // --- Section 1: Header ---
    let status_color = match state.status.as_str() {
        "thinking" | "tool_use" => theme.accent,
        "completed" => theme.success,
        "error" => theme.error,
        _ if state.status.starts_with("running") => theme.accent,
        _ => theme.text_muted,
    };

    let task_display = shorten(&state.task, (area.width as usize).saturating_sub(20));

    let header_lines = vec![
        Line::from(vec![
            Span::styled("Task: ", Style::new().fg(theme.text_muted)),
            Span::styled(task_display, Style::new().fg(theme.text)),
        ]),
        Line::from(vec![
            Span::styled("Status: ", Style::new().fg(theme.text_muted)),
            Span::styled(&state.status, Style::new().fg(status_color)),
            Span::styled(
                format!("  [{elapsed_str}]"),
                Style::new().fg(theme.text_muted),
            ),
        ]),
    ];

    let header = Paragraph::new(header_lines).style(Style::new().bg(theme.background));
    frame.render_widget(header, sections[0]);

    // --- Section 2: Tool calls ---
    if tool_height > 0 && !state.tool_calls.is_empty() {
        let items: Vec<ListItem> = state
            .tool_calls
            .iter()
            .rev()
            .take(tool_height.saturating_sub(2) as usize)
            .map(|tc| {
                let icon = match tc.status.as_str() {
                    "running" => Span::styled("~ ", Style::new().fg(theme.warning)),
                    "done" => Span::styled("+ ", Style::new().fg(theme.success)),
                    "error" => Span::styled("x ", Style::new().fg(theme.error)),
                    _ => Span::styled("  ", Style::new().fg(theme.text_muted)),
                };

                let summary = if tc.input_summary.is_empty() {
                    tc.tool_name.clone()
                } else {
                    format!("{}: {}", tc.tool_name, tc.input_summary)
                };

                ListItem::new(Line::from(vec![
                    icon,
                    Span::styled(summary, Style::new().fg(theme.text)),
                ]))
            })
            .collect();

        let tools_block = Block::default()
            .borders(Borders::TOP)
            .border_style(Style::new().fg(theme.text_muted))
            .title(Span::styled(" Tools ", Style::new().fg(theme.text_muted)));

        let tools_list = List::new(items)
            .block(tools_block)
            .style(Style::new().bg(theme.background));
        frame.render_widget(tools_list, sections[1]);
    }

    // --- Section 3: Agent text output ---
    let output_block = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::new().fg(theme.text_muted))
        .title(Span::styled(" Output ", Style::new().fg(theme.text_muted)));

    let text = if !state.agent_text.is_empty() {
        state.agent_text.clone()
    } else {
        "Waiting for agent output...".to_string()
    };

    // Auto-scroll to bottom when enabled: estimate wrapped line count and scroll to end.
    // The output block has a top border (1 line), so visible height is height - 1.
    let visible_height = sections[2].height.saturating_sub(1) as usize;
    let output_width = sections[2].width.saturating_sub(2).max(1) as usize;
    let total_lines: usize = text
        .lines()
        .map(|l| {
            let len = l.len().max(1); // empty lines count as 1
            len.div_ceil(output_width)
        })
        .sum::<usize>()
        .max(1);

    let scroll = if state.auto_scroll && total_lines > visible_height {
        (total_lines - visible_height) as u16
    } else {
        state.scroll_offset
    };

    let output = Paragraph::new(text)
        .block(output_block)
        .style(Style::new().fg(theme.text).bg(theme.background))
        .wrap(Wrap { trim: false })
        .scroll((scroll, 0));
    frame.render_widget(output, sections[2]);
}

/// Render selection highlighting by modifying buffer cells in the selected range.
fn render_selection_overlay(
    frame: &mut Frame,
    inner_area: Rect,
    start: (u16, u16),
    end: (u16, u16),
    theme: &Theme,
) {
    let buf = frame.buffer_mut();

    for row in start.0..=end.0 {
        let abs_y = inner_area.y + row;
        if abs_y >= inner_area.y + inner_area.height {
            break;
        }

        let col_start = if row == start.0 { start.1 } else { 0 };
        let col_end = if row == end.0 {
            end.1
        } else {
            inner_area.width.saturating_sub(1)
        };

        for col in col_start..=col_end {
            let abs_x = inner_area.x + col;
            if abs_x >= inner_area.x + inner_area.width {
                break;
            }
            if let Some(cell) = buf.cell_mut((abs_x, abs_y)) {
                cell.fg = theme.selection_fg;
                cell.bg = theme.selection_bg;
            }
        }
    }
}

/// Render a notification banner overlaid at the bottom of a terminal panel.
///
/// Draws a single-line banner with the message, replacing any previous content
/// on that row. Success messages use the theme accent; errors use red.
fn render_panel_notification(
    frame: &mut Frame,
    inner_area: Rect,
    msg: &str,
    is_error: bool,
    theme: &Theme,
) {
    if inner_area.height < 2 || inner_area.width < 4 {
        return;
    }

    // Place the banner on the last row of the terminal area.
    let banner_area = Rect {
        x: inner_area.x,
        y: inner_area.y + inner_area.height - 1,
        width: inner_area.width,
        height: 1,
    };

    let fg = if is_error {
        ratatui::style::Color::White
    } else {
        theme.text
    };
    let bg = if is_error { theme.error } else { theme.accent };

    // Truncate message to fit and pad to fill the full width.
    let max_len = banner_area.width as usize;
    let icon = if is_error { " \u{2717} " } else { " \u{2713} " }; // ✗ / ✓
    let display = format!("{}{}", icon, msg);
    let truncated: String = display.chars().take(max_len).collect();

    let span = Span::styled(
        format!("{:<width$}", truncated, width = max_len),
        Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD),
    );
    let paragraph = Paragraph::new(Line::from(span));
    frame.render_widget(Clear, banner_area);
    frame.render_widget(paragraph, banner_area);
}

/// Render a vertical scrollbar on the right edge of a terminal panel.
fn render_scrollbar(
    frame: &mut Frame,
    inner_area: Rect,
    scroll_offset: usize,
    scrollback_max: usize,
    theme: &Theme,
) {
    if inner_area.height < 3 || scrollback_max == 0 {
        return;
    }

    // Scrollbar position: 0 = top (most scrolled up), max = bottom (live view).
    // Our scroll_offset: 0 = live view (bottom), max = most scrolled up (top).
    // Invert so the thumb is at the top when fully scrolled up.
    let position = scrollback_max.saturating_sub(scroll_offset);

    let mut state = ScrollbarState::new(scrollback_max).position(position);

    let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
        .begin_symbol(None)
        .end_symbol(None)
        .track_symbol(Some("│"))
        .thumb_symbol("█")
        .track_style(Style::default().fg(theme.text_muted))
        .thumb_style(Style::default().fg(theme.accent));

    frame.render_stateful_widget(scrollbar, inner_area, &mut state);
}

/// Render the loading animation: centered logo with sweeping border accent.
///
/// ```text
/// ╭─────────╮
/// │ ✦ ✦ ✦   │
/// │  ❯ ━━━  │
/// │ ❯ ──    │
/// ╰─────────╯
/// ```
///
/// The logo box is 11 chars wide and 5 chars tall (using rounded Unicode corners).
/// A 4-cell accent segment sweeps clockwise around the 28-position perimeter,
/// advancing one step per tick (250ms) for a 7-second revolution.
fn render_loading_animation(frame: &mut Frame, area: Rect, panel: &AgentPanel, theme: &Theme) {
    let box_width: u16 = 11;
    let box_height: u16 = 5;

    // Account for progress/error messages below logo.
    let has_message = panel.loading_message.is_some();
    let has_error = panel.loading_error.is_some();
    let total_height = box_height + if has_message { 2 } else { 0 } + if has_error { 2 } else { 0 };

    // Center the block in the area.
    if area.width < box_width || area.height < total_height {
        return;
    }
    let x = area.x + (area.width - box_width) / 2;
    let y = area.y + (area.height - total_height) / 2;

    // Perimeter: top(11) + right(3) + bottom(11) + left(3) = 28 cells.
    let perimeter: u16 = (box_width + box_height - 2) * 2;
    let accent_pos = panel.loading_tick % perimeter;
    let accent_len: u16 = 5;

    let is_accent = |p: u16| -> bool {
        for offset in 0..accent_len {
            if (accent_pos + offset) % perimeter == p {
                return true;
            }
        }
        false
    };

    let muted = Style::new().fg(theme.text_muted);
    let accent = Style::new().fg(theme.accent);
    let bold_text = Style::new().fg(theme.text).add_modifier(Modifier::BOLD);

    // Perimeter position mapping (clockwise starting top-left):
    //   Top:    positions 0..11      (left to right)
    //   Right:  positions 11..14     (top to bottom, 3 inner rows)
    //   Bottom: positions 14..25     (right to left)
    //   Left:   positions 25..28     (bottom to top, 3 inner rows)

    // ── Top row: ╭─────────╮ ──
    for col in 0..box_width {
        let perim_pos = col;
        let style = if is_accent(perim_pos) { accent } else { muted };
        let ch = match col {
            0 => "\u{256d}",
            c if c == box_width - 1 => "\u{256e}",
            _ => "\u{2500}",
        };
        let span = Paragraph::new(ch).style(style);
        frame.render_widget(span, Rect::new(x + col, y, 1, 1));
    }

    // ── Inner rows (3 rows) ──
    // Row contents: sparkles, prompt+accent line, prompt+muted line
    let inner_rows = box_height - 2; // 3
    for row in 0..inner_rows {
        let row_y = y + 1 + row;

        // Left border
        let left_pos = perimeter - 1 - row;
        let left_style = if is_accent(left_pos) { accent } else { muted };
        frame.render_widget(
            Paragraph::new("\u{2502}").style(left_style),
            Rect::new(x, row_y, 1, 1),
        );

        // Right border
        let right_pos = box_width + row;
        let right_style = if is_accent(right_pos) { accent } else { muted };
        frame.render_widget(
            Paragraph::new("\u{2502}").style(right_style),
            Rect::new(x + box_width - 1, row_y, 1, 1),
        );

        // Inner content (9 chars between borders)
        let inner_x = x + 1;
        let inner_w = box_width - 2;
        match row {
            // Row 0: " ✦ ✦ ✦   "
            0 => {
                let sparkle_line = Line::from(vec![
                    Span::styled(" ", muted),
                    Span::styled("\u{2726}", accent),
                    Span::styled(" ", muted),
                    Span::styled("\u{2726}", accent),
                    Span::styled(" ", muted),
                    Span::styled("\u{2726}", accent),
                    Span::styled("   ", muted),
                ]);
                frame.render_widget(
                    Paragraph::new(sparkle_line),
                    Rect::new(inner_x, row_y, inner_w, 1),
                );
            }
            // Row 1: "  ❯ ━━━  "
            1 => {
                let prompt_line = Line::from(vec![
                    Span::styled("  ", muted),
                    Span::styled("\u{276f}", bold_text),
                    Span::styled(" ", muted),
                    Span::styled("\u{2501}\u{2501}\u{2501}", accent),
                    Span::styled("  ", muted),
                ]);
                frame.render_widget(
                    Paragraph::new(prompt_line),
                    Rect::new(inner_x, row_y, inner_w, 1),
                );
            }
            // Row 2: " ❯ ──    "
            2 => {
                let prompt_line = Line::from(vec![
                    Span::styled(" ", muted),
                    Span::styled("\u{276f}", bold_text),
                    Span::styled(" ", muted),
                    Span::styled("\u{2500}\u{2500}", muted),
                    Span::styled("    ", muted),
                ]);
                frame.render_widget(
                    Paragraph::new(prompt_line),
                    Rect::new(inner_x, row_y, inner_w, 1),
                );
            }
            _ => {}
        }
    }

    // ── Bottom row: ╰─────────╯ ── (right to left in perimeter)
    let bot_y = y + box_height - 1;
    for col in 0..box_width {
        let perim_pos = box_width + inner_rows + (box_width - 1 - col);
        let style = if is_accent(perim_pos) { accent } else { muted };
        let ch = match col {
            0 => "\u{2570}",
            c if c == box_width - 1 => "\u{256f}",
            _ => "\u{2500}",
        };
        let span = Paragraph::new(ch).style(style);
        frame.render_widget(span, Rect::new(x + col, bot_y, 1, 1));
    }

    // ── Progress message below logo ──
    let mut next_y = bot_y + 2;
    if let Some(ref msg) = panel.loading_message {
        if next_y < area.y + area.height {
            let max_width = area.width as usize;
            let truncated = shorten(msg, max_width);
            let msg_widget = Paragraph::new(truncated)
                .style(Style::new().fg(theme.accent))
                .alignment(Alignment::Center);
            frame.render_widget(msg_widget, Rect::new(area.x, next_y, area.width, 1));
            next_y += 2;
        }
    }

    // ── Error message below progress ──
    if let Some(ref error) = panel.loading_error {
        if next_y < area.y + area.height {
            let max_width = area.width as usize;
            let truncated = shorten(error, max_width);
            let error_widget = Paragraph::new(truncated)
                .style(Style::new().fg(theme.error))
                .alignment(Alignment::Center);
            frame.render_widget(error_widget, Rect::new(area.x, next_y, area.width, 1));
        }
    }
}

/// Render the autocomplete popup above the input bar.
fn render_autocomplete(
    frame: &mut Frame,
    chat_area: Rect,
    input_area: Rect,
    input: &str,
    selected: Option<usize>,
    theme: &Theme,
) {
    let suggestions = autocomplete(input);
    if suggestions.is_empty() {
        return;
    }

    // Show all matching commands, capped by the available chat area height.
    let max_items = (chat_area.height.saturating_sub(2)) as usize; // -2 for borders
    let visible_count = suggestions.len().min(max_items);
    if visible_count == 0 {
        return;
    }

    let popup_height = visible_count as u16 + 2; // +2 for borders

    let popup_area = Rect {
        x: input_area.x,
        y: input_area.y.saturating_sub(popup_height),
        width: input_area.width.min(35),
        height: popup_height,
    };

    // Clear the area behind the popup.
    frame.render_widget(Clear, popup_area);

    let items: Vec<ListItem> = suggestions
        .iter()
        .take(visible_count)
        .enumerate()
        .map(|(i, s)| {
            let is_selected = selected == Some(i);
            let style = if is_selected {
                Style::new()
                    .fg(theme.selection_fg)
                    .bg(theme.selection_bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(theme.accent)
            };
            ListItem::new(Span::styled(s.as_str(), style))
        })
        .collect();

    let list = List::new(items).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::new().fg(theme.accent))
            .title(" Commands "),
    );
    frame.render_widget(list, popup_area);
}

/// How many rows `line` takes when it is wrapped at words into `width` columns; a
/// word that is wider (a path) is broken.
fn wrapped_rows(line: &str, width: usize) -> usize {
    use unicode_width::UnicodeWidthStr;
    let (mut rows, mut at) = (1, 0);
    for word in line.split_inclusive(' ') {
        let (whole, bare) = (word.width(), word.trim_end().width());
        if at + bare > width && at > 0 {
            (rows, at) = (rows + 1, 0);
        }
        rows += bare.saturating_sub(1) / width;
        at = match bare > width {
            true => (bare - 1) % width + 1 + (whole - bare),
            false => at + whole,
        };
    }
    rows
}

/// Render system messages as a centered popup overlay on top of panels.
fn render_system_popup(frame: &mut Frame, body_area: Rect, app: &App, theme: &Theme) {
    let text: String = app
        .system_messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");

    let lines: Vec<Line> = text.lines().map(|l| Line::from(l.to_string())).collect();

    // Size the popup to fit content, capped to 80% of body area.
    let max_w = (body_area.width * 4 / 5).max(40).min(body_area.width);
    let inner = usize::from(max_w.saturating_sub(2)).max(1);
    let rows: usize = text.lines().map(|l| wrapped_rows(l, inner)).sum();
    let content_height = u16::try_from(rows).unwrap_or(u16::MAX - 2);
    let max_h = (body_area.height * 4 / 5).max(5).min(body_area.height);
    let popup_h = (content_height + 2).min(max_h); // +2 for borders
    let popup_w = max_w;

    // Center the popup in body_area.
    let x = body_area.x + (body_area.width.saturating_sub(popup_w)) / 2;
    let y = body_area.y + (body_area.height.saturating_sub(popup_h)) / 2;
    let popup_area = Rect::new(x, y, popup_w, popup_h);

    frame.render_widget(Clear, popup_area);

    let paragraph = Paragraph::new(lines)
        .style(Style::new().fg(theme.text).bg(theme.background))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::new().fg(theme.accent))
                .style(Style::new().bg(theme.background)),
        )
        .wrap(Wrap { trim: false });

    frame.render_widget(paragraph, popup_area);
}
