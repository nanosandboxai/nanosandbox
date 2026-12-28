//! Event system for the TUI.

use std::time::Duration;

use ratatui::crossterm::event::{self, Event as CrosstermEvent};
use tokio::sync::mpsc;

use super::app::SandboxMetrics;
use super::host_capacity::HostCapacity;

/// Events that the TUI application can handle.
#[allow(clippy::large_enum_variant)]
pub enum AppEvent {
    /// A terminal input event (key press, mouse, resize, etc.).
    Terminal(CrosstermEvent),
    /// Periodic tick for UI refresh.
    Tick,
    /// A killed panel's project work was saved, in the background, or why not. `mount`:
    /// the panel's project mount as the save left it.
    PanelSaved {
        panel_id: u64,
        mount: Box<sandbox::ProjectMount>,
        saved: Result<Vec<String>, String>,
    },
    /// What git said for a panel (`/diff`, `/status`), off the event loop; `Err`
    /// goes to the status line.
    PanelText {
        panel_id: Option<u64>,
        text: Result<String, String>,
    },
    /// A kill of a panel's sandbox is over: it stopped, or why it did not.
    PanelDown {
        /// Stable panel id (never changes when other panels are removed).
        panel_id: u64,
        /// `Err`: it still runs.
        down: Result<(), String>,
    },
    /// What the clone of the panel being killed has that a save does not save, if
    /// anything.
    KillLoses { panel_id: u64, what: Option<String> },
    /// Like [`AppEvent::Notice`], in the popup until Esc.
    StayingNotice(String),
    /// Sandbox creation started for a panel: index and status message.
    SandboxCreating {
        /// Stable panel id (never changes when other panels are removed).
        panel_id: u64,
        /// Human-readable status message.
        message: String,
    },
    /// Sandbox creation or startup failed.
    SandboxFailed {
        /// Stable panel id (never changes when other panels are removed).
        panel_id: u64,
        /// Error description.
        error: String,
    },
    /// Panel terminal connected and the agent is attached.
    TerminalConnected {
        /// Stable panel id (never changes when other panels are removed).
        panel_id: u64,
        /// Handle for sending keystrokes and resize events.
        handle: super::terminal::TerminalHandle,
    },
    /// Data received from exec channel for a panel's terminal.
    TerminalData {
        /// Stable panel id (never changes when other panels are removed).
        panel_id: u64,
        /// Raw bytes from the exec channel.
        data: Vec<u8>,
    },
    /// Panel terminal connection failed or disconnected.
    TerminalDisconnected {
        /// Stable panel id (never changes when other panels are removed).
        panel_id: u64,
        /// Error description (None for clean disconnect).
        error: Option<String>,
    },
    /// A transient failure reading from the console/exec channel (e.g. the
    /// event loop was briefly blocked). The sandbox may still be healthy, so
    /// the handler retries with backoff instead of treating this as a genuine
    /// disconnect.
    ConsoleReadError {
        /// Stable panel id (never changes when other panels are removed).
        panel_id: u64,
        /// Error description.
        error: String,
    },
    /// A supervised sandbox with this name is already running; attach via console.
    SupervisorReady {
        /// Stable panel id (never changes when other panels are removed).
        panel_id: u64,
        /// Supervisor sandbox name.
        name: String,
        /// Short identifier for display.
        short_id: String,
        /// Host-side project mount for gitsync / edit, if a project is set.
        project_mount: Option<sandbox::ProjectMount>,
        /// Another program started it, and made that clone.
        joined: bool,
        /// Interactive exec session: (host exec socket, agent program, args).
        /// `Some` means attach via the in-guest exec-agent PTY instead of the console.
        exec_pty: Option<(std::path::PathBuf, String, Vec<String>)>,
    },
    /// Open a TUI tool (suspend terminal, launch tool, resume on exit).
    OpenTuiTool {
        /// Binary name of the tool to launch.
        binary: String,
        /// Path to the clone directory to open.
        path: std::path::PathBuf,
    },
    /// File upload to sandbox started (for immediate feedback).
    UploadStarted {
        /// Stable panel id (never changes when other panels are removed).
        panel_id: u64,
        /// Filename being uploaded.
        filename: String,
    },
    /// File upload to sandbox completed successfully.
    UploadComplete {
        /// Stable panel id (never changes when other panels are removed).
        panel_id: u64,
        /// Original filename.
        filename: String,
        /// Remote path inside the VM.
        remote_path: String,
        /// Bytes transferred.
        size: u64,
    },
    /// File upload to sandbox failed.
    UploadFailed {
        /// Stable panel id (never changes when other panels are removed).
        panel_id: u64,
        /// Error description.
        error: String,
    },
    /// Live resource samples for sandboxes, keyed by supervisor name.
    MetricsUpdated {
        /// (supervisor name, sample) pairs.
        samples: Vec<(String, SandboxMetrics)>,
    },
    /// Host capacity detected off the event loop (spawns `df`/`sysctl`).
    HostCapacityUpdated {
        /// Detected host resources.
        capacity: HostCapacity,
    },
    /// Sidebar file lists refreshed off the event loop (git subprocesses).
    SidebarFilesUpdated {
        /// The panel they are of.
        panel_id: u64,
        /// Modified and committed files, or why they were not read
        /// ([`super::app::look_at_files`]).
        looked: Result<(Vec<String>, Vec<String>), String>,
    },
    /// Commit auto-sync pass completed off the event loop.
    CommitSyncResult(super::app::CommitSyncResult),
    /// Live detection findings re-read for each supervised panel, by
    /// supervisor name.
    FindingsUpdated(Vec<(String, Option<super::app::FindingsBadge>)>),
    /// Something the user should know of a panel that is gone.
    Notice(String),
}

