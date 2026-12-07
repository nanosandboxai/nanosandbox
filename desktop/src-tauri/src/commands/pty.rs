//! Terminal pane commands: open an exec-pty session in a sandbox and bridge it
//! to a WebView channel ([`crate::pty_bridge`]).
//!
//! Per pane: a reader thread runs the bridge (guest output → channel), and a
//! writer thread owns the [`PtyWriter`] so keystrokes and resizes reach the
//! socket in order without blocking the IPC thread. Closing a pane drops its
//! writer channel; the writer thread then shuts the socket down, the
//! supervisor kills the guest process, and the reader thread emits
//! [`PTY_EXIT_EVENT`].

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, MutexGuard};

use nanosb_client::protocol::{ExecRequest, GuestEvent};
use nanosb_client::{PtyReader, PtyWriter, SandboxClient};
use serde::{Deserialize, Serialize};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter, Manager, State};
use ts_rs::TS;

use crate::error::{ApiError, ApiErrorCode};
use crate::pty_bridge::{Bridge, PtyItem, PtySink};

/// Event name carrying a [`PtyExit`] when a pane's process ends.
pub const PTY_EXIT_EVENT: &str = "app://pty-exit";

/// The per-sandbox file naming the program a terminal pane runs (written by
/// the desktop's agent creation). Absent → [`DEFAULT_PANE_COMMAND`].
pub const PANE_COMMAND_FILE: &str = "desktop-pane.json";

/// What a pane runs when the sandbox has no [`PANE_COMMAND_FILE`].
pub const DEFAULT_PANE_COMMAND: (&str, &[&str]) = ("/bin/sh", &["-l"]);

/// Returned by `pty_open`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PtyHandle {
    pub pane_id: u32,
}

/// Payload of [`PTY_EXIT_EVENT`]. `code` is `None` when the stream closed
/// without an exit status; `error` says why the stream failed, if it did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PtyExit {
    pub pane_id: u32,
    pub code: Option<i32>,
    pub error: Option<String>,
}

/// Contents of [`PANE_COMMAND_FILE`]: the agent's interactive PTY command.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PaneCommand {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
}

/// The command a pane in the sandbox at `sandbox_dir` runs.
pub fn pane_command(sandbox_dir: &Path) -> Result<PaneCommand, ApiError> {
    let path = sandbox_dir.join(PANE_COMMAND_FILE);
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
            ApiError::internal(format!("invalid pane command {}: {e}", path.display()))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(PaneCommand {
            program: DEFAULT_PANE_COMMAND.0.to_string(),
            args: DEFAULT_PANE_COMMAND
                .1
                .iter()
                .map(|a| a.to_string())
                .collect(),
        }),
        Err(e) => Err(ApiError::internal(format!(
            "read pane command {}: {e}",
            path.display()
        ))),
    }
}

/// The exec request for a pane: `tty` with the initial size and the terminal
/// environment xterm.js emulates.
pub fn pane_request(cmd: PaneCommand, cols: u16, rows: u16) -> ExecRequest {
    let mut req = ExecRequest::new(cmd.program);
    req.args = cmd.args;
    req.tty = true;
    req.cols = cols.max(1);
    req.rows = rows.max(1);
    req.env.insert("TERM".into(), "xterm-256color".into());
    req.env.insert("COLORTERM".into(), "truecolor".into());
    req
}

/// Map one guest event to a bridge item (`None` = nothing to deliver).
pub fn pty_item(ev: GuestEvent) -> Option<PtyItem> {
    match ev {
        GuestEvent::Stdout { data } | GuestEvent::Stderr { data } => {
            Some(PtyItem::Data(data.into_bytes()))
        }
        GuestEvent::Exit { code } => Some(PtyItem::End {
            code: Some(code),
            error: None,
        }),
        GuestEvent::Error { message } => Some(PtyItem::End {
            code: None,
            error: Some(message),
        }),
        GuestEvent::Started { .. } => None,
    }
}

/// Pull the next bridge item from the exec-pty stream (blocking).
fn next_item(reader: &mut PtyReader) -> PtyItem {
    loop {
        match reader.next() {
            Ok(Some(ev)) => {
                if let Some(item) = pty_item(ev) {
                    return item;
                }
            }
            Ok(None) => {
                return PtyItem::End {
                    code: None,
                    error: None,
                }
            }
            Err(e) => {
                return PtyItem::End {
                    code: None,
                    error: Some(e.to_string()),
                }
            }
        }
    }
}

/// Sends coalesced output as a raw `ArrayBuffer` (a `Channel<Vec<u8>>` would
/// JSON-encode every byte as a number).
struct ChannelSink(Channel<InvokeResponseBody>);

