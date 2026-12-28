//! Application state for the TUI.

use crate::gitcmd::{At, CloneGit, NO_SUBMODULES};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use tokio::sync::Mutex;

use sandbox::AgentsRegistryClient;
use sandbox::ImageManager;
use sandbox::Sandbox;

use ratatui::layout::Rect;

use super::commands::{self, Command, ParseResult};
use super::terminal::{PanelTerminal, TerminalHandle};
use super::text_input::TextInput;

/// Default duration for status-bar messages and system popups: 12 ticks × 250ms ≈ 3s.
pub const SYSTEM_POPUP_TICKS_DEFAULT: u8 = 12;

/// In-memory command history with shell-like Up/Down navigation.
pub struct CommandHistory {
    /// Ordered list of executed commands (oldest first).
    entries: Vec<String>,
    /// Current navigation index. `None` = not browsing history.
    nav_index: Option<usize>,
    /// The input text the user was typing before they started browsing.
    draft: String,
}

impl Default for CommandHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandHistory {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            nav_index: None,
            draft: String::new(),
        }
    }

    /// Record a successfully executed command. Skips consecutive duplicates.
    pub fn push(&mut self, cmd: &str) {
        let cmd = cmd.trim();
        if cmd.is_empty() {
            return;
        }
        if self.entries.last().map(|s| s.as_str()) == Some(cmd) {
            return;
        }
        self.entries.push(cmd.to_string());
        self.nav_index = None;
        self.draft.clear();
    }

    /// Navigate to the previous (older) entry. Returns the entry text, or
    /// `None` if already at the oldest entry or history is empty.
    pub fn navigate_up(&mut self, current_input: &str) -> Option<&str> {
        if self.entries.is_empty() {
            return None;
        }
        match self.nav_index {
            None => {
                self.draft = current_input.to_string();
                let idx = self.entries.len() - 1;
                self.nav_index = Some(idx);
                Some(&self.entries[idx])
            }
            Some(0) => None,
            Some(idx) => {
                let new_idx = idx - 1;
                self.nav_index = Some(new_idx);
                Some(&self.entries[new_idx])
            }
        }
    }

    /// Navigate to the next (newer) entry. Returns `Some(text)` for an entry,
    /// or `None` when returning past the newest entry (caller should restore draft).
    pub fn navigate_down(&mut self) -> Option<&str> {
        match self.nav_index {
            None => None,
            Some(idx) => {
                if idx + 1 >= self.entries.len() {
                    self.nav_index = None;
                    None
                } else {
                    let new_idx = idx + 1;
                    self.nav_index = Some(new_idx);
                    Some(&self.entries[new_idx])
                }
            }
        }
    }

    /// The saved draft text from before history browsing started.
    pub fn draft(&self) -> &str {
        &self.draft
    }

    /// Whether the user is currently browsing history.
    pub fn is_navigating(&self) -> bool {
        self.nav_index.is_some()
    }

    /// Abandon history browsing (e.g. when the user types a character).
    pub fn reset_navigation(&mut self) {
        self.nav_index = None;
        self.draft.clear();
    }

    /// Clear all entries and reset navigation.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.nav_index = None;
        self.draft.clear();
    }
}

/// State for an active mouse text selection within a panel.
#[derive(Debug, Clone)]
pub struct MouseSelection {
    /// Index of the panel where the selection started.
    pub panel_idx: usize,
    /// Starting position in terminal coordinates (row, col) relative to the
    /// panel's inner area (i.e., vt100 screen coordinates).
    pub start: (u16, u16),
    /// Current end position in terminal coordinates (row, col).
    pub end: (u16, u16),
    /// Whether the mouse button is still held (drag in progress).
    pub dragging: bool,
}

impl MouseSelection {
    /// Return (start, end) normalized so start comes before end in row-major order.
    pub fn normalized(&self) -> ((u16, u16), (u16, u16)) {
        if self.start.0 < self.end.0 || (self.start.0 == self.end.0 && self.start.1 <= self.end.1) {
            (self.start, self.end)
        } else {
            (self.end, self.start)
        }
    }
}

/// Operating mode for a panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelMode {
    /// Loading animation — sandbox is booting or the terminal is attaching.
    Loading,
    /// Embedded terminal — keystrokes forwarded to remote PTY.
    Terminal,
    /// Headless mode — agent runs non-interactively, NDJSON output parsed into structured view.
    Headless,
}

/// A single tool call logged in headless mode.
pub struct HeadlessToolCall {
    pub tool_name: String,
    pub input_summary: String,
    pub output_preview: String,
    /// "running", "done", "error"
    pub status: String,
}

/// Accumulated state from parsing NDJSON stream events in headless mode.
pub struct HeadlessState {
    /// The task/prompt that was sent to the agent.
    pub task: String,
    /// Current high-level status.
    pub status: String,
    /// Accumulated agent text output (text deltas concatenated).
    pub agent_text: String,
    /// Tool call log entries.
    pub tool_calls: Vec<HeadlessToolCall>,
    /// Partial line buffer for incomplete NDJSON lines spanning terminal chunks.
    pub line_buffer: String,
    /// Scroll offset for the output area.
    pub scroll_offset: u16,
    /// Whether to auto-scroll to bottom on new output.
    pub auto_scroll: bool,
    /// Start time for elapsed display.
    pub started_at: std::time::Instant,
    /// Set when the task finishes (completed/error). Freezes the elapsed timer.
    pub completed_at: Option<std::time::Instant>,
}

impl HeadlessState {
    pub fn new(task: &str) -> Self {
        Self {
            task: task.to_string(),
            status: "starting".to_string(),
            agent_text: String::new(),
            tool_calls: Vec::new(),
            line_buffer: String::new(),
            scroll_offset: 0,
            auto_scroll: true,
            started_at: std::time::Instant::now(),
            completed_at: None,
        }
    }

    /// Elapsed time since task start. Freezes at completion.
    pub fn elapsed(&self) -> std::time::Duration {
        self.completed_at
            .unwrap_or_else(std::time::Instant::now)
            .duration_since(self.started_at)
    }

    /// Mark the task as finished with the given status ("completed" or "error").
    /// Freezes the elapsed timer on the first call; idempotent afterwards.
    pub fn finish(&mut self, status: &str) {
        self.status = status.to_string();
        if self.completed_at.is_none() {
            self.completed_at = Some(std::time::Instant::now());
        }
    }
}

/// Where keyboard input is currently directed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputFocus {
    /// Input goes to the global command bar.
    Global,
    /// Input goes to the focused panel's input bar.
    Panel,
}

/// A command that waits for a yes ([`App::offered_end`]).
pub struct OfferedEnd {
    /// The panel it is about; none for `/quit` and `/destroy`. (Its number is another
    /// panel's once one closes.)
    pub panel_id: Option<u64>,
    pub command: super::commands::Command,
    /// The sandboxes whose run it ends.
    pub sandboxes: Vec<String>,
    /// As it is shown in the system popup.
    pub question: String,
}

/// A panel to remove once its sandbox is down.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kill {
    pub panel_id: u64,
    /// What to say once it is gone.
    pub said: String,
    /// The user asked for it (`/kill`), not a sandbox that ended by itself.
    /// Keys are dropped meanwhile: the next panel takes the focus then, and
    /// an Enter meant for this one must not confirm something there.
    pub asked: bool,
    /// `/kill --keep-clone`: leave the clone as it is, unsaved.
    pub keep_clone: bool,
}

