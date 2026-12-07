//! New agent IPC: the agent catalog, creating an agent into a new pane, the
//! sheet's `/add` preview, project status and recent projects.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::{AppHandle, Manager};
use ts_rs::TS;

use crate::agents::ProtocolKiller;
use crate::commands::workspace::{emit, Workspace};
use crate::error::{ApiError, ApiErrorCode};
use crate::new_agent::{
    first_step, prepare, run_create, CreateEnv, NewAgentReq, BROWSER_LOGIN_AGENTS,
};
use crate::persist::{desktop_dir, RECENT_FILE};
use crate::recent::{self, RecentProject};

use super::secrets::{names_or_empty, RuntimeSecretNames};

/// One credential key an agent accepts, and whether the app's environment
/// has it. Never carries the value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ProviderStatus {
    pub key: String,
    pub configured: bool,
}

/// An agent the New agent sheet offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AgentOption {
    /// `/add` name (`claude`).
    pub name: String,
    /// Display name (`Claude Code`).
    pub label: String,
    /// The agent's default provider (`anthropic`), or `None` when it derives
    /// the provider from the model (multi-provider).
    pub provider: Option<String>,
    /// Credential keys it accepts.
    pub providers: Vec<ProviderStatus>,
    /// Known model ids (the provider catalog).
    pub models: Vec<String>,
    pub default_model: Option<String>,
    /// Default vCPUs / memory (MiB) for this agent.
    pub cpus: u32,
    pub memory_mb: u32,
    /// Whether it can sign in through the browser from an interactive pane.
    pub browser_sign_in: bool,
}

/// Display name of an agent (`/add` name → product name).
pub fn agent_label(name: &str) -> String {
    match name {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "goose" => "Goose",
        "opencode" => "OpenCode",
        "cursor" => "Cursor",
        "aider" => "Aider",
        "gemini" => "Gemini CLI",
        "crush" => "Crush",
        "oh-my-openagent" => "Oh My OpenAgent",
        "oh-my-codex" => "Oh My Codex",
        "oh-my-claude" => "Oh My Claude",
        other => other,
    }
    .to_string()
}

/// The sheet's agent cards, in `/add`'s order (Claude Code, Goose, …), with
/// the credential keys the app's environment (`host`) has.
pub fn catalog(host: &dyn Fn(&str) -> bool) -> Vec<AgentOption> {
    let models = sandbox::config::models::ModelsRegistry::load();
    nanosb_commands::SUPPORTED_AGENTS
        .iter()
        .map(|&name| {
            let compute = name
                .parse::<sandbox::AgentType>()
                .map(sandbox::agent_compute_for)
                .unwrap_or(sandbox::AgentComputeDefaults {
                    cpus: 2,
                    memory_mb: 2048,
                });
            AgentOption {
                name: name.to_string(),
                label: agent_label(name),
                // A bare model resolves to the agent's default provider.
                provider: sandbox::providers::resolve(name, "default").and_then(|r| r.provider),
                providers: sandbox::providers::accepted_keys(name)
                    .into_iter()
                    .map(|key| ProviderStatus {
                        configured: host(&key),
                        key,
                    })
                    .collect(),
                models: models
                    .as_ref()
                    .map(|m| m.models_for(name).to_vec())
                    .unwrap_or_default(),
                default_model: None,
                cpus: compute.cpus,
                memory_mb: compute.memory_mb,
                browser_sign_in: BROWSER_LOGIN_AGENTS.contains(&name),
            }
        })
        .collect()
}

fn host_has(key: &str) -> bool {
    std::env::var_os(key).is_some_and(|v| !v.is_empty())
}

/// A key is configured when the app's environment has it **or** the
/// runtime's secret store does. A GUI-launched macOS app gets almost no shell
/// environment, so the store is often the only place a key shows up.
pub fn configured_in<'a>(
    env: &'a dyn Fn(&str) -> bool,
    store: &'a BTreeSet<String>,
) -> impl Fn(&str) -> bool + 'a {
    move |key| env(key) || store.contains(key)
}

/// Key names in the runtime's secret stores (empty, logged, when the runtime
/// is unreachable: the environment still counts).
fn runtime_secret_names(app: &AppHandle) -> BTreeSet<String> {
    match super::sandboxes::connect(app) {
        Ok((client, status)) => names_or_empty(&RuntimeSecretNames {
            client: &client,
            capabilities: &status.capabilities,
        }),
        Err(e) => {
            eprintln!(
                "nanosb-desktop: runtime secret names unavailable: {}",
                e.message
            );
            BTreeSet::new()
        }
    }
}

