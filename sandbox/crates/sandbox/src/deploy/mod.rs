//! Host-side config delivery for the zero-image-customization redesign.
//!
//! This module replaces the in-VM Go gateway's config generation with
//! host-side materialization. Given a resolved `AgentSandboxConfig` and
//! agent type, it produces:
//!
//! - A **mount plan** (workspace RW, agent state dirs RW, config/skill dirs RO)
//! - **Config file contents** (MCP server configs per agent format, skills files)
//! - **Agent command argv** (the CLI invocation to boot the agent)
//! - **Environment map** (resolved secrets + env vars, never written to disk)
//!
//! # Architecture
//!
//! ```text
//! AgentSandboxConfig + AgentType
//!         │
//!         ▼
//!   MountPlanner ──► Vec<PlannedMount>  (workspace RW, state RW, config RO)
//!         │
//!         ▼
//!   ConfigGenerator ──► Vec<ConfigFile>  (MCP JSON/YAML/TOML, skills files)
//!         │
//!         ▼
//!   AgentCommandBuilder ──► (argv, env)  (agent CLI invocation + env map)
//! ```
//!
//! # Conversion seam
//!
//! [`PlannedMount`] is a local type with a `readonly` field that `runtime_config::Mount`
//! does not expose as a separate concept (it has `readonly` on the struct).
//! Conversion to `runtime_config::Mount` is via `Into<runtime_config::Mount>`.

mod agent_cmd;
mod agent_files;
mod config_gen;
mod home_folders;
mod mount_planner;
mod skills_gen;

pub use agent_cmd::{AgentCommand, AgentCommandBuilder};
pub use agent_files::{agent_files, home_conversations, AgentFiles, Conversations};
pub use config_gen::{ConfigFile, ConfigGenerator, McpConfigFormat};
pub use home_folders::{all_conversations, kept_out};
pub use mount_planner::{
    agent_state_prefixes, merged_config_path, project_mount_point, resolve_agent_config_host_path,
    validate_agent_config, MountPlanner, PlannedFile, PlannedMount, GUEST_HOME,
};
pub use skills_gen::SkillsGenerator;

use crate::config::{AgentSandboxConfig, AgentType, ResolvedAgentConfig};
use std::collections::HashMap;

/// Full deployment plan for a single sandbox.
///
/// Produced by [`DeployPlanner::plan`] and consumed by the supervisor
/// to set up virtiofs mounts, write config files, and boot the VM.
#[derive(Debug, Clone)]
pub struct DeployPlan {
    /// The sandbox name (from config).
    pub name: String,
    /// Mount plan: workspace RW, state RW, config RO.
    pub mounts: Vec<PlannedMount>,
    /// Config files to write to the host-side config directory.
    pub config_files: Vec<ConfigFile>,
    /// Inline agent-config files (absolute host paths under the sandbox state
    /// dir). Written after `config_files` so user overrides win.
    pub agent_config_files: Vec<PlannedFile>,
    /// Settings filled into JSON files under the sandbox state dir (written
    /// last): keys the file does not set yet, plus values we manage
    /// ([`JsonDefaults::managed`]); every other setting kept. Gemini's auth
    /// type when a key selects one.
    pub json_defaults: Vec<JsonDefaults>,
    /// Agent command to boot inside the VM.
    pub agent_command: AgentCommand,
    /// Environment variables for the VM boot (includes resolved secrets).
    pub env: HashMap<String, String>,
}

/// Settings to fill into a JSON file (an absolute host path under the sandbox
/// state dir): each key of `value` the file does not set yet is added, nested
/// objects are filled the same way. A value the file already sets is kept,
/// unless it is one of `managed` (a value we wrote earlier, e.g. for keys
/// that have changed since): then it is updated. A missing file is created
/// with `value`.
#[derive(Debug, Clone, PartialEq)]
pub struct JsonDefaults {
    pub host_path: std::path::PathBuf,
    pub value: serde_json::Value,
    /// Leaf values this planner may have written and so may replace.
    pub managed: Vec<serde_json::Value>,
}

