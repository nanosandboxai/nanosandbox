//! Deploy planning for agent sandboxes: build the plan + next-mode runtime
//! config and materialize it on disk. Shared by the CLI, TUI and desktop.

/// Materialize a deploy plan on disk: create host mount roots and write config files.
pub fn materialize_plan(
    starting: &crate::starting::StartClaim,
    plan: &sandbox::deploy::DeployPlan,
) -> anyhow::Result<()> {
    let sandbox_dir = starting.dir();
    std::fs::create_dir_all(sandbox_dir)?;
    // The key for the env digest `nanosb apply` compares (created once).
    crate::apply::ensure_env_salt(sandbox_dir)?;
    for mount in &plan.mounts {
        let host = &mount.host_path;
        if host.starts_with(sandbox_dir) {
            std::fs::create_dir_all(host)?;
        } else if !host.exists() {
            anyhow::bail!("mount host path does not exist: {}", host.display());
        }
    }

    for file in &plan.config_files {
        let path = match sandbox::deploy::merged_config_path(&file.relative_path) {
            Some(merged) => sandbox_dir.join("state").join(merged),
            None => sandbox_dir.join("config").join(&file.relative_path),
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, &file.content)?;
    }

    // Inline agent-config files are written AFTER generated config files so
    // user overrides win at the same guest path. They carry absolute host
    // paths under the sandbox state dir; parents are created and the file is
    // mode 0644 on Unix (agent config is non-secret and must be guest-readable).
    for file in &plan.agent_config_files {
        if let Some(parent) = file.host_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&file.host_path, &file.content)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file.host_path, std::fs::Permissions::from_mode(0o644))?;
        }
    }

    // Settings filled into the agent's own JSON files (Gemini's auth type):
    // last, so they see the generated and user files, and never change a
    // value already set there unless it is one we manage.
    for defaults in &plan.json_defaults {
        fill_json_defaults(&defaults.host_path, &defaults.value, &defaults.managed)?;
    }

    // Agent state dirs hold session state and tokens, so keep them private
    // (0700). OmO's device service refuses a state dir that other users can
    // read (`insecure_state_dir`), which otherwise breaks its sign-in.
    {
        let state = sandbox_dir.join("state");
        let mut state_dirs: Vec<&std::path::Path> = Vec::new();
        state_dirs.push(&state);
        for mount in &plan.mounts {
            if mount.host_path.starts_with(&state) {
                state_dirs.push(&mount.host_path);
            }
        }
        for file in &plan.agent_config_files {
            if let Some(parent) = file.host_path.parent() {
                if parent.starts_with(&state) {
                    state_dirs.push(parent);
                }
            }
        }
        for dir in state_dirs {
            if dir.exists() {
                nanosb_platform::sys::restrict_to_user(dir, true)?;
            }
        }
    }
    Ok(())
}

/// Fill `defaults` into the JSON file at `path`: keys it does not set are
/// added (nested objects filled the same way); a value it sets is kept unless
/// it is one of `managed` (written by us before, e.g. for other keys), which
/// is updated. A missing file is created; a file that is not a JSON object
/// (for example one with comments) is left as it is, so a user's settings
/// are never lost. The file is replaced atomically (temp file + rename).
fn fill_json_defaults(
    path: &std::path::Path,
    defaults: &serde_json::Value,
    managed: &[serde_json::Value],
) -> anyhow::Result<()> {
    fn fill(
        target: &mut serde_json::Map<String, serde_json::Value>,
        defaults: &serde_json::Value,
        managed: &[serde_json::Value],
    ) {
        let Some(defaults) = defaults.as_object() else {
            return;
        };
        for (key, value) in defaults {
            match target.get_mut(key) {
                None => {
                    target.insert(key.clone(), value.clone());
                }
                Some(serde_json::Value::Object(inner)) => fill(inner, value, managed),
                Some(existing) => {
                    if !value.is_object() && existing != value && managed.contains(existing) {
                        *existing = value.clone();
                    }
                }
            }
        }
    }
    let mut doc = match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(serde_json::Value::Object(map)) => map,
            // Not ours to rewrite: no warning either (the TUI's screen
            // would show it); the agent shows its own menu as before.
            _ => return Ok(()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::Map::new(),
        Err(e) => return Err(e.into()),
    };
    let before = doc.clone();
    fill(&mut doc, defaults, managed);
    if doc == before && path.exists() {
        return Ok(());
    }
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("{} has no parent directory", path.display()))?;
    std::fs::create_dir_all(parent)?;
    let text = serde_json::to_string_pretty(&serde_json::Value::Object(doc))?;
    let name = path
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("{} has no file name", path.display()))?;
    let tmp = parent.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    let written = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&tmp)?;
        std::io::Write::write_all(&mut file, text.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written?;
    Ok(())
}

