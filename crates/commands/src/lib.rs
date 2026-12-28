//! Slash command parsing, help table and completion.
//!
//! Pure (no TUI, no FFI): shared by the `nanosb` TUI and the desktop app's
//! command palette so both accept identical syntax. Execution lives elsewhere.

/// Parsed slash command.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum Command {
    /// Exit the TUI.
    Quit,
    /// Show help text.
    Help,
    /// Close (hide) a panel. Sandbox keeps running.
    Close {
        /// Target: panel index or name, or None for focused panel.
        target: Option<String>,
    },
    /// Show a previously hidden panel.
    Open {
        /// Target: panel index or name, or None for last-hidden panel.
        target: Option<String>,
    },
    /// Add a new agent panel, optionally with a custom image.
    AddAgent {
        /// Agent name.
        agent: String,
        /// Optional custom container image.
        image: Option<String>,
        /// Optional image tag (e.g., "rc11", "v1.0"). Defaults to "latest".
        tag: Option<String>,
        /// Optional project path to mount.
        project: Option<String>,
        /// Optional branch name for the project clone.
        branch: Option<String>,
        /// Optional sandbox name.
        name: Option<String>,
        /// Run in headless/autonomous mode (via --headless).
        auto_mode: bool,
        /// Run the agent interactively on a TTY console (default).
        interactive: bool,
        /// Task prompt for headless mode (required with --headless).
        prompt: Option<String>,
        /// Optional model identifier (e.g., "claude-sonnet-4-5-20250929").
        model: Option<String>,
        /// Runtime env keys to import from nanosb startup env pool.
        use_env: Vec<String>,
        /// Optional env file path to merge into this panel's runtime env.
        env_file: Option<String>,
        /// Run agent commands as root inside the sandbox VM.
        run_as_root: bool,
        /// Optional sandbox lifetime in seconds (overrides the 300s default).
        timeout: Option<u64>,
        /// Optional permission level: "default" | "accept-edits" | "allow-all".
        permissions: Option<String>,
    },
    /// Switch focus to a specific panel index.
    Focus {
        /// Zero-based panel index.
        panel: usize,
    },
    /// Toggle the MCP sidebar.
    McpToggle,
    /// List configured MCP servers.
    McpList,
    /// Set or list environment variables for the focused panel.
    Env {
        /// KEY=VALUE pair to set, or None to list current env vars.
        assignment: Option<(String, String)>,
    },
    /// Kill (destroy) a sandbox and remove its panel.
    Kill {
        /// Panel target: index or name, or None to kill focused panel.
        panel: Option<String>,
        /// Leave the project clone as it is, unsaved.
        keep_clone: bool,
    },
    /// Reconnect the focused panel's terminal.
    Reconnect,
    /// Toggle the sandbox sidebar.
    Sandboxes,
    /// Copy focused panel content to system clipboard.
    Copy,
    /// Toggle zoom (maximize/minimize) for the focused panel.
    Zoom,
    /// List git branches created by nanosb sandboxes.
    Branches,
    /// Git sync control: show status, enable, disable, or manual sync.
    Sync {
        /// Whether to perform a dry-run (show what would be synced).
        dry_run: bool,
        /// Subcommand: None (status), "on", "off", "now"
        action: Option<String>,
    },
    /// Show diff of sandbox changes.
    Diff {
        /// Whether to show a summary stat instead of the full diff.
        stat: bool,
    },
    /// Show git status of sandbox clones.
    Status,
    /// Discard sandbox changes.
    Discard,
    /// List mounted volumes.
    Mounts,
    /// Execute a command inside a sandbox.
    Exec {
        /// Command and arguments to run.
        args: Vec<String>,
    },
    /// Show sandbox logs.
    Logs {
        /// Number of recent log lines to show, or None for all.
        count: Option<usize>,
    },
    /// Stop a sandbox.
    Stop {
        /// Target: panel index or name, or None for focused panel.
        target: Option<String>,
    },
    /// Restart a sandbox (in place when running).
    Restart {
        /// Target: panel index or name, or None for focused panel.
        target: Option<String>,
        /// Make it again without what only its own disk has (Windows).
        discard_unsaved: bool,
    },
    /// Pause a running sandbox.
    Pause {
        /// Target: panel index or name, or None for focused panel.
        target: Option<String>,
    },
    /// Resume a paused sandbox.
    Resume {
        /// Target: panel index or name, or None for focused panel.
        target: Option<String>,
    },
    /// Show disk usage of nanosb state (clones, sandboxes, sessions).
    Disk,
    /// Reclaim disk: dead supervisor dirs and unreferenced clones.
    Gc {
        /// Show what would be removed without deleting.
        dry_run: bool,
    },
    /// Apply synced agent commits (refs/nanosb/<id>) to the user's current branch.
    Apply {
        /// Allow a non-fast-forward merge (creates a merge commit).
        force: bool,
    },
    /// Switch the TUI's active project (index into the registry, or a path).
    Project {
        /// Registry index (1-based) or an absolute path, or None to list.
        target: Option<String>,
    },
    /// Switch or list TUI colour themes.
    Theme {
        /// Theme name to switch to, or None to list available themes.
        name: Option<String>,
    },
    /// Turn agent icons on/off, or report the current state (`None`).
    Icons {
        /// `Some(true)` = on, `Some(false)` = off, `None` = show current state.
        enabled: Option<bool>,
    },
    /// Toggle the skills sidebar / list skills.
    SkillsList,
    /// Show details of a skill.
    SkillsShow {
        /// Skill name.
        name: String,
    },
    /// Show current agent definition.
    AgentShow,
    /// List available agents in the registry.
    AgentList,
    /// Show details of a registry agent.
    AgentInfo {
        /// Agent name.
        name: String,
    },
    /// Destroy all sandboxes, remove session state, and exit.
    Destroy,
    /// Clear the command history.
    ClearHistory,
    /// List registered projects or forget one.
    Projects {
        /// Path to forget, or None to list.
        forget: Option<String>,
    },
}

/// Result of parsing a slash command.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum ParseResult {
    /// Successfully parsed command.
    Ok(Command),
    /// The input is not a slash command (regular message).
    NotACommand,
    /// The input is a slash command but has errors; contains a help message.
    Err(String),
}

/// Built-in theme names accepted by `/theme` (display order).
///
/// Must match the TUI's `ThemeName` variants (asserted by a test in
/// `src/tui/tests.rs`).
pub const THEME_NAMES: &[&str] = &[
    "nanosandbox",
    "nanosandbox-light",
    "dracula",
    "catppuccin",
    "tokyo-night",
    "nord",
];

/// Supported agent names for `/add`.
pub const SUPPORTED_AGENTS: &[&str] = &[
    "claude",
    "goose",
    "codex",
    "cursor",
    "opencode",
    "aider",
    "gemini",
    "crush",
    "oh-my-openagent",
    "oh-my-codex",
    "oh-my-claude",
];

/// A single line of `/help` output: a command pattern and its description.
///
/// This is the **single source of truth** for the advertised command surface.
/// `format_help()` renders it and `HELP_ENTRIES` is asserted against the parser
/// so no advertised command can be a dead stub.
pub struct CommandHelpEntry {
    /// Usage pattern, e.g. `"/focus <n>"`, or empty for a free-form note.
    pub pattern: &'static str,
    /// Human-readable description shown to the right of the pattern.
    pub description: &'static str,
}

/// The advertised command surface, rendered by [`format_help`].
///
/// Ordering is intentional: core panel lifecycle first, then environment,
/// registry introspection, git, and finally session control.
pub static HELP_ENTRIES: &[CommandHelpEntry] = &[
    CommandHelpEntry {
        pattern: "/add <agent> [--headless -p <prompt>] [--model <model>] [--tag <version>] [--run-as-root] [--image <img>] [--project <path>] [--branch <name>] [--name <name>] [--timeout <secs>] [--permissions <level>] [--env-file <path>] [--use-env <KEY>]...",
        description: "Add a new agent panel (interactive by default; --headless runs headless)",
    },
    CommandHelpEntry {
        pattern: "/sandboxes",
        description: "Toggle sandbox sidebar (alias: /sb)",
    },
    CommandHelpEntry {
        pattern: "/focus <n>",
        description: "Focus panel n (0-indexed)",
    },
    CommandHelpEntry {
        pattern: "/close [n|name]",
        description: "Hide panel (sandbox keeps running)",
    },
    CommandHelpEntry {
        pattern: "/open [n|name]",
        description: "Show a hidden panel",
    },
    CommandHelpEntry {
        pattern: "/kill [n|name] [--keep-clone]",
        description: "Kill sandbox & remove panel (--keep-clone: leave its clone, unsaved)",
    },
    CommandHelpEntry {
        pattern: "/copy",
        description: "Copy panel content to clipboard",
    },
    CommandHelpEntry {
        pattern: "/zoom",
        description: "Toggle panel zoom (Ctrl+F)",
    },
    CommandHelpEntry {
        pattern: "/theme [name]",
        description: "Switch colour theme",
    },
    CommandHelpEntry {
        pattern: "/icons [on|off]",
        description: "Show/hide agent icons",
    },
    CommandHelpEntry {
        pattern: "/env [KEY=VALUE]",
        description: "Set a variable of the sandbox, or list them",
    },
    CommandHelpEntry {
        pattern: "/reconnect",
        description: "Reconnect the panel's terminal",
    },
    CommandHelpEntry {
        pattern: "/branches",
        description: "List nanosb branches in project",
    },
    CommandHelpEntry {
        pattern: "/mcp",
        description: "Toggle MCP sidebar",
    },
    CommandHelpEntry {
        pattern: "/mcp list",
        description: "List MCP servers (from sandbox.yml)",
    },
    CommandHelpEntry {
        pattern: "/skills [list]",
        description: "List skills (from sandbox.yml)",
    },
    CommandHelpEntry {
        pattern: "/skills show <name>",
        description: "Show skill details",
    },
    CommandHelpEntry {
        pattern: "/agent",
        description: "Show current agent definition",
    },
    CommandHelpEntry {
        pattern: "/agent list",
        description: "List available agents",
    },
    CommandHelpEntry {
        pattern: "/agent show <name>",
        description: "Show agent details",
    },
    CommandHelpEntry {
        pattern: "/clearhistory",
        description: "Clear command history",
    },
    CommandHelpEntry {
        pattern: "/projects",
        description: "List registered projects",
    },
    CommandHelpEntry {
        pattern: "/projects forget <path>",
        description: "Remove a project from the registry",
    },
    CommandHelpEntry {
        pattern: "/diff [--stat]",
        description: "Show agent changes vs base commit",
    },
    CommandHelpEntry {
        pattern: "/status",
        description: "Show clone branch, dirty files, sync state",
    },
    CommandHelpEntry {
        pattern: "/sync [--dry-run] [on|off|now]",
        description: "Sync agent changes to refs/nanosb/<id>",
    },
    CommandHelpEntry {
        pattern: "/discard",
        description: "Reset the clone to its base commit",
    },
    CommandHelpEntry {
        pattern: "/mounts",
        description: "Show the panel's mounts",
    },
    CommandHelpEntry {
        pattern: "/exec <command>",
        description: "Run a command in the sandbox (exec channel)",
    },
    CommandHelpEntry {
        pattern: "/logs [n]",
        description: "Show the sandbox console log tail",
    },
    CommandHelpEntry {
        pattern: "/stop [n|name]",
        description: "Stop a sandbox (keeps the panel)",
    },
    CommandHelpEntry {
        pattern: "/restart [n|name] [--discard-unsaved]",
        description: "Restart a sandbox (in place when running; --discard-unsaved: also one whose own disk has unsaved work)",
    },
    CommandHelpEntry {
        pattern: "/pause [n|name]",
        description: "Pause a running sandbox",
    },
    CommandHelpEntry {
        pattern: "/resume [n|name]",
        description: "Resume a paused sandbox",
    },
    CommandHelpEntry {
        pattern: "/disk",
        description: "Show nanosb state disk usage",
    },
    CommandHelpEntry {
        pattern: "/gc [--dry-run]",
        description: "Reclaim disk (dead dirs, orphan clones)",
    },
    CommandHelpEntry {
        pattern: "/apply [--force]",
        description: "Fast-forward-merge agent commits into your branch",
    },
    CommandHelpEntry {
        pattern: "/project [n|path]",
        description: "Switch the active project (or list)",
    },
    CommandHelpEntry {
        pattern: "/quit",
        description: "Suspend session and exit",
    },
    CommandHelpEntry {
        pattern: "/destroy",
        description: "Full cleanup and exit",
    },
    CommandHelpEntry {
        pattern: "",
        description: "Config is declarative: edit sandbox.yml and run `nanosb apply`.",
    },
];