/// The Gemini CLI auth types [`gemini_auth_type`] writes, and so may replace
/// when the keys change. A type the user picked (`oauth-personal`,
/// `compute-default-credentials`, …) is never touched.
pub const GEMINI_MANAGED_AUTH_TYPES: &[&str] = &["gemini-api-key", "vertex-ai"];

/// The Gemini CLI auth type a sandbox environment selects, so the CLI skips
/// its auth menu. Vertex AI (`vertex-ai`) only when `GOOGLE_API_KEY` is set
/// and Vertex is asked for (`GOOGLE_GENAI_USE_VERTEXAI` true/1, or a
/// `GOOGLE_CLOUD_PROJECT`); else `GEMINI_API_KEY` is the Gemini API
/// (`gemini-api-key`). `None` otherwise — a `GOOGLE_API_KEY` alone may be an
/// AI Studio key, which Vertex refuses, so the CLI's own menu decides.
pub fn gemini_auth_type(env: &HashMap<String, String>) -> Option<&'static str> {
    let vertex_asked = env
        .get("GOOGLE_GENAI_USE_VERTEXAI")
        .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1")
        || env
            .get("GOOGLE_CLOUD_PROJECT")
            .is_some_and(|v| !v.is_empty());
    if env.contains_key("GOOGLE_API_KEY") && vertex_asked {
        Some("vertex-ai")
    } else if env.contains_key("GEMINI_API_KEY") {
        Some("gemini-api-key")
    } else {
        None
    }
}

/// Top-level planner that orchestrates mount planning, config generation,
/// and agent command building.
#[derive(Debug, Clone)]
pub struct DeployPlanner;

