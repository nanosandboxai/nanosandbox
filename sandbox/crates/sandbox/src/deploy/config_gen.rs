//! MCP config generation — ported from the legacy in-VM Go gateway (mcp/config_gen.go).
//!
//! Generates per-agent MCP server configuration files that are mounted
//! read-only into the guest VM. Each agent type uses a different config format:
//!
//! | Agent    | Format | Path                             |
//! |----------|--------|----------------------------------|
//! | Claude   | JSON   | ~/.claude/.claude.json           |
//! | Codex    | TOML   | ~/.codex/config.toml             |
//! | Goose    | YAML   | ~/.config/goose/config.yaml      |
//! | Cursor   | JSON   | ~/.cursor/mcp.json               |
//! | OpenCode | JSON   | ~/.config/opencode/opencode.json |
//! | Gemini   | JSON   | ~/.gemini/settings.json          |
//! | Crush    | JSON   | ~/.config/crush/crush.json       |
//! | Aider    | —      | (no native MCP support)          |
//!
//! Remote servers (`type: http` / `sse`) are written in each agent's own
//! remote shape. Codex and Goose have no SSE transport, so an `sse` server is
//! left out for them with a warning.

use crate::config::{AgentType, McpServerConfig, McpTransport};
use std::collections::HashMap;
use tracing::warn;

/// Format identifier for MCP config generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpConfigFormat {
    Claude,
    Codex,
    Goose,
    Cursor,
    Opencode,
    Aider,
    Gemini,
    Crush,
    OhMyOpenAgent,
    OhMyCodex,
    OhMyClaude,
}

impl From<AgentType> for McpConfigFormat {
    fn from(at: AgentType) -> Self {
        match at {
            AgentType::Claude => McpConfigFormat::Claude,
            AgentType::Codex => McpConfigFormat::Codex,
            AgentType::Goose => McpConfigFormat::Goose,
            AgentType::Cursor => McpConfigFormat::Cursor,
            AgentType::Opencode => McpConfigFormat::Opencode,
            AgentType::Aider => McpConfigFormat::Aider,
            AgentType::Gemini => McpConfigFormat::Gemini,
            AgentType::Crush => McpConfigFormat::Crush,
            AgentType::OhMyOpenAgent => McpConfigFormat::OhMyOpenAgent,
            AgentType::OhMyCodex => McpConfigFormat::OhMyCodex,
            AgentType::OhMyClaude => McpConfigFormat::OhMyClaude,
        }
    }
}

impl McpConfigFormat {
    /// Whether this agent reads MCP servers at all.
    pub fn has_mcp(self) -> bool {
        !matches!(
            self,
            McpConfigFormat::Aider
                | McpConfigFormat::OhMyOpenAgent
                | McpConfigFormat::OhMyCodex
                | McpConfigFormat::OhMyClaude
        )
    }

    /// Whether this agent can reach a server over `transport`.
    pub fn supports(self, transport: McpTransport) -> bool {
        match transport {
            McpTransport::Stdio => true,
            McpTransport::Http => self.has_mcp(),
            // Codex has only stdio and Streamable HTTP; Goose removed SSE;
            // OpenCode's `remote` is Streamable HTTP only.
            McpTransport::Sse => matches!(
                self,
                McpConfigFormat::Claude
                    | McpConfigFormat::Cursor
                    | McpConfigFormat::Gemini
                    | McpConfigFormat::Crush
            ),
        }
    }
}

/// A config file to be written to the host-side config directory.
#[derive(Debug, Clone)]
pub struct ConfigFile {
    /// Relative path under the config directory (e.g. "claude/settings.json").
    pub relative_path: String,
    /// File contents as bytes.
    pub content: Vec<u8>,
}

/// MCP config generator.
pub struct ConfigGenerator;

/// The folders the agents' trust entries name: the guest home and, when
/// the workspace is elsewhere, the workspace (in that order, once each).
fn trusted_paths(workspace: &str) -> Vec<&str> {
    let workspace = workspace.trim_end_matches('/');
    if workspace.is_empty() || workspace == super::GUEST_HOME {
        vec![super::GUEST_HOME]
    } else {
        vec![super::GUEST_HOME, workspace]
    }
}

/// A path as the inside of a TOML basic-string key (`"` and `\` escaped).
fn toml_key(path: &str) -> String {
    path.replace('\\', "\\\\").replace('"', "\\\"")
}

impl ConfigGenerator {
    /// Generate all MCP config files for a given agent type.
    ///
    /// `servers` is the map of MCP server name → config. Servers with
    /// `enabled: false` are left out for every agent.
    /// Returns a list of config files to write. The workspace-trust entries
    /// name the guest home only ([`Self::generate_all_for`] adds the project
    /// folder when it is mounted elsewhere).
    pub fn generate_all(
        servers: &HashMap<String, McpServerConfig>,
        agent_type: &AgentType,
    ) -> Vec<ConfigFile> {
        Self::generate_all_for(servers, agent_type, super::GUEST_HOME)
    }