/// Saves of panels' project work that run in the background: the panel and its
/// clone.
pub type Saving = HashMap<u64, std::path::PathBuf>;

/// Which file list tab is active in the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarFilesTab {
    /// Uncommitted changes (git status --porcelain).
    Modified,
    /// Files changed by sandbox commits vs the branch starting point.
    Committed,
}

/// Role of a chat message sender.
#[derive(Debug, Clone, PartialEq)]
pub enum MessageRole {
    /// Message from the user.
    User,
    /// Message from an agent.
    Agent,
    /// System-generated message.
    System,
}

/// A single chat message in a panel.
#[derive(Debug, Clone)]
pub struct ChatMessage {
    /// Who sent this message.
    pub role: MessageRole,
    /// The text content of the message.
    pub content: String,
}

/// Result of submitting input (pressing Enter).
#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum SubmitResult {
    /// Regular message to send to the focused agent
    Message(String),
    /// Parsed slash command
    Command(Command),
    /// Slash command parse error with help message
    CommandError(String),
    /// Empty input, do nothing
    Empty,
    /// No panel focused
    NoPanel,
}

/// Which runtime backend is backing a panel.
///
/// During the supervisor migration both variants exist: `Supervisor` is the
/// zero-image-customization path (detached supervisor + console stream), and
/// `Legacy` is the old in-VM gateway/SSH path kept only while the TUI is
/// migrated. `Legacy` is removed once all spawn sites route through
/// `spawn_supervisor_panel` (plan Phase T2/T5).
pub enum PanelBackend {
    Supervisor { name: String },
    Legacy { sandbox: Arc<Mutex<Sandbox>> },
}

/// Live resource sample for a single sandbox, formatted for sidebar display.
///
/// `memory_used_bytes` is what the programs in the guest use (the VM process's
/// memory on the host when the guest does not say); `disk_used_bytes` is what
/// the sandbox's folder takes on the disk. `memory_limit_bytes` is the configured VM memory limit.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SandboxMetrics {
    /// CPU use in percent of all the sandbox's vCPUs (0 to 100).
    pub cpu_percent: f64,
    /// Memory in use (bytes).
    pub memory_used_bytes: u64,
    /// Configured VM memory limit (bytes); 0 when unknown.
    pub memory_limit_bytes: u64,
    /// Disk space the sandbox's folder takes (bytes).
    pub disk_used_bytes: u64,
}

/// State for a single agent panel.
pub struct AgentPanel {
    /// Stable, monotonic identifier for this panel. Unlike a positional index,
    /// this never changes when other panels are removed, so in-flight async
    /// events can always be routed back to the correct panel.
    pub panel_id: u64,
    /// Agent type key (e.g. "claude", "codex") — used for CLI command resolution.
    pub agent_name: String,
    /// Display name shown in panel title. Falls back to agent_name if not set.
    pub display_name: Option<String>,
    pub backend: Option<PanelBackend>,
    /// Chat history for this panel (kept for /copy, but not rendered in panels).
    pub chat_history: Vec<ChatMessage>,
    /// Current input buffer with cursor tracking and multiline support.
    pub input: TextInput,
    /// Short identifier for the sandbox.
    pub sandbox_id_short: String,
    /// Per-panel environment variables (e.g., API keys), as its sandbox gets
    /// them when it starts.
    pub env: HashMap<String, String>,
    /// Where the values in `env` came from; none for a derived one.
    pub env_from: HashMap<String, sandbox::session::EnvFrom>,
    /// What a resume did not get, to be saved again.
    pub lacks: Option<Lacks>,
    /// The saved panel this is, if it was not resumed: it is saved again as it was.
    pub not_resumed: Option<Box<sandbox::session::SessionPanel>>,
    /// Its sandbox has the work of the resumed session on its own disk
    /// ([`nanosb_host::deploy::project_on_its_disk`]): it is started as it is, until
    /// that work is given up (`/restart --discard-unsaved`).
    pub own_disk: bool,
    /// `/stop` was asked for, and no start since.
    pub stop_asked: bool,
    /// The last start of its sandbox failed.
    pub start_failed: bool,
    /// `/env` changed `env` since the sandbox was last started.
    pub env_changed: bool,
    /// Current operating mode of the panel.
    pub mode: PanelMode,
    /// Last rendered input width (set by renderer, used by key handler for cursor movement).
    pub last_input_width: u16,
    /// Embedded terminal state (vt100 parser + screen buffer).
    pub terminal: Option<PanelTerminal>,
    /// Handle for sending keystrokes and resize events to the agent session.
    pub terminal_handle: Option<TerminalHandle>,
    /// Last rendered terminal area (cols, rows) for resize detection.
    pub last_terminal_size: (u16, u16),
    /// URL dedup keys already opened in the host browser.
    /// For auth URLs the key is host-only; for others it's host+path.
    pub opened_urls: HashSet<String>,
    /// Pending URLs waiting to be opened after a short debounce delay.
    /// Key: dedup key, Value: (full URL, timestamp of last growth).
    pub pending_urls: HashMap<String, (String, std::time::Instant)>,
    /// Terminal output arrived since the screen was last scanned for auth
    /// URLs. The scan runs once per frame (and on Tick), not once per chunk.
    pub url_scan_dirty: bool,
    /// When sign-in pages were opened for this panel lately.
    pub sign_ins: Vec<std::time::Instant>,
    /// OAuth callback ports already forwarded to the guest for this panel, so
    /// the same port is not re-exposed on every tick.
    pub forwarded_ports: HashSet<u16>,
    /// Active project mount for this panel's sandbox.
    pub project_mount: Option<sandbox::ProjectMount>,
    /// Its clone was made by another program, whose sandbox this panel joined: only
    /// `/kill` removes it.
    pub made_elsewhere: bool,
    /// What the user was told that removing that clone deletes for good (empty:
    /// nothing): the next `/kill` does it.
    pub told_lost: Option<String>,
    /// Last known HEAD SHA in the clone (for commit auto-sync detection).
    pub last_known_head: Option<String>,
    /// Initial HEAD SHA of the clone at creation (base for committed files diff).
    pub base_commit: Option<String>,
    /// Per-panel sync override. Takes priority over global settings.
    /// None = use global, Some(true) = force on, Some(false) = force off.
    pub sync_override: Option<bool>,
    /// Live detection findings for this panel's sandbox (sidebar badge).
    pub findings: Option<FindingsBadge>,
    /// Animation tick counter for the loading border sweep.
    pub loading_tick: u16,
    /// Human-readable progress message shown below the logo during loading.
    pub loading_message: Option<String>,
    /// Error message shown below the logo when sandbox creation or attach fails.
    pub loading_error: Option<String>,
    /// Whether a reconnect is in progress (suppresses auto-kill on disconnect).
    pub reconnecting: bool,
    /// Consecutive automatic reconnect attempts after transient console read
    /// errors, bounded by [`super::run::MAX_RECONNECT_ATTEMPTS`]. Reset to 0 on
    /// a successful connection.
    pub reconnect_attempts: u8,
    /// Whether this panel is visible in the grid. Hidden panels keep running.
    pub visible: bool,
    /// Whether auto/headless mode is enabled for this panel's agent.
    pub auto_mode: bool,
    /// Whether the agent runs interactively on a TTY console.
    pub interactive: bool,
    /// Interactive exec session: (host exec socket, agent program, args).
    /// Some => the panel attaches via the in-guest exec-agent PTY.
    pub exec_pty: Option<(std::path::PathBuf, String, Vec<String>)>,
    /// Persistent guest session running the agent (exec channel v2). A
    /// reconnect re-attaches to it instead of starting a second agent.
    pub exec_session: Option<std::sync::Arc<super::terminal::ExecSessionTrack>>,
    /// Agent permission level.
    pub permissions: sandbox::Permissions,
    /// Agent type (source of truth for CLI command + config format).
    pub agent_type: Option<sandbox::AgentType>,
    /// Model identifier for CLI flag generation (e.g., "claude-sonnet-4-5-20250929").
    pub model: Option<String>,
    /// Headless mode state (NDJSON parsing and structured output).
    pub headless_state: Option<HeadlessState>,
    /// Original AgentSandboxConfig used to create this panel (for session persistence).
    pub original_config: Option<sandbox::AgentSandboxConfig>,
    /// Whether this panel was resumed from a previous session (agent uses resume command).
    pub is_resumed: bool,
    /// Whether the user sent at least one keystroke to this agent's terminal.
    /// Used to decide whether resume flags (--continue) are appropriate on next session load.
    pub had_interaction: bool,
    /// Explicit agent-native session ID to resume (if user selected one).
    pub selected_agent_session_id: Option<String>,
    /// Overlay notification shown on top of the terminal (message, is_error, remaining ticks).
    /// Replaces previous notification; auto-dismissed after countdown reaches 0.
    pub notification: Option<(String, bool, u8)>,
    /// Set when the agent process has exited (human-readable reason). The panel
    /// keeps its last terminal screen so the failure output stays visible.
    pub exited: Option<String>,
    /// Latest live resource sample for this sandbox (None until first poll).
    pub metrics: Option<SandboxMetrics>,
}