/// Convert a deploy plan's mounts into runtime `ExtraMount` entries.
pub fn extra_mounts_from_plan(
    plan: &sandbox::deploy::DeployPlan,
) -> Vec<runtime_config::ExtraMount> {
    plan.mounts
        .iter()
        .enumerate()
        .map(|(index, mount)| runtime_config::ExtraMount {
            tag: format!("nanosb-{}", index),
            host_path: mount.host_path.to_string_lossy().to_string(),
            target: mount.guest_path.clone(),
            readonly: mount.readonly,
            give: false,
        })
        .collect()
}

/// Build the deploy plan and next-mode runtime config for an agent sandbox config.
///
/// The workspace mount is the project path itself: right for a shared
/// workspace (and no project). An isolated project's create path uses
/// [`deploy_plan_with_clone`] so the sandbox mounts its clone instead.
pub fn deploy_plan_for(
    config: &sandbox::AgentSandboxConfig,
    sandbox_dir: &std::path::Path,
) -> anyhow::Result<(sandbox::deploy::DeployPlan, runtime_config::SandboxConfig)> {
    deploy_plan_with_workspace(config, sandbox_dir, None)
}

/// [`deploy_plan_for`] for a sandbox whose project was set up as `project`
/// (an isolated clone): the workspace mount is the clone
/// (`ProjectMount::worktree_base`: a single repo's clone, a multi-repo
/// project's clone base with its sub-repo clones and linked loose items, or
/// a plain folder's copy), never the source folder. `None` (no project, or
/// a shared workspace) mounts the project path as [`deploy_plan_for`] does.
///
/// The clone is the workspace on every OS: on Windows, where the runtime would
/// have the guest make a clone of its own for an isolated workspace, the config
/// says `shared`. The desktop and the TUI both plan here.
pub fn deploy_plan_with_clone(
    config: &sandbox::AgentSandboxConfig,
    sandbox_dir: &std::path::Path,
    project: Option<&sandbox::ProjectMount>,
) -> anyhow::Result<(sandbox::deploy::DeployPlan, runtime_config::SandboxConfig)> {
    deploy_plan_with_clone_on(config, sandbox_dir, project, cfg!(windows))
}

/// [`deploy_plan_with_clone`] on Windows or not.
pub fn deploy_plan_with_clone_on(
    config: &sandbox::AgentSandboxConfig,
    sandbox_dir: &std::path::Path,
    project: Option<&sandbox::ProjectMount>,
    windows: bool,
) -> anyhow::Result<(sandbox::deploy::DeployPlan, runtime_config::SandboxConfig)> {
    let clone = project.and_then(|p| p.worktree_base.as_deref());
    let (plan, mut rc) = deploy_plan_with_workspace(config, sandbox_dir, clone)?;
    if windows && clone.is_some() {
        rc.workspace_mode = runtime_config::WorkspaceMode::Shared;
    }
    Ok((plan, rc))
}

/// The agent config a deploy plan uses: `config.resolved_agent` when set
/// (a registry agent, or skills the caller resolved), else one built from
/// the config's own fields with no skills (the desktop and `nanosb run`
/// path). The desktop sets `resolved_agent` to this plus its store's skills.
pub fn resolved_or_default(config: &sandbox::AgentSandboxConfig) -> sandbox::ResolvedAgentConfig {
    config
        .resolved_agent
        .clone()
        .unwrap_or_else(|| sandbox::ResolvedAgentConfig {
            agent_name: config
                .agent
                .clone()
                .unwrap_or_else(|| "default".to_string()),
            prompt: config.prompt.clone().unwrap_or_default(),
            skills: Vec::new(),
            mcp_servers: config.mcp_servers.clone(),
            auto_mode: config.auto_mode,
            interactive: config.interactive,
            permissions: config.permissions,
            agent_type: config.agent_type,
            claude_settings: config.claude_settings.clone(),
        })
}