/// Render the `/help` overlay text from [`HELP_ENTRIES`].
///
/// Kept in sync with the parser by `test_help_entries_are_all_recognized_commands`.
pub fn format_help() -> String {
    let mut lines = vec!["Available commands:".to_string()];
    for entry in HELP_ENTRIES {
        if entry.pattern.is_empty() {
            lines.push(String::new());
            lines.push(format!("  {}", entry.description));
        } else {
            lines.push(format!("  {:<74}{}", entry.pattern, entry.description));
        }
    }
    lines.push(String::new());
    lines.push("  Press Esc to dismiss.".to_string());
    lines.join("\n")
}

const ALL_COMMANDS: &[&str] = &[
    "/quit",
    "/q",
    "/destroy",
    "/help",
    "/clearhistory",
    "/close",
    "/copy",
    "/add",
    "/focus",
    "/kill",
    "/reconnect",
    "/env",
    "/zoom",
    "/branches",
    "/gitsync",
    "/gitsync on",
    "/gitsync off",
    "/gitsync now",
    "/open",
    "/sandboxes",
    "/sb",
    "/theme",
    "/theme nanosandbox",
    "/theme nanosandbox-light",
    "/theme dracula",
    "/theme catppuccin",
    "/theme tokyo-night",
    "/theme nord",
    "/icons",
    "/icons on",
    "/icons off",
    "/mcp",
    "/mcp list",
    "/skills",
    "/skills list",
    "/skills show",
    "/agent list",
    "/agent show",
    "/projects",
    "/projects forget",
    "/diff",
    "/diff --stat",
    "/status",
    "/sync",
    "/sync --dry-run",
    "/discard",
    "/mounts",
    "/exec",
    "/logs",
    "/stop",
    "/restart",
    "/pause",
    "/resume",
    "/disk",
    "/gc",
    "/gc --dry-run",
    "/apply",
    "/apply --force",
    "/project",
];

/// Parse a line of input with detailed error messages (alias of
/// [`parse_command_verbose`]).
pub fn parse(input: &str) -> ParseResult {
    parse_command_verbose(input)
}

/// Parse a line of input into a Command, or None if it's a regular message.
///
/// For backward compatibility, returns `Option<Command>`. Use [`parse_command_verbose`]
/// to get detailed error messages.
pub fn parse_command(input: &str) -> Option<Command> {
    match parse_command_verbose(input) {
        ParseResult::Ok(cmd) => Some(cmd),
        _ => None,
    }
}

/// Parse a line of input with detailed error messages for invalid commands.
///
/// Agent lists in error messages are plain ids; the TUI uses
/// [`parse_command_with_icons`] so they follow the `ui.agent_icons` setting.
pub fn parse_command_verbose(input: &str) -> ParseResult {
    parse_command_with_icons(input, false)
}