impl AgentPanel {
    /// Create a new agent panel with the given name.
    pub fn new(agent_name: &str) -> Self {
        Self {
            panel_id: 0,
            agent_name: agent_name.to_string(),
            display_name: None,
            backend: None,
            chat_history: Vec::new(),
            input: TextInput::new(),
            sandbox_id_short: String::new(),
            env: HashMap::new(),
            env_from: HashMap::new(),
            lacks: None,
            not_resumed: None,
            own_disk: false,
            stop_asked: false,
            start_failed: false,
            env_changed: false,
            mode: PanelMode::Loading,
            last_input_width: 40,
            terminal: None,
            terminal_handle: None,
            last_terminal_size: (80, 24),
            opened_urls: HashSet::new(),
            pending_urls: HashMap::new(),
            url_scan_dirty: false,
            sign_ins: Vec::new(),
            forwarded_ports: HashSet::new(),
            project_mount: None,
            made_elsewhere: false,
            told_lost: None,
            last_known_head: None,
            base_commit: None,
            sync_override: None,
            findings: None,
            loading_tick: 0,
            loading_message: None,
            loading_error: None,
            reconnecting: false,
            reconnect_attempts: 0,
            visible: true,
            auto_mode: false,
            interactive: false,
            exec_pty: None,
            exec_session: None,
            permissions: sandbox::Permissions::Default,
            agent_type: None,
            model: None,
            headless_state: None,
            original_config: None,
            is_resumed: false,
            had_interaction: false,
            selected_agent_session_id: None,
            notification: None,
            exited: None,
            metrics: None,
        }
    }

    /// Give the panel's sandbox a variable, in place of an earlier value.
    pub fn set_env(&mut self, key: &str, value: &str, from: sandbox::session::EnvFrom) {
        self.env.insert(key.to_string(), value.to_string());
        self.env_from.insert(key.to_string(), from);
    }

    /// [`Self::set_env`], unless it has the variable already.
    pub fn default_env(&mut self, key: &str, value: &str, from: sandbox::session::EnvFrom) {
        if !self.env.contains_key(key) {
            self.set_env(key, value, from);
        }
    }

    pub fn sandbox(&self) -> Option<&Arc<Mutex<Sandbox>>> {
        match &self.backend {
            Some(PanelBackend::Legacy { sandbox }) => Some(sandbox),
            _ => None,
        }
    }

    pub fn sandbox_mut(&mut self) -> Option<&mut Arc<Mutex<Sandbox>>> {
        match &mut self.backend {
            Some(PanelBackend::Legacy { sandbox }) => Some(sandbox),
            _ => None,
        }
    }

    pub fn take_sandbox(&mut self) -> Option<Arc<Mutex<Sandbox>>> {
        match self.backend.take() {
            Some(PanelBackend::Legacy { sandbox }) => Some(sandbox),
            other => {
                self.backend = other;
                None
            }
        }
    }

    pub fn set_sandbox(&mut self, sandbox: Arc<Mutex<Sandbox>>) {
        self.backend = Some(PanelBackend::Legacy { sandbox });
    }

    pub fn supervisor_name(&self) -> Option<&str> {
        match &self.backend {
            Some(PanelBackend::Supervisor { name }) => Some(name.as_str()),
            _ => None,
        }
    }

    /// The name of the panel's sandbox, also of one that never ran.
    pub fn sandbox_name(&self) -> Option<&str> {
        let config = self.original_config.as_ref();
        self.supervisor_name()
            .or(config.map(|c| c.sandbox.name.as_str()))
            .filter(|name| !name.is_empty())
    }

    pub fn set_supervisor(&mut self, name: String) {
        self.backend = Some(PanelBackend::Supervisor { name });
    }

    /// Configured VM memory in bytes (0 when no config is known).
    pub fn configured_memory_bytes(&self) -> u64 {
        self.original_config
            .as_ref()
            .map(|c| c.sandbox.memory_mb as u64 * 1024 * 1024)
            .unwrap_or(0)
    }

    /// Configured vCPU count (0 when no config is known).
    pub fn configured_cpus(&self) -> u32 {
        self.original_config
            .as_ref()
            .map(|c| c.sandbox.cpus)
            .unwrap_or(0)
    }
}

/// What a panel's saved session names and a resume found no value for.
pub struct Lacks {
    /// Variables, and where their value came from, if that is known.
    pub env: Vec<(String, Option<sandbox::session::EnvFrom>)>,
    /// MCP servers, as in `config`.
    pub servers: Vec<String>,
    /// The config as it was saved.
    pub config: Box<sandbox::AgentSandboxConfig>,
}

/// The start of a panel's sandbox, from its first step until the event that
/// says how it ended is handled. Nobody else knows of what it made meanwhile.
pub struct PanelStart {
    pub sandbox: String,
    /// The save of the last run's work that it waits for.
    pub backup: Option<StopBackup>,
    /// Set to `true`, it is given up and undone.
    pub cancel: tokio::sync::watch::Sender<bool>,
    pub task: tokio::task::JoinHandle<StartEnd>,
}

/// The save in the background of the work of a sandbox that ended by itself.
pub struct Backup {
    pub stop: StopBackup,
    pub task: tokio::task::JoinHandle<()>,
}

/// A `/discard` that runs beside the event loop.
pub struct Discard {
    /// Whose clone it resets.
    pub panel_id: Option<u64>,
    /// Set: nothing is begun any more. What was begun is brought to its end.
    pub stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The host resets the files now: that is waited for to its end.
    pub by_host: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// What it came to, for who does not hear the event any more.
    pub task: tokio::task::JoinHandle<Result<String, String>>,
}