    /// [`Self::generate_all`] for a sandbox whose workspace (the agent's
    /// folder) is `workspace`: the Claude and Codex trust entries name it
    /// too, so their "do you trust this folder?" prompt is skipped there.
    /// Claude never keeps trust for the home folder itself, so a project
    /// mounted in its own folder (`/home/developer/<project>`) is what makes
    /// the saved trust count.
    pub fn generate_all_for(
        servers: &HashMap<String, McpServerConfig>,
        agent_type: &AgentType,
        workspace: &str,
    ) -> Vec<ConfigFile> {
        let format = McpConfigFormat::from(*agent_type);
        let enabled: HashMap<String, McpServerConfig> = servers
            .iter()
            .filter(|(_, srv)| srv.enabled)
            .filter(|(name, srv)| {
                let ok = format.supports(srv.transport);
                if !ok && format.has_mcp() {
                    warn!(
                        server = name.as_str(),
                        agent = ?agent_type,
                        transport = srv.transport.as_str(),
                        "MCP server left out: this agent does not support the transport"
                    );
                }
                ok
            })
            .map(|(name, srv)| (name.clone(), srv.clone()))
            .collect();
        let servers = &enabled;
        let mut files = Vec::new();

        match format {
            McpConfigFormat::Claude => {
                files.push(ConfigFile {
                    relative_path: "claude/.claude.json".to_string(),
                    content: Self::claude_config_json(servers, workspace).into_bytes(),
                });
            }
            McpConfigFormat::Codex => {
                files.push(ConfigFile {
                    relative_path: "codex/config.toml".to_string(),
                    content: Self::codex_config_toml(servers, workspace).into_bytes(),
                });
            }
            McpConfigFormat::Goose => {
                if let Some(content) = Self::generate_goose(servers) {
                    files.push(ConfigFile {
                        relative_path: "goose/config.yaml".to_string(),
                        content,
                    });
                }
            }
            McpConfigFormat::Cursor => {
                if let Some(content) = Self::generate_cursor(servers) {
                    files.push(ConfigFile {
                        relative_path: "cursor/mcp.json".to_string(),
                        content,
                    });
                }
            }
            McpConfigFormat::Opencode => {
                if let Some(content) = Self::generate_opencode(servers) {
                    files.push(ConfigFile {
                        relative_path: "opencode/opencode.json".to_string(),
                        content,
                    });
                }
            }
            McpConfigFormat::Aider => {
                // Aider has no native MCP client support, so no MCP config file
                // is written for it. It still receives skills via CONVENTIONS.md
                // (see skills_gen), but mounting mcp_servers there would be ignored.
            }
            McpConfigFormat::Gemini => {
                if let Some(content) = Self::generate_gemini(servers) {
                    files.push(ConfigFile {
                        relative_path: "gemini/settings.json".to_string(),
                        content,
                    });
                }
            }
            McpConfigFormat::Crush => {
                if let Some(content) = Self::generate_crush(servers) {
                    files.push(ConfigFile {
                        relative_path: "crush/crush.json".to_string(),
                        content,
                    });
                }
            }
            McpConfigFormat::OhMyOpenAgent
            | McpConfigFormat::OhMyCodex
            | McpConfigFormat::OhMyClaude => {
                // No native MCP config is delivered for this agent in MVP; MCP
                // handling is deferred.
            }
        }

        files
    }

    /// Build the stdio entry for one MCP server.
    ///
    /// `with_type` adds `"type": "stdio"` — Cursor and Crush require it; Claude
    /// and Gemini infer stdio and accept the entry without it.
    fn stdio_entry(srv: &McpServerConfig, with_type: bool) -> serde_json::Value {
        let mut entry = serde_json::Map::new();
        if with_type {
            entry.insert(
                "type".to_string(),
                serde_json::Value::String("stdio".to_string()),
            );
        }
        entry.insert(
            "command".to_string(),
            serde_json::Value::String(srv.command.clone()),
        );
        entry.insert(
            "args".to_string(),
            serde_json::Value::Array(
                srv.args
                    .iter()
                    .map(|a| serde_json::Value::String(a.clone()))
                    .collect(),
            ),
        );
        let env_map: serde_json::Map<String, _> = srv
            .env
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
            .collect();
        if !env_map.is_empty() {
            entry.insert("env".to_string(), serde_json::Value::Object(env_map));
        }
        serde_json::Value::Object(entry)
    }

    /// Build the remote entry for one MCP server: `url`, `headers`, and
    /// `"type": "http" | "sse"` when `with_type` (Claude, Gemini and Crush need
    /// it; Cursor negotiates the transport from the URL).
    fn remote_entry(srv: &McpServerConfig, with_type: bool) -> serde_json::Value {
        let mut entry = serde_json::Map::new();
        if with_type {
            entry.insert(
                "type".to_string(),
                serde_json::Value::String(srv.transport.as_str().to_string()),
            );
        }
        entry.insert(
            "url".to_string(),
            serde_json::Value::String(srv.url.clone().unwrap_or_default()),
        );
        let headers = Self::non_empty_map(&srv.headers);
        if !headers.is_empty() {
            entry.insert("headers".to_string(), serde_json::Value::Object(headers));
        }
        serde_json::Value::Object(entry)
    }

    /// The entries of `map` with a value, as a JSON object.
    fn non_empty_map(map: &HashMap<String, String>) -> serde_json::Map<String, serde_json::Value> {
        map.iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
            .collect()
    }

