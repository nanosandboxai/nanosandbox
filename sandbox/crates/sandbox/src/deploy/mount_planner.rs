//! Mount planner: from `AgentSandboxConfig` + agent type, compute the boot mount plan.
//!
//! # Mount layout
//!
//! ```text
//! ~/.nanosandbox/sandboxes/{name}/
//!   config/   → RO-mounted at various guest paths (MCP configs, skills, prompts)
//!   state/    → RW-mounted at agent state dirs
//! workspace/  → RW-mounted at the guest home (project mount)
//! ```
//!
//! # Mount ordering and nesting
//!
//! The project mount is emitted FIRST, before any mount that lives under it.
//! When the project is mounted at the guest home (`/home/developer`), the
//! per-agent state/config mounts (`.claude`, `.codex`, ...) are emitted as
//! separate mounts on top of it. The guest init applies `KRUN_EXTRA_MOUNTS` in
//! array order, and a Linux nested virtiofs mount is visible on top of its
//! parent — so agent state stays in `~/.nanosandbox/sandboxes/{name}/state/`,
//! NEVER inside the project/repo (which would pollute shared-mode repos).
//! With a home volume the folders of the conversations are mounted once more on
//! top of them, from the volume ([`super::agent_files`]).
//!
//! # Per-agent state directories (RW)
//!
//! | Agent   | State dirs                                                      |
//! |---------|-----------------------------------------------------------------|
//! | Claude  | ~/.claude                                                       |
//! | Codex   | ~/.codex, ~/.agents                                              |
//! | Goose   | ~/.config/goose, ~/.local/share/goose, ~/.local/state/goose       |
//! | Cursor  | ~/.cursor, ~/.config/cursor                                      |
//! | Opencode| ~/.config/opencode, ~/.local/share/opencode, ~/.local/state/opencode, ~/.cache/opencode |
//! | Aider   | ~/.aider                                                        |
//! | Gemini  | ~/.gemini                                                       |
//! | Crush   | ~/.config/crush, ~/.local/share/crush                            |
//! | All     | ~/.nanosandbox (shared agent metadata)                           |
//!
//! # Per-agent config directories (RO)
//!
//! | Agent   | Config dirs                                                     |
//! |---------|-----------------------------------------------------------------|
//! | Claude  | ~/.claude (MCP settings.json merged with state)                  |
//! | Codex   | ~/.codex (AGENTS.md), ~/.agents/skills/                          |
//! | Goose   | ~/.config/goose (config.yaml)                                    |
//! | Cursor  | ~/.cursor/rules/                                                 |

use std::path::{Path, PathBuf};

use crate::config::{AgentSandboxConfig, AgentType};

/// A planned mount for virtiofs delivery.
///
/// This is a local type with a `readonly` field. Convert to `runtime_config::Mount`
/// via `Into<runtime_config::Mount>`.
#[derive(Debug, Clone)]
pub struct PlannedMount {
    /// Host path (under `~/.nanosandbox/sandboxes/{name}/` or user-specified).
    pub host_path: PathBuf,
    /// Guest path (inside the VM, e.g. `/home/developer`, `/home/developer/.claude`).
    pub guest_path: String,
    /// Whether the mount is read-only.
    pub readonly: bool,
}

impl From<PlannedMount> for runtime_config::Mount {
    fn from(pm: PlannedMount) -> Self {
        let mut mount = runtime_config::Mount {
            mount_type: runtime_config::MountType::VirtioFs,
            ..runtime_config::Mount::bind(pm.host_path, pm.guest_path)
        };
        mount.readonly = pm.readonly;
        mount
    }
}

/// Per-agent state directory definitions.
fn agent_state_dirs(agent_type: AgentType) -> Vec<&'static str> {
    match agent_type {
        AgentType::Claude => vec!["/home/developer/.claude"],
        AgentType::Codex => vec!["/home/developer/.codex", "/home/developer/.agents"],
        AgentType::Goose => vec![
            "/home/developer/.config/goose",
            "/home/developer/.local/share/goose",
            // Goose writes telemetry consent, logs, and session state here.
            // Without its own mount it falls through to the shared project
            // mount and sandboxes sharing that workspace share one telemetry
            // installation id / log directory.
            "/home/developer/.local/state/goose",
        ],
        AgentType::Cursor => vec![
            "/home/developer/.cursor",
            // The CLI writes its login (`auth.json`: accessToken/refreshToken) to
            // ~/.config/cursor on Linux, separate from ~/.cursor (cli-config.json +
            // per-project data). Without this mount the login write falls through to
            // the workspace/ephemeral home, so the subscription login is not persisted.
            "/home/developer/.config/cursor",
        ],
        AgentType::Opencode => vec![
            "/home/developer/.config/opencode",
            "/home/developer/.local/share/opencode",
            // OpenCode's managed background service (the `serve --service`
            // server the TUI talks to) registers itself here. If this dir is
            // not shadowed, it falls through to the shared project mount at
            // /home/developer and every sandbox sharing that workspace fights
            // over one `service.json`, producing a "Restarting service..."
            // loop. Keep it per-sandbox like the other state dirs.
            "/home/developer/.local/state/opencode",
            // Model metadata, npm/packages caches, and downloaded binaries.
            "/home/developer/.cache/opencode",
        ],
        AgentType::Aider => vec!["/home/developer/.aider"],
        AgentType::Gemini => vec!["/home/developer/.gemini"],
        AgentType::Crush => vec![
            "/home/developer/.config/crush",
            // Crush keeps its actual session/config data in the XDG data dir,
            // not under ~/.config/crush.
            "/home/developer/.local/share/crush",
        ],
        AgentType::OhMyOpenAgent => vec!["/home/developer/.omo"],
        AgentType::OhMyCodex => vec!["/home/developer/.codex", "/home/developer/.agents"],
        AgentType::OhMyClaude => vec![
            "/home/developer/.claude",
            "/home/developer/.config/claude-omc",
            "/home/developer/.omc",
        ],
    }
}

