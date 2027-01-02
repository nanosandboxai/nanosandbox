//! Agent configuration types
//!
//! These types were extracted from the runtime's config module and represent
//! agent-specific configuration that lives in the sandbox SDK layer.

pub mod file;
pub mod models;

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

/// Agent permission level controlling how much autonomy the agent has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Permissions {
    #[default]
    Default,
    AcceptEdits,
    AllowAll,
}

impl Permissions {
    pub fn effective(self, auto_mode: bool) -> Self {
        if auto_mode {
            Permissions::AllowAll
        } else {
            self
        }
    }
}

impl std::fmt::Display for Permissions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Permissions::Default => write!(f, "default"),
            Permissions::AcceptEdits => write!(f, "accept_edits"),
            Permissions::AllowAll => write!(f, "allow_all"),
        }
    }
}

impl std::str::FromStr for Permissions {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "default" => Ok(Permissions::Default),
            "accept-edits" | "accept_edits" | "acceptEdits" => Ok(Permissions::AcceptEdits),
            "allow-all" | "allow_all" | "allowAll" => Ok(Permissions::AllowAll),
            _ => Err(format!(
                "unknown permission level '{}': expected default, accept-edits, or allow-all",
                s
            )),
        }
    }
}

/// The type of coding agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "lowercase")]
pub enum AgentType {
    Claude,
    Codex,
    Goose,
    Cursor,
    Opencode,
    Aider,
    Gemini,
    Crush,
    #[serde(rename = "oh-my-openagent")]
    OhMyOpenAgent,
    #[serde(rename = "oh-my-codex")]
    OhMyCodex,
    #[serde(rename = "oh-my-claude")]
    OhMyClaude,
}

impl AgentType {
    pub const ALL: &'static [AgentType] = &[
        AgentType::Claude,
        AgentType::Codex,
        AgentType::Goose,
        AgentType::Cursor,
        AgentType::Opencode,
        AgentType::Aider,
        AgentType::Gemini,
        AgentType::Crush,
        AgentType::OhMyOpenAgent,
        AgentType::OhMyCodex,
        AgentType::OhMyClaude,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            AgentType::Claude => "claude",
            AgentType::Codex => "codex",
            AgentType::Goose => "goose",
            AgentType::Cursor => "cursor",
            AgentType::Opencode => "opencode",
            AgentType::Aider => "aider",
            AgentType::Gemini => "gemini",
            AgentType::Crush => "crush",
            AgentType::OhMyOpenAgent => "oh-my-openagent",
            AgentType::OhMyCodex => "oh-my-codex",
            AgentType::OhMyClaude => "oh-my-claude",
        }
    }
}

impl std::fmt::Display for AgentType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for AgentType {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "claude" | "claude-code" => Ok(AgentType::Claude),
            "codex" => Ok(AgentType::Codex),
            "goose" => Ok(AgentType::Goose),
            "cursor" | "cursor-agent" => Ok(AgentType::Cursor),
            "opencode" | "open-code" => Ok(AgentType::Opencode),
            "aider" => Ok(AgentType::Aider),
            "gemini" | "gemini-cli" => Ok(AgentType::Gemini),
            "crush" => Ok(AgentType::Crush),
            "oh-my-openagent" | "omo" => Ok(AgentType::OhMyOpenAgent),
            "oh-my-codex" | "omx" => Ok(AgentType::OhMyCodex),
            "oh-my-claude" | "omc" => Ok(AgentType::OhMyClaude),
            _ => Err(format!(
                "unknown agent type '{}': expected claude, codex, goose, cursor, opencode, aider, gemini, crush, oh-my-openagent, oh-my-codex, or oh-my-claude",
                s
            )),
        }
    }
}

// ---------------------------------------------------------------------------
// Per-agent compute defaults
// ---------------------------------------------------------------------------

/// Default compute resources for a specific agent type.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentComputeDefaults {
    /// Number of virtual CPUs.
    pub cpus: u32,
    /// Memory in megabytes.
    pub memory_mb: u32,
}