/// Ends a [`Backup`].
#[derive(Clone)]
pub struct StopBackup {
    pub clone: std::path::PathBuf,
    /// Asked for before the save itself began.
    pub asked: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl StopBackup {
    /// What was saved stays saved, and the clone is as it was. Its task ends then.
    pub fn stop(&self) {
        self.asked.store(true, std::sync::atomic::Ordering::SeqCst);
        sandbox::clone_worker::stop_saving(&self.clone);
    }
}

/// A [`PanelStart`] that is being undone.
pub struct PanelUndo {
    pub panel_id: u64,
    pub sandbox: String,
    /// `Err`: what is left of it.
    pub task: tokio::task::JoinHandle<Result<(), String>>,
}

/// How a [`PanelStart`] ended.
#[derive(Debug)]
pub enum StartEnd {
    /// The sandbox runs; its panel hears of it.
    Ready,
    /// It failed or was given up, and nothing of it is left.
    Undone,
    /// The same, but this is left.
    Left(String),
}

/// Top-level application state.
pub struct App {
    /// The set of agent panels.
    pub panels: Vec<AgentPanel>,
    /// The panels whose sandbox is being started, by `panel_id`.
    pub starts: HashMap<u64, PanelStart>,
    /// The start a `/kill` undoes, until its end is handled: leaving waits for it.
    pub undoing: Option<PanelUndo>,
    /// Monotonic counter used to assign stable `panel_id`s to new panels.
    pub next_panel_id: u64,
    /// Index of the currently focused panel.
    pub focused_panel: usize,
    /// Whether the application should exit.
    pub should_quit: bool,
    /// The rules of Windows are in force for where a sandbox works (a test sets it).
    pub windows: bool,
    /// The panel whose sandbox is being killed.
    pub killing: Option<Kill>,
    /// See [`Saving`].
    pub saving: Saving,
    /// The work of sandboxes that ended by themselves, which goes to the project
    /// while its clone stays, by panel.
    pub backups: HashMap<u64, Backup>,
    /// The `/discard`s that may still run: nobody leaves in the middle of a reset.
    pub discards: Vec<Discard>,
    /// Panels whose sandbox ended while another was being killed: they are
    /// next, one at a time.
    pub kill_next: std::collections::VecDeque<Kill>,
    /// Whether the MCP sidebar is visible.
    pub show_mcp_sidebar: bool,
    /// Whether the sandbox sidebar is visible.
    pub show_sandbox_sidebar: bool,
    /// Whether a panel is zoomed to full width.
    pub zoomed: bool,
    /// Whether the welcome screen is visible.
    pub show_welcome: bool,
    /// Global input buffer with cursor tracking and multiline support.
    pub global_input: TextInput,
    /// System messages displayed on the welcome screen (e.g. /help output).
    pub system_messages: Vec<ChatMessage>,
    /// Currently selected autocomplete index (None = no selection).
    pub autocomplete_index: Option<usize>,
    /// Whether input is directed to the global bar or the focused panel.
    pub input_focus: InputFocus,
    /// Last rendered global input width (set by renderer, used by key handler).
    pub last_global_input_width: u16,
    /// Project path to mount into sandboxes (if specified on launch).
    pub project_path: Option<std::path::PathBuf>,
    /// Scroll offset for the sandbox list section of the sidebar.
    pub sidebar_sandbox_scroll: usize,
    /// Scroll offset for the modified files section of the sidebar.
    pub sidebar_files_scroll: usize,
    /// Which sidebar section has focus (false = sandboxes, true = files).
    pub sidebar_files_focused: bool,
    /// Cached list of modified files for the focused panel's project mount.
    pub sidebar_modified_files: Vec<String>,
    /// Cached list of committed files for the focused panel's project mount.
    pub sidebar_committed_files: Vec<String>,
    /// Why there are none: git was not run on the clone, or was stopped.
    pub sidebar_files_note: Option<String>,
    /// The panel (its `panel_id`) those lists are of.
    pub sidebar_files_of: Option<u64>,
    /// They are to be read at the next tick, once no look runs.
    pub sidebar_files_due: bool,
    /// A look at the focused panel's files runs.
    pub files_look: InFlight,
    /// A look for new commits runs.
    pub commits_look: InFlight,
    /// Active tab in the files section of the sidebar.
    pub sidebar_files_tab: SidebarFilesTab,
    /// Scroll offset for the committed files section.
    pub sidebar_committed_scroll: usize,
    /// Tick counter for throttling sidebar refresh.
    pub sidebar_tick_counter: u8,
    /// Persistent user settings (loaded from ~/.nanosandbox/config.toml).
    pub settings: sandbox::settings::UserSettings,
    /// Temporary status message shown on the status bar (message, remaining ticks).
    pub status_message: Option<(String, u8)>,
    /// Auto-dismiss countdown for system message popup (remaining ticks, None = manual dismiss).
    pub system_message_ticks: Option<u8>,
    /// Active colour theme (resolved at startup, switchable via `/theme`).
    pub theme: &'static super::theme::Theme,
    /// Name of the active theme (for display and persistence).
    pub theme_name: super::theme::ThemeName,
    /// Active mouse text selection (at most one at a time across all panels).
    pub mouse_selection: Option<MouseSelection>,
    /// Cached panel inner areas from the last render, used to map mouse
    /// coordinates to panel-relative terminal positions.
    pub panel_areas: Vec<(usize, Rect)>,
    /// Agents registry client for resolving skills and agent definitions.
    pub registry: Option<AgentsRegistryClient>,
    /// Shared image manager for coordinated image pulling across sandboxes.
    pub image_manager: Option<Arc<ImageManager>>,
    /// When true, `/quit` performs full cleanup (teardown + delete session).
    /// Set by `/destroy` command.
    pub destroy_on_quit: bool,
    /// Command history for shell-like Up/Down navigation in the global bar.
    pub command_history: CommandHistory,
    /// The restart `/env` offers: the `panel_id`, and the question as it is shown
    /// in the system popup. 'y' restarts, 'n'/Esc doesn't; the offer goes with
    /// the question.
    pub offered_restart: Option<(u64, String)>,
    /// The same for a `/kill` that deletes what is saved nowhere.
    pub offered_kill: Option<(u64, String)>,
    /// A command that ends the run of a sandbox which v0.3.0 started, with files of it:
    /// 'y' carries it out, for the sandboxes that were asked about.
    pub offered_end: Option<OfferedEnd>,
    /// Startup runtime env pool (`.env`, `--env-file`, `--env`).
    /// This is in-memory only for the current process.
    pub runtime_env_pool: HashMap<String, String>,
    /// True while a background metrics poll is in flight (prevents overlap).
    /// The dedicated metrics poller thread is sequential, so polls never
    /// overlap; this flag is cleared when samples arrive and is kept for
    /// API/test compatibility.
    pub metrics_poll_in_flight: bool,
    /// Best-effort host capacity, detected once at TUI startup (None in tests).
    pub host_capacity: Option<super::host_capacity::HostCapacity>,
    /// Set when the UI state changed and the next frame should be redrawn.
    /// The event loop only calls `terminal.draw` when this is set, so a burst
    /// of events (e.g. terminal chunks) doesn't trigger a redraw per event.
    pub needs_render: bool,
    /// Shared target list for the dedicated metrics poller thread
    /// ((supervisor name, memory limit) pairs). Updated by the Tick handler.
    pub metrics_targets: Arc<StdMutex<Vec<(String, u64)>>>,
    /// Shutdown flag for the dedicated metrics poller thread.
    pub metrics_shutdown: Arc<AtomicBool>,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

/// Moved to [`nanosb_host::clone_ops`] (shared with the desktop app).
pub use nanosb_host::clone_ops::{compute_project_commits, CommitSyncInput, CommitSyncResult};

/// A kind of look at the clones that runs in the background: at most one.
#[derive(Debug, Clone, Default)]
pub struct InFlight(Arc<AtomicBool>);

impl InFlight {
    /// `None` while one runs; else this one does, until that is dropped.
    pub fn begin(&self) -> Option<Running> {
        let ran = self.0.swap(true, std::sync::atomic::Ordering::SeqCst);
        (!ran).then(|| Running(self.0.clone()))
    }
}

/// How many findings the live detector stored for a sandbox, and the highest
/// severity among them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingsBadge {
    pub count: usize,
    pub highest: String,
}

fn severity_rank(s: &str) -> u8 {
    match s {
        "critical" => 4,
        "high" => 3,
        "medium" => 2,
        "low" => 1,
        _ => 0,
    }
}

/// Reads `<sandbox_dir>/activity/findings.jsonl`. `None` when there are no
/// findings (or no file). Run off the event loop: it reads a file.
pub fn read_findings_badge(sandbox_dir: &std::path::Path) -> Option<FindingsBadge> {
    let text = std::fs::read_to_string(sandbox_dir.join("activity/findings.jsonl")).ok()?;
    let mut count = 0;
    let mut highest = String::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let Some(sev) = v["finding"]["severity"].as_str() else {
            continue;
        };
        count += 1;
        if severity_rank(sev) > severity_rank(&highest) {
            highest = sev.to_owned();
        }
    }
    (count > 0).then_some(FindingsBadge { count, highest })
}