/// Per-agent config directory definitions (guest paths).
/// These are subdirectories under the sandbox config dir that get mounted RO.
fn agent_config_guest_paths(agent_type: AgentType) -> Vec<(&'static str, &'static str)> {
    // Returns (guest_path, relative_subdir_under_config)
    match agent_type {
        AgentType::Claude => vec![("/home/developer/.claude", "claude")],
        AgentType::Codex => vec![
            ("/home/developer/.codex", "codex"),
            ("/home/developer/.agents", "agents"),
        ],
        AgentType::Goose => vec![("/home/developer/.config/goose", "goose")],
        AgentType::Cursor => vec![("/home/developer/.cursor", "cursor")],
        AgentType::Opencode => vec![("/home/developer/.config/opencode", "opencode")],
        AgentType::Aider => vec![("/home/developer/.aider", "aider")],
        AgentType::Gemini => vec![("/home/developer/.gemini", "gemini")],
        AgentType::Crush => vec![("/home/developer/.config/crush", "crush")],
        AgentType::OhMyOpenAgent | AgentType::OhMyCodex | AgentType::OhMyClaude => vec![],
    }
}

/// Map a config file's relative path (e.g. "claude/settings.json") to its
/// location under the sandbox state dir (e.g. ".claude/settings.json").
pub fn merged_config_path(relative_path: &str) -> Option<String> {
    let (subdir, rest) = relative_path.split_once('/')?;
    let state_dir = match subdir {
        "claude" => ".claude",
        "codex" => ".codex",
        "agents" => ".agents",
        "goose" => ".config_goose",
        "cursor" => ".cursor",
        "opencode" => ".config_opencode",
        "aider" => ".aider",
        "gemini" => ".gemini",
        "crush" => ".config_crush",
        _ => return None,
    };
    Some(format!("{}/{}", state_dir, rest))
}

/// The guest user's home directory. Pure agent images ship no `developer`
/// user, so the runtime creates it at this fixed non-root home.
pub use runtime_config::{project_mount_point, GUEST_HOME};

/// Maximum number of `agent_config` files per sandbox.
pub const MAX_AGENT_CONFIG_FILES: usize = 32;
/// Maximum size of a single `agent_config` file.
pub const MAX_AGENT_CONFIG_FILE_BYTES: usize = 256 * 1024;
/// Maximum total size of all `agent_config` files.
pub const MAX_AGENT_CONFIG_TOTAL_BYTES: usize = 1024 * 1024;

/// A planned agent-config file: an absolute host path under the sandbox state
/// dir plus the verbatim bytes to write there.
#[derive(Debug, Clone)]
pub struct PlannedFile {
    pub host_path: PathBuf,
    pub content: Vec<u8>,
}

/// Per-agent state directory prefixes, guest-relative (stripped of `GUEST_HOME`).
/// e.g. Claude → `[".claude"]`, OhMyClaude → `[".claude", ".config/claude-omc", ".omc"]`.
pub fn agent_state_prefixes(agent_type: AgentType) -> Vec<&'static str> {
    agent_state_dirs(agent_type)
        .into_iter()
        .map(|dir| dir.trim_start_matches("/home/developer/"))
        .collect()
}

/// Validate an `agent_config` map against the §4.2 rules: relative keys under
/// an allowed agent state dir, no `..`/NUL/absolute/empty, and the file limits
/// (≤ 32 files, ≤ 256 KiB each, ≤ 1 MiB total).
pub fn validate_agent_config(
    map: &std::collections::HashMap<String, String>,
    agent_type: AgentType,
) -> Result<(), String> {
    if map.len() > MAX_AGENT_CONFIG_FILES {
        return Err(format!(
            "agent_config exceeds the {} file limit ({} files)",
            MAX_AGENT_CONFIG_FILES,
            map.len()
        ));
    }
    let prefixes = agent_state_prefixes(agent_type);
    let mut total = 0usize;
    for (key, value) in map {
        validate_agent_config_key(key, &prefixes)?;
        if value.len() > MAX_AGENT_CONFIG_FILE_BYTES {
            return Err(format!(
                "agent_config file '{}' exceeds the {} KiB per-file limit ({} bytes)",
                key,
                MAX_AGENT_CONFIG_FILE_BYTES / 1024,
                value.len()
            ));
        }
        total += value.len();
    }
    if total > MAX_AGENT_CONFIG_TOTAL_BYTES {
        return Err(format!(
            "agent_config total size exceeds the 1 MiB limit ({} bytes)",
            total
        ));
    }
    Ok(())
}