    /// Build a sorted `mcpServers`/`mcp` object for a set of servers.
    ///
    /// `with_type` adds `"type": "stdio"` to local entries; `remote_type` adds
    /// `"type": "http" | "sse"` to remote ones.
    fn server_map(
        servers: &HashMap<String, McpServerConfig>,
        with_type: bool,
        remote_type: bool,
    ) -> serde_json::Map<String, serde_json::Value> {
        let mut entries = serde_json::Map::new();
        let mut names: Vec<&String> = servers.keys().collect();
        names.sort();
        for name in names {
            let srv = &servers[name];
            warn_inline_secrets(name, &srv.env);
            warn_inline_secrets(name, &srv.headers);
            let entry = if srv.transport.is_remote() {
                Self::remote_entry(srv, remote_type)
            } else {
                Self::stdio_entry(srv, with_type)
            };
            entries.insert(name.clone(), entry);
        }
        entries
    }

    /// Claude Code user config written to `$CLAUDE_CONFIG_DIR/.claude.json`
    /// (`~/.claude/.claude.json`). Claude reads user-scope MCP servers from the
    /// top-level `mcpServers` key here — `mcpServers` inside `settings.json` is
    /// silently ignored. Also carries the workspace-trust entry so the
    /// "do you trust the files in this folder?" prompt is skipped.
    fn claude_config_json(servers: &HashMap<String, McpServerConfig>, workspace: &str) -> String {
        let mut doc = serde_json::Map::new();
        if !servers.is_empty() {
            doc.insert(
                "mcpServers".to_string(),
                serde_json::Value::Object(Self::server_map(servers, false, true)),
            );
        }
        let mut projects = serde_json::Map::new();
        for path in trusted_paths(workspace) {
            projects.insert(
                path.to_string(),
                serde_json::json!({ "hasTrustDialogAccepted": true }),
            );
        }
        doc.insert("projects".to_string(), serde_json::Value::Object(projects));
        serde_json::to_string_pretty(&serde_json::Value::Object(doc))
            .unwrap_or_else(|_| "{}".to_string())
    }

    /// Codex `~/.codex/config.toml`. Codex reads `[mcp_servers.<name>]` from this
    /// same file (there is no separate `mcp_servers.toml`), so the MCP sections
    /// and the workspace-trust section are emitted together.
    fn codex_config_toml(servers: &HashMap<String, McpServerConfig>, workspace: &str) -> String {
        let mut output = String::new();
        for (i, path) in trusted_paths(workspace).into_iter().enumerate() {
            if i > 0 {
                output.push('\n');
            }
            output.push_str(&format!(
                "[projects.\"{}\"]\ntrust_level = \"trusted\"\n",
                toml_key(path)
            ));
        }

        let mut names: Vec<&String> = servers.keys().collect();
        names.sort();

        for name in names {
            let srv = &servers[name];
            warn_inline_secrets(name, &srv.env);
            warn_inline_secrets(name, &srv.headers);
            output.push('\n');
            output.push_str(&format!("[mcp_servers.{}]\n", name));
            if srv.transport.is_remote() {
                // Streamable HTTP; Codex rejects args/env next to a url.
                output.push_str(&format!(
                    "url = {:?}\n",
                    srv.url.as_deref().unwrap_or_default()
                ));
                output.push_str(&Self::toml_inline_table("http_headers", &srv.headers));
                continue;
            }
            output.push_str(&format!("command = {:?}\n", srv.command));

            output.push_str("args = [");
            for (j, arg) in srv.args.iter().enumerate() {
                if j > 0 {
                    output.push_str(", ");
                }
                output.push_str(&format!("{:?}", arg));
            }
            output.push_str("]\n");

            output.push_str(&Self::toml_inline_table("env", &srv.env));
        }

        output
    }