/// The look [`InFlight::begin`] let run.
#[derive(Debug)]
pub struct Running(Arc<AtomicBool>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The files of a clone for the sidebar: those with uncommitted changes
/// (`git status --porcelain`), and those its commits since `base` changed.
/// Never on the event loop: it runs git. `Err`: why git was not run, or was
/// stopped.
pub fn look_at_files(
    worktree_path: Option<&std::path::Path>,
    base: Option<&str>,
) -> Result<(Vec<String>, Vec<String>), String> {
    let Some(clone) = worktree_path else {
        return Ok(Default::default());
    };
    let git = CloneGit::look(clone)?;
    let lines = |args: &[&str]| -> Result<Vec<String>, String> {
        let out = At::Clone(&git).git().args(args).output();
        let out = out.map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&out.stdout);
        let lines = text.lines().filter(|l| !l.is_empty());
        Ok(match out.status.success() {
            true => lines.map(str::to_string).collect(),
            false => Vec::new(),
        })
    };
    let modified = lines(&["status", "--porcelain", NO_SUBMODULES])?;
    let committed = match base {
        Some(base) => lines(&[
            "diff",
            "--name-only",
            NO_SUBMODULES,
            &format!("{base}..HEAD"),
        ])?,
        None => Vec::new(),
    };
    Ok((modified, committed))
}