/// The supported agent ids, comma-separated, each prefixed with its profile
/// glyph when `icons` is on (e.g. `"✻ claude, ❂ codex, ..."`). Ids, not
/// display names: they are what `/add` accepts.
pub fn format_supported_agents(icons: bool) -> String {
    SUPPORTED_AGENTS
        .iter()
        .map(|id| match sandbox::agent_profiles::profile(id) {
            Some(p) if icons => format!("{} {}", p.glyph, id),
            _ => id.to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// [`parse_command_verbose`], with agent glyphs in `/add` messages when `icons`.
pub fn parse_command_with_icons(input: &str, icons: bool) -> ParseResult {
    let input = input.trim();
    if !input.starts_with('/') {
        return ParseResult::NotACommand;
    }

    let parts: Vec<&str> = input.split_whitespace().collect();
    if parts.is_empty() {
        return ParseResult::NotACommand;
    }

    match parts[0] {
        "/quit" | "/q" => ParseResult::Ok(Command::Quit),
        "/destroy" => ParseResult::Ok(Command::Destroy),
        "/help" => ParseResult::Ok(Command::Help),
        "/clearhistory" => ParseResult::Ok(Command::ClearHistory),
        "/close" => {
            let target = parts.get(1).map(|s| s.to_string());
            ParseResult::Ok(Command::Close { target })
        }

        "/add" => parse_add(input, &parts, icons),
        "/focus" => parse_focus(&parts),
        "/mcp" => parse_mcp(&parts),
        "/env" => parse_env(input[parts[0].len()..].trim()),
        "/kill" => parse_kill(&parts),
        "/sandboxes" | "/sb" => ParseResult::Ok(Command::Sandboxes),
        "/reconnect" => ParseResult::Ok(Command::Reconnect),
        "/copy" => ParseResult::Ok(Command::Copy),
        "/zoom" => ParseResult::Ok(Command::Zoom),
        "/branches" => ParseResult::Ok(Command::Branches),
        "/gitsync" | "/sync" => parse_sync(&parts),
        "/diff" => parse_diff(&parts),
        "/status" => parse_no_arg("/status", &parts),
        "/discard" => parse_no_arg("/discard", &parts),
        "/mounts" => parse_no_arg("/mounts", &parts),
        "/exec" => parse_exec(&parts),
        "/logs" => parse_logs(&parts),
        "/stop" => parse_stop(&parts),
        "/restart" => parse_restart(&parts),
        "/pause" => parse_target_command(&parts, |target| Command::Pause { target }),
        "/resume" => parse_target_command(&parts, |target| Command::Resume { target }),
        "/open" => {
            let target = parts.get(1).map(|s| s.to_string());
            ParseResult::Ok(Command::Open { target })
        }
        "/theme" => parse_theme(&parts),
        "/icons" => parse_icons(&parts),
        "/skills" => parse_skills(&parts),
        "/agent" => parse_agent(&parts),
        "/projects" => parse_projects(input, &parts),
        "/disk" => ParseResult::Ok(Command::Disk),
        "/gc" => {
            let dry_run = parts.contains(&"--dry-run");
            ParseResult::Ok(Command::Gc { dry_run })
        }
        "/apply" => {
            let force = parts.contains(&"--force");
            ParseResult::Ok(Command::Apply { force })
        }
        "/project" => match parts.get(1) {
            None => ParseResult::Ok(Command::Project { target: None }),
            Some(_) => match path_value(input, &parts, 1) {
                Some((target, _)) => ParseResult::Ok(Command::Project {
                    target: Some(target),
                }),
                None => ParseResult::Err(UNTERMINATED_QUOTE.to_string()),
            },
        },

        other => ParseResult::Err(format!(
            "Unknown command: {}\nType /help for available commands.",
            other,
        )),
    }
}

const UNTERMINATED_QUOTE: &str = "Unterminated quote in path (close it with the same quote)";

/// The path argument at `parts[i]`, and the index after it. A path that
/// starts with `"` or `'` runs to the matching quote in `input` (so it can
/// hold spaces, kept exactly); otherwise it is the token itself. Backslashes
/// are literal (Windows paths). `None` for an unterminated quote.
fn path_value(input: &str, parts: &[&str], i: usize) -> Option<(String, usize)> {
    let tok = *parts.get(i)?;
    let q = tok.chars().next()?;
    if q != '"' && q != '\'' {
        return Some((tok.to_string(), i + 1));
    }
    let offset = |t: &str| t.as_ptr() as usize - input.as_ptr() as usize;
    let start = offset(tok) + 1;
    let end = start + input[start..].find(q)?;
    let mut next = i + 1;
    while next < parts.len() && offset(parts[next]) <= end {
        next += 1;
    }
    Some((input[start..end].to_string(), next))
}

fn parse_add(input: &str, parts: &[&str], icons: bool) -> ParseResult {
    let agent = match parts.get(1) {
        Some(a) => *a,
        None => {
            return ParseResult::Err(format!(
                "Usage: /add <agent> [--headless -p <prompt>] [--model <model>] [--tag <version>] [--run-as-root] [--image <image>] [--project <path>] [--branch <name>] [--name <name>] [--timeout <secs>] [--permissions <level>] [--env-file <path>] [--use-env <KEY>]...\n\
                 Supported agents: {}\n\
                 Interactive (default): /add claude\n\
                 With tag: /add claude --tag rc11\n\
                 With model: /add claude --model claude-sonnet-4-5-20250929\n\
                 Headless: /add claude --headless -p \"list files\"\n\
                 With timeout: /add claude --timeout 1800\n\
                 With env file: /add claude --env-file .env.local\n\
                 With runtime env: /add claude --use-env OPENAI_API_KEY\n\
                 Permissions: /add claude --permissions allow-all",
                format_supported_agents(icons),
            ));
        }
    };

    let mut image = None;
    let mut tag = None;
    let mut project = None;
    let mut branch = None;
    let mut name = None;
    let mut auto_mode = false;
    let mut interactive = true;
    let mut prompt = None;
    let mut model = None;
    let mut use_env: Vec<String> = Vec::new();
    let mut env_file = None;
    let mut run_as_root = false;
    let mut timeout = None;
    let mut permissions = None;
    let mut i = 2;

    while i < parts.len() {
        match parts[i] {
            "--image" => match parts.get(i + 1) {
                Some(v) => {
                    image = Some(v.to_string());
                    i += 2;
                }
                None => {
                    return ParseResult::Err(
                        "Usage: /add <agent> --image <image>\n\
                         Example: /add myagent --image ghcr.io/org/agent:latest"
                            .to_string(),
                    )
                }
            },
            "--project" => match parts.get(i + 1).map(|_| path_value(input, parts, i + 1)) {
                Some(None) => return ParseResult::Err(UNTERMINATED_QUOTE.to_string()),
                Some(Some((v, next))) => {
                    let raw = std::path::Path::new(&v);
                    let resolved = if raw.is_absolute() {
                        raw.to_path_buf()
                    } else {
                        std::env::current_dir().unwrap_or_default().join(raw)
                    };
                    if !resolved.exists() {
                        return ParseResult::Err(format!(
                            "Project path does not exist: {}\n\
                                 Usage: /add <agent> --project <path>",
                            resolved.display(),
                        ));
                    }
                    if !resolved.is_dir() {
                        return ParseResult::Err(format!(
                            "Project path is not a directory: {}\n\
                                 Usage: /add <agent> --project <path>",
                            resolved.display(),
                        ));
                    }
                    project = Some(resolved.to_string_lossy().to_string());
                    i = next;
                }
                None => {
                    return ParseResult::Err(
                        "--project requires a path\n\
                         Usage: /add <agent> --project <path>"
                            .to_string(),
                    )
                }
            },
            "--branch" => match parts.get(i + 1) {
                Some(v) => {
                    branch = Some(v.to_string());
                    i += 2;
                }
                None => {
                    return ParseResult::Err(
                        "--branch requires a name\n\
                         Usage: /add <agent> --branch <name>"
                            .to_string(),
                    )
                }
            },
            "--name" => match parts.get(i + 1) {
                Some(v) => {
                    name = Some(v.to_string());
                    i += 2;
                }
                None => {
                    return ParseResult::Err(
                        "--name requires a value\n\
                         Usage: /add <agent> --name <name>"
                            .to_string(),
                    )
                }
            },
            "--timeout" => match parts.get(i + 1) {
                Some(v) => match v.parse::<u64>() {
                    Ok(t) => {
                        timeout = Some(t);
                        i += 2;
                    }
                    Err(_) => {
                        return ParseResult::Err(format!(
                            "--timeout requires a number of seconds\n\
                             Usage: /add <agent> --timeout <seconds>\n\
                             Got: {}",
                            v
                        ))
                    }
                },
                None => {
                    return ParseResult::Err(
                        "--timeout requires a value\n\
                         Usage: /add <agent> --timeout <seconds>"
                            .to_string(),
                    )
                }
            },
            "--permissions" => match parts.get(i + 1) {
                Some(v) => match v.parse::<sandbox::Permissions>() {
                    Ok(_) => {
                        permissions = Some(v.to_string());
                        i += 2;
                    }
                    Err(_) => {
                        return ParseResult::Err(
                            "--permissions requires one of: default, accept-edits, allow-all\n\
                             Usage: /add <agent> --permissions <level>"
                                .to_string(),
                        )
                    }
                },
                None => {
                    return ParseResult::Err(
                        "--permissions requires a value\n\
                         Usage: /add <agent> --permissions <level>"
                            .to_string(),
                    )
                }
            },
            "--tag" => match parts.get(i + 1) {
                Some(v) => {
                    tag = Some(v.to_string());
                    i += 2;
                }
                None => {
                    return ParseResult::Err(
                        "--tag requires a value\n\
                         Usage: /add <agent> --tag <version>\n\
                         Example: /add claude --tag rc11"
                            .to_string(),
                    )
                }
            },
            "--model" => match parts.get(i + 1) {
                Some(v) => {
                    model = Some(v.to_string());
                    i += 2;
                }
                None => {
                    return ParseResult::Err(
                        "--model requires a value\n\
                         Usage: /add <agent> --model <model-name>\n\
                         Example: /add claude --model claude-sonnet-4-5-20250929"
                            .to_string(),
                    )
                }
            },
            "--use-env" => match parts.get(i + 1) {
                Some(v) => {
                    use_env.push(v.to_string());
                    i += 2;
                }
                None => {
                    return ParseResult::Err(
                        "--use-env requires a key name\n\
                             Usage: /add <agent> --use-env <KEY>"
                            .to_string(),
                    )
                }
            },
            "--env-file" => match parts.get(i + 1).map(|_| path_value(input, parts, i + 1)) {
                Some(None) => return ParseResult::Err(UNTERMINATED_QUOTE.to_string()),
                Some(Some((v, next))) => {
                    env_file = Some(v);
                    i = next;
                }
                None => {
                    return ParseResult::Err(
                        "--env-file requires a path\n\
                             Usage: /add <agent> --env-file <path>"
                            .to_string(),
                    )
                }
            },
            "--headless" | "--auto-mode" => {
                // --auto-mode is a backwards-compatible alias of --headless.
                auto_mode = true;
                interactive = false;
                i += 1;
            }
            "--run-as-root" => {
                run_as_root = true;
                i += 1;
            }
            "-p" | "--prompt" => {
                // Consume all remaining tokens as the prompt text.
                let remaining: Vec<&str> = parts[i + 1..].to_vec();
                if remaining.is_empty() {
                    return ParseResult::Err(
                        "--prompt requires a value\n\
                         Usage: /add <agent> --headless -p your task here"
                            .to_string(),
                    );
                }
                let joined = remaining.join(" ");
                // Strip surrounding quotes if present (users often type: -p "my task").
                let trimmed = joined.strip_prefix('"').unwrap_or(&joined);
                let trimmed = trimmed.strip_suffix('"').unwrap_or(trimmed);
                prompt = Some(trimmed.to_string());
                break; // -p consumes the rest of the input
            }
            other => {
                return ParseResult::Err(format!(
                    "Unknown option: {}\n\
                     Usage: /add <agent> [--headless -p <prompt>] [--model <model>] [--tag <version>] [--run-as-root] [--image <image>] [--project <path>] [--branch <name>] [--name <name>] [--timeout <secs>] [--permissions <level>] [--env-file <path>] [--use-env <KEY>]...",
                    other,
                ));
            }
        }
    }

    // Validate: prompt is required when headless auto-mode is enabled.
    if auto_mode && prompt.is_none() {
        return ParseResult::Err(
            "--prompt is required with --headless\n\
             Usage: /add <agent> --headless -p \"your task\""
                .to_string(),
        );
    }

    if image.is_none() && !SUPPORTED_AGENTS.contains(&agent) {
        return ParseResult::Err(format!(
            "Unknown agent: '{}'\n\
             Supported agents: {}\n\
             Or use a custom image: /add {} --image <image>",
            agent,
            format_supported_agents(icons),
            agent,
        ));
    }

    ParseResult::Ok(Command::AddAgent {
        agent: agent.to_string(),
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
    })
}

fn parse_focus(parts: &[&str]) -> ParseResult {
    match parts.get(1) {
        Some(n) => match n.parse::<usize>() {
            Ok(panel) => ParseResult::Ok(Command::Focus { panel }),
            Err(_) => ParseResult::Err(format!(
                "'{}' is not a valid panel number.\n\
                 Usage: /focus <n>  (0-indexed panel number)\n\
                 Example: /focus 0",
                n,
            )),
        },
        None => ParseResult::Err(
            "Usage: /focus <n>  (0-indexed panel number)\n\
             Example: /focus 0"
                .to_string(),
        ),
    }
}

fn parse_mcp(parts: &[&str]) -> ParseResult {
    match parts.get(1).copied() {
        None => ParseResult::Ok(Command::McpToggle),
        Some("list") => ParseResult::Ok(Command::McpList),
        Some(sub) => ParseResult::Err(format!(
            "Unknown MCP subcommand: '{}'\n\
             Available: /mcp list\n\
             Config is declarative — edit sandbox.yml and redeploy (nanosb apply).",
            sub,
        )),
    }
}

/// `rest`: what follows `/env`, as it was typed: spaces in a value are part of it.
fn parse_env(rest: &str) -> ParseResult {
    if rest.is_empty() {
        return ParseResult::Ok(Command::Env { assignment: None });
    }

    if let Some(eq_pos) = rest.find('=') {
        let key = rest[..eq_pos].trim().to_string();
        let value = rest[eq_pos + 1..].trim().to_string();
        if key.is_empty() {
            return ParseResult::Err(
                "Usage: /env KEY=VALUE\n\
                 Example: /env ANTHROPIC_API_KEY=sk-ant-..."
                    .to_string(),
            );
        }
        ParseResult::Ok(Command::Env {
            assignment: Some((key, value)),
        })
    } else {
        ParseResult::Err(
            "Usage: /env KEY=VALUE  (set a variable)\n\
             Usage: /env            (list current variables)\n\
             Example: /env ANTHROPIC_API_KEY=sk-ant-..."
                .to_string(),
        )
    }
}

fn parse_kill(parts: &[&str]) -> ParseResult {
    let args = &parts[1..];
    ParseResult::Ok(Command::Kill {
        panel: args
            .iter()
            .find(|a| **a != KEEP_CLONE)
            .map(|n| n.to_string()),
        keep_clone: args.contains(&KEEP_CLONE),
    })
}

fn parse_restart(parts: &[&str]) -> ParseResult {
    let args = &parts[1..];
    let target = args.iter().find(|a| **a != DISCARD_UNSAVED);
    ParseResult::Ok(Command::Restart {
        target: target.map(|n| n.to_string()),
        discard_unsaved: args.contains(&DISCARD_UNSAVED),
    })
}

/// `/restart`'s flag that gives up what only the sandbox's own disk has (Windows).
const DISCARD_UNSAVED: &str = "--discard-unsaved";

/// `/kill`'s flag that closes the panel without saving its clone, which stays.
const KEEP_CLONE: &str = "--keep-clone";

fn parse_no_arg(cmd: &str, parts: &[&str]) -> ParseResult {
    if parts.len() > 1 {
        return ParseResult::Err(format!(
            "{} does not take arguments.
Usage: {}",
            cmd, cmd,
        ));
    }
    match cmd {
        "/status" => ParseResult::Ok(Command::Status),
        "/discard" => ParseResult::Ok(Command::Discard),
        "/mounts" => ParseResult::Ok(Command::Mounts),
        _ => unreachable!(),
    }
}

fn parse_sync(parts: &[&str]) -> ParseResult {
    let mut dry_run = false;
    let mut action = None;

    let mut i = 1;
    while i < parts.len() {
        match parts[i] {
            "--dry-run" => {
                dry_run = true;
                i += 1;
            }
            "on" | "off" | "now" => {
                action = Some(parts[i].to_string());
                i += 1;
            }
            other => {
                return ParseResult::Err(format!(
                    "Unknown sync action: '{}'\n                     Usage: /sync [--dry-run] [on|off|now]\n                     - /sync         Show current sync status\n                     - /sync on      Auto-sync sandbox commits to your local repo branches\n                     - /sync off     Stop syncing (changes stay in sandbox clone only)\n                     - /sync now     Sync sandbox commits to local repo once\n                     - /sync --dry-run  Show what would be synced without syncing",
                    other,
                ));
            }
        }
    }

    ParseResult::Ok(Command::Sync { dry_run, action })
}

fn parse_diff(parts: &[&str]) -> ParseResult {
    let stat = parts.get(1).copied() == Some("--stat");
    if parts.len() > 1 && !stat {
        return ParseResult::Err(format!(
            "Unknown diff option: '{}'\n             Usage: /diff [--stat]\n             - /diff       Show full diff of sandbox changes\n             - /diff --stat  Show summary stat only",
            parts[1],
        ));
    }
    ParseResult::Ok(Command::Diff { stat })
}

fn parse_exec(parts: &[&str]) -> ParseResult {
    if parts.len() < 2 {
        return ParseResult::Err(
            "Usage: /exec <command> [args...]\n             Example: /exec ls -la /home/developer\n             Example: /exec git log --oneline -5"
                .to_string(),
        );
    }
    let args: Vec<String> = parts[1..].iter().map(|s| s.to_string()).collect();
    ParseResult::Ok(Command::Exec { args })
}

fn parse_logs(parts: &[&str]) -> ParseResult {
    match parts.get(1).copied() {
        None => ParseResult::Ok(Command::Logs { count: None }),
        Some(n) => match n.parse::<usize>() {
            Ok(count) => ParseResult::Ok(Command::Logs {
                count: Some(count),
            }),
            Err(_) => ParseResult::Err(format!(
                "'{}' is not a valid log line count.\n                 Usage: /logs [<n>]\n                 - /logs     Show all logs\n                 - /logs 50  Show last 50 lines",
                n,
            )),
        },
    }
}

fn parse_stop(parts: &[&str]) -> ParseResult {
    let target = parts.get(1).map(|s| s.to_string());
    ParseResult::Ok(Command::Stop { target })
}

fn parse_target_command(
    parts: &[&str],
    build: impl FnOnce(Option<String>) -> Command,
) -> ParseResult {
    ParseResult::Ok(build(parts.get(1).map(|s| s.to_string())))
}

fn parse_icons(parts: &[&str]) -> ParseResult {
    let enabled = match parts.get(1).copied() {
        None => None,
        Some("on") => Some(true),
        Some("off") => Some(false),
        Some(_) => return ParseResult::Err("Usage: /icons [on|off]".to_string()),
    };
    ParseResult::Ok(Command::Icons { enabled })
}

fn parse_theme(parts: &[&str]) -> ParseResult {
    match parts.get(1) {
        None => ParseResult::Ok(Command::Theme { name: None }),
        Some(name) => {
            if THEME_NAMES.contains(name) {
                ParseResult::Ok(Command::Theme {
                    name: Some(name.to_string()),
                })
            } else {
                ParseResult::Err(format!(
                    "Unknown theme: '{}'. Available themes: {}",
                    name,
                    THEME_NAMES.join(", "),
                ))
            }
        }
    }
}

fn parse_skills(parts: &[&str]) -> ParseResult {
    match parts.get(1).copied() {
        None | Some("list") => ParseResult::Ok(Command::SkillsList),
        Some("show") => match parts.get(2) {
            Some(name) => ParseResult::Ok(Command::SkillsShow {
                name: name.to_string(),
            }),
            None => ParseResult::Err(
                "Usage: /skills show <name>\n\
                 Use /skills list to see active skills."
                    .to_string(),
            ),
        },
        Some(sub) => ParseResult::Err(format!(
            "Unknown skills subcommand: '{}'\n\
             Available: /skills [list], /skills show\n\
             Config is declarative — edit sandbox.yml and redeploy (nanosb apply).",
            sub,
        )),
    }
}

fn parse_agent(parts: &[&str]) -> ParseResult {
    match parts.get(1).copied() {
        None => ParseResult::Ok(Command::AgentShow),
        Some("list") => ParseResult::Ok(Command::AgentList),
        Some("show") => match parts.get(2) {
            Some(name) => ParseResult::Ok(Command::AgentInfo {
                name: name.to_string(),
            }),
            None => ParseResult::Err(
                "Usage: /agent show <name>\n\
                 Use /agent list to see available agents."
                    .to_string(),
            ),
        },
        Some(sub) => ParseResult::Err(format!(
            "Unknown agent subcommand: '{}'\n\
             Available: /agent, /agent list, /agent show\n\
             Config is declarative — edit sandbox.yml and redeploy (nanosb apply).",
            sub,
        )),
    }
}

fn parse_projects(input: &str, parts: &[&str]) -> ParseResult {
    match parts.get(1).copied() {
        None => ParseResult::Ok(Command::Projects { forget: None }),
        Some("forget") => {
            let path = parts.get(2).map(|_| path_value(input, parts, 2));
            match path {
                Some(Some((p, _))) => ParseResult::Ok(Command::Projects { forget: Some(p) }),
                Some(None) => ParseResult::Err(UNTERMINATED_QUOTE.to_string()),
                None => ParseResult::Err(
                    "Usage: /projects forget <path>\n\
                     Example: /projects forget /Users/me/my-project"
                        .to_string(),
                ),
            }
        }
        Some(other) => ParseResult::Err(format!(
            "Unknown projects subcommand: '{}'\n\
             Available: /projects, /projects forget <path>",
            other,
        )),
    }
}

/// Return autocomplete suggestions for a partial input.
pub fn autocomplete(partial: &str) -> Vec<String> {
    ALL_COMMANDS
        .iter()
        .filter(|cmd| cmd.starts_with(partial))
        .map(|cmd| cmd.to_string())
        .collect()
}

/// Context for [`complete`]: live names the parser cannot know statically.
#[derive(Debug, Clone, Default)]
pub struct CompletionCtx {
    /// Open panels as `(index, name)`.
    pub panels: Vec<(usize, String)>,
    /// Agent names selectable by `/add`.
    pub agents: Vec<String>,
    /// Theme names selectable by `/theme`.
    pub themes: Vec<String>,
}

/// One completion candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    /// Full replacement input line, e.g. `/kill claude`.
    pub insert: String,
    /// Display text.
    pub label: String,
    /// Description shown next to the label.
    pub detail: String,
}

/// Complete `input`: command names while typing the first token, then
/// arguments for `/kill`, `/close`, `/open`, `/focus` (panels), `/add`
/// (agents) and `/theme` (themes).
pub fn complete(input: &str, ctx: &CompletionCtx) -> Vec<Completion> {
    let input = input.trim_start();
    if !input.starts_with('/') {
        return Vec::new();
    }
    let Some((cmd, rest)) = input.split_once(char::is_whitespace) else {
        return complete_names(input);
    };
    let rest = rest.trim_start();
    // Only the first argument is completed.
    if rest.contains(char::is_whitespace) {
        return Vec::new();
    }
    // (label, detail, inserted argument, extra prefix key)
    let candidates: Vec<(String, String, String, Option<String>)> = match cmd {
        // `/focus` only accepts a panel index; the others accept names too.
        "/focus" => ctx
            .panels
            .iter()
            .map(|(i, n)| {
                (
                    n.clone(),
                    format!("panel {i}"),
                    i.to_string(),
                    Some(i.to_string()),
                )
            })
            .collect(),
        "/kill" | "/close" | "/open" => ctx
            .panels
            .iter()
            .map(|(i, n)| (n.clone(), format!("panel {i}"), n.clone(), None))
            .collect(),
        "/add" => ctx
            .agents
            .iter()
            .map(|a| (a.clone(), "agent".to_string(), a.clone(), None))
            .collect(),
        "/theme" => ctx
            .themes
            .iter()
            .map(|t| (t.clone(), "theme".to_string(), t.clone(), None))
            .collect(),
        _ => return Vec::new(),
    };
    candidates
        .into_iter()
        .filter(|(label, _, _, key)| {
            label.starts_with(rest) || key.as_deref().is_some_and(|k| k.starts_with(rest))
        })
        .map(|(label, detail, arg, _)| Completion {
            insert: format!("{cmd} {arg}"),
            label,
            detail,
        })
        .collect()
}

/// Command-name completion over [`HELP_ENTRIES`] patterns.
fn complete_names(prefix: &str) -> Vec<Completion> {
    let mut out: Vec<Completion> = Vec::new();
    for entry in HELP_ENTRIES {
        let Some(name) = entry.pattern.split_whitespace().next() else {
            continue;
        };
        if !name.starts_with('/') || !name.starts_with(prefix) {
            continue;
        }
        if out.iter().any(|c| c.label == name) {
            continue;
        }
        out.push(Completion {
            insert: name.to_string(),
            label: name.to_string(),
            detail: entry.description.to_string(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_simple_command() {
        assert_eq!(parse_command("/quit"), Some(Command::Quit));
    }

    #[test]
    fn test_parse_q_alias() {
        assert_eq!(parse_command("/q"), Some(Command::Quit));
    }

    #[test]
    fn test_parse_add_agent() {
        assert_eq!(
            parse_command("/add claude"),
            Some(Command::AddAgent {
                agent: "claude".to_string(),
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
            })
        );
    }

    #[test]
    fn test_parse_add_permissions() {
        assert_eq!(
            parse_command_verbose("/add claude --permissions allow-all"),
            ParseResult::Ok(Command::AddAgent {
                agent: "claude".to_string(),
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
                permissions: Some("allow-all".to_string()),
            })
        );
    }

    #[test]
    fn test_parse_add_permissions_invalid_value() {
        let result = parse_command_verbose("/add claude --permissions bananas");
        match result {
            ParseResult::Err(msg) => {
                assert!(
                    msg.contains("--permissions requires one of: default, accept-edits, allow-all")
                );
            }
            other => panic!("expected Err, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_add_permissions_missing_value() {
        let result = parse_command_verbose("/add claude --permissions");
        match result {
            ParseResult::Err(msg) => {
                assert!(msg.contains("--permissions requires a value"));
            }
            other => panic!("expected Err, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_add_opencode() {
        assert_eq!(
            parse_command("/add opencode"),
            Some(Command::AddAgent {
                agent: "opencode".to_string(),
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
            })
        );
    }

    #[test]
    fn test_parse_add_aider_gemini_crush() {
        for agent in ["aider", "gemini", "crush"] {
            assert_eq!(
                parse_command(&format!("/add {}", agent)),
                Some(Command::AddAgent {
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
                }),
                "`/add {}` should parse as a supported agent",
                agent
            );
        }
    }

    #[test]
    fn test_parse_add_agent_with_image() {
        assert_eq!(
            parse_command("/add claude --image my-registry/claude:v2"),
            Some(Command::AddAgent {
                agent: "claude".to_string(),
                image: Some("my-registry/claude:v2".to_string()),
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
            })
        );
    }

    #[test]
    fn test_parse_add_agent_with_run_as_root() {
        assert_eq!(
            parse_command("/add claude --run-as-root"),
            Some(Command::AddAgent {
                agent: "claude".to_string(),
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
                run_as_root: true,
                timeout: None,
                permissions: None,
            })
        );
    }

    #[test]
    fn test_parse_not_a_command() {
        assert_eq!(parse_command("hello world"), None);
    }

    #[test]
    fn test_parse_mcp_toggle() {
        assert_eq!(parse_command("/mcp"), Some(Command::McpToggle));
    }

    #[test]
    fn test_removed_mcp_subcommands_are_not_commands() {
        for sub in ["add", "remove", "enable", "disable"] {
            let input = format!("/mcp {} github", sub);
            let result = parse_command_verbose(&input);
            match result {
                ParseResult::Err(msg) => {
                    assert!(
                        msg.contains("Unknown MCP subcommand"),
                        "{} should be rejected as an unknown subcommand, got: {}",
                        sub,
                        msg
                    );
                }
                other => panic!("expected Err for {}, got {:?}", sub, other),
            }
        }
    }

    #[test]
    fn test_parse_focus() {
        assert_eq!(parse_command("/focus 2"), Some(Command::Focus { panel: 2 }));
    }

    #[test]
    fn test_autocomplete_slash() {
        let suggestions = autocomplete("/");
        assert!(suggestions.len() > 5);
    }

    #[test]
    fn test_autocomplete_partial() {
        let suggestions = autocomplete("/mc");
        assert!(suggestions.iter().any(|s| s.starts_with("/mcp")));
        assert!(!suggestions.iter().any(|s| s.starts_with("/quit")));
    }

    // ===== New error message tests =====

    #[test]
    fn test_add_missing_agent_shows_help() {
        let result = parse_command_verbose("/add");
        match result {
            ParseResult::Err(msg) => {
                assert!(msg.contains("Usage:"), "should show usage");
                assert!(msg.contains("claude"), "should list supported agents");
            }
            other => panic!("expected Err, got {:?}", other),
        }
    }

    #[test]
    fn test_add_unsupported_agent_shows_error() {
        let result = parse_command_verbose("/add foobar");
        match result {
            ParseResult::Err(msg) => {
                assert!(msg.contains("Unknown agent"));
                assert!(msg.contains("foobar"));
                assert!(msg.contains("claude"), "should list supported agents");
                assert!(msg.contains("--image"), "should suggest custom image");
            }
            other => panic!("expected Err, got {:?}", other),
        }
    }

    #[test]
    fn test_add_custom_image_bypasses_agent_validation() {
        assert_eq!(
            parse_command_verbose("/add myagent --image foo/bar:latest"),
            ParseResult::Ok(Command::AddAgent {
                agent: "myagent".to_string(),
                image: Some("foo/bar:latest".to_string()),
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
            })
        );
    }

    #[test]
    fn test_add_image_flag_missing_value() {
        let result = parse_command_verbose("/add claude --image");
        match result {
            ParseResult::Err(msg) => assert!(msg.contains("Usage:")),
            other => panic!("expected Err, got {:?}", other),
        }
    }

    #[test]
    fn test_focus_missing_number_shows_help() {
        let result = parse_command_verbose("/focus");
        match result {
            ParseResult::Err(msg) => assert!(msg.contains("Usage:")),
            other => panic!("expected Err, got {:?}", other),
        }
    }

    #[test]
    fn test_focus_invalid_number_shows_error() {
        let result = parse_command_verbose("/focus abc");
        match result {
            ParseResult::Err(msg) => {
                assert!(msg.contains("abc"));
                assert!(msg.contains("not a valid panel number"));
            }
            other => panic!("expected Err, got {:?}", other),
        }
    }

    #[test]
    fn test_mcp_unknown_subcommand() {
        let result = parse_command_verbose("/mcp foo");
        match result {
            ParseResult::Err(msg) => {
                assert!(msg.contains("Unknown MCP subcommand"));
                assert!(msg.contains("foo"));
            }
            other => panic!("expected Err, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_sandboxes() {
        assert_eq!(parse_command("/sandboxes"), Some(Command::Sandboxes));
    }

    #[test]
    fn test_parse_sb_alias() {
        assert_eq!(parse_command("/sb"), Some(Command::Sandboxes));
    }

    #[test]
    fn test_unknown_command() {
        let result = parse_command_verbose("/foobar");
        match result {
            ParseResult::Err(msg) => {
                assert!(msg.contains("Unknown command"));
                assert!(msg.contains("/foobar"));
            }
            other => panic!("expected Err, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_env_no_args() {
        assert_eq!(
            parse_command_verbose("/env"),
            ParseResult::Ok(Command::Env { assignment: None }),
        );
    }

    #[test]
    fn test_parse_env_with_assignment() {
        assert_eq!(
            parse_command_verbose("/env MY_KEY=my_value"),
            ParseResult::Ok(Command::Env {
                assignment: Some(("MY_KEY".to_string(), "my_value".to_string())),
            }),
        );
    }

    #[test]
    fn test_parse_env_keeps_the_spaces_in_a_value() {
        assert_eq!(
            parse_command_verbose("  /env  KEY = a  b\tc=  d  "),
            ParseResult::Ok(Command::Env {
                assignment: Some(("KEY".to_string(), "a  b\tc=  d".to_string())),
            }),
        );
    }

    #[test]
    fn test_parse_env_missing_equals() {
        let result = parse_command_verbose("/env JUST_A_KEY");
        assert!(matches!(result, ParseResult::Err(_)));
    }

    #[test]
    fn test_parse_kill_no_arg() {
        assert_eq!(
            parse_command_verbose("/kill"),
            ParseResult::Ok(Command::Kill {
                panel: None,
                keep_clone: false,
            }),
        );
    }

    #[test]
    fn test_parse_kill_keep_clone() {
        for (line, panel) in [
            ("/kill --keep-clone", None),
            ("/kill 2 --keep-clone", Some("2")),
            ("/kill --keep-clone 2", Some("2")),
        ] {
            assert_eq!(
                parse_command_verbose(line),
                ParseResult::Ok(Command::Kill {
                    panel: panel.map(str::to_string),
                    keep_clone: true,
                }),
            );
        }
    }

    #[test]
    fn test_parse_kill_with_number() {
        assert_eq!(
            parse_command_verbose("/kill 2"),
            ParseResult::Ok(Command::Kill {
                panel: Some("2".to_string()),
                keep_clone: false,
            }),
        );
    }

    #[test]
    fn test_parse_kill_with_name() {
        assert_eq!(
            parse_command_verbose("/kill claude"),
            ParseResult::Ok(Command::Kill {
                panel: Some("claude".to_string()),
                keep_clone: false,
            }),
        );
    }

    #[test]
    fn test_parse_zoom() {
        assert_eq!(parse_command("/zoom"), Some(Command::Zoom));
    }

    #[test]
    fn test_parse_max_is_unknown() {
        let result = parse_command_verbose("/max");
        assert!(matches!(result, ParseResult::Err(_)));
    }

    #[test]
    fn test_parse_add_with_project() {
        // A directory that exists on every OS.
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().to_string_lossy().to_string();
        assert_eq!(
            parse_command_verbose(&format!("/add claude --project \"{d}\"")),
            ParseResult::Ok(Command::AddAgent {
                agent: "claude".to_string(),
                image: None,
                tag: None,
                project: Some(d.clone()),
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
            })
        );
    }

    #[test]
    fn test_parse_add_with_project_and_branch() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().to_string_lossy().to_string();
        assert_eq!(
            parse_command_verbose(&format!("/add claude --project \"{d}\" --branch feat/auth")),
            ParseResult::Ok(Command::AddAgent {
                agent: "claude".to_string(),
                image: None,
                tag: None,
                project: Some(d.clone()),
                branch: Some("feat/auth".to_string()),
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
            })
        );
    }

    #[test]
    fn test_parse_add_project_path_not_exists() {
        let result = parse_command_verbose("/add claude --project /nonexistent/path/xyz");
        assert!(matches!(result, ParseResult::Err(msg) if msg.contains("does not exist")));
    }

    #[test]
    fn test_parse_add_project_path_not_directory() {
        // A regular file of our own: /etc/hosts does not exist everywhere
        // (minimal containers) and has no Windows equivalent.
        let file = tempfile::NamedTempFile::new().unwrap();
        let result =
            parse_command_verbose(&format!("/add claude --project {}", file.path().display()));
        assert!(matches!(result, ParseResult::Err(msg) if msg.contains("not a directory")));
    }

    #[test]
    fn test_parse_add_project_missing_value() {
        let result = parse_command_verbose("/add claude --project");
        assert!(
            matches!(result, ParseResult::Err(msg) if msg.contains("--project requires a path"))
        );
    }

    #[test]
    fn test_parse_add_auto_mode_with_prompt() {
        assert_eq!(
            parse_command_verbose("/add claude --auto-mode -p list files"),
            ParseResult::Ok(Command::AddAgent {
                agent: "claude".to_string(),
                image: None,
                tag: None,
                project: None,
                branch: None,
                name: None,
                auto_mode: true,
                interactive: false,
                prompt: Some("list files".to_string()),
                model: None,
                use_env: vec![],
                env_file: None,
                run_as_root: false,
                timeout: None,
                permissions: None,
            })
        );
    }

    #[test]
    fn test_parse_add_auto_mode_prompt_with_quotes() {
        // Users often type: -p "analyse project" — quotes should be stripped.
        assert_eq!(
            parse_command_verbose("/add claude --auto-mode -p \"analyse project\""),
            ParseResult::Ok(Command::AddAgent {
                agent: "claude".to_string(),
                image: None,
                tag: None,
                project: None,
                branch: None,
                name: None,
                auto_mode: true,
                interactive: false,
                prompt: Some("analyse project".to_string()),
                model: None,
                use_env: vec![],
                env_file: None,
                run_as_root: false,
                timeout: None,
                permissions: None,
            })
        );
    }

    #[test]
    fn test_parse_add_auto_mode_without_prompt_fails() {
        let result = parse_command_verbose("/add claude --auto-mode");
        match result {
            ParseResult::Err(msg) => {
                assert!(msg.contains("--prompt is required"));
            }
            other => panic!("expected Err, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_add_with_use_env_keys() {
        assert_eq!(
            parse_command_verbose("/add claude --use-env OPENAI_API_KEY --use-env GITHUB_TOKEN"),
            ParseResult::Ok(Command::AddAgent {
                agent: "claude".to_string(),
                image: None,
                tag: None,
                project: None,
                branch: None,
                name: None,
                auto_mode: false,
                interactive: true,
                prompt: None,
                model: None,
                use_env: vec!["OPENAI_API_KEY".to_string(), "GITHUB_TOKEN".to_string()],
                env_file: None,
                run_as_root: false,
                timeout: None,
                permissions: None,
            })
        );
    }

    #[test]
    fn test_parse_add_use_env_missing_value() {
        let result = parse_command_verbose("/add claude --use-env");
        assert!(
            matches!(result, ParseResult::Err(msg) if msg.contains("--use-env requires a key name"))
        );
    }

    #[test]
    fn test_parse_add_with_env_file() {
        assert_eq!(
            parse_command_verbose("/add claude --env-file .env.local"),
            ParseResult::Ok(Command::AddAgent {
                agent: "claude".to_string(),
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
                env_file: Some(".env.local".to_string()),
                run_as_root: false,
                timeout: None,
                permissions: None,
            })
        );
    }

    #[test]
    fn test_parse_add_env_file_missing_value() {
        let result = parse_command_verbose("/add claude --env-file");
        assert!(
            matches!(result, ParseResult::Err(msg) if msg.contains("--env-file requires a path"))
        );
    }

    #[test]
    fn test_parse_add_prompt_flag() {
        assert_eq!(
            parse_command_verbose("/add codex --auto-mode --prompt fix the bug"),
            ParseResult::Ok(Command::AddAgent {
                agent: "codex".to_string(),
                image: None,
                tag: None,
                project: None,
                branch: None,
                name: None,
                auto_mode: true,
                interactive: false,
                prompt: Some("fix the bug".to_string()),
                model: None,
                use_env: vec![],
                env_file: None,
                run_as_root: false,
                timeout: None,
                permissions: None,
            })
        );
    }

    #[test]
    fn test_parse_branches() {
        assert_eq!(parse_command("/branches"), Some(Command::Branches));
    }

    #[test]
    fn test_parse_gitsync_status() {
        assert_eq!(
            parse_command("/gitsync"),
            Some(Command::Sync {
                dry_run: false,
                action: None
            })
        );
    }

    #[test]
    fn test_parse_gitsync_on() {
        assert_eq!(
            parse_command_verbose("/gitsync on"),
            ParseResult::Ok(Command::Sync {
                dry_run: false,
                action: Some("on".to_string())
            })
        );
    }

    #[test]
    fn test_parse_gitsync_off() {
        assert_eq!(
            parse_command_verbose("/gitsync off"),
            ParseResult::Ok(Command::Sync {
                dry_run: false,
                action: Some("off".to_string())
            })
        );
    }

    #[test]
    fn test_parse_gitsync_now() {
        assert_eq!(
            parse_command_verbose("/gitsync now"),
            ParseResult::Ok(Command::Sync {
                dry_run: false,
                action: Some("now".to_string())
            })
        );
    }

    #[test]
    fn test_parse_gitsync_invalid() {
        let result = parse_command_verbose("/gitsync foo");
        assert!(matches!(result, ParseResult::Err(_)));
    }

    #[test]
    fn test_parse_sync_alias() {
        assert_eq!(
            parse_command_verbose("/sync"),
            ParseResult::Ok(Command::Sync {
                dry_run: false,
                action: None
            })
        );
    }

    #[test]
    fn test_parse_sync_dry_run() {
        assert_eq!(
            parse_command_verbose("/sync --dry-run"),
            ParseResult::Ok(Command::Sync {
                dry_run: true,
                action: None
            })
        );
    }

    #[test]
    fn test_parse_sync_dry_run_with_action() {
        assert_eq!(
            parse_command_verbose("/sync --dry-run now"),
            ParseResult::Ok(Command::Sync {
                dry_run: true,
                action: Some("now".to_string())
            })
        );
    }

    #[test]
    fn test_parse_sync_dry_run_after_action() {
        assert_eq!(
            parse_command_verbose("/sync on --dry-run"),
            ParseResult::Ok(Command::Sync {
                dry_run: true,
                action: Some("on".to_string())
            })
        );
    }

    #[test]
    fn test_parse_sync_invalid_action() {
        let result = parse_command_verbose("/sync foo");
        assert!(matches!(result, ParseResult::Err(_)));
    }

    // ===== Diff command tests =====

    #[test]
    fn test_parse_diff() {
        assert_eq!(parse_command("/diff"), Some(Command::Diff { stat: false }));
    }

    #[test]
    fn test_parse_diff_stat() {
        assert_eq!(
            parse_command("/diff --stat"),
            Some(Command::Diff { stat: true })
        );
    }

    #[test]
    fn test_parse_diff_unknown_option() {
        let result = parse_command_verbose("/diff --foo");
        assert!(matches!(result, ParseResult::Err(_)));
    }

    // ===== Status command tests =====

    #[test]
    fn test_parse_status() {
        assert_eq!(parse_command("/status"), Some(Command::Status));
    }

    #[test]
    fn test_parse_status_with_args_is_unknown() {
        let result = parse_command_verbose("/status foo");
        assert!(matches!(result, ParseResult::Err(_)));
    }

    // ===== Discard command tests =====

    #[test]
    fn test_parse_discard() {
        assert_eq!(parse_command("/discard"), Some(Command::Discard));
    }

    #[test]
    fn test_parse_discard_with_args_is_unknown() {
        let result = parse_command_verbose("/discard foo");
        assert!(matches!(result, ParseResult::Err(_)));
    }

    // ===== Mounts command tests =====

    #[test]
    fn test_parse_mounts() {
        assert_eq!(parse_command("/mounts"), Some(Command::Mounts));
    }

    #[test]
    fn test_parse_mounts_with_args_is_unknown() {
        let result = parse_command_verbose("/mounts foo");
        assert!(matches!(result, ParseResult::Err(_)));
    }

    // ===== Exec command tests =====

    #[test]
    fn test_parse_exec_single_arg() {
        assert_eq!(
            parse_command("/exec ls"),
            Some(Command::Exec {
                args: vec!["ls".to_string()]
            })
        );
    }

    #[test]
    fn test_parse_exec_multiple_args() {
        assert_eq!(
            parse_command("/exec ls -la /home/developer"),
            Some(Command::Exec {
                args: vec![
                    "ls".to_string(),
                    "-la".to_string(),
                    "/home/developer".to_string()
                ]
            })
        );
    }

    #[test]
    fn test_parse_exec_no_args_fails() {
        let result = parse_command_verbose("/exec");
        assert!(matches!(result, ParseResult::Err(msg) if msg.contains("Usage:")));
    }

    // ===== Logs command tests =====

    #[test]
    fn test_parse_logs_no_count() {
        assert_eq!(parse_command("/logs"), Some(Command::Logs { count: None }));
    }

    #[test]
    fn test_parse_logs_with_count() {
        assert_eq!(
            parse_command("/logs 50"),
            Some(Command::Logs { count: Some(50) })
        );
    }

    #[test]
    fn test_parse_logs_invalid_count() {
        let result = parse_command_verbose("/logs abc");
        assert!(matches!(result, ParseResult::Err(_)));
    }

    // ===== Restart / pause / resume =====

    #[test]
    fn parse_restart_pause_resume() {
        assert_eq!(
            parse_command("/restart"),
            Some(Command::Restart {
                target: None,
                discard_unsaved: false
            })
        );
        for line in [
            "/restart web --discard-unsaved",
            "/restart --discard-unsaved web",
        ] {
            let target = Some("web".to_string());
            assert_eq!(
                parse_command(line),
                Some(Command::Restart {
                    target,
                    discard_unsaved: true
                })
            );
        }
        assert_eq!(
            parse_command("/restart web"),
            Some(Command::Restart {
                target: Some("web".into()),
                discard_unsaved: false,
            })
        );
        assert_eq!(
            parse_command("/pause"),
            Some(Command::Pause { target: None })
        );
        assert_eq!(
            parse_command("/resume web"),
            Some(Command::Resume {
                target: Some("web".into())
            })
        );
        assert_eq!(parse_command("/restartweb"), None);
    }

    // ===== Stop command tests =====

    #[test]
    fn test_parse_stop_no_target() {
        assert_eq!(parse_command("/stop"), Some(Command::Stop { target: None }));
    }

    #[test]
    fn test_parse_stop_with_number() {
        assert_eq!(
            parse_command("/stop 2"),
            Some(Command::Stop {
                target: Some("2".to_string())
            })
        );
    }

    #[test]
    fn test_parse_stop_with_name() {
        assert_eq!(
            parse_command("/stop claude"),
            Some(Command::Stop {
                target: Some("claude".to_string())
            })
        );
    }
    #[test]
    fn test_parse_open_no_arg() {
        assert_eq!(parse_command("/open"), Some(Command::Open { target: None }));
    }

    #[test]
    fn test_parse_open_with_name() {
        assert_eq!(
            parse_command("/open claude"),
            Some(Command::Open {
                target: Some("claude".to_string())
            })
        );
    }

    #[test]
    fn test_parse_edit_removed() {
        assert_eq!(parse_command("/edit"), None);
        assert_eq!(parse_command("/edit gitui"), None);
    }

    #[test]
    fn test_parse_close_no_arg() {
        assert_eq!(
            parse_command("/close"),
            Some(Command::Close { target: None }),
        );
    }

    #[test]
    fn test_parse_close_with_name() {
        assert_eq!(
            parse_command("/close claude"),
            Some(Command::Close {
                target: Some("claude".to_string())
            }),
        );
    }

    // ===== Skills command tests =====

    #[test]
    fn test_parse_skills_list() {
        assert_eq!(parse_command("/skills"), Some(Command::SkillsList));
        assert_eq!(parse_command("/skills list"), Some(Command::SkillsList));
    }

    #[test]
    fn test_removed_skills_subcommands_are_not_commands() {
        for input in ["/skills add tdd", "/skills remove tdd"] {
            let result = parse_command_verbose(input);
            match result {
                ParseResult::Err(msg) => assert!(
                    msg.contains("Unknown skills subcommand"),
                    "{} should be rejected as an unknown subcommand, got: {}",
                    input,
                    msg
                ),
                other => panic!("expected Err for {}, got {:?}", input, other),
            }
        }
    }

    #[test]
    fn test_parse_skills_show() {
        assert_eq!(
            parse_command("/skills show git-workflow"),
            Some(Command::SkillsShow {
                name: "git-workflow".to_string()
            })
        );
    }

    #[test]
    fn test_parse_skills_show_missing_name() {
        let result = parse_command_verbose("/skills show");
        assert!(matches!(result, ParseResult::Err(_)));
    }

    #[test]
    fn test_parse_skills_unknown_subcommand() {
        let result = parse_command_verbose("/skills foo");
        match result {
            ParseResult::Err(msg) => {
                assert!(msg.contains("Unknown skills subcommand"));
                assert!(msg.contains("foo"));
            }
            other => panic!("expected Err, got {:?}", other),
        }
    }

    // ===== Agent command tests =====

    #[test]
    fn test_parse_agent_show() {
        assert_eq!(parse_command("/agent"), Some(Command::AgentShow));
    }

    #[test]
    fn test_removed_agent_set_is_not_a_command() {
        for input in ["/agent set python-developer", "/agent set"] {
            let result = parse_command_verbose(input);
            match result {
                ParseResult::Err(msg) => assert!(
                    msg.contains("Unknown agent subcommand"),
                    "{} should be rejected as an unknown subcommand, got: {}",
                    input,
                    msg
                ),
                other => panic!("expected Err for {}, got {:?}", input, other),
            }
        }
    }

    #[test]
    fn test_parse_agent_list() {
        assert_eq!(parse_command("/agent list"), Some(Command::AgentList));
    }

    #[test]
    fn test_parse_agent_info() {
        assert_eq!(
            parse_command("/agent show rust-developer"),
            Some(Command::AgentInfo {
                name: "rust-developer".to_string()
            })
        );
    }

    #[test]
    fn test_parse_agent_show_missing_name() {
        let result = parse_command_verbose("/agent show");
        assert!(matches!(result, ParseResult::Err(_)));
    }

    #[test]
    fn test_parse_agent_unknown_subcommand() {
        let result = parse_command_verbose("/agent foo");
        match result {
            ParseResult::Err(msg) => {
                assert!(msg.contains("Unknown agent subcommand"));
                assert!(msg.contains("foo"));
            }
            other => panic!("expected Err, got {:?}", other),
        }
    }

    #[test]
    fn test_autocomplete_skills() {
        let suggestions = autocomplete("/sk");
        assert!(suggestions.iter().any(|s| s.starts_with("/skills")));
    }

    #[test]
    fn test_autocomplete_agent() {
        let suggestions = autocomplete("/ag");
        assert!(suggestions.iter().any(|s| s.starts_with("/agent")));
    }

    #[test]
    fn test_parse_add_with_model() {
        assert_eq!(
            parse_command_verbose("/add claude --model claude-sonnet-4-5-20250929"),
            ParseResult::Ok(Command::AddAgent {
                agent: "claude".to_string(),
                image: None,
                tag: None,
                project: None,
                branch: None,
                name: None,
                auto_mode: false,
                interactive: true,
                prompt: None,
                model: Some("claude-sonnet-4-5-20250929".to_string()),
                use_env: vec![],
                env_file: None,
                run_as_root: false,
                timeout: None,
                permissions: None,
            })
        );
    }

    #[test]
    fn test_parse_add_model_missing_value() {
        let result = parse_command_verbose("/add claude --model");
        match result {
            ParseResult::Err(msg) => {
                assert!(msg.contains("--model requires a value"));
            }
            other => panic!("expected Err, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_add_with_model_and_auto_mode() {
        assert_eq!(
            parse_command_verbose(
                "/add claude --model claude-opus-4-20250514 --auto-mode -p do stuff"
            ),
            ParseResult::Ok(Command::AddAgent {
                agent: "claude".to_string(),
                image: None,
                tag: None,
                project: None,
                branch: None,
                name: None,
                auto_mode: true,
                interactive: false,
                prompt: Some("do stuff".to_string()),
                model: Some("claude-opus-4-20250514".to_string()),
                use_env: vec![],
                env_file: None,
                run_as_root: false,
                timeout: None,
                permissions: None,
            })
        );
    }

    #[test]
    fn test_parse_destroy() {
        assert_eq!(parse_command("/destroy"), Some(Command::Destroy));
    }

    #[test]
    fn test_parse_apply() {
        assert_eq!(
            parse_command("/apply"),
            Some(Command::Apply { force: false })
        );
        assert_eq!(
            parse_command("/apply --force"),
            Some(Command::Apply { force: true })
        );
    }

    #[test]
    fn test_parse_project() {
        assert_eq!(
            parse_command("/project"),
            Some(Command::Project { target: None })
        );
        assert_eq!(
            parse_command("/project 2"),
            Some(Command::Project {
                target: Some("2".to_string())
            })
        );
    }

    #[test]
    fn test_autocomplete_destroy() {
        let suggestions = autocomplete("/des");
        assert!(suggestions.iter().any(|s| s == "/destroy"));
    }

    #[test]
    fn test_parse_add_headless() {
        assert_eq!(
            parse_command_verbose("/add claude --headless -p \"list files\""),
            ParseResult::Ok(Command::AddAgent {
                agent: "claude".to_string(),
                image: None,
                tag: None,
                project: None,
                branch: None,
                name: None,
                auto_mode: true,
                interactive: false,
                prompt: Some("list files".to_string()),
                model: None,
                use_env: vec![],
                env_file: None,
                run_as_root: false,
                timeout: None,
                permissions: None,
            })
        );
    }

    #[test]
    fn test_parse_add_defaults_interactive_true() {
        let parsed = parse_command_verbose("/add claude");
        assert!(matches!(
            parsed,
            ParseResult::Ok(Command::AddAgent {
                interactive: true,
                auto_mode: false,
                ..
            })
        ));
    }

    #[test]
    fn test_parse_add_auto_mode_alias_matches_headless() {
        // --auto-mode is a backwards-compatible alias of --headless: it must
        // yield the exact same parsed command (auto_mode on, interactive off).
        let via_auto_mode = parse_command_verbose("/add claude --auto-mode -p hi");
        let via_headless = parse_command_verbose("/add claude --headless -p hi");
        assert!(matches!(via_auto_mode, ParseResult::Ok(_)));
        assert_eq!(via_auto_mode, via_headless);
    }

    #[test]
    fn test_parse_add_headless_without_prompt_fails() {
        let result = parse_command_verbose("/add claude --headless");
        match result {
            ParseResult::Err(msg) => {
                assert!(msg.contains("--prompt is required"));
                assert!(msg.contains("--headless"));
            }
            other => panic!("expected Err, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_add_interactive_flag_removed() {
        let result = parse_command_verbose("/add claude --interactive");
        match result {
            ParseResult::Err(msg) => assert!(msg.contains("Unknown option")),
            other => panic!("expected Err, got {:?}", other),
        }
    }

    // ===== Table-driven /add coverage over ALL supported agents =====

    fn expected_add_agent(
        agent: &str,
        auto_mode: bool,
        interactive: bool,
        prompt: Option<&str>,
    ) -> Command {
        Command::AddAgent {
            agent: agent.to_string(),
            image: None,
            tag: None,
            project: None,
            branch: None,
            name: None,
            auto_mode,
            interactive,
            prompt: prompt.map(String::from),
            model: None,
            use_env: vec![],
            env_file: None,
            run_as_root: false,
            timeout: None,
            permissions: None,
        }
    }

    #[test]
    fn test_parse_add_all_agents_interactive_by_default() {
        for agent in SUPPORTED_AGENTS {
            assert_eq!(
                parse_command(&format!("/add {}", agent)),
                Some(expected_add_agent(agent, false, true, None)),
                "`/add {}` should parse as interactive by default",
                agent,
            );
        }
    }

    #[test]
    fn test_parse_add_all_agents_headless() {
        for agent in SUPPORTED_AGENTS {
            assert_eq!(
                parse_command_verbose(&format!("/add {} --headless -p \"list files\"", agent)),
                ParseResult::Ok(expected_add_agent(agent, true, false, Some("list files"))),
                "`/add {} --headless -p \"list files\"` should parse as headless",
                agent,
            );
        }
    }

    #[test]
    fn test_parse_add_auto_mode_alias_matches_headless_all_agents() {
        for agent in SUPPORTED_AGENTS {
            let via_auto_mode = parse_command_verbose(&format!("/add {} --auto-mode -p x", agent));
            let via_headless = parse_command_verbose(&format!("/add {} --headless -p x", agent));
            assert!(
                matches!(via_auto_mode, ParseResult::Ok(_)),
                "`/add {} --auto-mode -p x` should parse as Ok",
                agent,
            );
            assert_eq!(
                via_auto_mode, via_headless,
                "`--auto-mode` must parse identically to `--headless` for {}",
                agent,
            );
        }
    }

    // ===== Help/parser parity (Epic 2 AC1) =====

    /// Materialize a help pattern into a concrete command string by replacing
    /// each `<...>`/`[--flag ...]` placeholder with a plausible token, so the
    /// parser is exercised at the SUBCOMMAND level (not just the base token).
    fn concrete_command(pattern: &str) -> String {
        let mut out = String::new();
        for tok in pattern.split_whitespace() {
            if out.is_empty() {
                out.push_str(tok);
            } else if tok.starts_with('<') {
                out.push_str(" X");
            } else if tok.starts_with('[') {
                // Optional-arg groups: keep only the bare subcommand forms we
                // can feed (e.g. "[on|off|now]" -> "on"); skip flag groups.
                if tok.contains('|') && !tok.contains("--") {
                    let first = tok
                        .trim_matches(|c| c == '[' || c == ']')
                        .split('|')
                        .next()
                        .unwrap_or("")
                        .trim();
                    if !first.is_empty() {
                        out.push(' ');
                        out.push_str(first);
                    }
                }
            } else if !tok.starts_with("--") {
                out.push(' ');
                out.push_str(tok);
            }
        }
        out
    }

    /// True if `input` is recognized by the parser: an `Ok`, or an `Err` that is
    /// NOT "Unknown command"/"Unknown <x> subcommand" (i.e. not a rejected verb).
    fn command_is_recognized(input: &str) -> bool {
        match parse_command_verbose(input) {
            ParseResult::Ok(_) => true,
            ParseResult::Err(msg) => {
                !msg.contains("Unknown command") && !msg.contains("subcommand")
            }
            ParseResult::NotACommand => false,
        }
    }

    #[test]
    fn test_help_entries_are_all_recognized_commands() {
        for entry in HELP_ENTRIES {
            if !entry.pattern.starts_with('/') {
                continue;
            }
            let concrete = concrete_command(entry.pattern);
            assert!(
                command_is_recognized(&concrete),
                "help advertises '{}' (as '{}') but it is not a recognized command",
                entry.pattern,
                concrete
            );
        }
    }

    #[test]
    fn test_help_subcommands_are_not_unknown() {
        // A removed/never-implemented subcommand in the help table must fail
        // this test (this is what the base-token check could not catch).
        for entry in HELP_ENTRIES {
            let concrete = concrete_command(entry.pattern);
            let result = parse_command_verbose(&concrete);
            if let ParseResult::Err(msg) = result {
                assert!(
                    !msg.contains("Unknown") || !msg.contains("subcommand"),
                    "help advertises '{}' but the parser rejects it as unknown: {}",
                    entry.pattern,
                    msg
                );
            }
        }
    }

    #[test]
    fn test_help_advertises_no_removed_subcommands() {
        let help = format_help();
        for removed in [
            "/mcp add",
            "/mcp remove",
            "/mcp enable",
            "/mcp disable",
            "/skills add",
            "/skills remove",
            "/agent set",
        ] {
            assert!(
                !help.contains(removed),
                "help still advertises removed command '{}'",
                removed
            );
        }
    }

    #[test]
    fn test_help_mentions_declarative_config() {
        assert!(format_help().contains("sandbox.yml"));
    }

    // ===== Projects command tests =====

    #[test]
    fn test_parse_projects_list() {
        assert_eq!(
            parse_command("/projects"),
            Some(Command::Projects { forget: None })
        );
    }

    #[test]
    fn test_parse_projects_forget() {
        assert_eq!(
            parse_command("/projects forget /tmp"),
            Some(Command::Projects {
                forget: Some("/tmp".to_string())
            })
        );
    }

    #[test]
    fn test_parse_projects_forget_missing_path() {
        let result = parse_command_verbose("/projects forget");
        assert!(matches!(result, ParseResult::Err(msg) if msg.contains("Usage:")));
    }

    #[test]
    fn test_parse_projects_unknown_subcommand() {
        let result = parse_command_verbose("/projects foo");
        assert!(
            matches!(result, ParseResult::Err(msg) if msg.contains("Unknown projects subcommand"))
        );
    }

    #[test]
    fn test_autocomplete_entries_are_all_recognized_commands() {
        for cmd in ALL_COMMANDS {
            assert!(
                command_is_recognized(cmd),
                "autocomplete advertises '{}' but it is not a recognized command",
                cmd
            );
        }
    }

    /// The project path of a parsed `/add`, or the parse error.
    fn add_project(line: &str) -> Result<Option<String>, String> {
        match parse_command_verbose(line) {
            ParseResult::Ok(Command::AddAgent { project, .. }) => Ok(project),
            ParseResult::Err(e) => Err(e),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn add_project_path_with_spaces_and_non_ascii_quoted() {
        let root = tempfile::tempdir().unwrap();
        let dir = root
            .path()
            .join("My  Projects")
            .join("caf\u{e9} \u{4e16}\u{754c}");
        std::fs::create_dir_all(&dir).unwrap();
        let d = dir.to_string_lossy().to_string();
        for q in ['"', '\''] {
            let line = format!("/add claude --project {q}{d}{q} --branch b1");
            assert_eq!(add_project(&line).unwrap(), Some(d.clone()), "{line}");
            match parse_command_verbose(&line) {
                ParseResult::Ok(Command::AddAgent { branch, .. }) => {
                    assert_eq!(branch.as_deref(), Some("b1"))
                }
                other => panic!("{other:?}"),
            }
        }
        // Unquoted, a path with spaces is split and the first part does not exist.
        assert!(add_project(&format!("/add claude --project {d}")).is_err());
        assert_eq!(
            add_project("/add claude --project \"/no/close"),
            Err(UNTERMINATED_QUOTE.to_string())
        );
    }

    #[test]
    fn add_project_long_path() {
        let root = tempfile::tempdir().unwrap();
        let mut dir = root.path().to_path_buf();
        while dir.as_os_str().len() < 300 {
            dir.push("a-rather-long-directory-name-0123456789");
        }
        std::fs::create_dir_all(&dir).unwrap();
        let d = dir.to_string_lossy().to_string();
        assert!(d.len() > 260);
        assert_eq!(
            add_project(&format!("/add claude --project {d}")).unwrap(),
            Some(d)
        );
    }

    #[cfg(windows)]
    #[test]
    fn add_project_windows_forms() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("proj");
        std::fs::create_dir_all(&dir).unwrap();
        let back = dir.to_string_lossy().to_string();
        assert!(back.as_bytes()[1] == b':', "drive letter path: {back}");
        // Backslashes, forward slashes, lower-case drive letter.
        let fwd = back.replace('\\', "/");
        let lower = format!("{}{}", back[..1].to_lowercase(), &back[1..]);
        for p in [&back, &fwd, &lower] {
            assert_eq!(
                add_project(&format!("/add claude --project {p}")).unwrap(),
                Some(p.clone())
            );
        }
        // A missing drive path is reported, not resolved elsewhere.
        let missing = add_project("/add claude --project Z:\\definitely\\missing\\dir");
        assert!(missing.unwrap_err().contains("does not exist"));
    }

    #[test]
    fn env_file_and_projects_forget_take_quoted_paths() {
        match parse_command_verbose("/add claude --env-file \"C:\\My Files\\a.env\" --name x") {
            ParseResult::Ok(Command::AddAgent { env_file, name, .. }) => {
                assert_eq!(env_file.as_deref(), Some("C:\\My Files\\a.env"));
                assert_eq!(name.as_deref(), Some("x"));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            parse_command_verbose("/projects forget 'D:\\work\\my repo'"),
            ParseResult::Ok(Command::Projects {
                forget: Some("D:\\work\\my repo".to_string())
            })
        );
        assert_eq!(
            parse_command_verbose("/project \"/Users/me/my repo\""),
            ParseResult::Ok(Command::Project {
                target: Some("/Users/me/my repo".to_string())
            })
        );
    }

    // ===== Completion tests =====

    fn ctx() -> CompletionCtx {
        CompletionCtx {
            panels: vec![(0, "claude".into()), (1, "codex".into())],
            agents: vec!["claude".into(), "codex".into(), "goose".into()],
            themes: vec!["dracula".into(), "nord".into()],
        }
    }

    #[test]
    fn complete_kill_lists_panels() {
        let got = complete("/kill ", &ctx());
        let labels: Vec<_> = got.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["claude", "codex"]);
        assert_eq!(got[0].insert, "/kill claude");
        assert_eq!(got[0].detail, "panel 0");
    }

    /// Built at runtime so the docs extractor does not read these partial
    /// prefixes as advertised commands.
    fn slash(prefix: &str) -> String {
        std::iter::once('/').chain(prefix.chars()).collect()
    }

    #[test]
    fn complete_command_prefix() {
        let got = complete(&slash("k"), &ctx());
        let labels: Vec<_> = got.iter().map(|c| c.label.as_str()).collect();
        // Brief mentioned `/keys`, but no such command exists in HELP_ENTRIES.
        assert_eq!(labels, ["/kill"]);
        let got = complete(&slash("c"), &ctx());
        let labels: Vec<_> = got.iter().map(|c| c.label.as_str()).collect();
        assert!(labels.contains(&"/close") && labels.contains(&"/copy"));
        assert!(got.iter().all(|c| c.insert == c.label));
    }

    #[test]
    fn complete_argument_prefix_filters() {
        let got = complete("/focus co", &ctx());
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].insert, "/focus 1");
        assert_eq!(got[0].label, "codex");
        assert_eq!(complete("/focus 1", &ctx())[0].insert, "/focus 1");
    }

    #[test]
    fn complete_add_and_theme() {
        let got = complete("/add g", &ctx());
        assert_eq!(got[0].insert, "/add goose");
        let got = complete("/theme n", &ctx());
        assert_eq!(got[0].insert, "/theme nord");
    }

    #[test]
    fn complete_inserts_parseable_lines() {
        for prefix in ["/kill ", "/close ", "/open ", "/focus ", "/add ", "/theme "] {
            let got = complete(prefix, &ctx());
            assert!(!got.is_empty(), "{prefix}");
            for c in got {
                assert!(
                    matches!(parse(&c.insert), ParseResult::Ok(_)),
                    "'{}' does not parse: {:?}",
                    c.insert,
                    parse(&c.insert)
                );
            }
        }
    }

    #[test]
    fn complete_non_command_or_unknown_is_empty() {
        assert!(complete("hello", &ctx()).is_empty());
        assert!(complete("/quit x", &ctx()).is_empty());
        assert!(complete("/kill claude x", &ctx()).is_empty());
    }

    #[test]
    fn icons_is_completed_by_name_and_state() {
        assert_eq!(autocomplete("/ic"), ["/icons", "/icons on", "/icons off"]);
        let got = complete("/ic", &ctx());
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].insert, "/icons");
        assert_eq!(got[0].detail, "Show/hide agent icons");
    }

    #[test]
    fn parse_alias_matches_verbose() {
        assert_eq!(parse("/quit"), ParseResult::Ok(Command::Quit));
        assert_eq!(parse("hi"), ParseResult::NotACommand);
    }
}