    /// `key = { "K" = "V", ... }` for the non-empty values of `map`, sorted, or
    /// nothing when there are none.
    fn toml_inline_table(key: &str, map: &HashMap<String, String>) -> String {
        let mut keys: Vec<&String> = map
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, _)| k)
            .collect();
        if keys.is_empty() {
            return String::new();
        }
        keys.sort();
        let items: Vec<String> = keys
            .iter()
            .map(|k| format!("{:?} = {:?}", k, map[*k]))
            .collect();
        format!("{} = {{ {} }}\n", key, items.join(", "))
    }

    /// Generate Goose MCP config (YAML-like key-value format).
    ///
    /// Format:
    /// ```yaml
    /// GOOSE_TELEMETRY_ENABLED: false
    ///
    /// extensions:
    ///   github:
    ///     name: github
    ///     cmd: npx
    ///     args:
    ///       - "-y"
    ///       - "@modelcontextprotocol/server-github"
    ///     envs:
    ///       GITHUB_TOKEN: "..."
    ///     type: stdio
    ///     enabled: true
    ///     timeout: 300
    ///   linear:
    ///     name: linear
    ///     type: streamable_http
    ///     uri: "https://mcp.linear.app/mcp"
    ///     headers:
    ///       Authorization: "Bearer ..."
    ///     enabled: true
    ///     timeout: 300
    /// ```
    fn generate_goose(servers: &HashMap<String, McpServerConfig>) -> Option<Vec<u8>> {
        // Always write Goose's config, even with no MCP servers. The
        // `GOOSE_TELEMETRY_ENABLED: false` line is what suppresses Goose's
        // first-run "Would you like to send anonymous data?" prompt. If that
        // prompt is shown, accepting it makes Goose restart its session, and
        // the TUI then sees the agent's PTY exit and tears down the sandbox.
        let mut output = String::new();
        output.push_str("GOOSE_TELEMETRY_ENABLED: false\n\n");

        if servers.is_empty() {
            return Some(output.into_bytes());
        }

        output.push_str("extensions:\n");

        let mut names: Vec<&String> = servers.keys().collect();
        names.sort();

        for name in names {
            let srv = &servers[name];
            output.push_str(&format!("  {}:\n", name));
            output.push_str(&format!("    name: {}\n", name));
            if srv.transport.is_remote() {
                warn_inline_secrets(name, &srv.headers);
                output.push_str("    type: streamable_http\n");
                output.push_str(&format!(
                    "    uri: {:?}\n",
                    srv.url.as_deref().unwrap_or_default()
                ));
                output.push_str(&Self::yaml_map("headers", &srv.headers));
                output.push_str("    enabled: true\n");
                output.push_str("    timeout: 300\n");
                continue;
            }
            output.push_str(&format!("    cmd: {}\n", srv.command));

            if !srv.args.is_empty() {
                output.push_str("    args:\n");
                for arg in &srv.args {
                    output.push_str(&format!("      - {:?}\n", arg));
                }
            }

            warn_inline_secrets(name, &srv.env);
            output.push_str(&Self::yaml_map("envs", &srv.env));

            output.push_str("    type: stdio\n");
            output.push_str("    enabled: true\n");
            output.push_str("    timeout: 300\n");
        }

        Some(output.into_bytes())
    }

    /// A Goose extension sub-map (`    key:` then `      K: "V"` lines) for the
    /// non-empty values of `map`, sorted, or nothing when there are none.
    fn yaml_map(key: &str, map: &HashMap<String, String>) -> String {
        let mut keys: Vec<&String> = map
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, _)| k)
            .collect();
        if keys.is_empty() {
            return String::new();
        }
        keys.sort();
        let mut out = format!("    {}:\n", key);
        for k in keys {
            out.push_str(&format!("      {}: {:?}\n", k, map[k]));
        }
        out
    }

    /// Cursor `~/.cursor/mcp.json` — `mcpServers`; local entries carry an explicit
    /// `type: stdio`, remote ones only `url`/`headers` (Cursor negotiates the
    /// transport).
    fn generate_cursor(servers: &HashMap<String, McpServerConfig>) -> Option<Vec<u8>> {
        if servers.is_empty() {
            return None;
        }
        let doc = serde_json::json!({
            "mcpServers": serde_json::Value::Object(Self::server_map(servers, true, false))
        });
        serde_json::to_string_pretty(&doc)
            .ok()
            .map(String::into_bytes)
    }

    /// Generate OpenCode MCP config (JSON, `mcp` key in opencode.json).
    ///
    /// Format:
    /// ```json
    /// {
    ///   "mcp": {
    ///     "github": {
    ///       "type": "local",
    ///       "command": ["npx", "-y", "@modelcontextprotocol/server-github"],
    ///       "enabled": true,
    ///       "environment": { "GITHUB_TOKEN": "..." }
    ///     },
    ///     "linear": {
    ///       "type": "remote",
    ///       "url": "https://mcp.linear.app/mcp",
    ///       "enabled": true,
    ///       "headers": { "Authorization": "Bearer ..." }
    ///     }
    ///   }
    /// }
    /// ```
    ///
    /// This is the `mcp.<name>` layout with `enabled`; disabled servers are
    /// already left out, so every entry is `enabled: true`.
    fn generate_opencode(servers: &HashMap<String, McpServerConfig>) -> Option<Vec<u8>> {
        if servers.is_empty() {
            return None;
        }

        let mut entries = serde_json::Map::new();
        let mut names: Vec<&String> = servers.keys().collect();
        names.sort();

        for name in names {
            let srv = &servers[name];
            let mut entry = serde_json::Map::new();
            if srv.transport.is_remote() {
                warn_inline_secrets(name, &srv.headers);
                entry.insert(
                    "type".to_string(),
                    serde_json::Value::String("remote".to_string()),
                );
                entry.insert(
                    "url".to_string(),
                    serde_json::Value::String(srv.url.clone().unwrap_or_default()),
                );
                entry.insert("enabled".to_string(), serde_json::Value::Bool(true));
                let headers = Self::non_empty_map(&srv.headers);
                if !headers.is_empty() {
                    entry.insert("headers".to_string(), serde_json::Value::Object(headers));
                }
                entries.insert(name.clone(), serde_json::Value::Object(entry));
                continue;
            }
            entry.insert(
                "type".to_string(),
                serde_json::Value::String("local".to_string()),
            );
            entry.insert(
                "command".to_string(),
                serde_json::Value::Array(
                    std::iter::once(srv.command.clone())
                        .chain(srv.args.iter().cloned())
                        .map(serde_json::Value::String)
                        .collect(),
                ),
            );
            entry.insert("enabled".to_string(), serde_json::Value::Bool(true));
            if !srv.env.is_empty() {
                warn_inline_secrets(name, &srv.env);
                let env_map: serde_json::Map<String, _> = srv
                    .env
                    .iter()
                    .filter(|(_, v)| !v.is_empty())
                    .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
                    .collect();
                if !env_map.is_empty() {
                    entry.insert(
                        "environment".to_string(),
                        serde_json::Value::Object(env_map),
                    );
                }
            }
            entries.insert(name.clone(), serde_json::Value::Object(entry));
        }

        let wrapper = serde_json::json!({ "mcp": serde_json::Value::Object(entries) });
        let content = serde_json::to_string_pretty(&wrapper).ok()?;
        Some(content.into_bytes())
    }

    /// Gemini CLI `~/.gemini/settings.json` — `mcpServers` (stdio inferred).
    fn generate_gemini(servers: &HashMap<String, McpServerConfig>) -> Option<Vec<u8>> {
        if servers.is_empty() {
            return None;
        }
        let doc = serde_json::json!({
            "mcpServers": serde_json::Value::Object(Self::server_map(servers, false, true))
        });
        serde_json::to_string_pretty(&doc)
            .ok()
            .map(String::into_bytes)
    }

    /// Crush `~/.config/crush/crush.json` — top-level `mcp` key (not
    /// `mcpServers`), each entry with explicit `type: stdio`.
    fn generate_crush(servers: &HashMap<String, McpServerConfig>) -> Option<Vec<u8>> {
        if servers.is_empty() {
            return None;
        }
        let doc = serde_json::json!({
            "mcp": serde_json::Value::Object(Self::server_map(servers, true, true))
        });
        serde_json::to_string_pretty(&doc)
            .ok()
            .map(String::into_bytes)
    }
}