impl App {
    /// Create a new application with default state.
    pub fn new() -> Self {
        let settings = sandbox::settings::UserSettings::load();
        let (theme, theme_name) = super::theme::Theme::resolve(&settings.ui.theme);
        Self {
            panels: Vec::new(),
            next_panel_id: 1,
            focused_panel: 0,
            should_quit: false,
            windows: cfg!(windows),
            killing: None,
            saving: HashMap::new(),
            backups: HashMap::new(),
            discards: Vec::new(),
            kill_next: Default::default(),
            show_mcp_sidebar: false,
            show_sandbox_sidebar: true,
            zoomed: false,
            show_welcome: true,
            global_input: TextInput::new(),
            system_messages: Vec::new(),
            autocomplete_index: None,
            input_focus: InputFocus::Global,
            last_global_input_width: 40,
            project_path: None,
            sidebar_sandbox_scroll: 0,
            sidebar_files_scroll: 0,
            sidebar_files_focused: false,
            sidebar_modified_files: Vec::new(),
            sidebar_committed_files: Vec::new(),
            sidebar_files_note: None,
            sidebar_files_of: None,
            sidebar_files_due: false,
            files_look: InFlight::default(),
            commits_look: InFlight::default(),
            sidebar_files_tab: SidebarFilesTab::Modified,
            sidebar_committed_scroll: 0,
            sidebar_tick_counter: 0,
            settings,
            status_message: None,
            system_message_ticks: None,
            theme,
            theme_name,
            mouse_selection: None,
            panel_areas: Vec::new(),
            registry: None,
            image_manager: None,
            destroy_on_quit: false,
            starts: HashMap::new(),
            undoing: None,
            command_history: CommandHistory::new(),
            offered_restart: None,
            offered_kill: None,
            offered_end: None,
            runtime_env_pool: HashMap::new(),
            metrics_poll_in_flight: false,
            host_capacity: None,
            needs_render: false,
            metrics_targets: Arc::new(StdMutex::new(Vec::new())),
            metrics_shutdown: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Push a new panel onto the panel list, assigning it a fresh stable
    /// `panel_id` from the monotonic counter. Returns the panel's positional
    /// index (used for focus and rendering).
    pub fn push_panel(&mut self, mut panel: AgentPanel) -> usize {
        panel.panel_id = self.next_panel_id;
        self.next_panel_id += 1;
        self.panels.push(panel);
        self.panels.len() - 1
    }

    /// Resolve a stable `panel_id` to its current positional index in
    /// `self.panels`. Returns `None` if no panel with that id exists (e.g. it
    /// was removed by `kill_panel_at`).
    pub fn panel_index_by_id(&self, id: u64) -> Option<usize> {
        self.panels.iter().position(|p| p.panel_id == id)
    }

    /// Set a temporary status message that appears on the status bar for ~3 seconds.
    pub fn set_status_message(&mut self, msg: impl Into<String>) {
        self.status_message = Some((msg.into(), SYSTEM_POPUP_TICKS_DEFAULT));
    }

    /// Show a system message (welcome inline or centered popup over panels).
    ///
    /// Auto-dismisses after ~3s; **Esc** still dismisses immediately.
    pub fn set_system_message(&mut self, msg: ChatMessage) {
        self.system_messages.clear();
        self.system_messages.push(msg);
        self.system_message_ticks = Some(SYSTEM_POPUP_TICKS_DEFAULT);
    }

    /// Same as [`set_system_message`](Self::set_system_message) but stays until **Esc** (e.g. `/help`).
    pub fn set_system_message_persistent(&mut self, msg: ChatMessage) {
        self.system_messages.clear();
        self.system_messages.push(msg);
        self.system_message_ticks = None;
    }

    /// Show a message nobody asked for: with one that stays until **Esc**, if there
    /// is one, else in place of the last.
    pub fn add_system_message(&mut self, msg: ChatMessage) {
        if !self.system_messages.is_empty() && self.system_message_ticks.is_none() {
            self.system_messages.push(msg);
        } else {
            self.set_system_message(msg);
        }
    }

    /// Show a system message popup that auto-dismisses after the given number of
    /// ticks (each tick ≈ 250 ms). ESC still dismisses immediately.
    pub fn set_system_message_timed(&mut self, msg: ChatMessage, ticks: u8) {
        self.system_messages.clear();
        self.system_messages.push(msg);
        self.system_message_ticks = Some(ticks);
    }

    /// Have the sidebar's file lists read for the focused panel, at the next
    /// tick and off the event loop. Those of another panel go at once.
    pub fn look_at_files_soon(&mut self) {
        self.sidebar_files_due = true;
        let focused = self.panels.get(self.focused_panel).map(|p| p.panel_id);
        if self.sidebar_files_of != focused {
            self.sidebar_modified_files.clear();
            self.sidebar_committed_files.clear();
            self.sidebar_files_note = None;
            self.sidebar_files_of = focused;
        }
    }

    /// Show what a look at the clone of panel `panel_id` found, if that is
    /// still the focused one.
    pub fn show_files(
        &mut self,
        panel_id: u64,
        looked: Result<(Vec<String>, Vec<String>), String>,
    ) {
        let focused = self.panels.get(self.focused_panel).map(|p| p.panel_id);
        if focused != Some(panel_id) {
            return;
        }
        self.sidebar_files_of = focused;
        match looked {
            Ok((modified, committed)) => {
                self.sidebar_modified_files = modified;
                self.sidebar_committed_files = committed;
                self.sidebar_files_note = None;
            }
            // What was listed is old now.
            Err(why) => {
                self.sidebar_modified_files.clear();
                self.sidebar_committed_files.clear();
                self.sidebar_files_note = Some(why);
            }
        }
        if self.sidebar_files_scroll >= self.sidebar_modified_files.len() {
            self.sidebar_files_scroll = 0;
        }
        if self.sidebar_committed_scroll >= self.sidebar_committed_files.len() {
            self.sidebar_committed_scroll = 0;
        }
    }

    /// Check all panels for new commits in their clones and sync to source repos.
    ///
    /// For each panel with a project mount, compares the clone's HEAD with the
    /// last known SHA. When a new commit is detected, fetches the branch from
    /// the clone back to the source repo so it's immediately visible locally.
    /// Returns a list of (panel_idx, message) pairs for system notifications.
    pub fn sync_project_commits(&mut self) -> Vec<(usize, String)> {
        let inputs = self.commit_sync_inputs();
        let global_auto_sync = self.settings.gitsync.auto_sync;
        let notify_on_commit = self.settings.gitsync.notify_on_commit;
        let result = compute_project_commits(&inputs, global_auto_sync, notify_on_commit);
        let notifications = result.notifications.clone();
        self.apply_commit_sync(result);
        notifications
    }

    /// Build the per-panel snapshot consumed by [`compute_project_commits`].
    pub fn commit_sync_inputs(&self) -> Vec<CommitSyncInput> {
        self.panels
            .iter()
            .map(|p| CommitSyncInput {
                worktree: p
                    .project_mount
                    .as_ref()
                    .and_then(|pm| pm.worktree_base.clone()),
                created_branches: p
                    .project_mount
                    .as_ref()
                    .map(|pm| pm.created_branches.clone())
                    .unwrap_or_default(),
                last_known_head: p.last_known_head.clone(),
                sync_override: p.sync_override,
            })
            .collect()
    }

    /// Apply a commit-sync result computed off the event loop.
    pub fn apply_commit_sync(&mut self, result: CommitSyncResult) {
        for (panel_idx, message) in result.notifications {
            if let Some(panel) = self.panels.get_mut(panel_idx) {
                panel.chat_history.push(ChatMessage {
                    role: MessageRole::System,
                    content: message,
                });
            }
        }
        for (panel_idx, head) in result.updated_heads {
            if let Some(panel) = self.panels.get_mut(panel_idx) {
                panel.last_known_head = Some(head);
            }
        }
        for (panel_idx, base) in result.updated_bases {
            if let Some(panel) = self.panels.get_mut(panel_idx) {
                panel.base_commit = Some(base);
            }
        }
    }

    /// Switch input focus to the global command bar.
    pub fn focus_global(&mut self) {
        self.input_focus = InputFocus::Global;
        self.autocomplete_index = None;
    }

    /// Switch input focus to the focused panel's input bar.
    pub fn focus_panel_input(&mut self) {
        if !self.panels.is_empty() {
            self.input_focus = InputFocus::Panel;
            self.autocomplete_index = None;
        }
    }

    /// Move focus to the next visible panel.
    pub fn focus_next(&mut self) {
        if let Some(next) = self.next_visible_panel(self.focused_panel) {
            self.focused_panel = next;
            self.input_focus = InputFocus::Panel;
            if self.show_sandbox_sidebar {
                self.look_at_files_soon();
            }
        }
    }

    /// Move focus to the previous visible panel.
    pub fn focus_prev(&mut self) {
        if let Some(prev) = self.prev_visible_panel(self.focused_panel) {
            self.focused_panel = prev;
            self.input_focus = InputFocus::Panel;
            if self.show_sandbox_sidebar {
                self.look_at_files_soon();
            }
        }
    }

    /// Find the next visible panel index after `start`, wrapping around.
    pub fn next_visible_panel(&self, start: usize) -> Option<usize> {
        let len = self.panels.len();
        if len == 0 {
            return None;
        }
        for offset in 1..=len {
            let idx = (start + offset) % len;
            if self.panels[idx].visible {
                return Some(idx);
            }
        }
        None
    }

    /// Find the previous visible panel index before `start`, wrapping around.
    pub fn prev_visible_panel(&self, start: usize) -> Option<usize> {
        let len = self.panels.len();
        if len == 0 {
            return None;
        }
        for offset in 1..=len {
            let idx = (start + len - offset) % len;
            if self.panels[idx].visible {
                return Some(idx);
            }
        }
        None
    }

    /// Count the number of visible panels.
    pub fn visible_panel_count(&self) -> usize {
        self.panels.iter().filter(|p| p.visible).count()
    }

    /// Resolve an optional target string to a panel index.
    ///
    /// - `None` returns the currently focused panel index.
    /// - A string that parses as `usize` is treated as a 0-indexed panel number.
    /// - Otherwise, matches against `display_name` (case-insensitive) then `agent_name`.
    pub fn resolve_panel_target(&self, target: Option<&str>) -> Option<usize> {
        match target {
            None => {
                if self.focused_panel < self.panels.len() {
                    Some(self.focused_panel)
                } else {
                    None
                }
            }
            Some(s) => {
                if let Ok(idx) = s.parse::<usize>() {
                    if idx < self.panels.len() {
                        return Some(idx);
                    }
                    return None;
                }
                let lower = s.to_lowercase();
                for (i, panel) in self.panels.iter().enumerate() {
                    if let Some(ref dn) = panel.display_name {
                        if dn.to_lowercase() == lower {
                            return Some(i);
                        }
                    }
                }
                for (i, panel) in self.panels.iter().enumerate() {
                    if panel.agent_name.to_lowercase() == lower {
                        return Some(i);
                    }
                }
                None
            }
        }
    }

    /// Get a mutable reference to the focused panel.
    pub fn focused_panel_mut(&mut self) -> Option<&mut AgentPanel> {
        self.panels.get_mut(self.focused_panel)
    }

    /// Get an immutable reference to the focused panel.
    pub fn focused_panel_ref(&self) -> Option<&AgentPanel> {
        self.panels.get(self.focused_panel)
    }

    /// Get the available input width for the currently active input.
    pub fn active_input_width(&self) -> u16 {
        match self.input_focus {
            InputFocus::Global => self.last_global_input_width,
            InputFocus::Panel => self
                .focused_panel_ref()
                .map_or(self.last_global_input_width, |p| p.last_input_width),
        }
    }

    /// Get an immutable reference to the currently active TextInput.
    pub fn active_input(&self) -> &TextInput {
        match self.input_focus {
            InputFocus::Global => &self.global_input,
            InputFocus::Panel => {
                if let Some(panel) = self.focused_panel_ref() {
                    &panel.input
                } else {
                    &self.global_input
                }
            }
        }
    }

    /// Whether the autocomplete popup is currently showing.
    pub fn autocomplete_active(&self) -> bool {
        self.current_input().starts_with('/')
    }

    /// Append a character to the active input buffer.
    pub fn handle_char(&mut self, c: char) {
        self.autocomplete_index = None;
        self.command_history.reset_navigation();
        match self.input_focus {
            InputFocus::Global => {
                self.global_input.insert_char(c);
            }
            InputFocus::Panel => {
                if let Some(panel) = self.focused_panel_mut() {
                    panel.input.insert_char(c);
                } else {
                    self.global_input.insert_char(c);
                }
            }
        }
    }

    /// Delete the character before the cursor in the active input.
    pub fn handle_backspace(&mut self) {
        self.autocomplete_index = None;
        self.command_history.reset_navigation();
        match self.input_focus {
            InputFocus::Global => {
                self.global_input.backspace();
            }
            InputFocus::Panel => {
                if let Some(panel) = self.focused_panel_mut() {
                    panel.input.backspace();
                } else {
                    self.global_input.backspace();
                }
            }
        }
    }

    /// Delete the character at the cursor in the active input.
    pub fn handle_delete(&mut self) {
        self.autocomplete_index = None;
        self.command_history.reset_navigation();
        match self.input_focus {
            InputFocus::Global => {
                self.global_input.delete();
            }
            InputFocus::Panel => {
                if let Some(panel) = self.focused_panel_mut() {
                    panel.input.delete();
                } else {
                    self.global_input.delete();
                }
            }
        }
    }

    /// Insert a newline at the cursor in the active input.
    pub fn handle_newline(&mut self) {
        self.autocomplete_index = None;
        match self.input_focus {
            InputFocus::Global => {
                self.global_input.insert_newline();
            }
            InputFocus::Panel => {
                if let Some(panel) = self.focused_panel_mut() {
                    panel.input.insert_newline();
                } else {
                    self.global_input.insert_newline();
                }
            }
        }
    }

    /// Move the cursor left in the active input.
    pub fn handle_move_left(&mut self) {
        match self.input_focus {
            InputFocus::Global => self.global_input.move_left(),
            InputFocus::Panel => {
                if let Some(panel) = self.focused_panel_mut() {
                    panel.input.move_left();
                }
            }
        }
    }

    /// Move the cursor right in the active input.
    pub fn handle_move_right(&mut self) {
        match self.input_focus {
            InputFocus::Global => self.global_input.move_right(),
            InputFocus::Panel => {
                if let Some(panel) = self.focused_panel_mut() {
                    panel.input.move_right();
                }
            }
        }
    }

    /// Move the cursor up one visual line in the active input.
    pub fn handle_move_up(&mut self, width: usize) {
        match self.input_focus {
            InputFocus::Global => self.global_input.move_up(width),
            InputFocus::Panel => {
                if let Some(panel) = self.focused_panel_mut() {
                    panel.input.move_up(width);
                }
            }
        }
    }

    /// Move the cursor down one visual line in the active input.
    pub fn handle_move_down(&mut self, width: usize) {
        match self.input_focus {
            InputFocus::Global => self.global_input.move_down(width),
            InputFocus::Panel => {
                if let Some(panel) = self.focused_panel_mut() {
                    panel.input.move_down(width);
                }
            }
        }
    }

    /// Move the cursor to the start of the current line.
    pub fn handle_home(&mut self) {
        match self.input_focus {
            InputFocus::Global => self.global_input.move_home(),
            InputFocus::Panel => {
                if let Some(panel) = self.focused_panel_mut() {
                    panel.input.move_home();
                }
            }
        }
    }

    /// Move the cursor to the end of the current line.
    pub fn handle_end(&mut self) {
        match self.input_focus {
            InputFocus::Global => self.global_input.move_end(),
            InputFocus::Panel => {
                if let Some(panel) = self.focused_panel_mut() {
                    panel.input.move_end();
                }
            }
        }
    }

    /// Get the current input text based on current focus.
    pub fn current_input(&self) -> &str {
        self.active_input().text()
    }

    /// Submit the input buffer.
    ///
    /// Returns a [`SubmitResult`] indicating what the user typed:
    /// a regular message, a slash command, empty input, or no panel.
    /// When no panels exist, only slash commands are accepted.
    pub fn handle_submit(&mut self) -> SubmitResult {
        match self.input_focus {
            InputFocus::Global => {
                let input = self.global_input.clear();
                let input = input.trim().to_string();
                if input.is_empty() {
                    return SubmitResult::Empty;
                }
                // Global bar only accepts slash commands.
                match commands::parse_command_verbose(&input) {
                    ParseResult::Ok(cmd) => SubmitResult::Command(cmd),
                    ParseResult::Err(msg) => SubmitResult::CommandError(msg),
                    ParseResult::NotACommand => SubmitResult::CommandError(
                        "Global bar only accepts /commands. Type in a panel to send messages."
                            .to_string(),
                    ),
                }
            }
            InputFocus::Panel => {
                let input = if let Some(panel) = self.focused_panel_mut() {
                    let input = panel.input.clear();
                    input.trim().to_string()
                } else {
                    return SubmitResult::NoPanel;
                };

                if input.is_empty() {
                    return SubmitResult::Empty;
                }

                match commands::parse_command_verbose(&input) {
                    ParseResult::Ok(cmd) => return SubmitResult::Command(cmd),
                    ParseResult::Err(msg) => return SubmitResult::CommandError(msg),
                    ParseResult::NotACommand => {}
                }

                // Add to chat history.
                if let Some(panel) = self.focused_panel_mut() {
                    panel.chat_history.push(ChatMessage {
                        role: MessageRole::User,
                        content: input.clone(),
                    });
                }

                SubmitResult::Message(input)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_app_initial_state() {
        let app = App::new();
        assert!(app.panels.is_empty());
        assert_eq!(app.focused_panel, 0);
        assert!(!app.should_quit);
        assert!(!app.show_mcp_sidebar);
        assert!(app.show_welcome);
        assert!(app.global_input.is_empty());
        assert!(app.system_messages.is_empty());
        assert!(app.focused_panel_ref().is_none());
    }

    #[test]
    fn test_input_char_appended() {
        let mut app = App::new();
        app.panels.push(AgentPanel::new("test"));
        app.input_focus = InputFocus::Panel;
        app.handle_char('h');
        assert_eq!(app.panels[0].input.text(), "h");
        app.handle_char('i');
        assert_eq!(app.panels[0].input.text(), "hi");
    }

    #[test]
    fn test_input_backspace() {
        let mut app = App::new();
        app.panels.push(AgentPanel::new("test"));
        app.input_focus = InputFocus::Panel;
        app.handle_char('a');
        app.handle_char('b');
        app.handle_backspace();
        assert_eq!(app.panels[0].input.text(), "a");
    }

    #[test]
    fn test_submit_message_adds_to_chat() {
        let mut app = App::new();
        app.panels.push(AgentPanel::new("test"));
        app.input_focus = InputFocus::Panel;
        app.handle_char('h');
        app.handle_char('i');
        let result = app.handle_submit();
        assert!(matches!(result, SubmitResult::Message(ref msg) if msg == "hi"));
        assert!(app.panels[0].input.is_empty());
        assert_eq!(app.panels[0].chat_history.len(), 1);
        assert_eq!(app.panels[0].chat_history[0].role, MessageRole::User);
    }

    #[test]
    fn test_submit_command_returns_command() {
        let mut app = App::new();
        app.panels.push(AgentPanel::new("test"));
        app.input_focus = InputFocus::Panel;
        for c in "/quit".chars() {
            app.handle_char(c);
        }
        let result = app.handle_submit();
        assert!(matches!(result, SubmitResult::Command(_)));
    }

    #[test]
    fn test_submit_empty_returns_empty() {
        let mut app = App::new();
        app.panels.push(AgentPanel::new("test"));
        app.input_focus = InputFocus::Panel;
        let result = app.handle_submit();
        assert!(matches!(result, SubmitResult::Empty));
    }

    #[test]
    fn test_global_input_when_no_panels() {
        let mut app = App::new();
        // With no panels, input goes to global_input
        app.handle_char('/');
        app.handle_char('a');
        app.handle_char('d');
        app.handle_char('d');
        app.handle_char(' ');
        app.handle_char('c');
        assert_eq!(app.global_input.text(), "/add c");
        assert_eq!(app.current_input(), "/add c");

        // Backspace works on global input
        app.handle_backspace();
        assert_eq!(app.global_input.text(), "/add ");

        // Submit parses command from global input
        app.handle_char('c');
        app.handle_char('l');
        app.handle_char('a');
        app.handle_char('u');
        app.handle_char('d');
        app.handle_char('e');
        let result = app.handle_submit();
        assert!(
            matches!(result, SubmitResult::Command(Command::AddAgent { ref agent, .. }) if agent == "claude")
        );
        assert!(app.global_input.is_empty());
    }

    #[test]
    fn test_global_input_non_command_rejected() {
        let mut app = App::new();
        app.handle_char('h');
        app.handle_char('i');
        let result = app.handle_submit();
        // Non-commands on global bar are rejected with an error
        assert!(matches!(result, SubmitResult::CommandError(_)));
        assert!(app.global_input.is_empty());
    }

    #[test]
    fn test_panel_default_mode_is_loading() {
        let panel = AgentPanel::new("test");
        assert_eq!(panel.mode, PanelMode::Loading);
    }

    #[test]
    fn test_panel_default_env_is_empty() {
        let panel = AgentPanel::new("test");
        assert!(panel.env.is_empty());
    }

    #[test]
    fn test_global_bar_rejects_non_commands_when_panels_exist() {
        let mut app = App::new();
        app.panels.push(AgentPanel::new("test"));
        // input_focus stays Global (default)
        for c in "hello".chars() {
            app.handle_char(c);
        }
        let result = app.handle_submit();
        assert!(matches!(result, SubmitResult::CommandError(_)));
    }

    #[test]
    fn test_focus_toggle_methods() {
        let mut app = App::new();
        app.panels.push(AgentPanel::new("test"));
        assert_eq!(app.input_focus, InputFocus::Global);

        app.focus_panel_input();
        assert_eq!(app.input_focus, InputFocus::Panel);

        app.focus_global();
        assert_eq!(app.input_focus, InputFocus::Global);
    }

    #[test]
    fn test_focus_next_sets_panel_input() {
        let mut app = App::new();
        app.panels.push(AgentPanel::new("a"));
        app.panels.push(AgentPanel::new("b"));
        assert_eq!(app.input_focus, InputFocus::Global);
        app.focus_next();
        assert_eq!(app.input_focus, InputFocus::Panel);
        assert_eq!(app.focused_panel, 1);
    }

    #[test]
    fn test_cursor_movement_in_panel() {
        let mut app = App::new();
        app.panels.push(AgentPanel::new("test"));
        app.input_focus = InputFocus::Panel;
        app.handle_char('a');
        app.handle_char('b');
        app.handle_char('c');
        app.handle_move_left();
        assert_eq!(app.panels[0].input.cursor(), 2);
        app.handle_char('X');
        assert_eq!(app.panels[0].input.text(), "abXc");
    }

    #[test]
    fn test_zoomed_default_false() {
        let app = App::new();
        assert!(!app.zoomed);
    }

    #[test]
    fn test_toggle_zoom() {
        let mut app = App::new();
        app.panels.push(AgentPanel::new("test"));
        app.zoomed = !app.zoomed;
        assert!(app.zoomed);
        app.zoomed = !app.zoomed;
        assert!(!app.zoomed);
    }

    // ===== CommandHistory tests =====

    #[test]
    fn test_history_new_is_empty() {
        let history = CommandHistory::new();
        assert!(!history.is_navigating());
        assert_eq!(history.draft(), "");
    }

    #[test]
    fn test_history_push_and_navigate_up() {
        let mut history = CommandHistory::new();
        history.push("/add claude");
        history.push("/help");

        let entry = history.navigate_up("").unwrap();
        assert_eq!(entry, "/help");
        let entry = history.navigate_up("").unwrap();
        assert_eq!(entry, "/add claude");
        assert!(history.navigate_up("").is_none());
    }

    #[test]
    fn test_history_navigate_down_returns_to_draft() {
        let mut history = CommandHistory::new();
        history.push("/add claude");
        history.push("/help");

        history.navigate_up("/foo"); // saves draft "/foo", goes to /help
        history.navigate_up("/foo"); // goes to /add claude

        let entry = history.navigate_down().unwrap();
        assert_eq!(entry, "/help");

        // Past newest: back to draft
        assert!(history.navigate_down().is_none());
        assert_eq!(history.draft(), "/foo");
        assert!(!history.is_navigating());
    }

    #[test]
    fn test_history_dedup_last_entry() {
        let mut history = CommandHistory::new();
        history.push("/help");
        history.push("/help"); // duplicate
        assert!(history.navigate_up("").is_some());
        assert!(history.navigate_up("").is_none()); // only one entry
    }

    #[test]
    fn test_history_reset_navigation() {
        let mut history = CommandHistory::new();
        history.push("/help");
        history.navigate_up("draft");
        assert!(history.is_navigating());

        history.reset_navigation();
        assert!(!history.is_navigating());
    }

    #[test]
    fn test_history_clear() {
        let mut history = CommandHistory::new();
        history.push("/help");
        history.push("/quit");
        history.navigate_up("draft");

        history.clear();
        assert!(!history.is_navigating());
        assert_eq!(history.draft(), "");
        assert!(history.navigate_up("").is_none());
    }

    #[test]
    fn test_history_empty_string_not_stored() {
        let mut history = CommandHistory::new();
        history.push("");
        history.push("  ");
        assert!(history.navigate_up("").is_none());
    }

    #[test]
    fn test_history_navigate_up_empty_history() {
        let mut history = CommandHistory::new();
        assert!(history.navigate_up("whatever").is_none());
    }

    #[test]
    fn test_history_navigate_down_when_not_navigating() {
        let mut history = CommandHistory::new();
        history.push("/help");
        assert!(history.navigate_down().is_none());
    }
}