/// Whether the sandbox runs an agent, as the user `developer` unless it says otherwise.
pub(crate) fn has_agent(config: &sandbox::AgentSandboxConfig) -> bool {
    config.agent_type.is_some()
        || config.agent.is_some()
        || config.prompt.is_some()
        || config.auto_mode
}

fn deploy_plan_with_workspace(
    config: &sandbox::AgentSandboxConfig,
    sandbox_dir: &std::path::Path,
    workspace: Option<&std::path::Path>,
) -> anyhow::Result<(sandbox::deploy::DeployPlan, runtime_config::SandboxConfig)> {
    let mut resolved = resolved_or_default(config);
    // The sandbox.yml `prompt` is authoritative. Registry resolution (skills-only
    // or an agent definition) can leave the resolved prompt empty, which would
    // boot a headless agent with no task and no `--print` input.
    if let Some(prompt) = config.prompt.as_ref().filter(|p| !p.is_empty()) {
        resolved.prompt = prompt.clone();
    }
    let plan = sandbox::deploy::DeployPlanner::plan(config, &resolved, sandbox_dir, workspace)
        .map_err(|e| anyhow::anyhow!("{}", e))?;
    let mut rc = config.sandbox.clone();
    rc.runtime_mode = runtime_config::RuntimeMode::Next;
    // Windows: the exec agent is always in the guest (it boots the disk
    // image), so every sandbox serves the exec channel: `nanosb exec` works
    // and the isolated workspace syncs over it (WIN-43).
    #[cfg(windows)]
    if rc.vsock_socket.is_none() {
        rc.vsock_socket = Some(sandbox_dir.join("exec.sock").to_string_lossy().into_owned());
        rc.vsock_port = Some(crate::deploy::EXEC_VSOCK_PORT);
    }
    let has_agent = has_agent(config);
    if has_agent && rc.user.is_none() && !rc.run_as_root {
        rc.user = Some("developer".to_string());
        if rc.home.is_none() {
            rc.home = Some("/home/developer".to_string());
        }
    }
    if has_agent {
        rc.command = Some(plan.agent_command.binary.clone());
        rc.command_args = plan.agent_command.args.clone();
        let agent_type = config.agent_type.unwrap_or(sandbox::AgentType::Claude);
        rc.env = sandbox::deploy::AgentCommandBuilder::build_env(
            &agent_type,
            config.auto_mode,
            config.permissions,
            &plan.env,
        );
        // Goose needs `GOOSE_PROVIDER`/`GOOSE_MODEL`; reuse the TUI resolver
        // (no-op when `GOOSE_PROVIDER` is already set, so explicit env wins).
        if agent_type == sandbox::AgentType::Goose {
            super::env::resolve_goose_env(&mut rc.env, config.model.as_deref());
        }
    }
    Ok((plan, rc))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With a claim, as every front door has one.
    fn materialize_plan(
        dir: &std::path::Path,
        plan: &sandbox::deploy::DeployPlan,
    ) -> anyhow::Result<()> {
        super::materialize_plan(&crate::starting::claim(dir)?, plan)
    }

    #[test]
    fn deploy_plan_defaults_agent_to_developer() {
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "d".to_string();
        config.sandbox.image = "claude".to_string();
        config.agent_type = Some(sandbox::AgentType::Claude);
        let dir = std::env::temp_dir().join("nanosb-deploy-test-defaults");
        let (_plan, rc) = deploy_plan_for(&config, &dir).unwrap();
        assert_eq!(rc.user.as_deref(), Some("developer"));
        assert_eq!(rc.home.as_deref(), Some("/home/developer"));
    }

    #[test]
    fn deploy_plan_respects_explicit_user() {
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "d".to_string();
        config.sandbox.image = "claude".to_string();
        config.sandbox.user = Some("2000".to_string());
        config.agent_type = Some(sandbox::AgentType::Claude);
        let dir = std::env::temp_dir().join("nanosb-deploy-test-explicit");
        let (_plan, rc) = deploy_plan_for(&config, &dir).unwrap();
        assert_eq!(rc.user.as_deref(), Some("2000"));
    }

    #[test]
    fn materialize_writes_config_into_sandbox_state_not_workspace() {
        use std::collections::HashMap;

        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "materialize-test".to_string();
        config.sandbox.image = "claude".to_string();
        config.agent_type = Some(sandbox::AgentType::Claude);
        config.mcp_servers = HashMap::from([(
            "github".to_string(),
            sandbox::McpServerConfig {
                command: "npx".to_string(),
                args: vec![
                    "-y".to_string(),
                    "@modelcontextprotocol/server-github".to_string(),
                ],
                env: HashMap::new(),
                enabled: true,
                ..Default::default()
            },
        )]);
        let ws = tempfile::tempdir().unwrap();
        config.sandbox.project = Some(runtime_config::ProjectConfig {
            path: ws.path().to_path_buf(),
            branch: None,
            mount_point: sandbox::deploy::GUEST_HOME.to_string(),
            auto_sync: false,
        });

        let sandbox_dir = std::env::temp_dir().join("nanosb-materialize-test");
        let _ = std::fs::remove_dir_all(&sandbox_dir);
        let (plan, _rc) = deploy_plan_for(&config, &sandbox_dir).unwrap();
        materialize_plan(&sandbox_dir, &plan).unwrap();

        // Merged config lives in the sandbox state dir (mounted at ~/.claude), not the workspace.
        assert!(
            sandbox_dir.join("state/.claude/.claude.json").exists(),
            "merged config must be written under the sandbox state dir"
        );
        assert!(
            !ws.path().join(".claude").exists(),
            "config must not be written into the workspace dir"
        );
        let _ = std::fs::remove_dir_all(&sandbox_dir);
    }

    #[test]
    fn materialize_selects_gemini_auth_and_keeps_other_settings() {
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "gemini-auth-materialize".to_string();
        config.sandbox.image = "gemini".to_string();
        config.agent_type = Some(sandbox::AgentType::Gemini);
        config
            .sandbox
            .env
            .insert("GEMINI_API_KEY".to_string(), "k".to_string());
        let dir = tempfile::tempdir().unwrap();
        let sandbox_dir = dir.path().join("sb");
        let settings = sandbox_dir.join("state/.gemini/settings.json");

        // A fresh sandbox gets the file.
        let (plan, _rc) = deploy_plan_for(&config, &sandbox_dir).unwrap();
        materialize_plan(&sandbox_dir, &plan).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(v["security"]["auth"]["selectedType"], "gemini-api-key");

        // Existing settings are kept, and a type the user chose wins.
        std::fs::write(
            &settings,
            r#"{"ui":{"theme":"Dracula"},"security":{"folderTrust":{"enabled":false},"auth":{"selectedType":"oauth-personal"}}}"#,
        )
        .unwrap();
        materialize_plan(&sandbox_dir, &plan).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(v["ui"]["theme"], "Dracula");
        assert_eq!(v["security"]["folderTrust"]["enabled"], false);
        assert_eq!(v["security"]["auth"]["selectedType"], "oauth-personal");

        // A file without the type gets it, its other settings kept.
        std::fs::write(&settings, r#"{"ui":{"theme":"Dracula"},"security":{}}"#).unwrap();
        materialize_plan(&sandbox_dir, &plan).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(v["ui"]["theme"], "Dracula");
        assert_eq!(v["security"]["auth"]["selectedType"], "gemini-api-key");

        // A file that is not plain JSON (comments) is left alone.
        let jsonc = "// mine\n{\"ui\":{}}\n";
        std::fs::write(&settings, jsonc).unwrap();
        materialize_plan(&sandbox_dir, &plan).unwrap();
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), jsonc);
    }

    fn gemini_config(env: &[(&str, &str)]) -> sandbox::AgentSandboxConfig {
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "gemini-keys".to_string();
        config.sandbox.image = "gemini".to_string();
        config.agent_type = Some(sandbox::AgentType::Gemini);
        for (k, v) in env {
            config.sandbox.env.insert(k.to_string(), v.to_string());
        }
        config
    }

    fn selected_type(settings: &std::path::Path) -> serde_json::Value {
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(settings).unwrap()).unwrap();
        v["security"]["auth"]["selectedType"].clone()
    }

    #[test]
    fn materialize_follows_gemini_keys_that_change() {
        let dir = tempfile::tempdir().unwrap();
        let sandbox_dir = dir.path().join("sb");
        let settings = sandbox_dir.join("state/.gemini/settings.json");
        let materialize = |env: &[(&str, &str)]| {
            let (plan, _rc) = deploy_plan_for(&gemini_config(env), &sandbox_dir).unwrap();
            materialize_plan(&sandbox_dir, &plan).unwrap();
        };

        materialize(&[("GOOGLE_API_KEY", "k"), ("GOOGLE_CLOUD_PROJECT", "p")]);
        assert_eq!(selected_type(&settings), "vertex-ai");
        // Recreated with a Gemini API key instead: the type we wrote follows.
        materialize(&[("GEMINI_API_KEY", "k")]);
        assert_eq!(selected_type(&settings), "gemini-api-key");
        // And back.
        materialize(&[
            ("GOOGLE_API_KEY", "k"),
            ("GOOGLE_GENAI_USE_VERTEXAI", "true"),
        ]);
        assert_eq!(selected_type(&settings), "vertex-ai");
        // Keys that select nothing leave the file as it is.
        let before = std::fs::read_to_string(&settings).unwrap();
        materialize(&[("GOOGLE_API_KEY", "k")]);
        materialize(&[]);
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), before);
        // A type we never write is the user's: kept whatever the keys.
        std::fs::write(
            &settings,
            r#"{"security":{"auth":{"selectedType":"compute-default-credentials"}}}"#,
        )
        .unwrap();
        materialize(&[("GEMINI_API_KEY", "k")]);
        assert_eq!(selected_type(&settings), "compute-default-credentials");
        // No temp files are left beside it.
        let leftovers: Vec<_> = std::fs::read_dir(settings.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn materialize_gemini_mcp_settings_keep_the_selected_type() {
        // config_gen writes ~/.gemini/settings.json (mcpServers) on every
        // create; the auth type is filled in after it.
        let mut config = gemini_config(&[("GEMINI_API_KEY", "k")]);
        config.mcp_servers.insert(
            "fetch".to_string(),
            sandbox::McpServerConfig {
                command: "uvx".to_string(),
                args: vec!["mcp-server-fetch".to_string()],
                env: std::collections::HashMap::new(),
                enabled: true,
                ..Default::default()
            },
        );
        let dir = tempfile::tempdir().unwrap();
        let sandbox_dir = dir.path().join("sb");
        let settings = sandbox_dir.join("state/.gemini/settings.json");
        for _ in 0..2 {
            let (plan, _rc) = deploy_plan_for(&config, &sandbox_dir).unwrap();
            materialize_plan(&sandbox_dir, &plan).unwrap();
            let v: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
            assert_eq!(v["mcpServers"]["fetch"]["command"], "uvx", "{v}");
            assert_eq!(v["security"]["auth"]["selectedType"], "gemini-api-key");
        }
    }

    #[cfg(unix)]
    #[test]
    fn materialize_writes_agent_config_byte_identical_with_0644() {
        use std::os::unix::fs::PermissionsExt;

        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "agent-config-materialize".to_string();
        config.sandbox.image = "claude".to_string();
        config.agent_type = Some(sandbox::AgentType::OhMyOpenAgent);
        config.agent_config.insert(
            ".omo/omo.jsonc".to_string(),
            "{\"categories\":{\"default\":{\"model\":\"x\"}}}\n".to_string(),
        );

        let sandbox_dir = std::env::temp_dir().join("nanosb-agent-config-materialize");
        let _ = std::fs::remove_dir_all(&sandbox_dir);
        let (plan, _rc) = deploy_plan_for(&config, &sandbox_dir).unwrap();
        materialize_plan(&sandbox_dir, &plan).unwrap();

        let written = sandbox_dir.join("state/.omo/omo.jsonc");
        assert!(written.exists(), "agent_config file must be written");
        assert_eq!(
            std::fs::read_to_string(&written).unwrap(),
            "{\"categories\":{\"default\":{\"model\":\"x\"}}}\n",
            "content must be byte-identical"
        );
        let mode = std::fs::metadata(&written).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o644, "agent_config file must be 0644");

        // No writes outside the sandbox state dir.
        assert!(
            !sandbox_dir.join("config").join(".omo").exists(),
            "agent_config must not be written under config/"
        );
        let _ = std::fs::remove_dir_all(&sandbox_dir);
    }

    #[cfg(unix)]
    #[test]
    fn materialize_keeps_state_dirs_private_0700() {
        use std::os::unix::fs::PermissionsExt;

        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "state-dir-private-0700".to_string();
        config.sandbox.image = "claude".to_string();
        config.agent_type = Some(sandbox::AgentType::OhMyOpenAgent);
        config
            .agent_config
            .insert(".omo/omo.jsonc".to_string(), "{}\n".to_string());
        config
            .agent_config
            .insert(".omo/agent/settings.json".to_string(), "{}\n".to_string());

        let sandbox_dir = std::env::temp_dir().join("nanosb-state-dir-private-0700");
        let _ = std::fs::remove_dir_all(&sandbox_dir);
        let (plan, _rc) = deploy_plan_for(&config, &sandbox_dir).unwrap();
        materialize_plan(&sandbox_dir, &plan).unwrap();

        for dir in [
            sandbox_dir.join("state"),
            sandbox_dir.join("state/.omo"),
            sandbox_dir.join("state/.omo/agent"),
        ] {
            let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(
                mode,
                0o700,
                "{} must be 0700, got {:o}",
                dir.display(),
                mode
            );
        }
        let _ = std::fs::remove_dir_all(&sandbox_dir);
    }

    #[cfg(unix)]
    #[test]
    fn materialize_keeps_all_oh_my_state_dirs_private() {
        use std::os::unix::fs::PermissionsExt;

        for (agent, name) in [
            (sandbox::AgentType::OhMyOpenAgent, "omo"),
            (sandbox::AgentType::OhMyCodex, "omx"),
            (sandbox::AgentType::OhMyClaude, "omc"),
        ] {
            let mut config = sandbox::AgentSandboxConfig::default();
            config.sandbox.name = format!("state-private-{name}");
            config.sandbox.image = "x".to_string();
            config.agent_type = Some(agent);

            let sandbox_dir = std::env::temp_dir().join(format!("nanosb-state-private-{name}"));
            let _ = std::fs::remove_dir_all(&sandbox_dir);
            let (plan, _rc) = deploy_plan_for(&config, &sandbox_dir).unwrap();
            materialize_plan(&sandbox_dir, &plan).unwrap();

            let state = sandbox_dir.join("state");
            let state_mounts: Vec<_> = plan
                .mounts
                .iter()
                .filter(|m| m.host_path.starts_with(&state))
                .collect();
            assert!(
                !state_mounts.is_empty(),
                "{name}: expected at least one state mount"
            );
            for mount in state_mounts {
                let mode = std::fs::metadata(&mount.host_path)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777;
                assert_eq!(
                    mode, 0o700,
                    "{name}: state dir {:?} must be 0700, got {:o}",
                    mount.host_path, mode
                );
            }
            let state_mode = std::fs::metadata(&state).unwrap().permissions().mode() & 0o777;
            assert_eq!(state_mode, 0o700, "{name}: state root must be 0700");
            let _ = std::fs::remove_dir_all(&sandbox_dir);
        }
    }

    #[test]
    fn resolved_or_default_matches_previous() {
        // No resolved agent: built from the config's own fields, no skills.
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "resolved-default".to_string();
        config.agent = Some("reviewer".to_string());
        config.prompt = Some("review it".to_string());
        config.auto_mode = true;
        config.interactive = true;
        config.permissions = sandbox::Permissions::AllowAll;
        config.agent_type = Some(sandbox::AgentType::Codex);
        config.mcp_servers.insert(
            "fetch".to_string(),
            sandbox::McpServerConfig {
                command: "uvx".to_string(),
                args: vec![],
                env: std::collections::HashMap::new(),
                enabled: true,
                ..Default::default()
            },
        );
        let r = resolved_or_default(&config);
        assert_eq!(r.agent_name, "reviewer");
        assert_eq!(r.prompt, "review it");
        assert!(r.skills.is_empty());
        assert!(r.mcp_servers.contains_key("fetch"));
        assert!(r.auto_mode && r.interactive);
        assert_eq!(r.permissions, sandbox::Permissions::AllowAll);
        assert_eq!(r.agent_type, Some(sandbox::AgentType::Codex));

        // No agent name or prompt: "default" and an empty prompt.
        let bare = resolved_or_default(&sandbox::AgentSandboxConfig::default());
        assert_eq!(bare.agent_name, "default");
        assert_eq!(bare.prompt, "");

        // A resolved agent is returned as it is.
        let mut set = r.clone();
        set.agent_name = "from-registry".to_string();
        config.resolved_agent = Some(set);
        assert_eq!(resolved_or_default(&config).agent_name, "from-registry");
    }

    #[test]
    fn deploy_plan_run_as_root_not_overridden() {
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "d".to_string();
        config.sandbox.image = "claude".to_string();
        config.sandbox.run_as_root = true;
        config.agent_type = Some(sandbox::AgentType::Claude);
        let dir = std::env::temp_dir().join("nanosb-deploy-test-root");
        let (_plan, rc) = deploy_plan_for(&config, &dir).unwrap();
        assert_ne!(rc.user.as_deref(), Some("developer"));
    }

    #[test]
    fn deploy_plan_prefers_sandbox_prompt_over_empty_resolved() {
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "prompt-test".to_string();
        config.sandbox.image = "claude".to_string();
        config.agent_type = Some(sandbox::AgentType::Claude);
        config.prompt = Some("do the thing".to_string());
        config.resolved_agent = Some(sandbox::ResolvedAgentConfig {
            agent_name: String::new(),
            prompt: String::new(),
            skills: Vec::new(),
            mcp_servers: Default::default(),
            auto_mode: false,
            interactive: false,
            permissions: sandbox::Permissions::Default,
            agent_type: Some(sandbox::AgentType::Claude),
            claude_settings: None,
        });
        let dir = std::env::temp_dir().join("nanosb-deploy-test-prompt");
        let (plan, _rc) = deploy_plan_for(&config, &dir).unwrap();
        assert!(plan.agent_command.args.contains(&"--print".to_string()));
        assert!(plan
            .agent_command
            .args
            .contains(&"do the thing".to_string()));
    }

    #[test]
    fn deploy_plan_forwards_model_to_agent_command() {
        let dir = std::env::temp_dir().join(format!("nanosb-deploy-model-{}", std::process::id()));

        // (a) Claude + model → `--model <id>` on the agent CLI.
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "model-test".to_string();
        config.sandbox.image = "claude".to_string();
        config.agent_type = Some(sandbox::AgentType::Claude);
        config.model = Some("claude-sonnet-4-5-20250929".to_string());
        let (plan, _rc) = deploy_plan_for(&config, &dir).unwrap();
        assert!(plan.agent_command.args.contains(&"--model".to_string()));
        assert!(plan
            .agent_command
            .args
            .contains(&"claude-sonnet-4-5-20250929".to_string()));

        // (b) Claude + no model → no `--model` flag.
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "model-test".to_string();
        config.sandbox.image = "claude".to_string();
        config.agent_type = Some(sandbox::AgentType::Claude);
        config.model = None;
        let (plan, _rc) = deploy_plan_for(&config, &dir).unwrap();
        assert!(!plan.agent_command.args.contains(&"--model".to_string()));

        // (c) Goose + model → GOOSE_PROVIDER/GOOSE_MODEL env, prefix stripped.
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "model-test".to_string();
        config.sandbox.image = "goose".to_string();
        config.agent_type = Some(sandbox::AgentType::Goose);
        config.model = Some("anthropic/claude-sonnet-4-5-20250929".to_string());
        let (_plan, rc) = deploy_plan_for(&config, &dir).unwrap();
        assert_eq!(
            rc.env.get("GOOSE_PROVIDER").map(String::as_str),
            Some("anthropic")
        );
        assert_eq!(
            rc.env.get("GOOSE_MODEL").map(String::as_str),
            Some("claude-sonnet-4-5-20250929")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