fn looks_like_secret(value: &str) -> bool {
    if value.starts_with('$') {
        return false;
    }
    const PREFIXES: &[&str] = &[
        "AKIA",
        "gho_",
        "ghp_",
        "github_pat_",
        "sk-",
        "sk_",
        "xoxb-",
        "xoxp-",
    ];
    if PREFIXES.iter().any(|p| value.starts_with(p)) {
        return true;
    }
    value.len() > 20 && !value.contains(char::is_whitespace)
}

fn warn_inline_secrets(server_name: &str, env: &HashMap<String, String>) {
    for (key, value) in env {
        if looks_like_secret(value) {
            let hint = if value.len() > 8 {
                format!("{}...{}", &value[..4], &value[value.len() - 4..])
            } else {
                "(short)".to_string()
            };
            warn!(
                server = server_name,
                env_key = key,
                value_hint = %hint,
                "MCP server env contains inline secret — will be written to guest-visible config file"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_servers() -> HashMap<String, McpServerConfig> {
        let mut m = HashMap::new();
        m.insert(
            "github".to_string(),
            McpServerConfig {
                command: "npx".to_string(),
                args: vec![
                    "-y".to_string(),
                    "@modelcontextprotocol/server-github".to_string(),
                ],
                env: [("GITHUB_TOKEN".to_string(), "test-token".to_string())].into(),
                enabled: true,
                ..Default::default()
            },
        );
        m.insert(
            "filesystem".to_string(),
            McpServerConfig {
                command: "npx".to_string(),
                args: vec![
                    "-y".to_string(),
                    "@modelcontextprotocol/server-filesystem".to_string(),
                ],
                env: HashMap::new(),
                enabled: true,
                ..Default::default()
            },
        );
        m
    }

    #[test]
    fn a_workspace_in_its_own_folder_is_trusted_too() {
        let servers = HashMap::new();
        let claude = ConfigGenerator::generate_all_for(
            &servers,
            &AgentType::Claude,
            "/home/developer/my-app",
        );
        let v: serde_json::Value = serde_json::from_slice(&claude[0].content).unwrap();
        let projects = v["projects"].as_object().unwrap();
        assert_eq!(
            projects.keys().collect::<Vec<_>>(),
            vec!["/home/developer", "/home/developer/my-app"]
        );
        assert_eq!(
            projects["/home/developer/my-app"]["hasTrustDialogAccepted"],
            true
        );
        let codex = ConfigGenerator::generate_all_for(
            &servers,
            &AgentType::Codex,
            "/home/developer/my-app/",
        );
        let toml_text = String::from_utf8(codex[0].content.clone()).unwrap();
        let parsed: toml::Value = toml::from_str(&toml_text).unwrap();
        assert_eq!(
            parsed["projects"]["/home/developer/my-app"]["trust_level"].as_str(),
            Some("trusted")
        );
        assert_eq!(
            parsed["projects"]["/home/developer"]["trust_level"].as_str(),
            Some("trusted")
        );
        // The default (the home folder) names it once, as before.
        let home = ConfigGenerator::generate_all(&servers, &AgentType::Codex);
        assert_eq!(
            String::from_utf8(home[0].content.clone())
                .unwrap()
                .matches("[projects.")
                .count(),
            1
        );
        // A quote in a folder name stays one TOML key.
        let odd =
            ConfigGenerator::generate_all_for(&servers, &AgentType::Codex, "/home/developer/a\"b");
        let parsed: toml::Value =
            toml::from_str(&String::from_utf8(odd[0].content.clone()).unwrap()).unwrap();
        assert!(parsed["projects"].get("/home/developer/a\"b").is_some());
    }

    #[test]
    fn test_generate_claude() {
        let servers = sample_servers();
        let files = ConfigGenerator::generate_all(&servers, &AgentType::Claude);
        assert_eq!(files.len(), 1);

        // MCP servers and workspace trust both live in ~/.claude/.claude.json;
        // Claude silently ignores mcpServers placed in settings.json.
        let cfg = files
            .iter()
            .find(|f| f.relative_path == "claude/.claude.json")
            .expect("claude config");
        let content = String::from_utf8(cfg.content.clone()).unwrap();
        assert!(content.contains("mcpServers"));
        assert!(content.contains("github"));
        assert!(content.contains("npx"));
        assert!(content.contains("GITHUB_TOKEN"));
        assert!(content.contains("filesystem"));
        assert!(content.contains("hasTrustDialogAccepted"));
        assert!(content.contains("/home/developer"));
    }

    #[test]
    fn test_generate_codex() {
        let servers = sample_servers();
        let files = ConfigGenerator::generate_all(&servers, &AgentType::Codex);
        assert_eq!(files.len(), 1);

        // Codex reads [mcp_servers.*] from config.toml, alongside the trust table.
        let cfg = files
            .iter()
            .find(|f| f.relative_path == "codex/config.toml")
            .expect("codex config");
        let content = String::from_utf8(cfg.content.clone()).unwrap();
        assert!(content.contains("[mcp_servers.github]"));
        assert!(content.contains("command = \"npx\""));
        assert!(content.contains("trust_level = \"trusted\""));
        assert!(content.contains("/home/developer"));
    }

    #[test]
    fn test_generate_goose() {
        let servers = sample_servers();
        let files = ConfigGenerator::generate_all(&servers, &AgentType::Goose);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].relative_path, "goose/config.yaml");

        let content = String::from_utf8(files[0].content.clone()).unwrap();
        assert!(content.contains("GOOSE_TELEMETRY_ENABLED: false"));
        assert!(content.contains("extensions:"));
        assert!(content.contains("cmd: npx"));
        assert!(content.contains("type: stdio"));
        assert!(content.contains("enabled: true"));
        assert!(content.contains("timeout: 300"));
    }

    #[test]
    fn test_generate_cursor() {
        let servers = sample_servers();
        let files = ConfigGenerator::generate_all(&servers, &AgentType::Cursor);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].relative_path, "cursor/mcp.json");

        let content = String::from_utf8(files[0].content.clone()).unwrap();
        assert!(content.contains("mcpServers"));
        assert!(content.contains("\"type\": \"stdio\""));
    }

    #[test]
    fn test_generate_opencode() {
        let servers = sample_servers();
        let files = ConfigGenerator::generate_all(&servers, &AgentType::Opencode);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].relative_path, "opencode/opencode.json");

        let content = String::from_utf8(files[0].content.clone()).unwrap();
        assert!(content.contains("\"mcp\""));
        assert!(content.contains("\"type\": \"local\""));
        assert!(content.contains("\"enabled\": true"));
        assert!(content.contains("github"));
        assert!(content.contains("npx"));
        assert!(content.contains("GITHUB_TOKEN"));
    }

    #[test]
    fn test_generate_aider_has_no_mcp() {
        // Aider has no native MCP client, so it must not get an MCP config file.
        let servers = sample_servers();
        let files = ConfigGenerator::generate_all(&servers, &AgentType::Aider);
        assert!(files.is_empty(), "aider must not get an MCP config file");
    }

    #[test]
    fn test_generate_oh_my_agents_has_no_mcp() {
        // Oh My agents defer MCP handling in MVP, so no MCP config file is written.
        let servers = sample_servers();
        for agent_type in [
            AgentType::OhMyOpenAgent,
            AgentType::OhMyCodex,
            AgentType::OhMyClaude,
        ] {
            let files = ConfigGenerator::generate_all(&servers, &agent_type);
            assert!(
                files.is_empty(),
                "{:?} must not get an MCP config file in MVP",
                agent_type
            );
        }
    }

    #[test]
    fn test_generate_gemini() {
        let servers = sample_servers();
        let files = ConfigGenerator::generate_all(&servers, &AgentType::Gemini);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].relative_path, "gemini/settings.json");

        let content = String::from_utf8(files[0].content.clone()).unwrap();
        assert!(content.contains("mcpServers"));
        assert!(content.contains("github"));
    }

    #[test]
    fn test_generate_crush() {
        let servers = sample_servers();
        let files = ConfigGenerator::generate_all(&servers, &AgentType::Crush);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].relative_path, "crush/crush.json");

        // Crush uses a top-level `mcp` key with explicit `type: stdio`.
        let content = String::from_utf8(files[0].content.clone()).unwrap();
        assert!(content.contains("\"mcp\""));
        assert!(!content.contains("mcpServers"));
        assert!(content.contains("\"type\": \"stdio\""));
        assert!(content.contains("github"));
    }

    fn remote(transport: McpTransport) -> McpServerConfig {
        McpServerConfig {
            transport,
            url: Some("https://mcp.example.com/mcp".to_string()),
            headers: [("Authorization".to_string(), "Bearer tok".to_string())].into(),
            ..Default::default()
        }
    }

    fn one(name: &str, srv: McpServerConfig) -> HashMap<String, McpServerConfig> {
        [(name.to_string(), srv)].into()
    }

    fn json_of(agent: AgentType, servers: &HashMap<String, McpServerConfig>) -> serde_json::Value {
        let files = ConfigGenerator::generate_all(servers, &agent);
        serde_json::from_slice(&files[0].content).unwrap()
    }

    #[test]
    fn test_remote_http_json_agents() {
        let servers = one("linear", remote(McpTransport::Http));
        let want_headers = serde_json::json!({ "Authorization": "Bearer tok" });
        for (agent, key, with_type) in [
            (AgentType::Claude, "mcpServers", true),
            (AgentType::Gemini, "mcpServers", true),
            (AgentType::Crush, "mcp", true),
            (AgentType::Cursor, "mcpServers", false),
        ] {
            let doc = json_of(agent, &servers);
            let entry = &doc[key]["linear"];
            assert_eq!(entry["url"], "https://mcp.example.com/mcp", "{agent:?}");
            assert_eq!(entry["headers"], want_headers, "{agent:?}");
            assert!(entry.get("command").is_none(), "{agent:?}");
            if with_type {
                assert_eq!(entry["type"], "http", "{agent:?}");
            } else {
                assert!(entry.get("type").is_none(), "{agent:?}");
            }
        }
    }

    #[test]
    fn test_remote_sse_where_supported() {
        let servers = one("legacy", remote(McpTransport::Sse));
        for (agent, key) in [
            (AgentType::Claude, "mcpServers"),
            (AgentType::Gemini, "mcpServers"),
            (AgentType::Crush, "mcp"),
        ] {
            assert_eq!(json_of(agent, &servers)[key]["legacy"]["type"], "sse");
        }
        assert_eq!(
            json_of(AgentType::Cursor, &servers)["mcpServers"]["legacy"]["url"],
            "https://mcp.example.com/mcp"
        );
        // Codex, Goose and OpenCode have no SSE transport: the server is left out.
        let codex = ConfigGenerator::generate_all(&servers, &AgentType::Codex);
        assert!(!String::from_utf8_lossy(&codex[0].content).contains("legacy"));
        let goose = ConfigGenerator::generate_all(&servers, &AgentType::Goose);
        assert!(!String::from_utf8_lossy(&goose[0].content).contains("legacy"));
        assert!(ConfigGenerator::generate_all(&servers, &AgentType::Opencode).is_empty());
    }

    #[test]
    fn test_remote_http_codex() {
        let servers = one("linear", remote(McpTransport::Http));
        let files = ConfigGenerator::generate_all(&servers, &AgentType::Codex);
        let content = String::from_utf8(files[0].content.clone()).unwrap();
        assert!(content.contains(
            "[mcp_servers.linear]\nurl = \"https://mcp.example.com/mcp\"\nhttp_headers = { \"Authorization\" = \"Bearer tok\" }\n"
        ), "{content}");
        assert!(!content.contains("command ="), "{content}");
        assert!(!content.contains("args ="), "{content}");
    }

    #[test]
    fn test_remote_http_goose() {
        let servers = one("linear", remote(McpTransport::Http));
        let files = ConfigGenerator::generate_all(&servers, &AgentType::Goose);
        let content = String::from_utf8(files[0].content.clone()).unwrap();
        assert!(content.contains(
            "  linear:\n    name: linear\n    type: streamable_http\n    uri: \"https://mcp.example.com/mcp\"\n    headers:\n      Authorization: \"Bearer tok\"\n    enabled: true\n    timeout: 300\n"
        ), "{content}");
        assert!(!content.contains("cmd:"), "{content}");
    }

    #[test]
    fn test_remote_http_opencode() {
        let servers = one("linear", remote(McpTransport::Http));
        let entry = &json_of(AgentType::Opencode, &servers)["mcp"]["linear"];
        assert_eq!(entry["type"], "remote");
        assert_eq!(entry["url"], "https://mcp.example.com/mcp");
        assert_eq!(entry["enabled"], true);
        assert_eq!(entry["headers"]["Authorization"], "Bearer tok");
    }

    #[test]
    fn test_remote_left_out_for_agents_without_mcp() {
        let servers = one("linear", remote(McpTransport::Http));
        for agent in [AgentType::Aider, AgentType::OhMyClaude] {
            assert!(ConfigGenerator::generate_all(&servers, &agent).is_empty());
        }
    }

    #[test]
    fn test_disabled_server_left_out_for_every_agent() {
        let mut servers = sample_servers();
        servers.get_mut("github").unwrap().enabled = false;
        for agent_type in [
            AgentType::Claude,
            AgentType::Codex,
            AgentType::Goose,
            AgentType::Cursor,
            AgentType::Opencode,
            AgentType::Gemini,
            AgentType::Crush,
        ] {
            let files = ConfigGenerator::generate_all(&servers, &agent_type);
            assert_eq!(files.len(), 1, "{:?} still writes its file", agent_type);
            let content = String::from_utf8(files[0].content.clone()).unwrap();
            assert!(
                !content.contains("github"),
                "{:?} must leave out a disabled server",
                agent_type
            );
            assert!(
                content.contains("filesystem"),
                "{:?} keeps the enabled server",
                agent_type
            );
        }
    }

    #[test]
    fn test_all_disabled_writes_no_optional_file() {
        let mut servers = sample_servers();
        for srv in servers.values_mut() {
            srv.enabled = false;
        }
        for agent_type in [AgentType::Cursor, AgentType::Gemini, AgentType::Crush] {
            let files = ConfigGenerator::generate_all(&servers, &agent_type);
            assert!(files.is_empty(), "{:?} gets no MCP file", agent_type);
        }
    }

    #[test]
    fn test_generate_empty_servers() {
        let servers = HashMap::new();
        let files = ConfigGenerator::generate_all(&servers, &AgentType::Opencode);
        assert!(files.is_empty(), "empty servers should produce no files");
    }

    #[test]
    fn test_generate_claude_without_servers_still_writes_trust() {
        let servers = HashMap::new();
        let files = ConfigGenerator::generate_all(&servers, &AgentType::Claude);
        assert_eq!(
            files.len(),
            1,
            "claude must always write .claude.json so the workspace is pre-trusted"
        );
        assert_eq!(files[0].relative_path, "claude/.claude.json");
        let content = String::from_utf8(files[0].content.clone()).unwrap();
        assert!(content.contains("hasTrustDialogAccepted"));
    }

    #[test]
    fn test_generate_goose_without_servers_still_disables_telemetry() {
        let servers = HashMap::new();
        let files = ConfigGenerator::generate_all(&servers, &AgentType::Goose);
        assert_eq!(
            files.len(),
            1,
            "goose must always write config.yaml so telemetry stays disabled"
        );
        let content = String::from_utf8(files[0].content.clone()).unwrap();
        assert!(content.contains("GOOSE_TELEMETRY_ENABLED: false"));
        assert!(!content.contains("extensions:"));
    }

    #[test]
    fn test_generate_goose_empty_env_omitted() {
        let mut servers = HashMap::new();
        servers.insert(
            "test".to_string(),
            McpServerConfig {
                command: "uvx".to_string(),
                args: vec!["mcp-server-fetch".to_string()],
                env: HashMap::new(),
                enabled: true,
                ..Default::default()
            },
        );
        let files = ConfigGenerator::generate_all(&servers, &AgentType::Goose);
        let content = String::from_utf8(files[0].content.clone()).unwrap();
        assert!(
            !content.contains("envs:"),
            "empty env should not produce envs section"
        );
    }

    #[test]
    fn test_generate_claude_sorted_keys() {
        let mut servers = HashMap::new();
        servers.insert(
            "z_last".to_string(),
            McpServerConfig {
                command: "echo".to_string(),
                args: vec![],
                env: HashMap::new(),
                enabled: true,
                ..Default::default()
            },
        );
        servers.insert(
            "a_first".to_string(),
            McpServerConfig {
                command: "echo".to_string(),
                args: vec![],
                env: HashMap::new(),
                enabled: true,
                ..Default::default()
            },
        );
        let files = ConfigGenerator::generate_all(&servers, &AgentType::Claude);
        let content = String::from_utf8(files[0].content.clone()).unwrap();
        let a_pos = content.find("a_first").unwrap();
        let z_pos = content.find("z_last").unwrap();
        assert!(a_pos < z_pos, "keys should be sorted alphabetically");
    }

    #[test]
    fn test_looks_like_secret_sk_prefix() {
        assert!(looks_like_secret("sk-ant-abcdefghijklmnopqrstuvwxyz"));
    }

    #[test]
    fn test_looks_like_secret_var_ref() {
        assert!(!looks_like_secret("$ANTHROPIC_API_KEY"));
    }

    #[test]
    fn test_looks_like_secret_var_ref_braces() {
        assert!(!looks_like_secret("${ANTHROPIC_API_KEY}"));
    }

    #[test]
    fn test_looks_like_secret_ghp() {
        assert!(looks_like_secret("ghp_abcdefghijklmnopqrstuvwxyz123456"));
    }

    #[test]
    fn test_looks_like_secret_gho() {
        assert!(looks_like_secret("gho_abcdefghijklmnopqrstuvwxyz123456"));
    }

    #[test]
    fn test_looks_like_secret_github_pat() {
        assert!(looks_like_secret("github_pat_abcdefghijklmnopqrstuvwxyz"));
    }

    #[test]
    fn test_looks_like_secret_akid() {
        assert!(looks_like_secret("AKIAIOSFODNN7EXAMPLE"));
    }

    #[test]
    fn test_looks_like_secret_slack_bot() {
        assert!(looks_like_secret(
            "xoxb-1234567890-1234567890123-abc123def456"
        ));
    }

    #[test]
    fn test_looks_like_secret_slack_user() {
        assert!(looks_like_secret(
            "xoxp-1234567890-1234567890123-abc123def456"
        ));
    }

    #[test]
    fn test_looks_like_secret_long_token() {
        assert!(looks_like_secret("abcdefghijklmnopqrstuvwxyz123456"));
    }

    #[test]
    fn test_looks_like_secret_short_value() {
        assert!(!looks_like_secret("hello"));
    }

    #[test]
    fn test_looks_like_secret_empty() {
        assert!(!looks_like_secret(""));
    }

    #[test]
    fn test_looks_like_secret_sk_underscore() {
        assert!(looks_like_secret("sk_abcdefghijklmnopqrstuvwxyz"));
    }
}