/// Top-level structure for the agent_defaults.yaml file.
///
/// Example `~/.nanosandbox/agent_defaults.yaml`:
/// ```yaml
/// claude:
///   cpus: 2
///   memory_mb: 4096
/// codex:
///   cpus: 2
///   memory_mb: 2048
/// goose:
///   cpus: 2
///   memory_mb: 2048
/// cursor:
///   cpus: 2
///   memory_mb: 2048
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AgentDefaultsFile(pub HashMap<String, AgentComputeDefaults>);

/// Built-in compute defaults for each agent type.
///
/// These are the fallback values when no user override file exists.
/// Claude gets the highest allocation because its Node.js working set is
/// the largest (~1.5-2 GB); other agents are comfortable at 2 GB.
fn builtin_agent_defaults() -> HashMap<AgentType, AgentComputeDefaults> {
    let mut m = HashMap::new();
    m.insert(
        AgentType::Claude,
        AgentComputeDefaults {
            cpus: 2,
            memory_mb: 4096,
        },
    );
    m.insert(
        AgentType::Codex,
        AgentComputeDefaults {
            cpus: 2,
            memory_mb: 2048,
        },
    );
    m.insert(
        AgentType::Goose,
        AgentComputeDefaults {
            cpus: 2,
            memory_mb: 2048,
        },
    );
    m.insert(
        AgentType::Cursor,
        AgentComputeDefaults {
            cpus: 2,
            memory_mb: 2048,
        },
    );
    m.insert(
        AgentType::Opencode,
        AgentComputeDefaults {
            cpus: 2,
            memory_mb: 2048,
        },
    );
    m.insert(
        AgentType::Aider,
        AgentComputeDefaults {
            cpus: 2,
            memory_mb: 2048,
        },
    );
    m.insert(
        AgentType::Gemini,
        AgentComputeDefaults {
            cpus: 2,
            memory_mb: 2048,
        },
    );
    m.insert(
        AgentType::Crush,
        AgentComputeDefaults {
            cpus: 2,
            memory_mb: 2048,
        },
    );
    m.insert(
        AgentType::OhMyOpenAgent,
        AgentComputeDefaults {
            cpus: 2,
            memory_mb: 2048,
        },
    );
    m.insert(
        AgentType::OhMyCodex,
        AgentComputeDefaults {
            cpus: 2,
            memory_mb: 2048,
        },
    );
    m.insert(
        AgentType::OhMyClaude,
        AgentComputeDefaults {
            cpus: 2,
            memory_mb: 2048,
        },
    );
    m
}

/// Returns the path to the user override file: `agent_defaults.yaml` in
/// `$NANOSB_HOME` (default `~/.nanosandbox`); while there is none, or only the one
/// that the installer puts there, the one that v0.3.0 read in `~/.nanosandbox` also
/// with a `NANOSB_HOME`.
pub fn agent_defaults_path() -> PathBuf {
    const FILE: &str = "agent_defaults.yaml";
    const INSTALLED: &str = include_str!("../../../../../config/agent_defaults.yaml");
    let path = crate::project::file_to_read(FILE);
    let other = crate::project::other_home().map(|home| home.join(FILE));
    let untouched = || std::fs::read_to_string(&path).is_ok_and(|text| text == INSTALLED);
    match other.filter(|other| other.exists() && untouched()) {
        Some(other) => other,
        None => path,
    }
}

/// Load agent compute defaults, merging built-in values with any user overrides.
///
/// Resolution order (last wins):
/// 1. Built-in defaults (hardcoded per agent type)
/// 2. `~/.nanosandbox/agent_defaults.yaml` (user overrides)
///
/// Returns a map from `AgentType` to `AgentComputeDefaults`.
pub fn load_agent_defaults() -> HashMap<AgentType, AgentComputeDefaults> {
    let mut defaults = builtin_agent_defaults();

    // Merge user overrides if the file exists.
    let path = agent_defaults_path();
    if let Ok(contents) = std::fs::read_to_string(&path) {
        if let Ok(user_file) = serde_yaml::from_str::<AgentDefaultsFile>(&contents) {
            for (key, compute) in user_file.0 {
                if let Ok(agent_type) = key.parse::<AgentType>() {
                    defaults.insert(agent_type, compute);
                }
            }
        }
    }

    defaults
}