impl DeployPlanner {
    /// Produce a full [`DeployPlan`] from a resolved agent config.
    ///
    /// `sandbox_dir` is the host path `~/.nanosandbox/sandboxes/{name}/`.
    /// `workspace_host_path` is the host path for the workspace mount.
    pub fn plan(
        config: &AgentSandboxConfig,
        resolved: &ResolvedAgentConfig,
        sandbox_dir: &std::path::Path,
        workspace_host_path: Option<&std::path::Path>,
    ) -> Result<DeployPlan, String> {
        let agent_type = config.agent_type.unwrap_or(AgentType::Claude);
        let name = config.sandbox.name.clone();

        // Mount plan
        let mounts = MountPlanner::plan(config, &agent_type, sandbox_dir, workspace_host_path);

        // Config files (MCP + skills)
        let mut config_files = Vec::new();

        // MCP config files
        // The agent's folder (the project's mount point) is trusted too.
        let workspace = config
            .sandbox
            .project
            .as_ref()
            .map(|p| p.mount_point.as_str())
            .unwrap_or(GUEST_HOME);
        let mcp_configs =
            ConfigGenerator::generate_all_for(&resolved.mcp_servers, &agent_type, workspace);
        config_files.extend(mcp_configs);

        // Skills config files
        let skill_configs = SkillsGenerator::generate_all(
            &resolved.skills,
            &agent_type,
            &resolved.agent_name,
            &resolved.prompt,
        );
        config_files.extend(skill_configs);

        // Inline agent-config files: validated, resolved to absolute host paths
        // under the sandbox state dir, and appended after the generated config
        // files so user overrides win at the same guest path.
        let mut agent_config_files = Vec::new();
        if !config.agent_config.is_empty() {
            validate_agent_config(&config.agent_config, agent_type)
                .map_err(|e| format!("Sandbox '{}': {}", name, e))?;
            let mut keys: Vec<&String> = config.agent_config.keys().collect();
            keys.sort();
            for key in keys {
                let host_path = resolve_agent_config_host_path(sandbox_dir, key, agent_type)
                    .map_err(|e| format!("Sandbox '{}': {}", name, e))?;
                agent_config_files.push(PlannedFile {
                    host_path,
                    content: config.agent_config[key].clone().into_bytes(),
                });
            }
        }

        // claude.theme → ~/.claude/settings.json. Skipped when `agent_config`
        // already provides `.claude/settings.json` (user wins).
        if agent_type == AgentType::Claude {
            if let Some(theme) = config
                .claude_settings
                .as_ref()
                .and_then(|c| c.theme.clone())
            {
                let key = ".claude/settings.json";
                if !config.agent_config.contains_key(key) {
                    let content = serde_json::json!({ "theme": theme });
                    let content =
                        serde_json::to_string_pretty(&content).unwrap_or_else(|_| "{}".to_string());
                    let host_path = resolve_agent_config_host_path(sandbox_dir, key, agent_type)
                        .map_err(|e| format!("Sandbox '{}': {}", name, e))?;
                    agent_config_files.push(PlannedFile {
                        host_path,
                        content: content.into_bytes(),
                    });
                }
            }
        }

        // Gemini: with a key, preselect its auth type in ~/.gemini/settings.json
        // (`security.auth.selectedType`) so the CLI skips the auth menu. Google
        // sign-in no longer works for personal accounts, and without a
        // selected type the CLI stops at the menu even when a key is set.
        let mut json_defaults = Vec::new();
        if agent_type == AgentType::Gemini {
            if let Some(auth) = gemini_auth_type(&config.sandbox.env) {
                let host_path = resolve_agent_config_host_path(
                    sandbox_dir,
                    ".gemini/settings.json",
                    agent_type,
                )
                .map_err(|e| format!("Sandbox '{}': {}", name, e))?;
                json_defaults.push(JsonDefaults {
                    host_path,
                    value: serde_json::json!({ "security": { "auth": { "selectedType": auth } } }),
                    managed: GEMINI_MANAGED_AUTH_TYPES
                        .iter()
                        .map(|t| serde_json::Value::from(*t))
                        .collect(),
                });
            }
        }

        // Agent command
        let agent_cmd = AgentCommandBuilder::build_with_session(
            &agent_type,
            &resolved.prompt,
            config.auto_mode,
            config.interactive,
            config.permissions,
            config.model.as_deref(),
            config.resume_session_id.as_deref(),
        );

        // Environment: start with sandbox env, overlay secrets (never persisted)
        let env = config.sandbox.env.clone();
        // Secrets are resolved at boot time by the supervisor and passed via
        // krun_set_env — they are NOT included in the plan's env map to
        // prevent accidental disk writes. The supervisor merges them at boot.

        Ok(DeployPlan {
            name,
            mounts,
            config_files,
            agent_config_files,
            json_defaults,
            agent_command: agent_cmd,
            env,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{McpServerConfig, Permissions, SkillDef};
    use std::collections::HashMap;

    fn sample_config() -> (AgentSandboxConfig, ResolvedAgentConfig) {
        let mut mcp = HashMap::new();
        mcp.insert(
            "github".to_string(),
            McpServerConfig {
                command: "npx".to_string(),
                args: vec![
                    "-y".to_string(),
                    "@modelcontextprotocol/server-github".to_string(),
                ],
                env: [("GITHUB_TOKEN".to_string(), "${GITHUB_TOKEN}".to_string())].into(),
                enabled: true,
                ..Default::default()
            },
        );

        let config = AgentSandboxConfig {
            home_volume: Default::default(),
            home_owner: None,
            config_dir: None,
            own_disk: false,
            sandbox: runtime_config::SandboxConfig {
                name: "test-sandbox".to_string(),
                image: "test:latest".to_string(),
                cpus: 2,
                memory_mb: 4096,
                ..runtime_config::SandboxConfig::default()
            },
            mcp_servers: mcp.clone(),
            agent: Some("python-developer".to_string()),
            skills: vec!["tdd".to_string()],
            resolved_agent: None,
            auto_mode: false,
            interactive: false,
            permissions: Permissions::Default,
            prompt: None,
            agent_type: Some(AgentType::Claude),
            model: Some("claude-sonnet-4-5-20250929".to_string()),
            claude_settings: None,
            resume_session_id: None,
            agent_config: HashMap::new(),
        };

        let resolved = ResolvedAgentConfig {
            agent_name: "python-developer".to_string(),
            prompt: "You are a Python developer.".to_string(),
            skills: vec![SkillDef {
                name: "tdd".to_string(),
                description: "Test-driven development".to_string(),
                content: "# TDD\n\nRed-green-refactor.".to_string(),
                version: "1.0".to_string(),
                tags: vec!["testing".to_string()],
                when_to_use: String::new(),
                allowed_tools: Vec::new(),
                user_invocable: None,
                paths: Vec::new(),
            }],
            mcp_servers: mcp,
            auto_mode: false,
            interactive: false,
            permissions: Permissions::Default,
            agent_type: Some(AgentType::Claude),
            claude_settings: None,
        };

        (config, resolved)
    }

    #[test]
    fn test_deploy_plan_basic() {
        let (config, resolved) = sample_config();
        let sandbox_dir = std::path::Path::new("/tmp/.nanosandbox/sandboxes/test-sandbox");
        let plan = DeployPlanner::plan(&config, &resolved, sandbox_dir, None).unwrap();

        assert_eq!(plan.name, "test-sandbox");
        assert!(
            !plan.mounts.is_empty(),
            "should have at least workspace mount"
        );
        assert!(!plan.config_files.is_empty(), "should have config files");
        assert_eq!(plan.agent_command.binary, "claude");
    }

    #[test]
    fn test_deploy_plan_agent_config_files_land_in_state_dir() {
        let (mut config, resolved) = sample_config();
        config.agent_type = Some(AgentType::OhMyOpenAgent);
        config.agent_config.insert(
            ".omo/omo.jsonc".to_string(),
            "{\"categories\":{\"default\":{\"model\":\"x\"}}}".to_string(),
        );
        let sandbox_dir = std::path::Path::new("/tmp/.nanosandbox/sandboxes/test-sandbox");
        let plan = DeployPlanner::plan(&config, &resolved, sandbox_dir, None).unwrap();

        assert_eq!(plan.agent_config_files.len(), 1);
        let file = &plan.agent_config_files[0];
        assert_eq!(
            file.host_path,
            sandbox_dir.join("state").join(".omo").join("omo.jsonc")
        );
        assert_eq!(
            String::from_utf8(file.content.clone()).unwrap(),
            "{\"categories\":{\"default\":{\"model\":\"x\"}}}"
        );
    }

    #[test]
    fn test_gemini_auth_type_follows_the_key() {
        let env = |keys: &[&str]| -> HashMap<String, String> {
            keys.iter()
                .map(|k| (k.to_string(), "x".to_string()))
                .collect()
        };
        assert_eq!(gemini_auth_type(&env(&[])), None);
        assert_eq!(
            gemini_auth_type(&env(&["GEMINI_API_KEY"])),
            Some("gemini-api-key")
        );
        // A GOOGLE_API_KEY alone may be an AI Studio key: nothing selected.
        assert_eq!(gemini_auth_type(&env(&["GOOGLE_API_KEY"])), None);
        assert_eq!(
            gemini_auth_type(&env(&["GOOGLE_API_KEY", "GEMINI_API_KEY"])),
            Some("gemini-api-key")
        );
        let with = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        for vertex in [
            ("GOOGLE_GENAI_USE_VERTEXAI", "true"),
            ("GOOGLE_GENAI_USE_VERTEXAI", "1"),
            ("GOOGLE_CLOUD_PROJECT", "my-project"),
        ] {
            assert_eq!(
                gemini_auth_type(&with(&[("GOOGLE_API_KEY", "k"), vertex])),
                Some("vertex-ai"),
                "{vertex:?}"
            );
            assert_eq!(
                gemini_auth_type(&with(&[("GEMINI_API_KEY", "k"), vertex])),
                Some("gemini-api-key"),
                "Vertex needs GOOGLE_API_KEY too ({vertex:?})"
            );
        }
        assert_eq!(
            gemini_auth_type(&with(&[
                ("GOOGLE_API_KEY", "k"),
                ("GOOGLE_GENAI_USE_VERTEXAI", "false")
            ])),
            None
        );
    }

    #[test]
    fn test_deploy_plan_gemini_with_a_key_selects_its_auth_type() {
        let (mut config, resolved) = sample_config();
        config.agent_type = Some(AgentType::Gemini);
        let sandbox_dir = std::path::Path::new("/tmp/.nanosandbox/sandboxes/test-sandbox");
        let plan = DeployPlanner::plan(&config, &resolved, sandbox_dir, None).unwrap();
        assert!(plan.json_defaults.is_empty(), "no key: the CLI's own menu");

        config
            .sandbox
            .env
            .insert("GEMINI_API_KEY".to_string(), "k".to_string());
        let plan = DeployPlanner::plan(&config, &resolved, sandbox_dir, None).unwrap();
        assert_eq!(
            plan.json_defaults,
            vec![JsonDefaults {
                host_path: sandbox_dir.join("state/.gemini/settings.json"),
                value: serde_json::json!({
                    "security": { "auth": { "selectedType": "gemini-api-key" } }
                }),
                managed: vec!["gemini-api-key".into(), "vertex-ai".into()],
            }]
        );

        // Other agents never get it.
        config.agent_type = Some(AgentType::Claude);
        let plan = DeployPlanner::plan(&config, &resolved, sandbox_dir, None).unwrap();
        assert!(plan.json_defaults.is_empty());
    }

    #[test]
    fn test_deploy_plan_agent_config_invalid_key_rejected() {
        let (mut config, resolved) = sample_config();
        config
            .agent_config
            .insert("../escape".to_string(), "x".to_string());
        let sandbox_dir = std::path::Path::new("/tmp/.nanosandbox/sandboxes/test-sandbox");
        let err = DeployPlanner::plan(&config, &resolved, sandbox_dir, None).unwrap_err();
        assert!(err.contains(".."), "got: {err}");
    }

    #[test]
    fn test_deploy_plan_claude_theme_generates_settings_json() {
        let (mut config, resolved) = sample_config();
        config.claude_settings = Some(crate::config::ClaudeSettings {
            theme: Some("dark".to_string()),
        });
        let sandbox_dir = std::path::Path::new("/tmp/.nanosandbox/sandboxes/test-sandbox");
        let plan = DeployPlanner::plan(&config, &resolved, sandbox_dir, None).unwrap();

        let theme_file = plan
            .agent_config_files
            .iter()
            .find(|f| f.host_path.ends_with(".claude/settings.json"))
            .expect("claude.theme must generate .claude/settings.json");
        let content = String::from_utf8(theme_file.content.clone()).unwrap();
        assert!(content.contains("\"theme\": \"dark\""), "got: {content}");
    }

    #[test]
    fn test_deploy_plan_agent_config_overrides_claude_theme() {
        let (mut config, resolved) = sample_config();
        config.claude_settings = Some(crate::config::ClaudeSettings {
            theme: Some("dark".to_string()),
        });
        config.agent_config.insert(
            ".claude/settings.json".to_string(),
            "{\"theme\": \"light\", \"extra\": true}".to_string(),
        );
        let sandbox_dir = std::path::Path::new("/tmp/.nanosandbox/sandboxes/test-sandbox");
        let plan = DeployPlanner::plan(&config, &resolved, sandbox_dir, None).unwrap();

        let settings = plan
            .agent_config_files
            .iter()
            .filter(|f| f.host_path.ends_with(".claude/settings.json"))
            .collect::<Vec<_>>();
        assert_eq!(
            settings.len(),
            1,
            "user agent_config must win; no generated theme file"
        );
        let content = String::from_utf8(settings[0].content.clone()).unwrap();
        assert!(content.contains("\"light\""), "got: {content}");
    }

    #[test]
    fn test_deploy_plan_agent_config_adds_no_extra_mount() {
        let (mut config, resolved) = sample_config();
        config.agent_type = Some(AgentType::OhMyOpenAgent);
        config
            .agent_config
            .insert(".omo/omo.jsonc".to_string(), "{}".to_string());
        let sandbox_dir = std::path::Path::new("/tmp/.nanosandbox/sandboxes/test-sandbox");
        let plan = DeployPlanner::plan(&config, &resolved, sandbox_dir, None).unwrap();

        // The file lands in the existing RW state mount; no new mount is added.
        assert!(
            !plan
                .mounts
                .iter()
                .any(|m| m.guest_path.contains("omo.jsonc")),
            "agent_config must not add a mount"
        );
        assert!(
            plan.mounts
                .iter()
                .any(|m| m.guest_path == "/home/developer/.omo"),
            "the .omo state mount must already exist"
        );
    }
}