impl PtySink for ChannelSink {
    fn send(&mut self, bytes: Vec<u8>) -> Result<(), String> {
        self.0
            .send(InvokeResponseBody::Raw(bytes))
            .map_err(|e| e.to_string())
    }
}

enum WriterMsg {
    Input(Vec<u8>),
    Resize(u16, u16),
}

struct Pane {
    /// Distinguishes a reopened pane from the one a finishing thread owned.
    generation: u64,
    writer: Sender<WriterMsg>,
    bridge: Bridge,
}

/// Every open terminal pane, by the WebView's pane id.
#[derive(Default)]
pub struct PtyPanes {
    panes: Mutex<HashMap<u32, Pane>>,
    next_generation: AtomicU64,
}

impl PtyPanes {
    fn lock(&self) -> MutexGuard<'_, HashMap<u32, Pane>> {
        self.panes.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn generation(&self) -> u64 {
        self.next_generation.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn send(&self, pane_id: u32, msg: WriterMsg) -> Result<(), ApiError> {
        let panes = self.lock();
        let pane = panes.get(&pane_id).ok_or_else(|| not_open(pane_id))?;
        pane.writer
            .send(msg)
            .map_err(|_| ApiError::new(ApiErrorCode::Conflict, "the terminal session has ended"))
    }

    /// Drop a pane: its writer thread shuts the socket down.
    fn close(&self, pane_id: u32) -> bool {
        match self.lock().remove(&pane_id) {
            Some(pane) => {
                pane.bridge.stop();
                true
            }
            None => false,
        }
    }

    /// Drop `pane_id` only if it is still the session `generation` opened;
    /// `false` when it was already closed or replaced.
    fn close_generation(&self, pane_id: u32, generation: u64) -> bool {
        let mut panes = self.lock();
        if panes.get(&pane_id).map(|p| p.generation) == Some(generation) {
            panes.remove(&pane_id);
            true
        } else {
            false
        }
    }
}

fn not_open(pane_id: u32) -> ApiError {
    ApiError::new(
        ApiErrorCode::NotFound,
        format!("terminal pane {pane_id} is not open"),
    )
}

fn writer_loop(mut writer: PtyWriter, rx: mpsc::Receiver<WriterMsg>) {
    for msg in rx.iter() {
        let res = match msg {
            WriterMsg::Input(bytes) => writer.input(&bytes),
            WriterMsg::Resize(cols, rows) => writer.resize(cols, rows),
        };
        if let Err(e) = res {
            eprintln!("nanosb-desktop: terminal write failed: {e}");
            break;
        }
    }
    // Pane closed (or a write failed): hang up so the guest process is
    // killed and the reader sees EOF.
    if let Err(e) = writer.shutdown() {
        eprintln!("nanosb-desktop: terminal shutdown failed: {e}");
    }
}

/// Open a terminal in `sandbox` running its pane command; output streams to
/// `on_data` as raw bytes. Reopening an open `pane_id` replaces its session.
#[tauri::command]
pub async fn pty_open(
    app: AppHandle,
    pane_id: u32,
    sandbox: String,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
) -> Result<PtyHandle, ApiError> {
    tauri::async_runtime::spawn_blocking(move || {
        open_blocking(app, pane_id, sandbox, cols, rows, on_data)
    })
    .await
    .map_err(|e| ApiError::internal(format!("task failed: {e}")))?
}

fn open_blocking(
    app: AppHandle,
    pane_id: u32,
    sandbox: String,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
) -> Result<PtyHandle, ApiError> {
    let cmd = pane_command(&nanosb_client::sandbox_dir(&sandbox))?;
    let client = SandboxClient::for_sandbox(&sandbox)?;
    let session = client
        .sandbox(sandbox.clone())
        .exec_pty(pane_request(cmd, cols, rows))?;
    let (mut reader, writer) = session.split()?;

    let panes = app.state::<PtyPanes>();
    let generation = panes.generation();
    let bridge = Bridge::new();
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name(format!("pty-write-{pane_id}"))
        .spawn(move || writer_loop(writer, rx))
        .map_err(|e| ApiError::internal(format!("spawn terminal writer: {e}")))?;
    if let Some(old) = panes.lock().insert(
        pane_id,
        Pane {
            generation,
            writer: tx,
            bridge: bridge.clone(),
        },
    ) {
        old.bridge.stop();
    }

    let app_for_thread = app.clone();
    let spawned = std::thread::Builder::new()
        .name(format!("pty-read-{pane_id}"))
        .spawn(move || {
            let end = bridge.run(|| next_item(&mut reader), ChannelSink(on_data));
            let (code, error) = match end {
                Ok(Some(PtyItem::End { code, error })) => (code, error),
                Ok(_) => (None, None),
                Err(e) => (None, Some(e.to_string())),
            };
            // A pane the WebView closed or reopened does not want this exit.
            if !app_for_thread
                .state::<PtyPanes>()
                .close_generation(pane_id, generation)
            {
                return;
            }
            let exit = PtyExit {
                pane_id,
                code,
                error,
            };
            if let Err(e) = app_for_thread.emit(PTY_EXIT_EVENT, &exit) {
                eprintln!("nanosb-desktop: failed to emit {PTY_EXIT_EVENT}: {e}");
            }
        });
    if let Err(e) = spawned {
        panes.close_generation(pane_id, generation);
        return Err(ApiError::internal(format!("spawn terminal reader: {e}")));
    }
    Ok(PtyHandle { pane_id })
}

/// Keystrokes (UTF-8 from xterm.js) for a pane.
#[tauri::command]
pub fn pty_input(panes: State<'_, PtyPanes>, pane_id: u32, data: Vec<u8>) -> Result<(), ApiError> {
    panes.send(pane_id, WriterMsg::Input(data))
}

/// Resize a pane's PTY.
#[tauri::command]
pub fn pty_resize(
    panes: State<'_, PtyPanes>,
    pane_id: u32,
    cols: u16,
    rows: u16,
) -> Result<(), ApiError> {
    panes.send(pane_id, WriterMsg::Resize(cols.max(1), rows.max(1)))
}

/// The WebView finished rendering `bytes` more bytes of a pane's output
/// (flow control for the bridge; see [`crate::pty_bridge`]).
#[tauri::command]
pub fn pty_ack(panes: State<'_, PtyPanes>, pane_id: u32, bytes: u32) {
    if let Some(pane) = panes.lock().get(&pane_id) {
        pane.bridge.ack(u64::from(bytes));
    }
}

/// Close a pane's session (kills the process it runs). Closing an unknown or
/// already-ended pane is not an error.
#[tauri::command]
pub fn pty_close(panes: State<'_, PtyPanes>, pane_id: u32) {
    panes.close(pane_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pane_command_defaults_to_a_login_shell() {
        let dir = tempfile::tempdir().unwrap();
        let cmd = pane_command(dir.path()).unwrap();
        assert_eq!(cmd.program, "/bin/sh");
        assert_eq!(cmd.args, vec!["-l".to_string()]);
    }

    #[test]
    fn pane_command_reads_the_agent_command() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(PANE_COMMAND_FILE),
            r#"{"program":"claude","args":["--continue"]}"#,
        )
        .unwrap();
        let cmd = pane_command(dir.path()).unwrap();
        assert_eq!(
            cmd,
            PaneCommand {
                program: "claude".into(),
                args: vec!["--continue".into()]
            }
        );
    }