/// Fold a paste that arrived as key presses into one `Paste` event.
///
/// crossterm reports no paste events on Windows: the console delivers pasted
/// text (bracketed or not) as one key press per character, so a multi-line
/// paste would submit each line. Presses read in one batch arrive faster
/// than anyone types; a batch of two or more presses that are all plain
/// characters, Enter or Tab becomes a `Paste` (Enter as `\n`, Tab as `\t`),
/// as bracketed paste gives on Unix. A single trailing Enter stays a key
/// press, so typing ahead of a slow frame still submits. Any other batch is
/// returned as it is.
pub fn coalesce_paste(batch: Vec<CrosstermEvent>) -> Vec<CrosstermEvent> {
    use event::{KeyCode, KeyEventKind, KeyModifiers};
    let presses: Vec<&event::KeyEvent> = batch
        .iter()
        .filter_map(|e| match e {
            CrosstermEvent::Key(k) if k.kind != KeyEventKind::Release => Some(k),
            _ => None,
        })
        .collect();
    let plain = |k: &event::KeyEvent| match k.code {
        KeyCode::Char(_) => !k
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT),
        KeyCode::Enter | KeyCode::Tab => k.modifiers.is_empty(),
        _ => false,
    };
    let only_keys = batch.iter().all(|e| matches!(e, CrosstermEvent::Key(_)));
    if presses.len() < 2
        || !only_keys
        || !presses.iter().all(|k| plain(k))
        || !presses.iter().any(|k| matches!(k.code, KeyCode::Char(_)))
    {
        return batch;
    }
    let enters = presses.iter().filter(|k| k.code == KeyCode::Enter).count();
    let trailing_enter = presses.last().is_some_and(|k| k.code == KeyCode::Enter) && enters == 1;
    let body = if trailing_enter {
        &presses[..presses.len() - 1]
    } else {
        &presses[..]
    };
    let text: String = body
        .iter()
        .map(|k| match k.code {
            KeyCode::Char(c) => c,
            KeyCode::Enter => '\n',
            _ => '\t',
        })
        .collect();
    let mut out = vec![CrosstermEvent::Paste(text)];
    if trailing_enter {
        out.push(CrosstermEvent::Key(*presses[presses.len() - 1]));
    }
    out
}

/// Spawn a background task that reads terminal events and forwards them to the channel.
pub fn spawn_terminal_event_reader(tx: mpsc::UnboundedSender<AppEvent>) {
    tokio::spawn(async move {
        loop {
            let events = tokio::task::spawn_blocking(|| {
                let mut batch: Vec<CrosstermEvent> = Vec::new();

                let has_first = match event::read() {
                    Ok(evt) => {
                        batch.push(evt);
                        true
                    }
                    Err(_) => false,
                };

                if has_first {
                    while let Ok(true) = event::poll(Duration::ZERO) {
                        match event::read() {
                            Ok(evt) => batch.push(evt),
                            Err(_) => break,
                        }
                    }
                }

                // Windows delivers a paste as key presses (see `coalesce_paste`).
                #[cfg(windows)]
                let batch = coalesce_paste(batch);
                (has_first, batch)
            })
            .await;

            match events {
                Ok((true, batch)) => {
                    for evt in batch {
                        if tx.send(AppEvent::Terminal(evt)).is_err() {
                            return;
                        }
                    }
                }
                _ => {
                    break;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

    fn key(code: KeyCode, m: KeyModifiers) -> CrosstermEvent {
        CrosstermEvent::Key(KeyEvent::new(code, m))
    }
    fn release(code: KeyCode) -> CrosstermEvent {
        CrosstermEvent::Key(KeyEvent::new_with_kind(
            code,
            KeyModifiers::NONE,
            KeyEventKind::Release,
        ))
    }
    fn chars(s: &str) -> Vec<CrosstermEvent> {
        s.chars()
            .flat_map(|c| {
                let code = if c == '\n' {
                    KeyCode::Enter
                } else {
                    KeyCode::Char(c)
                };
                [key(code, KeyModifiers::NONE), release(code)]
            })
            .collect()
    }

    #[test]
    fn multi_line_burst_becomes_one_paste() {
        let out = coalesce_paste(chars("ab c\nd\te"));
        assert_eq!(out.len(), 1);
        assert!(matches!(&out[0], CrosstermEvent::Paste(t) if t == "ab c\nd\te"));
    }

    #[test]
    fn trailing_enter_still_submits() {
        let out = coalesce_paste(chars("/q\n"));
        assert_eq!(out.len(), 2);
        assert!(matches!(&out[0], CrosstermEvent::Paste(t) if t == "/q"));
        assert!(matches!(&out[1], CrosstermEvent::Key(k) if k.code == KeyCode::Enter));
    }

    #[test]
    fn typing_and_shortcuts_stay_keys() {
        // One key (with its release) is typing.
        assert_eq!(coalesce_paste(chars("a")).len(), 2);
        // Ctrl+F, arrows and Enter alone are never a paste.
        let b = vec![
            key(KeyCode::Char('f'), KeyModifiers::CONTROL),
            key(KeyCode::Char('x'), KeyModifiers::NONE),
        ];
        assert_eq!(coalesce_paste(b).len(), 2);
        let b = vec![
            key(KeyCode::Down, KeyModifiers::NONE),
            key(KeyCode::Enter, KeyModifiers::NONE),
        ];
        assert_eq!(coalesce_paste(b).len(), 2);
        // Upper case (Shift) is still text.
        let b = vec![
            key(KeyCode::Char('A'), KeyModifiers::SHIFT),
            key(KeyCode::Char('b'), KeyModifiers::NONE),
        ];
        assert!(matches!(&coalesce_paste(b)[0], CrosstermEvent::Paste(t) if t == "Ab"));
    }
}