fn validate_agent_config_key(key: &str, prefixes: &[&str]) -> Result<(), String> {
    if key.is_empty() {
        return Err("agent_config key cannot be empty".to_string());
    }
    if key.contains('\0') {
        return Err(format!("agent_config key '{}' contains a NUL byte", key));
    }
    if key.starts_with('/') {
        return Err(format!(
            "agent_config key '{}' must be relative to the guest home",
            key
        ));
    }
    if key
        .split('/')
        .any(|c| c == ".." || c == "." || c.is_empty())
    {
        return Err(format!(
            "agent_config key '{}' must not contain '..', '.', or empty path components",
            key
        ));
    }
    if !prefixes.iter().any(|p| key.starts_with(&format!("{}/", p))) {
        return Err(format!(
            "agent_config key '{}' must name a file under an allowed agent state dir (allowed: {})",
            key,
            prefixes.join(", ")
        ));
    }
    Ok(())
}

/// Resolve an `agent_config` key to its absolute host path under the sandbox
/// state dir: `<sandbox_dir>/state/<normalized-state-dir>/<remainder>`, where
/// the state dir is the longest matching agent state prefix with `/` → `_`.
/// Rejects traversal keys and symlinked host parents.
pub fn resolve_agent_config_host_path(
    sandbox_dir: &Path,
    key: &str,
    agent_type: AgentType,
) -> Result<PathBuf, String> {
    let prefixes = agent_state_prefixes(agent_type);
    validate_agent_config_key(key, &prefixes)?;

    let matched = prefixes
        .iter()
        .filter(|p| key == **p || key.starts_with(&format!("{}/", p)))
        .max_by_key(|p| p.len())
        .ok_or_else(|| {
            format!(
                "agent_config key '{}' is not under an allowed agent state dir (allowed: {})",
                key,
                prefixes.join(", ")
            )
        })?;

    let remainder = key.trim_start_matches(matched).trim_start_matches('/');
    if remainder.is_empty() {
        return Err(format!(
            "agent_config key '{}' must name a file under '{}', not the directory itself",
            key, matched
        ));
    }

    let state_dir_name = matched.replace('/', "_");
    let host_path = sandbox_dir
        .join("state")
        .join(&state_dir_name)
        .join(remainder);

    reject_symlinked_parents(sandbox_dir, &host_path)?;
    Ok(host_path)
}

/// Reject when any existing host parent component under `sandbox_dir` is a
/// symlink, so a write can never escape the sandbox state dir.
fn reject_symlinked_parents(sandbox_dir: &Path, path: &Path) -> Result<(), String> {
    // Reject a symlinked target too: `fs::write` follows it, so a link planted
    // at the planned file path could redirect the write outside the sandbox.
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "agent_config host target '{}' is a symlink; refusing",
                path.display()
            ));
        }
    }
    let mut current = path.parent();
    while let Some(dir) = current {
        if dir == sandbox_dir || !dir.starts_with(sandbox_dir) {
            break;
        }
        match std::fs::symlink_metadata(dir) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!(
                    "agent_config host parent '{}' is a symlink; refusing",
                    dir.display()
                ));
            }
            Ok(_) => {}
            Err(_) => break,
        }
        current = dir.parent();
    }
    Ok(())
}

/// Mount planner: computes the full set of virtiofs mounts for a sandbox.
pub struct MountPlanner;