    #[test]
    fn a_malformed_pane_command_is_an_error_not_a_shell() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(PANE_COMMAND_FILE), "{").unwrap();
        let err = pane_command(dir.path()).unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Internal);
        assert!(err.message.contains(PANE_COMMAND_FILE), "{}", err.message);
    }

    #[test]
    fn pane_request_is_a_tty_with_terminal_env() {
        let req = pane_request(
            PaneCommand {
                program: "/bin/sh".into(),
                args: vec!["-l".into()],
            },
            0,
            40,
        );
        assert!(req.tty);
        assert_eq!((req.cols, req.rows), (1, 40));
        assert_eq!(
            req.env.get("TERM").map(String::as_str),
            Some("xterm-256color")
        );
    }

    #[test]
    fn guest_events_map_to_bridge_items() {
        assert_eq!(pty_item(GuestEvent::Started { pid: 1 }), None);
        assert_eq!(
            pty_item(GuestEvent::Stderr { data: "e".into() }),
            Some(PtyItem::Data(b"e".to_vec()))
        );
        assert_eq!(
            pty_item(GuestEvent::Exit { code: 3 }),
            Some(PtyItem::End {
                code: Some(3),
                error: None
            })
        );
        assert_eq!(
            pty_item(GuestEvent::Error {
                message: "boom".into()
            }),
            Some(PtyItem::End {
                code: None,
                error: Some("boom".into())
            })
        );
    }

    #[test]
    fn closing_an_unknown_pane_is_a_no_op_and_input_is_not_found() {
        let panes = PtyPanes::default();
        assert!(!panes.close(9));
        let err = panes.send(9, WriterMsg::Input(b"x".to_vec())).unwrap_err();
        assert_eq!(err.code, ApiErrorCode::NotFound);
    }
}