fn host_value(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::internal(format!("task failed: {e}")))?
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or_default()
}

fn recent_file() -> PathBuf {
    desktop_dir(&nanosb_host::supervisor::nanosb_home()).join(RECENT_FILE)
}

/// Validate `req`, add a `Loading` pane for it and create the agent in the
/// background (progress and failure show on the pane). Returns the pane id;
/// validation errors (unknown agent, missing credentials, …) are returned
/// before any pane appears.
pub fn start_create(app: &AppHandle, req: NewAgentReq) -> Result<u32, ApiError> {
    let auto_sync = sandbox::UserSettings::load().gitsync.auto_sync;
    let prepared = prepare(&req, &host_value, auto_sync)?;
    let status = super::sandboxes::current_status(app)?;
    if !status.compatible {
        return Err(ApiError::new(
            ApiErrorCode::RuntimeIncompatible,
            "the runtime is incompatible with this app",
        ));
    }
    let exe = crate::runtime_mgr::supervisor_exe(&status);
    let id = app
        .state::<Workspace>()
        .add_creating(prepared.pane.clone(), first_step(&prepared));
    emit(app);

    let handle = app.clone();
    let spawned = std::thread::Builder::new()
        .name("agent-create".into())
        .spawn(move || {
            let app = handle;
            let ws = app.state::<Workspace>();
            let killer = ProtocolKiller {
                helper_socket: status.helper_socket,
            };
            let notify = || emit(&app);
            let env = CreateEnv {
                ws: &ws,
                sandboxes_root: nanosb_host::supervisor::sandboxes_root(),
                recent_file: recent_file(),
                killer: &killer,
                notify: &notify,
                now_ms: now_ms(),
            };
            let name = prepared.name.clone();
            match run_create(&env, id, prepared, exe, &nanosb_host::agent::create_agent) {
                Ok(()) => app.state::<crate::watchers::Watchers>().nudge(),
                Err(e) => eprintln!("nanosb-desktop: creating '{name}' failed: {}", e.message),
            }
        });
    if let Err(e) = spawned {
        let msg = format!("could not start the create: {e}");
        app.state::<Workspace>()
            .set_status(id, crate::store::PaneStatus::Error { msg: msg.clone() });
        emit(app);
        return Err(ApiError::internal(msg));
    }
    Ok(id)
}

/// The agents the sheet offers; a key counts as configured when the app's
/// environment or the runtime's secret store has it.
#[tauri::command]
pub async fn agents_catalog(app: AppHandle) -> Result<Vec<AgentOption>, ApiError> {
    blocking(move || {
        let store = runtime_secret_names(&app);
        let has = configured_in(&host_has, &store);
        Ok(catalog(&has))
    })
    .await
}

/// Create an agent into a new pane (see [`start_create`]).
#[tauri::command]
pub async fn agent_create(app: AppHandle, req: NewAgentReq) -> Result<u32, ApiError> {
    blocking(move || start_create(&app, req)).await
}

/// The `/add …` line equivalent to the sheet's form, or a `Conflict` whose
/// message is the note to show when the form has no single `/add` line
/// (a value with spaces).
#[tauri::command]
pub fn agent_add_command(req: NewAgentReq) -> Result<String, ApiError> {
    req.to_add_command()
        .map_err(|e| ApiError::new(ApiErrorCode::Conflict, e.to_string()))
}

/// Whether the app's environment or the runtime's secret store has each key
/// (names only; never values).
#[tauri::command]
pub async fn env_keys(app: AppHandle, keys: Vec<String>) -> Result<Vec<ProviderStatus>, ApiError> {
    blocking(move || {
        let store = runtime_secret_names(&app);
        let has = configured_in(&host_has, &store);
        Ok(keys
            .into_iter()
            .map(|key| ProviderStatus {
                configured: has(&key),
                key,
            })
            .collect())
    })
    .await
}

/// Recent projects, most recent first.
#[tauri::command]
pub async fn recent_projects() -> Result<Vec<RecentProject>, ApiError> {
    blocking(|| Ok(recent::read(&recent_file()))).await
}