/// Look up compute defaults for a specific agent type.
///
/// Returns `None` if the agent type is unknown or not configured.
pub fn agent_compute_for(agent_type: AgentType) -> AgentComputeDefaults {
    load_agent_defaults()
        .remove(&agent_type)
        .unwrap_or(AgentComputeDefaults {
            cpus: 2,
            memory_mb: 2048,
        })
}

fn default_enabled() -> bool {
    true
}

/// How an agent reaches an MCP server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpTransport {
    /// A local command the agent starts inside the guest (the default).
    #[default]
    Stdio,
    /// A remote server over Streamable HTTP.
    Http,
    /// A remote server over the older HTTP + Server-Sent Events transport.
    Sse,
}

impl McpTransport {
    /// True for the remote transports (`http`, `sse`).
    pub fn is_remote(self) -> bool {
        !matches!(self, McpTransport::Stdio)
    }

    /// The `sandbox.yml` spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            McpTransport::Stdio => "stdio",
            McpTransport::Http => "http",
            McpTransport::Sse => "sse",
        }
    }
}

/// MCP server definition for agent tooling inside the sandbox.
///
/// A `stdio` server (the default) needs `command` (and optional `args`/`env`);
/// an `http` or `sse` server needs `url` (and optional `headers`). Use
/// [`McpServerConfig::validate`] to check that the fields fit the type.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServerConfig {
    #[serde(rename = "type", default)]
    pub transport: McpTransport,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub headers: HashMap<String, String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self {
            transport: McpTransport::Stdio,
            command: String::new(),
            args: Vec::new(),
            env: HashMap::new(),
            url: None,
            headers: HashMap::new(),
            enabled: true,
        }
    }
}

impl McpServerConfig {
    /// Check that the fields fit the server's `type`.
    pub fn validate(&self, name: &str) -> Result<(), String> {
        if self.transport.is_remote() {
            let url = self.url.as_deref().unwrap_or("").trim();
            if url.is_empty() {
                return Err(format!(
                    "MCP server '{}': type {} needs a url",
                    name,
                    self.transport.as_str()
                ));
            }
            if !(url.starts_with("https://") || url.starts_with("http://")) {
                return Err(format!(
                    "MCP server '{}': url must start with https:// or http://",
                    name
                ));
            }
            if !self.command.is_empty() || !self.args.is_empty() || !self.env.is_empty() {
                return Err(format!(
                    "MCP server '{}': type {} takes url and headers, not command, args or env",
                    name,
                    self.transport.as_str()
                ));
            }
        } else {
            if self.command.trim().is_empty() {
                return Err(format!("MCP server '{}': type stdio needs a command", name));
            }
            if self.url.is_some() || !self.headers.is_empty() {
                return Err(format!(
                    "MCP server '{}': url and headers need type http or sse",
                    name
                ));
            }
        }
        Ok(())
    }

    /// One line for listings: the command line, or the URL and type.
    pub fn summary(&self) -> String {
        if self.transport.is_remote() {
            format!(
                "{} ({})",
                self.url.as_deref().unwrap_or(""),
                self.transport.as_str()
            )
        } else if self.args.is_empty() {
            self.command.clone()
        } else {
            format!("{} {}", self.command, self.args.join(" "))
        }
    }
}

/// Skill definition resolved from registry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillDef {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub content: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Claude auto-invoke hint: shown in the skill description sent to the model.
    #[serde(default)]
    pub when_to_use: String,
    /// Tools pre-approved for this skill (Claude-specific).
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    /// Whether the skill appears in the /skills user menu (None = treat as true).
    #[serde(default)]
    pub user_invocable: Option<bool>,
    /// Glob patterns — skill auto-attaches when matching files are in context.
    #[serde(default)]
    pub paths: Vec<String>,
}