impl MountPlanner {
    /// Compute the mount plan for a sandbox.
    ///
    /// * `config` - The agent sandbox config.
    /// * `agent_type` - The resolved agent type.
    /// * `sandbox_dir` - Host path `~/.nanosandbox/sandboxes/{name}/`.
    /// * `workspace_host_path` - Optional host path for the workspace mount.
    ///   If `None`, the workspace mount is omitted (no project configured).
    pub fn plan(
        config: &AgentSandboxConfig,
        agent_type: &AgentType,
        sandbox_dir: &Path,
        workspace_host_path: Option<&Path>,
    ) -> Vec<PlannedMount> {
        let mut mounts = Vec::new();

        // The workspace mount point defaults to the guest home. When a project
        // is configured its `mount_point` wins.
        let workspace_guest_path = config
            .sandbox
            .project
            .as_ref()
            .map(|p| p.mount_point.clone())
            .unwrap_or_else(|| GUEST_HOME.to_string());

        // Determine the workspace host path (project clone or config path).
        let workspace_host = workspace_host_path
            .map(|p| p.to_path_buf())
            .or_else(|| config.sandbox.project.as_ref().map(|p| p.path.clone()));

        // 1. Workspace mount (RW)
        if let Some(ws_host) = &workspace_host {
            mounts.push(PlannedMount {
                host_path: ws_host.clone(),
                guest_path: workspace_guest_path.clone(),
                readonly: false,
            });
        }

        // 2. Agent state directories (RW) — each gets its own mount. These are
        //    emitted AFTER the workspace mount so the guest init mounts them on
        //    TOP of the project at the home (nested virtiofs mounts) instead of
        //    the project shadowing them.
        let state_base = sandbox_dir.join("state");
        for guest_dir in agent_state_dirs(*agent_type) {
            let dir_name = guest_dir
                .trim_start_matches("/home/developer/")
                .replace('/', "_");
            let host_state_dir = state_base.join(&dir_name);
            mounts.push(PlannedMount {
                host_path: host_state_dir,
                guest_path: guest_dir.to_string(),
                readonly: false,
            });
        }

        // 3. Config directories. Generated config files are merged into the
        //    state mounts above (see `merged_config_path`), so config mounts
        //    are only added for guest paths that are not already mounted.
        let config_base = sandbox_dir.join("config");
        for (guest_path, subdir) in agent_config_guest_paths(*agent_type) {
            if mounts.iter().any(|m| m.guest_path == guest_path) {
                continue;
            }
            let host_config_dir = config_base.join(subdir);
            mounts.push(PlannedMount {
                host_path: host_config_dir,
                guest_path: guest_path.to_string(),
                readonly: true,
            });
        }

        // 4. Shared agent metadata dir (RW) — ~/.nanosandbox inside guest
        mounts.push(PlannedMount {
            host_path: sandbox_dir.join("state").join("nanosandbox"),
            guest_path: "/home/developer/.nanosandbox".to_string(),
            readonly: false,
        });

        mounts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AgentType;

    fn make_config(agent_type: Option<AgentType>) -> AgentSandboxConfig {
        AgentSandboxConfig {
            sandbox: runtime_config::SandboxConfig {
                name: "test".to_string(),
                image: "test:latest".to_string(),
                ..runtime_config::SandboxConfig::default()
            },
            agent_type,
            ..AgentSandboxConfig::default()
        }
    }

    #[test]
    fn test_plan_claude_mounts() {
        let config = make_config(Some(AgentType::Claude));
        let sandbox_dir = Path::new("/tmp/.nanosandbox/sandboxes/test");
        let mounts = MountPlanner::plan(&config, &AgentType::Claude, sandbox_dir, None);

        // Claude: merged state+config mount + shared nanosandbox
        assert!(
            mounts.len() >= 2,
            "claude should have at least 2 mounts, got {}",
            mounts.len()
        );

        let claude_mounts: Vec<_> = mounts
            .iter()
            .filter(|m| m.guest_path == "/home/developer/.claude")
            .collect();
        assert_eq!(claude_mounts.len(), 1, "exactly one ~/.claude mount");
        assert!(
            !claude_mounts[0].readonly,
            "merged ~/.claude mount should be RW"
        );

        let ns_mount = mounts
            .iter()
            .find(|m| m.guest_path == "/home/developer/.nanosandbox");
        assert!(ns_mount.is_some(), "should have nanosandbox state mount");
        assert!(
            !ns_mount.unwrap().readonly,
            "nanosandbox mount should be RW"
        );
    }

    #[test]
    fn test_plan_goose_mounts() {
        let config = make_config(Some(AgentType::Goose));
        let sandbox_dir = Path::new("/tmp/.nanosandbox/sandboxes/test");
        let mounts = MountPlanner::plan(&config, &AgentType::Goose, sandbox_dir, None);

        // Goose: 3 merged state mounts + nanosandbox shared
        assert!(
            mounts.len() >= 4,
            "goose should have at least 4 mounts, got {}",
            mounts.len()
        );

        let goose_config: Vec<_> = mounts
            .iter()
            .filter(|m| m.guest_path == "/home/developer/.config/goose")
            .collect();
        assert_eq!(goose_config.len(), 1, "exactly one .config/goose mount");
        assert!(!goose_config[0].readonly, "merged goose mount should be RW");

        let goose_state = mounts
            .iter()
            .find(|m| m.guest_path == "/home/developer/.local/share/goose");
        assert!(
            goose_state.is_some(),
            "goose local/share state mount should exist"
        );
        assert!(!goose_state.unwrap().readonly, "state mount should be RW");

        let goose_local_state = mounts
            .iter()
            .find(|m| m.guest_path == "/home/developer/.local/state/goose");
        assert!(
            goose_local_state.is_some(),
            "goose .local/state/goose mount should exist (telemetry/logs)"
        );
        assert!(
            !goose_local_state.unwrap().readonly,
            "goose local/state mount should be RW"
        );
    }

    #[test]
    fn test_plan_has_no_duplicate_guest_paths() {
        for agent_type in [
            AgentType::Claude,
            AgentType::Codex,
            AgentType::Goose,
            AgentType::Cursor,
            AgentType::Opencode,
            AgentType::Aider,
            AgentType::Gemini,
            AgentType::Crush,
        ] {
            let config = make_config(Some(agent_type));
            let sandbox_dir = Path::new("/tmp/.nanosandbox/sandboxes/test");
            let mounts = MountPlanner::plan(&config, &agent_type, sandbox_dir, None);
            let mut seen = std::collections::HashSet::new();
            for mount in &mounts {
                assert!(
                    seen.insert(mount.guest_path.clone()),
                    "duplicate guest path {} for {:?}",
                    mount.guest_path,
                    agent_type
                );
            }
        }
    }

    #[test]
    fn test_merged_config_path_mapping() {
        assert_eq!(
            merged_config_path("claude/settings.json").as_deref(),
            Some(".claude/settings.json")
        );
        assert_eq!(
            merged_config_path("goose/config.yaml").as_deref(),
            Some(".config_goose/config.yaml")
        );
        assert_eq!(
            merged_config_path("agents/skills/tdd/SKILL.md").as_deref(),
            Some(".agents/skills/tdd/SKILL.md")
        );
        assert_eq!(merged_config_path("unknown/file"), None);
    }

    #[test]
    fn test_plan_with_workspace_at_home_uses_nested_state_mounts() {
        let config = make_config(Some(AgentType::Claude));
        let sandbox_dir = Path::new("/tmp/.nanosandbox/sandboxes/test");
        let ws = tempfile::tempdir().unwrap();
        let ws_path = ws.path();
        let mounts = MountPlanner::plan(&config, &AgentType::Claude, sandbox_dir, Some(ws_path));

        // The workspace defaults to the guest home. State is NOT folded into it —
        // the project mount comes first and the per-agent state mounts are
        // emitted afterwards so the guest init nests them on top of the home.
        let ws_idx = mounts
            .iter()
            .position(|m| m.guest_path == GUEST_HOME)
            .expect("should have workspace mount at home");
        assert_eq!(mounts[ws_idx].host_path, ws_path);
        assert!(!mounts[ws_idx].readonly, "workspace should be RW");

        // Every nested state mount must exist, live after the workspace mount,
        // and keep its host dir under the sandbox state dir (never the project).
        for state_dir in ["/home/developer/.claude", "/home/developer/.nanosandbox"] {
            let idx = mounts
                .iter()
                .position(|m| m.guest_path == state_dir)
                .unwrap_or_else(|| panic!("missing nested state mount {}", state_dir));
            assert!(
                idx > ws_idx,
                "state mount {} (index {}) must come after workspace mount (index {})",
                state_dir,
                idx,
                ws_idx
            );
            let host = &mounts[idx].host_path;
            assert!(
                host.starts_with(sandbox_dir),
                "state mount host {:?} must live under the sandbox dir",
                host
            );
        }
        // No state/config dirs folded into the workspace host dir.
        assert!(
            !ws_path.join(".claude").exists(),
            "state must not be written into the workspace"
        );
        assert_eq!(
            mounts[ws_idx + 1].host_path,
            sandbox_dir.join("state").join(".claude")
        );
    }

    #[test]
    fn test_plan_with_workspace_at_custom_mount_point_keeps_state_mounts() {
        let mut config = make_config(Some(AgentType::Claude));
        config.sandbox.project = Some(runtime_config::ProjectConfig {
            path: PathBuf::from("/home/user/project"),
            branch: None,
            mount_point: "/srv/project".to_string(),
            auto_sync: false,
        });
        let sandbox_dir = Path::new("/tmp/.nanosandbox/sandboxes/test");
        let mounts = MountPlanner::plan(&config, &AgentType::Claude, sandbox_dir, None);

        let ws_mount = mounts.iter().find(|m| m.guest_path == "/srv/project");
        assert!(
            ws_mount.is_some(),
            "should have project mount at custom point"
        );
        // State mounts are NOT folded when the workspace is not at the home.
        assert!(
            mounts
                .iter()
                .any(|m| m.guest_path == "/home/developer/.claude"),
            "state mount kept when workspace is not at home"
        );
    }

    #[test]
    fn test_plan_codex_mounts() {
        let config = make_config(Some(AgentType::Codex));
        let sandbox_dir = Path::new("/tmp/.nanosandbox/sandboxes/test");
        let mounts = MountPlanner::plan(&config, &AgentType::Codex, sandbox_dir, None);

        // Codex: 2 merged state mounts + nanosandbox shared
        assert!(
            mounts.len() >= 3,
            "codex should have at least 3 mounts, got {}",
            mounts.len()
        );

        assert!(
            mounts
                .iter()
                .any(|m| m.guest_path == "/home/developer/.codex"),
            "should have .codex mount"
        );
        assert!(
            mounts
                .iter()
                .any(|m| m.guest_path == "/home/developer/.agents"),
            "should have .agents mount"
        );
    }

    #[test]
    fn test_plan_opencode_mounts() {
        let config = make_config(Some(AgentType::Opencode));
        let sandbox_dir = Path::new("/tmp/.nanosandbox/sandboxes/test");
        let mounts = MountPlanner::plan(&config, &AgentType::Opencode, sandbox_dir, None);

        // Opencode: 4 merged state mounts + nanosandbox shared
        assert!(
            mounts.len() >= 5,
            "opencode should have at least 5 mounts, got {}",
            mounts.len()
        );
        assert!(
            mounts
                .iter()
                .any(|m| m.guest_path == "/home/developer/.config/opencode"),
            "should have .config/opencode mount"
        );
        assert!(
            mounts
                .iter()
                .any(|m| m.guest_path == "/home/developer/.local/share/opencode"),
            "should have .local/share/opencode state mount (session DB persistence)"
        );
        let state_mount = mounts
            .iter()
            .find(|m| m.guest_path == "/home/developer/.local/share/opencode")
            .expect("opencode state mount must exist");
        assert!(!state_mount.readonly, "state mount should be RW");

        assert!(
            mounts
                .iter()
                .any(|m| m.guest_path == "/home/developer/.local/state/opencode"),
            "should have .local/state/opencode mount (managed-service registration)"
        );
        let service_state = mounts
            .iter()
            .find(|m| m.guest_path == "/home/developer/.local/state/opencode")
            .expect("opencode service state mount must exist");
        assert!(!service_state.readonly, "service state mount should be RW");

        let cache_mount = mounts
            .iter()
            .find(|m| m.guest_path == "/home/developer/.cache/opencode")
            .expect("opencode cache mount must exist");
        assert!(!cache_mount.readonly, "cache mount should be RW");
    }

    #[test]
    fn test_agent_state_dirs_opencode_includes_local_share() {
        let dirs = agent_state_dirs(AgentType::Opencode);
        assert_eq!(
            dirs,
            vec![
                "/home/developer/.config/opencode",
                "/home/developer/.local/share/opencode",
                "/home/developer/.local/state/opencode",
                "/home/developer/.cache/opencode",
            ]
        );
    }

    #[test]
    fn test_plan_aider_mounts() {
        let config = make_config(Some(AgentType::Aider));
        let sandbox_dir = Path::new("/tmp/.nanosandbox/sandboxes/test");
        let mounts = MountPlanner::plan(&config, &AgentType::Aider, sandbox_dir, None);

        assert!(
            mounts.len() >= 2,
            "aider should have at least 2 mounts, got {}",
            mounts.len()
        );
        assert!(
            mounts
                .iter()
                .any(|m| m.guest_path == "/home/developer/.aider"),
            "should have .aider mount"
        );
    }

    #[test]
    fn test_plan_gemini_mounts() {
        let config = make_config(Some(AgentType::Gemini));
        let sandbox_dir = Path::new("/tmp/.nanosandbox/sandboxes/test");
        let mounts = MountPlanner::plan(&config, &AgentType::Gemini, sandbox_dir, None);

        assert!(
            mounts.len() >= 2,
            "gemini should have at least 2 mounts, got {}",
            mounts.len()
        );
        assert!(
            mounts
                .iter()
                .any(|m| m.guest_path == "/home/developer/.gemini"),
            "should have .gemini mount"
        );
    }

    #[test]
    fn test_plan_crush_mounts() {
        let config = make_config(Some(AgentType::Crush));
        let sandbox_dir = Path::new("/tmp/.nanosandbox/sandboxes/test");
        let mounts = MountPlanner::plan(&config, &AgentType::Crush, sandbox_dir, None);

        assert!(
            mounts.len() >= 3,
            "crush should have at least 3 mounts, got {}",
            mounts.len()
        );
        assert!(
            mounts
                .iter()
                .any(|m| m.guest_path == "/home/developer/.config/crush"),
            "should have .config/crush mount"
        );
        let crush_data = mounts
            .iter()
            .find(|m| m.guest_path == "/home/developer/.local/share/crush");
        assert!(
            crush_data.is_some(),
            "crush .local/share/crush mount should exist (real data dir)"
        );
        assert!(
            !crush_data.unwrap().readonly,
            "crush data mount should be RW"
        );
    }

    #[test]
    fn test_plan_cursor_mounts() {
        let config = make_config(Some(AgentType::Cursor));
        let sandbox_dir = Path::new("/tmp/.nanosandbox/sandboxes/test");
        let mounts = MountPlanner::plan(&config, &AgentType::Cursor, sandbox_dir, None);

        // Cursor: 2 merged state mounts + nanosandbox shared
        assert!(
            mounts.len() >= 3,
            "cursor should have at least 3 mounts, got {}",
            mounts.len()
        );

        assert!(
            mounts
                .iter()
                .any(|m| m.guest_path == "/home/developer/.cursor"),
            "should have .cursor mount"
        );

        let auth_mount = mounts
            .iter()
            .find(|m| m.guest_path == "/home/developer/.config/cursor");
        assert!(
            auth_mount.is_some(),
            "should have .config/cursor mount (subscription login persistence)"
        );
        assert!(
            !auth_mount.unwrap().readonly,
            ".config/cursor login mount should be RW"
        );
    }

    #[test]
    fn test_plan_oh_my_agents_state_mounts() {
        let cases: &[(AgentType, &[&str])] = &[
            (AgentType::OhMyOpenAgent, &["/home/developer/.omo"]),
            (
                AgentType::OhMyCodex,
                &["/home/developer/.codex", "/home/developer/.agents"],
            ),
            (
                AgentType::OhMyClaude,
                &[
                    "/home/developer/.claude",
                    "/home/developer/.config/claude-omc",
                    "/home/developer/.omc",
                ],
            ),
        ];

        for (agent_type, state_dirs) in cases {
            let config = make_config(Some(*agent_type));
            let sandbox_dir = Path::new("/tmp/.nanosandbox/sandboxes/test");
            let mounts = MountPlanner::plan(&config, agent_type, sandbox_dir, None);

            for dir in *state_dirs {
                let m = mounts
                    .iter()
                    .find(|m| m.guest_path == *dir)
                    .unwrap_or_else(|| panic!("{:?} missing state mount {}", agent_type, dir));
                assert!(
                    !m.readonly,
                    "{:?} state mount {} should be RW",
                    agent_type, dir
                );
            }
        }
    }

    #[test]
    fn test_agent_state_prefixes_strip_guest_home() {
        assert_eq!(agent_state_prefixes(AgentType::Claude), vec![".claude"]);
        assert_eq!(
            agent_state_prefixes(AgentType::OhMyClaude),
            vec![".claude", ".config/claude-omc", ".omc"]
        );
        assert_eq!(
            agent_state_prefixes(AgentType::Goose),
            vec![".config/goose", ".local/share/goose", ".local/state/goose",]
        );
    }

    #[test]
    fn test_resolve_agent_config_host_path_omo() {
        let sandbox_dir = Path::new("/tmp/.nanosandbox/sandboxes/test");
        let path =
            resolve_agent_config_host_path(sandbox_dir, ".omo/omo.jsonc", AgentType::OhMyOpenAgent)
                .unwrap();
        assert_eq!(
            path,
            sandbox_dir.join("state").join(".omo").join("omo.jsonc")
        );
    }

    #[test]
    fn test_resolve_agent_config_host_path_nested_remainder() {
        let sandbox_dir = Path::new("/tmp/.nanosandbox/sandboxes/test");
        let path = resolve_agent_config_host_path(
            sandbox_dir,
            ".config/claude-omc/settings.json",
            AgentType::OhMyClaude,
        )
        .unwrap();
        assert_eq!(
            path,
            sandbox_dir
                .join("state")
                .join(".config_claude-omc")
                .join("settings.json")
        );
    }

    #[test]
    fn test_resolve_agent_config_longest_prefix_wins() {
        // `.config/claude-omc` is longer than `.claude`; a key under it must
        // resolve to the `.config_claude-omc` state dir, not `.claude`.
        let sandbox_dir = Path::new("/tmp/.nanosandbox/sandboxes/test");
        let path = resolve_agent_config_host_path(
            sandbox_dir,
            ".config/claude-omc/theme.json",
            AgentType::OhMyClaude,
        )
        .unwrap();
        assert_eq!(
            path,
            sandbox_dir
                .join("state")
                .join(".config_claude-omc")
                .join("theme.json")
        );
    }

    #[test]
    fn test_resolve_agent_config_rejects_traversal() {
        let sandbox_dir = Path::new("/tmp/.nanosandbox/sandboxes/test");
        for key in [
            "../escape",
            ".omo/../../etc/passwd",
            "/home/developer/.omo/omo.jsonc",
            ".omo/",
            ".omo/./omo.jsonc",
            ".omo//omo.jsonc",
            "",
            ".omo/omo\0.jsonc",
            "not-an-allowed-dir/file",
        ] {
            let result = resolve_agent_config_host_path(sandbox_dir, key, AgentType::OhMyOpenAgent);
            assert!(result.is_err(), "key {:?} must be rejected", key);
        }
    }

    #[test]
    fn test_resolve_agent_config_rejects_directory_key() {
        let sandbox_dir = Path::new("/tmp/.nanosandbox/sandboxes/test");
        let result = resolve_agent_config_host_path(sandbox_dir, ".omo", AgentType::OhMyOpenAgent);
        assert!(result.is_err(), "a bare prefix must be rejected");
    }

    /// A directory link: a symlink on Unix; on Windows a junction (the
    /// reparse point a normal user can create without Developer Mode).
    fn link_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            let out = std::process::Command::new("cmd")
                .arg("/c")
                .arg("mklink")
                .arg("/J")
                .arg(link)
                .arg(target)
                .output()
                .unwrap();
            assert!(out.status.success(), "mklink /J failed: {out:?}");
        }
    }

    #[test]
    fn test_resolve_agent_config_rejects_symlinked_parent() {
        let dir = tempfile::tempdir().unwrap();
        let sandbox_dir = dir.path().join("sandbox");
        std::fs::create_dir_all(sandbox_dir.join("state")).unwrap();
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        link_dir(&outside, &sandbox_dir.join("state").join(".omo"));

        let result = resolve_agent_config_host_path(
            &sandbox_dir,
            ".omo/omo.jsonc",
            AgentType::OhMyOpenAgent,
        );
        assert!(result.is_err(), "symlinked parent must be rejected");
        assert!(result.unwrap_err().contains("symlink"));
    }

    #[test]
    fn test_resolve_agent_config_rejects_symlinked_target() {
        let dir = tempfile::tempdir().unwrap();
        let sandbox_dir = dir.path().join("sandbox");
        std::fs::create_dir_all(sandbox_dir.join("state").join(".omo")).unwrap();
        let link = sandbox_dir.join("state").join(".omo").join("omo.jsonc");
        #[cfg(unix)]
        {
            let outside = dir.path().join("outside.jsonc");
            std::fs::write(&outside, "{}").unwrap();
            std::os::unix::fs::symlink(&outside, &link).unwrap();
        }
        // A file symlink needs Developer Mode on Windows; a junction at the
        // target path is the same kind of reparse point and must be refused.
        #[cfg(windows)]
        {
            let outside = dir.path().join("outside-dir");
            std::fs::create_dir_all(&outside).unwrap();
            link_dir(&outside, &link);
        }

        let result = resolve_agent_config_host_path(
            &sandbox_dir,
            ".omo/omo.jsonc",
            AgentType::OhMyOpenAgent,
        );
        assert!(result.is_err(), "symlinked target must be rejected");
        assert!(result.unwrap_err().contains("symlink"));
    }

    #[test]
    fn test_resolve_agent_config_accepts_existing_plain_parents() {
        let dir = tempfile::tempdir().unwrap();
        let sandbox_dir = dir.path().join("sandbox");
        std::fs::create_dir_all(sandbox_dir.join("state").join(".omo")).unwrap();
        let path = resolve_agent_config_host_path(
            &sandbox_dir,
            ".omo/omo.jsonc",
            AgentType::OhMyOpenAgent,
        )
        .unwrap();
        assert_eq!(
            path,
            sandbox_dir.join("state").join(".omo").join("omo.jsonc")
        );
    }

    #[test]
    fn test_validate_agent_config_limits() {
        let mut map = std::collections::HashMap::new();
        for i in 0..33 {
            map.insert(format!(".omo/file{}", i), "x".to_string());
        }
        let err = validate_agent_config(&map, AgentType::OhMyOpenAgent).unwrap_err();
        assert!(err.contains("32 file limit"), "got: {err}");

        let mut map = std::collections::HashMap::new();
        map.insert(
            ".omo/big".to_string(),
            "x".repeat(MAX_AGENT_CONFIG_FILE_BYTES + 1),
        );
        let err = validate_agent_config(&map, AgentType::OhMyOpenAgent).unwrap_err();
        assert!(err.contains("256 KiB"), "got: {err}");

        // Five files each exactly at the per-file limit exceed the 1 MiB total
        // while passing the per-file check.
        let mut map = std::collections::HashMap::new();
        for i in 0..5 {
            map.insert(
                format!(".omo/file{}", i),
                "x".repeat(MAX_AGENT_CONFIG_FILE_BYTES),
            );
        }
        let err = validate_agent_config(&map, AgentType::OhMyOpenAgent).unwrap_err();
        assert!(err.contains("1 MiB"), "got: {err}");
    }

    #[test]
    fn test_validate_agent_config_ok() {
        let mut map = std::collections::HashMap::new();
        map.insert(".omc/config.json".to_string(), "{}".to_string());
        map.insert(".claude/settings.json".to_string(), "{}".to_string());
        assert!(validate_agent_config(&map, AgentType::OhMyClaude).is_ok());
    }

    #[test]
    fn test_planned_mount_into_runtime() {
        let pm = PlannedMount {
            host_path: PathBuf::from("/host/path"),
            guest_path: "/guest/path".to_string(),
            readonly: true,
        };
        let rm: runtime_config::Mount = pm.into();
        assert_eq!(rm.host_path, PathBuf::from("/host/path"));
        assert_eq!(rm.container_path, "/guest/path");
        assert!(rm.readonly);
        assert_eq!(rm.mount_type, runtime_config::MountType::VirtioFs);
    }
}