/// A short description of a project path for the sheet (`git, clean`,
/// `git, 3 changed`, `2 repos`, `no git`).
pub fn describe_project(path: &Path) -> Result<String, ApiError> {
    let pm = sandbox::ProjectMount::detect(path)
        .map_err(|e| ApiError::new(ApiErrorCode::NotFound, e))?;
    Ok(match &pm.layout {
        sandbox::ProjectLayout::SingleRepo { repo_path, .. } => {
            let out = nanosb_host::gitcmd::host_git()
                .args(["status", "--porcelain"])
                .current_dir(repo_path)
                .output()
                .map_err(|e| ApiError::internal(format!("git status: {e}")))?;
            if !out.status.success() {
                return Err(ApiError::internal(format!(
                    "git status failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            match String::from_utf8_lossy(&out.stdout).lines().count() {
                0 => "git, clean".to_string(),
                n => format!("git, {n} changed"),
            }
        }
        sandbox::ProjectLayout::MultiRepo { repos, .. } => format!("{} repos", repos.len()),
        sandbox::ProjectLayout::NoGit => "no git".to_string(),
    })
}

#[tauri::command]
pub async fn project_status(project: String) -> Result<String, ApiError> {
    blocking(move || describe_project(Path::new(&project))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_lists_add_agents_with_key_status_only() {
        let cat = catalog(&|k| k == "ANTHROPIC_API_KEY");
        let names: Vec<&str> = cat.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, nanosb_commands::SUPPORTED_AGENTS);
        let claude = &cat[0];
        assert_eq!(claude.label, "Claude Code");
        assert_eq!(claude.provider.as_deref(), Some("anthropic"));
        assert!(claude.browser_sign_in);
        assert!(claude.providers.contains(&ProviderStatus {
            key: "ANTHROPIC_API_KEY".into(),
            configured: true
        }));
        assert!(claude
            .providers
            .iter()
            .any(|p| p.key == "CLAUDE_CODE_OAUTH_TOKEN" && !p.configured));
        assert!(!claude.models.is_empty(), "models come from the catalog");
        let opencode = cat.iter().find(|a| a.name == "opencode").unwrap();
        assert_eq!(
            opencode.provider, None,
            "derives the provider from the model"
        );
        let omc = cat.iter().find(|a| a.name == "oh-my-claude").unwrap();
        assert!(!omc.browser_sign_in);
    }

    struct FakeStore(Result<BTreeSet<String>, ApiError>);

    impl super::super::secrets::SecretNames for FakeStore {
        fn secret_names(&self) -> Result<BTreeSet<String>, ApiError> {
            self.0.clone()
        }
    }

    #[test]
    fn keys_in_the_runtime_secret_store_count_as_configured() {
        let store = names_or_empty(&FakeStore(Ok(BTreeSet::from([
            "OPENAI_API_KEY".to_string()
        ]))));
        // The GUI app's environment has nothing.
        let env = |_: &str| false;
        let cat = catalog(&configured_in(&env, &store));
        let codex = cat.iter().find(|a| a.name == "codex").unwrap();
        let status = |k: &str| {
            codex
                .providers
                .iter()
                .find(|p| p.key == k)
                .map(|p| p.configured)
        };
        assert_eq!(status("OPENAI_API_KEY"), Some(true), "from the store");
        assert_eq!(status("CODEX_API_KEY"), Some(false));

        // Env alone still counts; a store that cannot answer adds nothing.
        let broken = names_or_empty(&FakeStore(Err(ApiError::runtime_unavailable("down"))));
        assert!(broken.is_empty());
        let env = |k: &str| k == "CODEX_API_KEY";
        let has = configured_in(&env, &broken);
        assert!(has("CODEX_API_KEY"));
        assert!(!has("OPENAI_API_KEY"));
    }

    #[test]
    fn describe_project_reports_git_state() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(dir.path().join("a"), "1").unwrap();
        git(&["add", "a"]);
        git(&["commit", "-q", "-m", "i"]);
        assert_eq!(describe_project(dir.path()).unwrap(), "git, clean");
        std::fs::write(dir.path().join("b"), "2").unwrap();
        assert_eq!(describe_project(dir.path()).unwrap(), "git, 1 changed");
        let missing = describe_project(&dir.path().join("nope")).unwrap_err();
        assert_eq!(missing.code, ApiErrorCode::NotFound);
    }
}