/// MCP reference within an agent definition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentMcpRef {
    pub name: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub package: Option<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
}

/// Agent definition resolved from registry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentDefinition {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub prompt: String,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub mcps: Vec<AgentMcpRef>,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Claude-specific settings written to ~/.claude/settings.json at bootstrap.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ClaudeSettings {
    /// UI theme: "dark", "light", "dark-ansi", "light-ansi",
    /// "dark-colorblind", or "light-colorblind".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
}

impl ClaudeSettings {
    pub fn is_empty(&self) -> bool {
        self.theme.is_none()
    }
}

/// Fully resolved config bundle sent to gateway at boot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedAgentConfig {
    pub agent_name: String,
    pub prompt: String,
    pub skills: Vec<SkillDef>,
    #[serde(default)]
    pub mcp_servers: HashMap<String, McpServerConfig>,
    #[serde(default)]
    pub auto_mode: bool,
    /// Run the agent interactively on a TTY console (default false = headless).
    #[serde(default)]
    pub interactive: bool,
    #[serde(default)]
    pub permissions: Permissions,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<AgentType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_settings: Option<ClaudeSettings>,
}

/// Which home a new sandbox of a project gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HomeVolume {
    /// The project's home volume. When another sandbox writes to it, the user is asked.
    #[default]
    Auto,
    /// The same, or a copy of it when it is in use.
    Copy,
    /// None: its home ends with the sandbox.
    Off,
}

/// What a home volume belongs to, when that is not the project's folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomeOwner {
    /// What it is found by again: a folder, or a name of the caller's.
    pub id: String,
    /// What a new volume is named after.
    pub name: String,
    /// The sandbox gets another volume than the one that is found by `id`, which stays as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<OtherHome>,
}

/// A home that is not the one of its owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OtherHome {
    /// This shared volume, which exists.
    Volume(String),
    /// A new one that belongs to nobody. It is named after the owner.
    New,
}

/// Agent-enriched sandbox configuration.
///
/// Wraps the runtime's `SandboxConfig` with agent-specific fields.
/// The runtime config handles VM resources (cpus, memory, mounts, network),
/// while this struct adds agent orchestration fields (MCP, skills, permissions).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentSandboxConfig {
    /// VM-level sandbox configuration.
    pub sandbox: runtime_config::SandboxConfig,
    /// The file says `workspace.mode: isolated` itself: on Windows `nanosb apply`
    /// then keeps the project on the sandbox's own disk. Not said (the runtime
    /// config's default reads the same), it works in the project folder, as it
    /// always does on macOS and Linux.
    #[serde(default)]
    pub own_disk: bool,
    /// The whole path of the folder of the file it comes from: what the relative
    /// paths in that file start at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_dir: Option<std::path::PathBuf>,
    /// MCP server definitions.
    pub mcp_servers: HashMap<String, McpServerConfig>,
    /// Agent definition name from registry.
    pub agent: Option<String>,
    /// Skill names from registry.
    pub skills: Vec<String>,
    /// Resolved agent config bundle (populated after registry resolution).
    pub resolved_agent: Option<ResolvedAgentConfig>,
    /// Enable auto/headless mode.
    pub auto_mode: bool,
    /// Run the agent interactively on a TTY console (default false = headless).
    #[serde(default)]
    pub interactive: bool,
    /// Agent permission level.
    pub permissions: Permissions,
    /// Task prompt for headless mode.
    pub prompt: Option<String>,
    /// Agent type (determines CLI command and config format).
    pub agent_type: Option<AgentType>,
    /// Model identifier (e.g., "claude-sonnet-4-5-20250929").
    pub model: Option<String>,
    /// Claude-specific settings (theme, etc.) written to ~/.claude/settings.json.
    pub claude_settings: Option<ClaudeSettings>,
    /// Agent-native session id to resume (e.g. codex `resume <id>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_session_id: Option<String>,
    /// Inline agent-native config files. Keys are guest-relative to the guest
    /// home (e.g. `.omo/omo.jsonc`, `.claude/settings.json`); values are the
    /// raw file bodies, written verbatim into the sandbox state dir at deploy
    /// time. `agent_config` wins over any generated config at the same path.
    #[serde(default)]
    pub agent_config: HashMap<String, String>,
    /// The home of a new sandbox of a project.
    #[serde(default)]
    pub home_volume: HomeVolume,
    /// Whose home that is; `None`: that of the project's folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_owner: Option<HomeOwner>,
}

impl Default for AgentSandboxConfig {
    fn default() -> Self {
        Self {
            own_disk: false,
            config_dir: None,
            sandbox: runtime_config::SandboxConfig::default(),
            mcp_servers: HashMap::new(),
            agent: None,
            skills: Vec::new(),
            resolved_agent: None,
            auto_mode: false,
            interactive: false,
            permissions: Permissions::Default,
            prompt: None,
            agent_type: None,
            model: None,
            claude_settings: None,
            resume_session_id: None,
            agent_config: HashMap::new(),
            home_volume: HomeVolume::default(),
            home_owner: None,
        }
    }
}

impl AgentSandboxConfig {
    pub fn builder() -> AgentSandboxConfigBuilder {
        AgentSandboxConfigBuilder::default()
    }
}

/// Builder for `AgentSandboxConfig`.
#[derive(Default)]
pub struct AgentSandboxConfigBuilder {
    config: AgentSandboxConfig,
}

impl AgentSandboxConfigBuilder {
    pub fn image(mut self, image: impl Into<String>) -> Self {
        self.config.sandbox.image = image.into();
        self
    }
    pub fn cpus(mut self, cpus: u32) -> Self {
        self.config.sandbox.cpus = cpus;
        self
    }
    pub fn memory_mb(mut self, mb: u32) -> Self {
        self.config.sandbox.memory_mb = mb;
        self
    }
    pub fn timeout_secs(mut self, secs: u32) -> Self {
        self.config.sandbox.timeout_secs = secs;
        self
    }
    pub fn run_as_root(mut self, run_as_root: bool) -> Self {
        self.config.sandbox.run_as_root = run_as_root;
        self
    }
    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.config.sandbox.env.insert(key.into(), value.into());
        self
    }
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.config.sandbox.name = name.into();
        self
    }
    pub fn project(mut self, path: impl Into<std::path::PathBuf>, branch: Option<&str>) -> Self {
        self.config.sandbox.project = Some(runtime_config::ProjectConfig {
            path: path.into(),
            branch: branch.map(String::from),
            mount_point: String::new(),
            auto_sync: false,
        });
        self.config.sandbox.place_project();
        self
    }
    pub fn agent_type(mut self, at: AgentType) -> Self {
        self.config.agent_type = Some(at);
        self
    }
    pub fn interactive(mut self, interactive: bool) -> Self {
        self.config.interactive = interactive;
        self
    }
    pub fn model(mut self, model: impl Into<String>) -> Self {
        self.config.model = Some(model.into());
        self
    }
    pub fn agent_config(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.config.agent_config.insert(key.into(), value.into());
        self
    }
    pub fn build(self) -> AgentSandboxConfig {
        self.config
    }
}

pub use runtime_config::{normalize_image, DEFAULT_AGENTS_REGISTRY};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_config_deserializes_without_interactive_field() {
        // Sessions saved before the `interactive` field existed must still load.
        let json = r#"{
            "sandbox": {"name": "s", "image": "alpine"},
            "mcp_servers": {},
            "agent": null,
            "skills": [],
            "resolved_agent": null,
            "auto_mode": false,
            "permissions": "default",
            "prompt": null,
            "agent_type": null,
            "model": null,
            "claude_settings": null
        }"#;
        let cfg: AgentSandboxConfig = serde_json::from_str(json).expect("old session must load");
        assert!(
            !cfg.interactive,
            "missing interactive must default to false"
        );
    }

    #[test]
    fn agent_config_deserializes_without_resume_session_id() {
        // Sessions saved before the `resume_session_id` field existed must still load.
        let json = r#"{
            "sandbox": {"name": "s", "image": "alpine"},
            "mcp_servers": {},
            "agent": null,
            "skills": [],
            "resolved_agent": null,
            "auto_mode": false,
            "permissions": "default",
            "prompt": null,
            "agent_type": null,
            "model": null,
            "claude_settings": null
        }"#;
        let cfg: AgentSandboxConfig = serde_json::from_str(json).expect("old session must load");
        assert!(
            cfg.resume_session_id.is_none(),
            "missing resume_session_id must default to None"
        );
    }

    #[test]
    fn oh_my_agents_serialize_to_kebab_case_names() {
        assert_eq!(
            serde_json::to_string(&AgentType::OhMyOpenAgent).unwrap(),
            "\"oh-my-openagent\""
        );
        assert_eq!(
            serde_json::to_string(&AgentType::OhMyCodex).unwrap(),
            "\"oh-my-codex\""
        );
        assert_eq!(
            serde_json::to_string(&AgentType::OhMyClaude).unwrap(),
            "\"oh-my-claude\""
        );
    }

    #[test]
    fn oh_my_agents_deserialize_round_trip() {
        for (name, variant) in [
            ("oh-my-openagent", AgentType::OhMyOpenAgent),
            ("oh-my-codex", AgentType::OhMyCodex),
            ("oh-my-claude", AgentType::OhMyClaude),
        ] {
            let parsed: AgentType = serde_json::from_str(&format!("\"{}\"", name)).unwrap();
            assert_eq!(parsed, variant);
            assert_eq!(
                serde_json::to_string(&parsed).unwrap(),
                format!("\"{}\"", name)
            );
        }
    }

    #[test]
    fn oh_my_agents_parse_from_aliases_and_canonical_names() {
        assert_eq!(
            "omo".parse::<AgentType>().unwrap(),
            AgentType::OhMyOpenAgent
        );
        assert_eq!("omx".parse::<AgentType>().unwrap(), AgentType::OhMyCodex);
        assert_eq!("omc".parse::<AgentType>().unwrap(), AgentType::OhMyClaude);
        assert_eq!(
            "oh-my-openagent".parse::<AgentType>().unwrap(),
            AgentType::OhMyOpenAgent
        );
        assert_eq!(
            "oh-my-codex".parse::<AgentType>().unwrap(),
            AgentType::OhMyCodex
        );
        assert_eq!(
            "oh-my-claude".parse::<AgentType>().unwrap(),
            AgentType::OhMyClaude
        );
    }

    #[test]
    fn existing_agents_still_serialize_to_lowercase() {
        assert_eq!(
            serde_json::to_string(&AgentType::Opencode).unwrap(),
            "\"opencode\""
        );
        assert_eq!(
            serde_json::to_string(&AgentType::Claude).unwrap(),
            "\"claude\""
        );
        assert_eq!(
            serde_json::to_string(&AgentType::Codex).unwrap(),
            "\"codex\""
        );
        assert_eq!(
            serde_json::to_string(&AgentType::Goose).unwrap(),
            "\"goose\""
        );
        assert_eq!(
            serde_json::to_string(&AgentType::Cursor).unwrap(),
            "\"cursor\""
        );
        assert_eq!(
            serde_json::to_string(&AgentType::Aider).unwrap(),
            "\"aider\""
        );
        assert_eq!(
            serde_json::to_string(&AgentType::Gemini).unwrap(),
            "\"gemini\""
        );
        assert_eq!(
            serde_json::to_string(&AgentType::Crush).unwrap(),
            "\"crush\""
        );
    }
}
