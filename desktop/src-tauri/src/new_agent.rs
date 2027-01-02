//! The New sandbox flow (sheet, `/add` in the palette): the request,
//! its equivalent `/add …` line, validation, the agent config, and the
//! create orchestration around `nanosb_host::agent::create_agent`.
//!
//! [`prepare`] validates and builds the config without side effects (so the
//! sheet gets an error before any pane appears). [`run_create`] then drives
//! the blocking create for a pane that already shows `Loading`, and
//! [`finish_create`] wires the result into the Workspace: the pane command
//! (`desktop-pane.json`), the project clone, recent projects. Any failure
//! after the sandbox exists stops it and tears its clone down.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use nanosb_commands::{Command, SUPPORTED_AGENTS};
use nanosb_host::agent::{CreateAgent, CreateProgress, CreateStep, CreatedAgent};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::agents::{kill_and_teardown_claimed, SandboxKiller};
use crate::artifact_store::ArtifactPicks;
use crate::commands::pty::{write_pane_command, PaneCommand, PANE_COMMAND_FILE};
use crate::commands::workspace::Workspace;
use crate::dto::label_keys;
use crate::entry_store::EntryPicks;
use crate::error::{ApiError, ApiErrorCode};
use crate::extra_volumes::{self, ExtraVolume};
use crate::git_project;
use crate::home_volume::{HomeCheck, HomeChoice, HomeFound, HomeInUse, OtherHome};
use crate::settings_store::CustomKey;
use crate::sources::{self, Sources};
use crate::startup::StartupProgress;
use crate::store::{NewPane, PaneMode, PaneStatus};

/// How a sandbox works on its project: in an isolated git clone on its own
/// branch (`git`, `/add`'s only way), or directly in the folder (`folder`:
/// no clone, no branch; the folder is mounted read-write where the clone
/// would be, via the runtime's `WorkspaceMode::Shared`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum ProjectMode {
    #[default]
    Git,
    Folder,
}

/// A New agent request: the sheet's form, or a parsed `/add` line.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct NewAgentReq {
    pub agent: String,
    pub model: Option<String>,
    #[ts(type = "string | null")]
    pub project: Option<PathBuf>,
    /// Git clone (default; older callers and saved requests) or the folder
    /// itself. Not expressible in `/add` (it always clones).
    #[serde(default)]
    pub project_mode: ProjectMode,
    pub branch: Option<String>,
    pub name: Option<String>,
    /// Set → headless (`--headless -p <prompt>`); unset → interactive.
    pub headless_prompt: Option<String>,
    /// vCPUs; `None` = the agent's default. Not expressible in `/add`.
    pub cpus: Option<u32>,
    /// Memory in MiB; `None` = the agent's default. Not expressible in `/add`.
    pub memory_mb: Option<u32>,
    /// Sandbox lifetime; `None` = no timeout.
    #[ts(type = "number | null")]
    pub timeout_secs: Option<u64>,
    /// `default` | `accept-edits` | `allow-all`.
    pub permissions: Option<String>,
    /// Environment key NAMES to pass from the app's environment (never values).
    pub use_env: Vec<String>,
    #[ts(type = "string | null")]
    pub env_file: Option<PathBuf>,
    /// The NAMES of the variables that only this sandbox has. Their values travel beside the
    /// request ([`crate::env_vars::OwnVar`]). Not expressible in `/add`.
    #[serde(default)]
    pub own_env: Vec<String>,
    /// The store entries the sandbox picks and the defaults it excludes
    /// (ids only, never a value). Not expressible in `/add`. Saved per
    /// sandbox once it exists ([`crate::env_vars::SandboxEnvFile`]).
    #[serde(default)]
    pub picks: EntryPicks,
    /// The store skills the sandbox picks and the default skills it
    /// excludes (ids only). Not expressible in `/add`. Saved per sandbox
    /// once it exists ([`crate::sandbox_skills::SandboxSkills`]).
    #[serde(default)]
    pub skills: EntryPicks,
    /// The store MCP servers the sandbox picks and the default servers it
    /// excludes (ids only). Not expressible in `/add`. Saved per sandbox
    /// once it exists ([`crate::sandbox_mcp::SandboxMcp`]).
    #[serde(default)]
    pub mcp: EntryPicks,
    /// The files it starts with: from the Artifacts library and only for it.
    /// Not expressible in `/add`. Recorded per sandbox once they are there
    /// ([`crate::sandbox_artifacts::Record`]).
    #[serde(default)]
    pub artifacts: ArtifactPicks,
    pub image: Option<String>,
    pub tag: Option<String>,
    pub run_as_root: bool,
    /// The home of a sandbox with a project. Not expressible in `/add`.
    #[serde(default)]
    pub home_volume: HomeChoice,
    /// What the project's home volume is called when it is made with this sandbox; `None`:
    /// as the project. Not expressible in `/add`.
    #[serde(default)]
    pub home_name: Option<String>,
    /// Another volume that is its home instead of the project's own, which stays as it is.
    /// Not expressible in `/add`.
    #[serde(default)]
    pub home_other: Option<OtherHome>,
    /// Not expressible in `/add`.
    #[serde(default)]
    pub extra_volumes: Vec<ExtraVolume>,
    /// What the launch form chose, and its project ([`crate::sources`], which settles
    /// `project`, `project_mode` and `branch` from it). `None`: another caller, or a
    /// request from before. Not expressible in `/add`.
    #[serde(default)]
    pub sources: Option<Sources>,
}

impl NewAgentReq {
    /// The equivalent `/add …` line, to test the way back. `nanosb_commands::parse` reads it back
    /// to the same request ([`Self::from_command`]), except `cpus` and
    /// `memory_mb`, which `/add` has no flags for. `-p` goes last: it takes
    /// the rest of the line. `picks` (the store entries it uses) and `skills`
    /// (the store skills it uses) and `home_volume` have no flag either and are left
    /// out. A leading `~/` in the project is expanded (as
    /// [`prepare`] does; the parser does not). The parser splits on
    /// whitespace with no quoting, so a value containing whitespace cannot be
    /// written: that returns [`Unrepresentable`] instead of a broken line.
    #[cfg(test)]
    pub fn to_add_command(&self) -> Result<String, Unrepresentable> {
        let check = |field: &'static str, v: &str| {
            if v.chars().any(char::is_whitespace) {
                Err(Unrepresentable { field })
            } else {
                Ok(())
            }
        };
        if self.works_in_folder() {
            return Err(Unrepresentable { field: "folder" });
        }
        let mut parts: Vec<String> = vec!["/add".into()];
        check("agent", &self.agent)?;
        parts.push(self.agent.clone());
        let mut flag = |field: &'static str, name: &str, value: Option<String>| match value {
            Some(v) => {
                check(field, &v)?;
                parts.push(name.to_string());
                parts.push(v);
                Ok(())
            }
            None => Ok(()),
        };
        flag("image", "--image", self.image.clone())?;
        flag("tag", "--tag", self.tag.clone())?;
        flag("model", "--model", self.model.clone())?;
        flag(
            "project",
            "--project",
            self.project
                .as_deref()
                .map(|p| expand_home(p).display().to_string()),
        )?;
        flag("branch", "--branch", self.branch.clone())?;
        flag("name", "--name", self.name.clone())?;
        flag(
            "timeout",
            "--timeout",
            self.timeout_secs.map(|t| t.to_string()),
        )?;
        flag("permissions", "--permissions", self.permissions.clone())?;
        flag(
            "env file",
            "--env-file",
            self.env_file.as_ref().map(|p| p.display().to_string()),
        )?;
        for key in &self.use_env {
            flag("secret", "--use-env", Some(key.clone()))?;
        }
        if self.run_as_root {
            parts.push("--run-as-root".into());
        }
        if let Some(prompt) = &self.headless_prompt {
            // `-p` takes the rest of the line, re-joined with single spaces
            // and with surrounding quotes stripped: only such a prompt
            // reads back unchanged.
            let normalized = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
            if normalized != *prompt || prompt.starts_with('"') || prompt.ends_with('"') {
                return Err(Unrepresentable { field: "prompt" });
            }
            parts.push("--headless".into());
            parts.push("-p".into());
            parts.push(prompt.clone());
        }
        Ok(parts.join(" "))
    }

    /// The request a parsed `/add` stands for (`None` for any other command).
    pub fn from_command(cmd: Command) -> Option<Self> {
        let Command::AddAgent {
            agent,
            image,
            tag,
            project,
            branch,
            name,
            auto_mode,
            interactive: _,
            prompt,
            model,
            use_env,
            env_file,
            run_as_root,
            timeout,
            permissions,
        } = cmd
        else {
            return None;
        };
        Some(Self {
            agent,
            model,
            project: project.map(PathBuf::from),
            project_mode: ProjectMode::Git,
            branch,
            name,
            headless_prompt: if auto_mode { prompt } else { None },
            cpus: None,
            memory_mb: None,
            timeout_secs: timeout,
            permissions,
            use_env,
            env_file: env_file.map(PathBuf::from),
            own_env: Vec::new(),
            picks: EntryPicks::default(),
            skills: EntryPicks::default(),
            mcp: EntryPicks::default(),
            artifacts: ArtifactPicks::default(),
            image,
            tag,
            run_as_root,
            home_volume: HomeChoice::Copy,
            home_name: None,
            home_other: None,
            extra_volumes: Vec::new(),
            sources: None,
        })
    }

    fn headless(&self) -> bool {
        self.headless_prompt.is_some()
    }

    /// A project the sandbox works on directly (no clone, no branch).
    pub fn works_in_folder(&self) -> bool {
        self.project.is_some() && self.project_mode == ProjectMode::Folder
    }
}

/// A request that has no `/add` line: the shared parser splits on
/// whitespace and has no quoting, so `field` (which contains whitespace)
/// cannot be written.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unrepresentable {
    pub field: &'static str,
}

#[cfg(test)]
impl std::fmt::Display for Unrepresentable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.field == "prompt" {
            write!(
                f,
                "Can't be expressed as a single /add line: the prompt has line breaks, repeated spaces or surrounding quotes"
            )
        } else if self.field == "folder" {
            write!(
                f,
                "Can't be expressed as a single /add line: /add always works in a git clone of the project"
            )
        } else {
            write!(
                f,
                "Can't be expressed as a single /add line: {} contains spaces",
                self.field
            )
        }
    }
}

// ── Validation ────────────────────────────────────────────────────────────

/// Agents that can start without a provider key from an interactive
/// terminal: they sign in inside the agent (the pane opens the sign-in link)
/// or let the user set up keys inside the agent (oh-my-openagent's
/// OpenCode-based provider setup). Mirrors `src/tui/validation.rs`. Not
/// Gemini: Google ended Gemini CLI sign-in for personal Google accounts on
/// 2026-06-18, so it needs an API key ([`GEMINI_NO_SIGN_IN`]).
pub const INTERACTIVE_SIGN_IN_AGENTS: &[&str] = &[
    "claude",
    "codex",
    "cursor",
    "goose",
    "opencode",
    "crush",
    "aider",
    "oh-my-openagent",
];

/// Why Gemini needs a key (its missing-credentials note).
pub const GEMINI_NO_SIGN_IN: &str = "Google sign-in in Gemini CLI no longer works for personal Google accounts (Google ended it on 2026-06-18): Gemini needs an API key — GEMINI_API_KEY (Gemini API, from Google AI Studio), or GOOGLE_API_KEY with GOOGLE_CLOUD_PROJECT or GOOGLE_GENAI_USE_VERTEXAI=true for Vertex AI.";

/// The credential keys `agent` (with `model`) accepts — any one is enough.
/// Empty when it needs none (an OAuth-only provider, a custom image).
pub fn credential_keys(agent: &str, model: Option<&str>) -> Vec<String> {
    if let Some(r) = model.and_then(|m| sandbox::providers::resolve(agent, m)) {
        if r.oauth {
            return Vec::new();
        }
        if !r.keys.is_empty() {
            return r.keys;
        }
    }
    sandbox::providers::accepted_keys(agent)
}

/// Why `agent` cannot start with `env`, or `None` when it can. Missing
/// credentials are fatal only where the agent cannot sign in or set up keys
/// inside the agent: agents without such a flow, and every headless run (no
/// terminal to do it from). Interactive [`INTERACTIVE_SIGN_IN_AGENTS`] start
/// and are set up from the pane, like the TUI's advisory validation.
pub fn missing_credentials(
    agent: &str,
    model: Option<&str>,
    headless: bool,
    env: &HashMap<String, String>,
) -> Option<String> {
    let keys = credential_keys(agent, model);
    if keys.is_empty() || keys.iter().any(|k| env.contains_key(k)) {
        return None;
    }
    let in_agent = INTERACTIVE_SIGN_IN_AGENTS.contains(&agent);
    if in_agent && !headless {
        return None;
    }
    let why = if agent == "gemini" {
        GEMINI_NO_SIGN_IN
    } else if in_agent {
        "A headless agent cannot sign in or set up keys inside the agent."
    } else {
        "This agent cannot sign in or set up keys inside the agent."
    };
    Some(format!(
        "Agent '{agent}' is missing credentials: set one of {} in Settings → Provider keys (saved in the encrypted secret store), in the environment the app was started from, or in an env file. {why}",
        keys.join(", ")
    ))
}

/// Where a credential key's value comes from (names only, never a value).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum CredentialSource {
    /// The environment the app was started with.
    Environment,
    /// The login-shell import.
    LoginShell,
    /// The app's encrypted secret store (Settings → Provider keys).
    Stored,
    /// This sandbox's own variables: an entry it picks or its env file.
    Sandbox,
    /// A default entry on the Secrets / Environment page (every sandbox gets it).
    Default,
}

/// One key that credentials the agent with its model, and where it is found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct CredentialKey {
    pub key: String,
    /// `None`: not found.
    pub source: Option<CredentialSource>,
}

/// The sheet's Credentials row, resolved in Rust for the agent, its model and
/// the mode: the keys that apply ([`credential_keys`]; empty = none needed),
/// whether the agent can sign in inside an interactive terminal, Create's
/// refusal when it would refuse ([`missing_credentials`]) and why the
/// secret store can't be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct CredentialStatus {
    pub keys: Vec<CredentialKey>,
    pub sign_in: bool,
    pub missing: Option<String>,
    pub store_problem: Option<String>,
}

/// [`CredentialStatus`] for `req` over the environment [`agent_env`] builds
/// (`source` is the key resolver's source of a key, names only). `--use-env`
/// keys the app can't find and an env file it can't read are left out here
/// (they have their own messages); `None` when the environment can't be
/// built at all.
pub fn credential_status(
    req: &NewAgentReq,
    host: &dyn Fn(&str) -> Option<String>,
    custom: &[CustomKey],
    layers: &EnvLayers,
    source: &dyn Fn(&str) -> Option<CredentialSource>,
    store_problem: Option<String>,
) -> Option<CredentialStatus> {
    let mut r = req.clone();
    r.use_env.retain(|k| host(k).is_some());
    if r.env_file
        .as_deref()
        .is_some_and(|f| env_file_problem(f).is_some())
    {
        r.env_file = None;
    }
    let env = agent_env(&r, host, custom, layers).ok()?;
    let agent = r.agent.trim();
    let model = r.model.as_deref().map(str::trim).filter(|m| !m.is_empty());
    // The env file's names (it read above, or was left out).
    let file_keys: Vec<String> = r
        .env_file
        .as_deref()
        .and_then(|f| crate::env_vars::read_env_file(f).ok())
        .map(|p| p.vars.into_iter().map(|(_, k, _)| k).collect())
        .unwrap_or_default();
    // Where each key's value comes from, in `agent_env`'s order (later wins):
    // defaults < the key resolver < the env file < picks < --use-env.
    let keys = credential_keys(agent, model)
        .into_iter()
        .map(|key| {
            let source = if !env.contains_key(&key) {
                None
            } else if r.use_env.contains(&key) {
                source(&key).or(Some(CredentialSource::Sandbox))
            } else if file_keys.contains(&key)
                || layers
                    .sandbox
                    .iter()
                    .chain(&layers.own)
                    .any(|(k, _)| *k == key)
            {
                Some(CredentialSource::Sandbox)
            } else if let Some(s) = source(&key).filter(|_| host(&key).is_some()) {
                Some(s)
            } else if layers.app.iter().any(|(k, _)| *k == key) {
                Some(CredentialSource::Default)
            } else {
                Some(CredentialSource::Sandbox)
            };
            CredentialKey { key, source }
        })
        .collect();
    Some(CredentialStatus {
        keys,
        sign_in: !r.headless() && INTERACTIVE_SIGN_IN_AGENTS.contains(&agent),
        missing: missing_credentials(agent, model, r.headless(), &env),
        store_problem,
    })
}

/// The Credentials row when the sandbox's entries can't be resolved but the
/// secret store can't be read either: the keys that apply (none found) and
/// the store's problem, so the row says why rather than nothing.
pub fn credential_status_unresolved(req: &NewAgentReq, store_problem: String) -> CredentialStatus {
    let agent = req.agent.trim();
    let model = req
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty());
    CredentialStatus {
        keys: credential_keys(agent, model)
            .into_iter()
            .map(|key| CredentialKey { key, source: None })
            .collect(),
        sign_in: !req.headless() && INTERACTIVE_SIGN_IN_AGENTS.contains(&agent),
        missing: None,
        store_problem: Some(store_problem),
    }
}

/// The sheet's credentials check: what Create would answer for `req`, or
/// `None` when the agent can start ([`credential_status`]'s `missing`).
#[cfg(test)]
fn credentials_check(
    req: &NewAgentReq,
    host: &dyn Fn(&str) -> Option<String>,
    custom: &[CustomKey],
    layers: &EnvLayers,
) -> Option<String> {
    credential_status(req, host, custom, layers, &|_| None, None).and_then(|s| s.missing)
}

pub(crate) fn conflict(message: impl Into<String>) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, message)
}

/// The variables a sandbox gets besides its provider keys, already
/// resolved to values ([`crate::entry_store::layers`]).
#[derive(Default)]
pub struct EnvLayers {
    /// The default store entries it uses (lowest precedence).
    pub app: Vec<(String, String)>,
    /// The store entries it picks (above its env file).
    pub sandbox: Vec<(String, String)>,
    /// The variables that only it has (above the ones it picks).
    pub own: Vec<(String, String)>,
}

impl EnvLayers {
    /// These, with the sandbox's own variables.
    pub fn with_own(mut self, own: Vec<crate::env_vars::OwnVar>) -> Self {
        self.own = own.into_iter().map(|v| (v.name, v.value)).collect();
        self
    }
}

/// The agent's environment. Later layers win: the default entries
/// (`layers.app`), then the agent's credential keys `host` finds (the key
/// resolver: app env → login shell → secret store) and the keys the user added
/// (`custom`) that pass to this agent, then the sandbox's env file, then the
/// entries it picks (`layers.sandbox`), then its own variables (`layers.own`), then Goose's provider/model, then the
/// explicitly picked `use_env` keys.
pub fn agent_env(
    req: &NewAgentReq,
    host: &dyn Fn(&str) -> Option<String>,
    custom: &[CustomKey],
    layers: &EnvLayers,
) -> Result<HashMap<String, String>, ApiError> {
    let mut env: HashMap<String, String> = layers.app.iter().cloned().collect();
    for key in sandbox::providers::accepted_keys(&req.agent) {
        if let Some(v) = host(&key) {
            env.insert(key, v);
        }
    }
    for k in custom {
        if !(k.agents.is_empty() || k.agents.contains(&req.agent)) {
            continue;
        }
        if let Some(v) = host(&k.name) {
            env.insert(k.name.clone(), v);
        }
    }
    if let Some(file) = &req.env_file {
        let parsed = crate::env_vars::read_env_file(file)?;
        if let Some(msg) = crate::env_vars::unreadable_lines(file, &parsed) {
            return Err(conflict(msg));
        }
        env.extend(parsed.vars.into_iter().map(|(_, k, v)| (k, v)));
    }
    env.extend(layers.sandbox.iter().chain(&layers.own).cloned());
    if req.agent == "goose" {
        nanosb_host::agent::resolve_goose_env(&mut env, req.model.as_deref());
    }
    let mut missing = Vec::new();
    for key in &req.use_env {
        match host(key) {
            Some(v) => {
                env.insert(key.clone(), v);
            }
            None => missing.push(key.as_str()),
        }
    }
    if !missing.is_empty() {
        return Err(conflict(missing_keys_message(&missing)));
    }
    Ok(env)
}

/// Why `--use-env` keys the app can't find refuse a create (the sheet
/// says the same: `missingKeysMessage` in `desktop/src/new-agent.ts`).
pub fn missing_keys_message(keys: &[&str]) -> String {
    format!("{MISSING_KEYS_PREFIX}: {}", keys.join(", "))
}

/// The start of [`missing_keys_message`].
pub const MISSING_KEYS_PREFIX: &str =
    "environment key(s) not found in the app's environment, login shell or secret store";

/// Why the env file can't be used (the same refusal [`agent_env`] gives
/// on Create), or `None` when it reads.
pub fn env_file_problem(file: &Path) -> Option<String> {
    match crate::env_vars::read_env_file(file) {
        Err(e) => Some(e.message),
        Ok(parsed) => crate::env_vars::unreadable_lines(file, &parsed),
    }
}

// ── Checks a new sandbox gets before any pane appears ─────────────────────

/// Why a branch is refused: another sandbox's clone works on it.
pub fn branch_used_message(branch: &str, sandbox: &str) -> String {
    format!("Branch {branch} is used by sandbox {sandbox}")
}

/// What the sheet says under Branch for a project and branch name: a note
/// when the branch exists (the clone then gets the resolver's `-2`, `-3`,
/// … name, `sandbox::project::unique_branch_name`), an error when the name
/// stays and another sandbox (a pane other than `own`, or a clone of the
/// project) is on it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchCheck {
    pub note: Option<String>,
    pub error: Option<String>,
}

/// [`BranchCheck`] for `branch` in `project` (already `~`-expanded; a
/// folder with no git repository has nothing to say).
pub fn check_branch(
    project: &Path,
    branch: &str,
    panes: &[crate::store::Pane],
    own: Option<u32>,
) -> BranchCheck {
    let Ok(pm) = sandbox::ProjectMount::detect(project) else {
        return BranchCheck::default();
    };
    let repos: Vec<(PathBuf, Option<PathBuf>)> = match &pm.layout {
        sandbox::ProjectLayout::SingleRepo { repo_path, .. } => vec![(repo_path.clone(), None)],
        sandbox::ProjectLayout::MultiRepo { repos, .. } => repos
            .iter()
            .map(|r| (r.absolute_path.clone(), Some(r.relative_path.clone())))
            .collect(),
        sandbox::ProjectLayout::NoGit => return BranchCheck::default(),
    };
    check_branch_in(&repos, Some(&pm.source_path), branch, panes, own)
}

/// [`check_branch`] in `repos`, each with its name in a project with several
/// (`source`, when it has a folder).
fn check_branch_in(
    repos: &[(PathBuf, Option<PathBuf>)],
    source: Option<&Path>,
    branch: &str,
    panes: &[crate::store::Pane],
    own: Option<u32>,
) -> BranchCheck {
    let home = nanosb_host::supervisor::nanosb_home();
    let mut note = None;
    let mut user = None;
    for (repo, rel) in repos {
        let got = sandbox::project::unique_branch_name(repo, branch);
        if got == branch {
            // Its work would go where that of the other sandbox goes.
            user = user
                .or_else(|| branch_user(source.unwrap_or(repo), branch, panes, own))
                .or_else(|| branch_user(repo, branch, panes, own))
                .or_else(|| gathered_user(&home, repo, branch, panes, own));
        } else if note.is_none() {
            note = Some(match rel {
                None => format!("Exists — the sandbox will use {got}"),
                Some(r) => format!(
                    "Exists in {} — the sandbox will use {got} there",
                    r.display()
                ),
            });
        }
    }
    let error = user.map(|s| branch_used_message(branch, &s));
    BranchCheck { note, error }
}

/// The sandbox of several repositories whose clone of `repo` is on `branch`
/// ([`sandbox::gathered`]).
fn gathered_user(
    home: &Path,
    repo: &Path,
    branch: &str,
    panes: &[crate::store::Pane],
    own: Option<u32>,
) -> Option<String> {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let on = |clone: PathBuf| sandbox::project::clone_branch(&clone).as_deref() == Some(branch);
    let all = sandbox::gathered::with(home, repo).into_iter();
    let mut users = all.filter_map(|(folder, name)| {
        let folder = real(&folder);
        let mut its = panes.iter().filter(|p| {
            let project = p.project.as_deref();
            project.is_some_and(|p| real(Path::new(p)) == folder)
        });
        let pane = its.next();
        if own.is_some() && pane.map(|p| p.id) == own {
            return None;
        }
        // (Its clone may still be on the way.)
        if let Some(user) = branch_user(&folder, branch, panes, own) {
            return Some(user);
        }
        let clones = sandbox::project::clones_dirs(&folder).into_iter();
        let mut clones = clones
            .filter_map(|d| std::fs::read_dir(d).ok())
            .flat_map(|rd| rd.flatten());
        let clone = clones.find(|c| on(c.path().join(&name)))?;
        let id = || clone.file_name().to_string_lossy().into_owned();
        Some(pane.map_or_else(id, |p| p.sandbox.clone()))
    });
    users.next()
}

/// The sandbox whose clone of `source` is on `branch`: a pane's (not
/// `own`), else a clone under the project's clones folders (named by its
/// folder).
fn branch_user(
    source: &Path,
    branch: &str,
    panes: &[crate::store::Pane],
    own: Option<u32>,
) -> Option<String> {
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let pane = panes.iter().find(|p| {
        own != Some(p.id)
            && !p.folder
            && p.branch.as_deref() == Some(branch)
            && p.project
                .as_deref()
                .is_some_and(|pr| canon(&expand_home(Path::new(pr))) == source)
    });
    if let Some(p) = pane {
        return Some(p.sandbox.clone());
    }
    sandbox::project::clones_dirs(source)
        .into_iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|rd| rd.flatten())
        .find(|e| sandbox::project::clone_branch(&e.path()).as_deref() == Some(branch))
        .map(|e| e.file_name().to_string_lossy().into_owned())
}

/// What a new sandbox (not a recreate) must also pass, after [`prepare`]:
/// a Git repo request needs a git repository (never quietly worked on in
/// place), and its branch must not be another sandbox's
/// ([`check_branch`]; `own` is a Retry's pane).
pub fn check_new(
    req: &NewAgentReq,
    panes: &[crate::store::Pane],
    own: Option<u32>,
) -> Result<(), ApiError> {
    let Some(project) = req.project.as_deref().map(expand_home) else {
        return Ok(());
    };
    if req.project_mode != ProjectMode::Git {
        return Ok(());
    }
    if nanosb_host::agent::is_plain_folder(&project) {
        return Err(conflict(format!(
            "Project: {}",
            crate::validation::PROJECT_NOT_GIT
        )));
    }
    let branch = req
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty());
    if let Some(e) = branch.and_then(|b| check_branch(&project, b, panes, own).error) {
        return Err(conflict(e));
    }
    Ok(())
}

/// `/add` has no way to say Folder: like the TUI, a project folder with no
/// git repository is worked on in place (the palette's `/add`; the sheet
/// asks for Folder itself). Never quietly: the second value is the notice
/// to show when the mode was switched.
pub fn add_line_mode(mut req: NewAgentReq) -> (NewAgentReq, Option<String>) {
    let plain = req
        .project
        .as_deref()
        .map(expand_home)
        .filter(|p| nanosb_host::agent::is_plain_folder(p));
    match plain {
        Some(folder) if req.project_mode == ProjectMode::Git => {
            req.project_mode = ProjectMode::Folder;
            let note = add_folder_notice(&folder);
            (req, Some(note))
        }
        _ => (req, None),
    }
}

/// What a sandbox's boot wants the user to know (a mount that failed, an entry
/// in the way that was moved), as notifications.
pub fn boot_notices(name: &str) -> Vec<String> {
    nanosb_host::supervisor::client::SupervisorClient::new(name)
        .boot_notices()
        .into_iter()
        .map(|n| format!("{name}: {n}"))
        .collect()
}

/// The notice for a palette `/add` on a folder with no git repository.
pub fn add_folder_notice(folder: &Path) -> String {
    format!(
        "No git repository in {} — the sandbox works in the folder directly",
        folder.display()
    )
}

/// Which part of the New sandbox sheet a [`CheckMessage`] belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum CheckField {
    Name,
    Branch,
    /// The folders or repositories it starts with.
    Sources,
    Cpus,
    Memory,
    EnvFile,
    Picks,
    /// The agent can't start without a provider key ([`credential_status`]).
    Credentials,
    /// The name of the volume that keeps its files.
    Home,
    /// Its extra volumes.
    Volumes,
}

/// One message for the sheet (an error blocks Create, a note does not).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct CheckMessage {
    pub field: CheckField,
    pub message: String,
}

/// What the sheet shows before Create for the parts only the core can
/// check (`agent_check`): errors are what Create would answer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct CreateCheck {
    pub errors: Vec<CheckMessage>,
    pub notes: Vec<CheckMessage>,
    /// The Credentials row ([`credential_status`]); `agent_check` fills it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub credentials: Option<CredentialStatus>,
    /// The project's home volume, once it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub home: Option<HomeCheck>,
    /// The home volume that is made with the sandbox, when the project has none yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub new_home: Option<String>,
    /// The project's own home volume, once it has one, whichever was chosen.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub own_home: Option<String>,
}

/// What running sandboxes leave of the admission budget (`None`: not
/// enforced for that dimension).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FreeResources {
    pub cpus: Option<u32>,
    pub memory_mb: Option<u64>,
}

impl FreeResources {
    /// From `nanosb_host::capacity` (budget minus live usage).
    pub fn detect() -> Self {
        let budget = nanosb_host::capacity::HostBudget::resolve();
        if !budget.enabled {
            return Self::default();
        }
        let used = nanosb_host::capacity::scan_usage();
        Self {
            cpus: budget.cpus.map(|b| b.saturating_sub(used.cpus)),
            memory_mb: budget.memory_mb.map(|b| b.saturating_sub(used.memory_mb)),
        }
    }
}

/// What [`create_check`] reads besides the request.
pub struct CheckContext<'a> {
    pub sandboxes_root: &'a Path,
    pub panes: &'a [crate::store::Pane],
    /// The Environment and Secrets stores' entries.
    pub env: &'a [crate::entry_store::Entry],
    pub secrets: &'a [crate::entry_store::Entry],
    pub free: FreeResources,
    pub volumes: &'a nanosb_host::volumes::VolumeRegistry,
}

/// The sheet's pre-Create check of `req`: a name in use, a branch another
/// sandbox is on (or one that exists: a note), an env file that can't be
/// read, picks that name no entry or one variable twice, and notes when
/// the vCPUs / memory exceed what running sandboxes leave free; and the home volume
/// of its project ([`crate::home_volume::check`]).
pub fn create_check(req: &NewAgentReq, ctx: &CheckContext) -> CreateCheck {
    let mut out = CreateCheck::default();
    let msg = |field, message| CheckMessage { field, message };
    if let Some(n) = req.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        if name_taken(ctx.sandboxes_root, ctx.panes, None, n) {
            out.errors
                .push(msg(CheckField::Name, name_taken_message(n)));
        }
    }
    let branch = req
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty());
    if let (Some(b), ProjectMode::Git) = (branch, req.project_mode) {
        let home = nanosb_host::supervisor::nanosb_home();
        let c = match (sources::repositories(req, &home), &req.project) {
            (Some(repos), _) => check_branch_in(&repos, None, b, ctx.panes, None),
            (None, Some(p)) => check_branch(&expand_home(p), b, ctx.panes, None),
            (None, None) => BranchCheck::default(),
        };
        out.errors
            .extend(c.error.map(|m| msg(CheckField::Branch, m)));
        out.notes.extend(c.note.map(|m| msg(CheckField::Branch, m)));
    }
    if let Some(f) = &req.env_file {
        out.errors
            .extend(env_file_problem(f).map(|m| msg(CheckField::EnvFile, m)));
    }
    if let Err(m) = crate::entry_store::check_picks(ctx.env, ctx.secrets, &req.picks) {
        out.errors.push(msg(CheckField::Picks, m));
    }
    let name = req.name.as_deref().map(str::trim).filter(|n| !n.is_empty());
    let name = name.map_or_else(|| generate_name(&req.agent), str::to_string);
    let home = nanosb_host::supervisor::nanosb_home();
    if let Err(e) = sources::check(req, &home) {
        out.errors.push(msg(CheckField::Sources, e.message));
    }
    let req = &sources::planned(req, &home, &name);
    let dir = nanosb_protocol::dir_of(ctx.sandboxes_root, &name);
    let mut config = base_config(req, &name);
    let project = config.sandbox.project.as_ref();
    let project = project.map(|p| p.mount_point.clone());
    let extras = extra_volumes::problems(&req.extra_volumes, project.as_deref(), ctx.volumes);
    let extras = extras.into_iter().map(|m| msg(CheckField::Volumes, m));
    out.errors.extend(extras);
    if req.home_other.is_some() {
        let mut own = base_config(
            &NewAgentReq {
                home_other: None,
                ..req.clone()
            },
            &name,
        );
        let found = crate::home_volume::check(&mut own, &dir, ctx.volumes, ctx.panes);
        if let Ok(HomeFound::Kept(home)) = found {
            out.own_home = Some(home.volume);
        }
    }
    match crate::home_volume::check(&mut config, &dir, ctx.volumes, ctx.panes) {
        Ok(HomeFound::Kept(home)) => {
            if req.home_other.is_none() {
                out.own_home = Some(home.volume.clone());
            }
            out.home = Some(home);
        }
        Ok(HomeFound::New(volume)) => {
            // The name that was asked for is not free: it would get another one.
            let asked = home_name(req).filter(|_| req.home_volume != HomeChoice::Off);
            if let Some(why) = asked.and_then(|n| {
                let bad = crate::validation::name(n).err();
                bad.or_else(|| (n != volume).then(|| "Another volume has this name.".into()))
            }) {
                out.errors.push(msg(CheckField::Home, why));
            }
            out.new_home = Some(volume);
        }
        Ok(HomeFound::None) => {}
        Err(_) if req.home_other.is_some() && req.home_volume != HomeChoice::Off => {
            let why = "This volume is not there any more.".into();
            out.errors.push(msg(CheckField::Home, why));
        }
        // Create says it.
        Err(e) => eprintln!("nanosb-desktop: the home volume could not be checked: {e:#}"),
    }
    let compute = compute_of(req);
    let cpus = req.cpus.unwrap_or(compute.cpus);
    if let Some(free) = ctx.free.cpus.filter(|&f| cpus > f) {
        out.notes.push(msg(
            CheckField::Cpus,
            format!("Running sandboxes leave {free} vCPUs free — it may not start until one stops"),
        ));
    }
    let memory = u64::from(req.memory_mb.unwrap_or(compute.memory_mb));
    if let Some(free) = ctx.free.memory_mb.filter(|&f| memory > f) {
        let gb = crate::validation::fmt_num((free as f64 / 1024.0 * 10.0).floor() / 10.0);
        out.notes.push(msg(
            CheckField::Memory,
            format!("Running sandboxes leave {gb} GB free — it may not start until one stops"),
        ));
    }
    out
}

// ── Config ────────────────────────────────────────────────────────────────

/// A validated request, ready for [`run_create`].
pub struct Prepared {
    pub config: sandbox::AgentSandboxConfig,
    pub name: String,
    pub pane: NewPane,
    /// Resume the project's branch from its saved ref (a recreate), so the
    /// new clone has the earlier sandbox's work; see
    /// `nanosb_host::agent::CreateAgent::resume_branch`.
    pub resume_branch: bool,
    /// A multi-repo project's recorded branch per sub-repo (a recreate,
    /// [`recorded_repo_branches`]): each sub-repo resumes its own; see
    /// `nanosb_host::agent::CreateAgent::resume_repo_branches`.
    pub resume_repo_branches: Vec<(PathBuf, String)>,
    /// The repositories that start from another branch ([`sources::starts`]); see
    /// `nanosb_host::agent::CreateAgent::start_from`.
    pub start_from: Vec<(PathBuf, String)>,
    /// The claim on this start a recreate already has; see
    /// `nanosb_host::agent::CreateAgent::starting`.
    pub starting: Option<std::sync::Arc<nanosb_host::starting::StartClaim>>,
    /// The files put into it once it runs ([`CreateEnv::place`]).
    pub artifacts: ArtifactPicks,
}

/// A fresh sandbox name for `agent`: `<agent>-<8 hex>` (like the TUI).
pub fn generate_name(agent: &str) -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default(),
    );
    h.write_u32(std::process::id());
    let slug: String = agent
        .chars()
        .map(|c| match c {
            'a'..='z' | '0'..='9' | '-' => c,
            'A'..='Z' => c.to_ascii_lowercase(),
            _ => '-',
        })
        .take(55)
        .collect();
    let slug = slug.trim_matches('-');
    let slug = if slug.is_empty() { "sandbox" } else { slug };
    format!("{slug}-{:08x}", h.finish() as u32)
}

/// `~/x` → `$HOME/x` (Windows: `~\x` too, under the profile folder).
pub(crate) fn expand_home(path: &Path) -> PathBuf {
    match (path.strip_prefix("~"), crate::fsio::home_var()) {
        (Ok(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => path.to_path_buf(),
    }
}

/// The New sandbox sheet's field rules (`desktop/src/validation.ts`),
/// checked again: a model as written (no spaces; one outside the agent's
/// list is accepted), `--use-env` key names, a full path to
/// an existing project folder, a valid branch (git mode), a non-blank
/// prompt of at most 32 KiB (headless), a valid name, and vCPUs / memory /
/// timeout in range for `host`. Messages are `"<Field>: <reason>"`.
pub fn check_fields(
    req: &NewAgentReq,
    host: &crate::validation::HostLimits,
) -> Result<(), ApiError> {
    use crate::validation::{self as v, field_error};
    let given = |s: &Option<String>| {
        s.as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
    };
    if let Some(m) = given(&req.model) {
        field_error("Model", v::model(&m))?;
    }
    for key in &req.use_env {
        field_error("Environment key", v::env_key(key))?;
    }
    if let Some(p) = &req.project {
        field_error("Project", v::project_path(&p.to_string_lossy()))?;
        field_error("Project", v::project_dir(&expand_home(p)))?;
        let home = nanosb_host::supervisor::nanosb_home();
        if req.works_in_folder() && git_project::is_copy(&home, &expand_home(p)) {
            field_error("Project", Err(git_project::COPY_ONLY_CLONED.into()))?;
        }
    }
    if req.project_mode == ProjectMode::Git {
        if let Some(b) = given(&req.branch) {
            field_error("Branch", v::branch(&b))?;
        }
    }
    if let Some(p) = &req.headless_prompt {
        field_error("Prompt", v::prompt(p))?;
    }
    if let Some(p) = &req.permissions {
        field_error("Permissions", v::permissions(p))?;
    }
    if let Some(n) = given(&req.name) {
        field_error("Name", v::name(&n))?;
    }
    if let Some(n) = home_name(req) {
        field_error("Name of the volume", v::name(n))?;
    }
    if let Some(c) = req.cpus {
        field_error("vCPUs", v::cpus(c, host))?;
    }
    if let Some(m) = req.memory_mb {
        field_error("Memory", v::memory_mb(m, host))?;
    }
    if let Some(t) = req.timeout_secs {
        field_error("Timeout", v::timeout_secs(t))?;
    }
    Ok(())
}

/// Validate `req` and build its agent config (no side effects).
/// `host` resolves key values (`keys::KeyResolver::value`), `custom` are the
/// keys the user added, `layers` the app-wide and the sandbox's own
/// variables ([`agent_env`]); `auto_sync` is the user's git-sync
/// setting (clone branch created in the source repo up front or at teardown).
pub fn prepare(
    req: &NewAgentReq,
    host: &dyn Fn(&str) -> Option<String>,
    custom: &[CustomKey],
    auto_sync: bool,
    layers: &EnvLayers,
) -> Result<Prepared, ApiError> {
    prepare_with(req, host, custom, auto_sync, layers, &|_| false)
}

/// How many fresh names [`prepare_with`] tries before it gives up.
const NAME_TRIES: usize = 16;

/// The request's name, or a new one; an error when it is `taken`.
pub(crate) fn pick_name(
    req: &NewAgentReq,
    taken: &dyn Fn(&str) -> bool,
) -> Result<String, ApiError> {
    match req.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) if taken(n) => Err(conflict(name_taken_message(n))),
        Some(n) => Ok(n.to_string()),
        None => (0..NAME_TRIES)
            .map(|_| generate_name(req.agent.trim()))
            .find(|n| !taken(n))
            .ok_or_else(|| conflict("Could not find a free sandbox name — try again")),
    }
}

/// The default vCPUs and memory of the request's agent.
fn compute_of(req: &NewAgentReq) -> sandbox::AgentComputeDefaults {
    req.agent
        .trim()
        .parse::<sandbox::AgentType>()
        .map(sandbox::agent_compute_for)
        .unwrap_or(sandbox::AgentComputeDefaults {
            cpus: 2,
            memory_mb: 2048,
        })
}

/// The part of the agent config that needs no key or variable: what it runs, on which
/// project, and in which home.
fn base_config(req: &NewAgentReq, name: &str) -> sandbox::AgentSandboxConfig {
    let agent = req.agent.trim();
    let image_ref = match (&req.image, &req.tag) {
        (Some(img), _) => img.clone(),
        (None, Some(tag)) => format!("{agent}:{tag}"),
        (None, None) => agent.to_string(),
    };
    let compute = compute_of(req);
    let mut b = sandbox::AgentSandboxConfig::builder()
        .image(sandbox::normalize_image(&image_ref))
        .cpus(req.cpus.unwrap_or(compute.cpus))
        .memory_mb(req.memory_mb.unwrap_or(compute.memory_mb))
        .run_as_root(req.run_as_root)
        .name(name)
        .interactive(!req.headless());
    if let Some(t) = req.timeout_secs {
        b = b.timeout_secs(u32::try_from(t).unwrap_or(u32::MAX));
    }
    let folder = stays_in_folder(req);
    // Folder: no clone and so no branch; the folder itself is mounted.
    let branch = if folder { None } else { req.branch.as_deref() };
    if let Some(p) = req.project.as_deref().map(expand_home) {
        b = b.project(&p, branch);
    }
    let mut config = b.build();
    if folder {
        // `create_agent` skips the clone for a shared workspace, and the
        // deploy plan then mounts the project path itself read-write.
        config.sandbox.workspace_mode = sandbox::WorkspaceMode::Shared;
    }
    // Several folders: each in the sandbox's own one, under its name.
    let several = req.several_folders();
    if let Some(at) = config
        .sandbox
        .project
        .as_ref()
        .map(|p| p.mount_point.clone())
    {
        let named = several.iter().zip(sources::names(&several));
        let mounts = named.map(|(f, name)| sandbox::Mount::virtiofs(f, format!("{at}/{name}")));
        config.sandbox.mounts.extend(mounts);
    }
    config.agent_type = agent.parse::<sandbox::AgentType>().ok();
    config.home_volume = req.home_volume.into();
    config.home_owner = home_owner(req);
    // A custom image with no known agent (`/add shell --image alpine`) has no
    // agent command; without one the deploy plan falls back to Claude's and
    // the pane fails to spawn `claude`. Its pane runs a login shell instead.
    if config.agent_type.is_none() && !req.headless() {
        let (program, args) = crate::commands::pty::DEFAULT_PANE_COMMAND;
        config.sandbox.command = Some(program.to_string());
        config.sandbox.command_args = args.iter().map(|a| a.to_string()).collect();
    }
    config
}

/// What a home volume that is made with the sandbox is called, when that was typed.
fn home_name(req: &NewAgentReq) -> Option<&str> {
    let typed = req.home_name.as_deref().map(str::trim);
    typed.filter(|n| !n.is_empty())
}

/// Whose home it gets: the project's, whichever of its folders it works in; without a
/// project that of the folder or the repository itself.
fn home_owner(req: &NewAgentReq) -> Option<sandbox::HomeOwner> {
    let other = req.home_other.clone().map(Into::into);
    let Some(id) = req.sources.as_ref().and_then(|s| s.project.as_ref()) else {
        if home_name(req).is_none() && other.is_none() {
            return None;
        }
        let id: String = expand_home(req.project.as_ref()?).to_string_lossy().into();
        return Some(sandbox::HomeOwner {
            name: home_name(req).unwrap_or(&id).into(),
            id,
            other,
        });
    };
    let (home, stores) = (
        nanosb_host::supervisor::nanosb_home(),
        crate::commands::projects_cmd::ProjectStores::default_paths(),
    );
    let project = crate::project_list::project(&home, &stores, id);
    let name = project.map_or_else(|_| crate::commands::project::project_name(id), |p| p.name);
    Some(sandbox::HomeOwner {
        id: id.clone(),
        name: home_name(req).map_or(name, Into::into),
        other,
    })
}

/// Whether the sandbox works in the project folder itself. One that is not a git
/// repository is always worked on in place (as the host's create path does): a copy
/// would be the only copy of the work, deleted at teardown.
fn stays_in_folder(req: &NewAgentReq) -> bool {
    req.works_in_folder()
        || req
            .project
            .as_deref()
            .is_some_and(|p| nanosb_host::agent::is_plain_folder(&expand_home(p)))
}

/// The message for a sandbox name already in use ([`name_taken`]).
pub fn name_taken_message(name: &str) -> String {
    format!("A sandbox named {name} already exists")
}

/// Whether `name` is in use: a sandbox folder with state under
/// `sandboxes_root` (running or stopped), or a pane (one being created
/// too) other than `own`'s. `own` is a Retry's pane and sandbox: its own
/// name and leftover folder are not a clash.
pub fn name_taken(
    sandboxes_root: &Path,
    panes: &[crate::store::Pane],
    own: Option<(u32, &str)>,
    name: &str,
) -> bool {
    if own.is_some_and(|(_, n)| n == name) {
        return false;
    }
    let dir = nanosb_protocol::dir_of(sandboxes_root, name);
    dir.join("state.json").exists()
        || nanosb_host::supervisor::client::SupervisorClient::at(dir).is_running()
        || panes
            .iter()
            .any(|p| p.sandbox == name && own.map(|(id, _)| id) != Some(p.id))
}

/// [`prepare`] for a new sandbox: a name `taken` answers true for is refused
/// ([`name_taken_message`]); a generated name is drawn again until it is free.
pub fn prepare_with(
    req: &NewAgentReq,
    host: &dyn Fn(&str) -> Option<String>,
    custom: &[CustomKey],
    auto_sync: bool,
    layers: &EnvLayers,
    taken: &dyn Fn(&str) -> bool,
) -> Result<Prepared, ApiError> {
    let agent = req.agent.trim();
    if agent.is_empty() {
        return Err(conflict("choose an agent"));
    }
    if req.image.is_none() && !SUPPORTED_AGENTS.contains(&agent) {
        return Err(conflict(format!(
            "unknown agent '{agent}' (supported: {}); use a custom image for others",
            SUPPORTED_AGENTS.join(", ")
        )));
    }
    check_fields(req, &crate::validation::HostLimits::detect())?;
    let permissions = req
        .permissions
        .as_deref()
        .map(str::parse::<sandbox::Permissions>)
        .transpose()
        .map_err(conflict)?;
    let model = req
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty());

    let env = agent_env(req, host, custom, layers)?;
    if let Some(msg) = missing_credentials(agent, model, req.headless(), &env) {
        return Err(conflict(msg));
    }

    let name = pick_name(req, taken)?;
    let project = req.project.as_deref().map(expand_home);

    let folder = stays_in_folder(req);
    let branch = if folder { None } else { req.branch.as_deref() };
    let mut config = base_config(req, &name);
    let at = config.sandbox.project.as_ref();
    let at = at.map(|p| p.mount_point.clone());
    let volumes = nanosb_host::volumes::VolumeRegistry::new();
    let extras = extra_volumes::mounts(&req.extra_volumes, at.as_deref(), &volumes);
    config.sandbox.mounts.extend(extras.map_err(conflict)?);
    config.model = model.map(str::to_string);
    if req.headless() {
        config.auto_mode = true;
        config.prompt = req.headless_prompt.clone();
        config.permissions = sandbox::Permissions::AllowAll;
    }
    if let Some(p) = permissions {
        config.permissions = p;
    }
    if let Some(proj) = config.sandbox.project.as_mut() {
        proj.auto_sync = auto_sync;
    }
    config.sandbox.env.extend(env);
    // What the Sandboxes view shows (`nanosb.branch` is set once cloned).
    let labels = &mut config.sandbox.labels;
    labels.insert(label_keys::AGENT.into(), agent.to_string());
    if let Some(m) = model {
        labels.insert(label_keys::MODEL.into(), m.to_string());
    }
    if let Some(p) = &project {
        labels.insert(label_keys::PROJECT.into(), p.display().to_string());
    }
    if let Some(id) = req.project_id() {
        labels.insert(label_keys::PROJECT_ID.into(), id);
    }
    let paths = req.several_folders().into_iter();
    let folders: Vec<String> = paths.map(|f| f.to_string_lossy().into_owned()).collect();
    if !folders.is_empty() {
        let list = serde_json::to_string(&folders).unwrap_or_default();
        labels.insert(label_keys::FOLDERS.into(), list);
    }
    let repositories = req.several_repositories();
    if !repositories.is_empty() {
        let list = serde_json::to_string(&repositories).unwrap_or_default();
        labels.insert(label_keys::REPOSITORIES.into(), list);
    }

    let pane = NewPane {
        sandbox: name.clone(),
        agent: Some(agent.to_string()),
        display_name: req.name.clone().filter(|n| !n.trim().is_empty()),
        model: model.map(str::to_string),
        project: project.as_ref().map(|p| p.display().to_string()),
        project_id: req.project_id(),
        folders,
        branch: branch.map(str::to_string),
        folder,
        mode: if req.headless() {
            PaneMode::Headless
        } else {
            PaneMode::Interactive
        },
    };
    Ok(Prepared {
        config,
        name,
        pane,
        resume_branch: false,
        resume_repo_branches: Vec::new(),
        start_from: sources::starts(req, &nanosb_host::supervisor::nanosb_home()),
        starting: None,
        artifacts: req.artifacts.clone(),
    })
}

/// Why a sandbox created before its request was saved can't be recreated.
pub const RECREATE_NO_RECORD: &str =
    "There's no record of how this sandbox was created, so it can't be recreated with the same settings.";

/// Why a sandbox on a project that is not a git repository can't be
/// recreated: its clone is the only copy of its work, and the teardown
/// deletes it.
pub const RECREATE_NOT_GIT: &str = "This sandbox's project folder isn't a git repository, so its work can't be carried over. Recreating would discard it.";

/// Why a sandbox with a project but no pane holding its clone can't be
/// recreated: its clone is only torn down (work saved) through that pane.
pub const RECREATE_NO_PANE: &str = "This sandbox's project clone isn't open in a pane, so its work can't be saved before it is recreated.";

/// Why a sandbox on a multi-repo project can't be recreated when its clone
/// has no recorded branch for every sub-repo ([`recorded_repo_branches`]):
/// a sub-repo whose branch got a `-2` suffix would resume, and later write
/// back to, the base name's saved ref, which may be another sandbox's.
pub const RECREATE_MULTI_REPO: &str = "This project holds several git repositories; recreating it could overwrite saved work in one of them, so it isn't offered yet.";

/// Why a sandbox can't be recreated when its project went from several git
/// repositories to one (or back) since it was created: its saved branches
/// don't match the project any more.
pub const RECREATE_LAYOUT_CHANGED: &str = "This project's git repositories changed since the sandbox was created, so its saved work can't be matched to them.";

/// A multi-repo clone's branch in each sub-repo, `(absolute repo path,
/// branch)`, exactly as its teardown fetches them back (each to its own
/// `refs/nanosb/<branch>`): the per-repo names recorded when it was created
/// (a `-2` suffix included), or the one deferred name every sub-repo uses.
/// `None` for another layout, when the record does not name every
/// sub-repo, or when a sub-clone under the clone base is not on its
/// recorded branch (a record that is not the clone's own could point at
/// another sandbox's ref): nothing is guessed.
pub fn recorded_repo_branches(mount: &sandbox::ProjectMount) -> Option<Vec<(PathBuf, String)>> {
    let sandbox::ProjectLayout::MultiRepo { repos, .. } = &mount.layout else {
        return None;
    };
    let base = mount.worktree_base.as_ref()?;
    let recorded = if !mount.created_branches.is_empty() {
        // The teardown pairs them with the sub-repos by position.
        let matches = mount.created_branches.len() == repos.len()
            && repos
                .iter()
                .zip(&mount.created_branches)
                .all(|(r, (path, branch))| r.absolute_path == *path && !branch.is_empty());
        if !matches {
            return None;
        }
        mount.created_branches.clone()
    } else {
        let (_, name) = mount.deferred_branch.as_ref()?;
        repos
            .iter()
            .map(|r| (r.absolute_path.clone(), name.clone()))
            .collect()
    };
    // Each sub-clone must be on the name it would be resumed from.
    let on_record = repos.iter().zip(&recorded).all(|(r, (_, branch))| {
        sandbox::project::clone_branch(&base.join(&r.relative_path)).as_deref()
            == Some(branch.as_str())
    });
    on_record.then_some(recorded)
}

/// The project clone the pane of a sandbox being recreated holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneClone {
    /// No pane, or a pane without the clone (attached, still starting).
    Missing,
    /// A git clone: its work is fetched back to the source at teardown.
    Git,
    /// A copy of a folder that is not a git repository: the clone is the
    /// only copy of the work, and teardown deletes it.
    Copied,
}

impl PaneClone {
    /// What `mount` (the pane's clone, if any) is.
    pub fn of(mount: Option<&sandbox::ProjectMount>) -> Self {
        match mount {
            None => PaneClone::Missing,
            Some(m) => match &m.layout {
                sandbox::ProjectLayout::SingleRepo { repo_path, .. }
                    if m.worktree_base.as_ref() == Some(repo_path) =>
                {
                    PaneClone::Copied
                }
                sandbox::ProjectLayout::NoGit => PaneClone::Copied,
                _ => PaneClone::Git,
            },
        }
    }
}

/// The request to recreate `sandbox` with: the one it was created from
/// (`stored`; without one it is refused, so its image, resources,
/// permissions and the rest are never silently reset). Always its own
/// name, its pane's branch (the clone branch name is kept), `env_file`
/// (from its saved environment) and no picks: they come from its saved
/// environment too.
pub fn recreate_request(
    sandbox: &str,
    stored: Option<NewAgentReq>,
    pane: Option<&crate::store::Pane>,
    env_file: Option<PathBuf>,
) -> Result<NewAgentReq, ApiError> {
    let Some(mut req) = stored else {
        return Err(conflict(RECREATE_NO_RECORD));
    };
    req.name = Some(sandbox.to_string());
    if let Some(branch) = pane.and_then(|p| p.branch.clone()) {
        req.branch = Some(branch);
    }
    req.picks = EntryPicks::default();
    req.env_file = env_file;
    let plain = req
        .project
        .as_deref()
        .is_some_and(|p| nanosb_host::agent::is_plain_folder(&expand_home(p)));
    if req.project.is_some() && req.branch.is_none() && !req.works_in_folder() && !plain {
        return Err(conflict(
            "This sandbox has no recorded project branch, so its work can't be carried over",
        ));
    }
    Ok(req)
}

/// Everything that must hold before a recreate stops anything: the request
/// ([`recreate_request`]), a pane holding the project clone to tear down
/// (`clone`; a copied non-git folder is refused) and a project whose work
/// can be carried over ([`check_resume_branch`], with the clone's recorded
/// branch per sub-repo `repos` for a multi-repo project). Returns the
/// request to create again.
pub fn check_recreate(
    sandbox: &str,
    stored: Option<NewAgentReq>,
    pane: Option<&crate::store::Pane>,
    env_file: Option<PathBuf>,
    clone: PaneClone,
    repos: Option<&[(PathBuf, String)]>,
) -> Result<NewAgentReq, ApiError> {
    let req = recreate_request(sandbox, stored, pane, env_file)?;
    // A plain folder worked on in place: its pane holds no clone (a pane
    // still holding an old copy of it is refused below: the teardown would
    // delete the only copy of that work).
    let plain = clone == PaneClone::Missing
        && req
            .project
            .as_deref()
            .is_some_and(|p| nanosb_host::agent::is_plain_folder(&expand_home(p)));
    if req.works_in_folder() || plain {
        // No clone to save or carry over: the work is the folder itself,
        // which the kill never touches.
        return Ok(req);
    }
    if let Some(project) = &req.project {
        match (pane, clone) {
            (_, PaneClone::Copied) => return Err(conflict(RECREATE_NOT_GIT)),
            (None, _) | (_, PaneClone::Missing) => return Err(conflict(RECREATE_NO_PANE)),
            (Some(_), PaneClone::Git) => {}
        }
        if let Some(branch) = &req.branch {
            check_resume_branch(project, branch, repos)?;
        }
    }
    Ok(req)
}

/// Whether the sandbox's work can be resumed in `project`'s new clone (a
/// plain folder is copied into its clone, which the teardown deletes with
/// the work in it: refused). A single git repository resumes `branch`,
/// which must not be the project's checked-out branch (the clone already
/// has that name). A multi-repo project resumes each sub-repo on its own
/// recorded branch (`repos`, [`recorded_repo_branches`]): one must be on
/// record for every sub-repo the project holds now ([`RECREATE_MULTI_REPO`]
/// otherwise), and none may be that sub-repo's checked-out branch.
/// Checked before a recreate kills anything.
pub fn check_resume_branch(
    project: &Path,
    branch: &str,
    repos: Option<&[(PathBuf, String)]>,
) -> Result<(), ApiError> {
    let pm = sandbox::ProjectMount::detect(&expand_home(project))
        .map_err(|e| ApiError::new(ApiErrorCode::NotFound, e))?;
    let checked_out = |branch: &str| {
        conflict(format!(
            "The sandbox's branch {branch} is the project's checked-out branch, so the sandbox can't be recreated on it"
        ))
    };
    match (&pm.layout, repos) {
        (sandbox::ProjectLayout::SingleRepo { .. }, Some(_)) => {
            Err(conflict(RECREATE_LAYOUT_CHANGED))
        }
        (sandbox::ProjectLayout::SingleRepo { current_branch, .. }, None) => {
            if current_branch == branch {
                return Err(checked_out(branch));
            }
            Ok(())
        }
        (sandbox::ProjectLayout::MultiRepo { .. }, None) => Err(conflict(RECREATE_MULTI_REPO)),
        (sandbox::ProjectLayout::MultiRepo { repos: now, .. }, Some(recorded)) => {
            for repo in now {
                let Some((_, name)) = recorded.iter().find(|(p, _)| *p == repo.absolute_path)
                else {
                    return Err(conflict(RECREATE_MULTI_REPO));
                };
                if *name == repo.current_branch {
                    return Err(checked_out(name));
                }
            }
            Ok(())
        }
        (sandbox::ProjectLayout::NoGit, _) => Err(conflict(RECREATE_NOT_GIT)),
    }
}

// ── Create ────────────────────────────────────────────────────────────────

/// The pane's `Loading` step for a create step.
pub fn step_label(step: CreateStep) -> &'static str {
    match step {
        CreateStep::Cloning => "Cloning project",
        CreateStep::Planning => "Preparing sandbox",
        CreateStep::Booting => "Booting microVM",
        CreateStep::WaitingExec => "Starting agent",
    }
}

/// Whether the create clones the project (a project not worked on in
/// place).
pub fn clones_project(config: &sandbox::AgentSandboxConfig) -> bool {
    config.sandbox.project.is_some()
        && config.sandbox.workspace_mode != sandbox::WorkspaceMode::Shared
}

/// The first step a new pane shows.
pub fn first_step(prepared: &Prepared) -> &'static str {
    step_label(if clones_project(&prepared.config) {
        CreateStep::Cloning
    } else {
        CreateStep::Planning
    })
}

/// The start-up steps a new pane shows, the first one running.
pub fn first_steps(prepared: &Prepared, now_ms: u64) -> StartupProgress {
    StartupProgress::new(
        clones_project(&prepared.config),
        prepared.pane.mode == PaneMode::Interactive,
        now_ms,
    )
}

/// Everything [`run_create`] needs from the app, as seams for tests.
pub struct CreateEnv<'a> {
    pub ws: &'a Workspace,
    /// `$NANOSB_HOME/sandboxes`.
    pub sandboxes_root: PathBuf,
    /// `$NANOSB_HOME/desktop/recent.json`.
    pub recent_file: PathBuf,
    pub killer: &'a (dyn SandboxKiller + Sync),
    /// Broadcast the workspace after a change.
    pub notify: &'a (dyn Fn() + Sync),
    /// Tell the user something about the create (a background notice).
    pub notice: &'a (dyn Fn(String) + Sync),
    pub now_ms: u64,
    /// Put the files a sandbox starts with into it (its name, the picks, its
    /// project): it runs, and its pane has not attached its agent yet.
    pub place: &'a (dyn Fn(&str, &ArtifactPicks, Option<&str>) + Sync),
    /// Epoch ms now (the start-up steps' times).
    pub clock: &'a (dyn Fn() -> u64 + Sync),
}

/// Note what `folder` is before `sandbox` has it, as `record`: its repositories, and
/// its other files with earlier copies of the text ones (copied beside the start).
fn note_folder(
    env: &CreateEnv<'_>,
    desktop: &Path,
    (sandbox, record): (&str, &str),
    folder: &Path,
    again: bool,
) {
    let there = nanosb_protocol::dir_of(&env.sandboxes_root, sandbox)
        .symlink_metadata()
        .is_ok();
    let again = again || there;
    crate::folder_git::note(desktop, &env.sandboxes_root, record, folder, again);
    let repos: Vec<String> = crate::folder_git::noted(desktop, record, folder)
        .map(|r| {
            let used = r.repos.into_iter().filter(|x| x.start.is_some());
            used.map(|x| x.repo).collect()
        })
        .unwrap_or_default();
    if !repos.iter().any(String::is_empty) {
        let _ = crate::folder_changes::record_before_start(desktop, record, folder, &repos);
    }
}

/// Drive the blocking create for pane `pane_id` (already `Loading`): show
/// its start-up steps ([`StartupProgress`]) and walk them with each host
/// progress report, then [`finish_create`]. A failure shows on the pane as
/// `Error`, its failing step marked (the host has already stopped a sandbox
/// that failed after its spawn, and torn its clone down). When the home it would get
/// is in use, the pane also asks how to go on ([`ApiErrorCode::HomeInUse`]).
pub fn run_create(
    env: &CreateEnv<'_>,
    pane_id: u32,
    prepared: Prepared,
    exe: PathBuf,
    create: &dyn Fn(CreateAgent) -> anyhow::Result<CreatedAgent>,
) -> Result<(), ApiError> {
    let startup = first_steps(&prepared, (env.clock)());
    if env.ws.set_startup(pane_id, startup) {
        (env.notify)();
    }
    let (tx, rx) = std::sync::mpsc::channel::<CreateProgress>();
    let name = prepared.name.clone();
    let artifacts = prepared.artifacts.clone();
    // What a folder it works in is, before its agent can change that.
    let folder = prepared
        .pane
        .project
        .as_ref()
        .filter(|_| prepared.pane.folder);
    if let (Some(folder), Some(desktop)) = (folder, env.recent_file.parent()) {
        let again = prepared.resume_branch;
        note_folder(env, desktop, (&name, &name), Path::new(folder), again);
        for (n, folder) in prepared.pane.folders.iter().enumerate() {
            let record = sources::record_name(&name, n);
            note_folder(env, desktop, (&name, &record), Path::new(folder), again);
        }
    }
    // A boot phase was reported: the supervisor was spawned.
    let spawned = std::sync::atomic::AtomicBool::new(false);
    let req = CreateAgent {
        config: prepared.config,
        name: prepared.name,
        exe: exe.clone(),
        on_progress: Some(Box::new(move |p| {
            // The receiver outlives the create; a closed channel only means
            // the pane stopped listening.
            tx.send(p.clone()).ok();
        })),
        branch_label: Some(label_keys::BRANCH.to_string()),
        resume_branch: prepared.resume_branch,
        resume_repo_branches: prepared.resume_repo_branches,
        start_from: prepared.start_from,
        starting: prepared.starting,
        before_spawn: Some(pane_command_hook()),
        flush: Some(crate::home_volume::flush),
    };
    let result = std::thread::scope(|s| {
        let spawned = &spawned;
        let progress = s.spawn(move || {
            for p in rx.iter() {
                if p.step == CreateStep::Booting && p.phase.is_some() {
                    spawned.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                let now = (env.clock)();
                if env.ws.update_startup(pane_id, |sp| sp.apply(&p, now)) {
                    (env.notify)();
                }
            }
        });
        let result = create(req);
        // `req` (and its sender) was moved into `create` and dropped there.
        progress.join().ok();
        result
    });
    match result {
        Ok(created) => {
            if env.ws.has_pane(pane_id) {
                // Files are given to a project by its id.
                let id = prepared.pane.project_id.as_deref();
                let of = id.or(prepared.pane.project.as_deref());
                (env.place)(&name, &artifacts, of);
            }
            finish_create(env, pane_id, created)
        }
        Err(e) => {
            let home = HomeInUse::of(&e);
            let msg = spawn_failure(format!("{e:#}"), &exe);
            // Any failed create is a failed create (Retry), before or after
            // its supervisor came up: after, the host already stopped it and
            // tore its clone down, so a Start could not work. The stopped
            // sandbox folder it left is this create's own: a Retry removes it.
            let leftover = spawned.load(std::sync::atomic::Ordering::SeqCst)
                && nanosb_host::supervisor::client::SupervisorClient::at(nanosb_protocol::dir_of(
                    &env.sandboxes_root,
                    &name,
                ))
                .read_state()
                .is_some();
            let code = match home {
                Some(used) => {
                    env.ws.ask_home(pane_id, used);
                    ApiErrorCode::HomeInUse
                }
                None => ApiErrorCode::Internal,
            };
            let changed = env.ws.fail_startup(pane_id, msg.clone(), (env.clock)());
            env.ws.set_leftover(pane_id, leftover);
            if changed {
                (env.notify)();
            }
            Err(ApiError::new(code, msg))
        }
    }
}

/// A supervisor that could not be spawned because the runtime program
/// (`exe`) is gone: its plain cause, with the path, on the first line
/// (the host's own text stays on the next, for the details).
pub fn spawn_failure(msg: String, exe: &Path) -> String {
    if msg.contains("Failed to spawn supervisor")
        && crate::preflight::runtime_program_problem(exe).is_some()
    {
        return format!(
            "The runtime program is missing ({}). Repair the installation or restart the app.\n{msg}",
            exe.display()
        );
    }
    msg
}

/// Wire a created agent into pane `pane_id`: write its interactive command
/// to `<sandbox_dir>/desktop-pane.json`, hand the project clone to the
/// Workspace (`/kill` tears it down, `workspace.json` saves it), record the
/// project as recent, and let the pane attach its terminal. If the pane was
/// closed meanwhile or the pane command cannot be written, the sandbox is
/// killed and its clone torn down, and the error is returned (and shown on
/// the pane, if it still exists).
pub fn finish_create(
    env: &CreateEnv<'_>,
    pane_id: u32,
    created: CreatedAgent,
) -> Result<(), ApiError> {
    let CreatedAgent {
        name,
        project,
        exec_pty,
        starting,
        ..
    } = created;
    let undo = |mut project: Option<sandbox::ProjectMount>, why: String| -> ApiError {
        let cleanup = match kill_and_teardown_claimed(
            env.killer,
            &name,
            starting.as_deref(),
            project.as_mut(),
        ) {
            Ok(t) => t.message(&name),
            Err(e) => format!("Killing '{name}' failed too: {}", e.message),
        };
        let msg = format!("{why} {cleanup}");
        if env.ws.fail_startup(pane_id, msg.clone(), (env.clock)()) {
            (env.notify)();
        }
        ApiError::internal(msg)
    };

    if !env.ws.has_pane(pane_id) {
        return Err(undo(
            project,
            format!("The pane for '{name}' was closed while it was created."),
        ));
    }
    if let Some((_sock, program, args)) = exec_pty {
        let dir = nanosb_protocol::dir_of(&env.sandboxes_root, &name);
        if let Err(e) = write_pane_command(&dir, &PaneCommand { program, args }) {
            return Err(undo(
                project,
                format!("Could not write {PANE_COMMAND_FILE} for '{name}': {e}."),
            ));
        }
    }
    let project_id = env
        .ws
        .panes()
        .into_iter()
        .find(|p| p.id == pane_id)
        .and_then(|p| p.project_id);
    // The clone's source, or the folder a folder-mode pane works in.
    let source = project
        .as_ref()
        .map(|p| p.source_path.display().to_string())
        .or_else(|| crate::commands::workflow::folder_of(env.ws, pane_id));
    // A multi-repo project's top-level files left out of the clone: one
    // notice per create, naming each file and why.
    let skipped = project
        .as_ref()
        .map(|p| p.skipped_loose_items())
        .filter(|s| !s.is_empty())
        .map(|s| format!("{name}: {}", sandbox::project::skipped_loose_note(s)));
    if let (Some(project), Some(desktop)) = (&project, env.recent_file.parent()) {
        crate::repos::note_other_files(project, &name, desktop);
    }
    // Before the sandbox can have work that has to come back there.
    let cloned = source.as_ref().filter(|_| project.is_some());
    if let (Some(from), Some(desktop)) = (cloned, env.recent_file.parent()) {
        if let Err(e) = crate::project_list::note_cloned(desktop, from) {
            (env.notice)(format!("{name}: {from} was not noted: {e}"));
        }
    }
    if let Err(project) = env.ws.set_project(pane_id, project) {
        return Err(undo(
            project.map(|p| *p),
            format!("The pane for '{name}' was closed while it was created."),
        ));
    }
    // Only now is the sandbox known to be this pane's own: `/destroy` may
    // kill it. A failed create never marks it (the name may be someone
    // else's running sandbox).
    env.ws.mark_created(pane_id, &env.sandboxes_root);
    if let Some(note) = skipped {
        (env.notice)(note);
    }
    for note in boot_notices(&name) {
        (env.notice)(note);
    }
    let home = env.recent_file.parent().and_then(Path::parent);
    let project = |p: &String| !home.is_some_and(|h| crate::uncategorized::is_in(h, Path::new(p)));
    // (What the launch form chose is of a project that has a list of its own.)
    if let Some(source) = source.filter(project).filter(|_| project_id.is_none()) {
        if let Err(e) = crate::recent::record(&env.recent_file, &source, env.now_ms) {
            eprintln!("nanosb-desktop: cannot update recent projects: {e}");
        }
    }
    let now = (env.clock)();
    if !env.ws.update_startup(pane_id, |sp| {
        sp.advance(crate::startup::ATTACH, None, None, now)
    }) {
        env.ws.set_status(
            pane_id,
            PaneStatus::Loading {
                step: crate::store::ATTACH_STEP.into(),
            },
        );
    }
    (env.notify)();
    Ok(())
}

/// The create's [`nanosb_host::agent::BeforeSpawnFn`]: the pane command is
/// written before the supervisor starts, so a create cut off while the VM
/// boots (the app quit or restarted) still leaves the sandbox's terminal
/// running its agent, not a shell. [`finish_create`] writes it again.
pub fn pane_command_hook() -> nanosb_host::agent::BeforeSpawnFn {
    Box::new(|dir, (_sock, program, args)| {
        let cmd = PaneCommand {
            program: program.clone(),
            args: args.clone(),
        };
        write_pane_command(dir, &cmd)
            .map_err(|e| anyhow::anyhow!("Could not write {PANE_COMMAND_FILE}: {e}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanosb_commands::{parse, ParseResult};
    use nanosb_host::volumes::VolumeRegistry;
    use sandbox::deploy::project_mount_point;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    /// The create writes the pane command before its supervisor starts
    /// (the hook `create_agent` calls), so a create cut off while the VM
    /// boots still leaves the agent's command, not a shell.
    #[test]
    fn the_create_hook_writes_the_pane_command_before_the_spawn() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sandboxes/claude-1");
        let hook = pane_command_hook();
        let exec = (
            dir.join("exec.sock"),
            "claude".to_string(),
            vec!["--model".to_string(), "opus".to_string()],
        );
        hook(&dir, &exec).unwrap();
        assert_eq!(
            crate::commands::pty::read_pane_command(&dir).unwrap(),
            Some(PaneCommand {
                program: "claude".into(),
                args: vec!["--model".into(), "opus".into()]
            })
        );
    }

    fn req(agent: &str) -> NewAgentReq {
        NewAgentReq {
            agent: agent.into(),
            home_volume: HomeChoice::Copy,
            ..NewAgentReq::default()
        }
    }

    fn roundtrip(r: &NewAgentReq) -> NewAgentReq {
        let line = r.to_add_command().expect("representable");
        match parse(&line) {
            ParseResult::Ok(cmd) => NewAgentReq::from_command(cmd).expect("an /add command"),
            other => panic!("'{line}' does not parse: {other:?}"),
        }
    }

    #[test]
    fn to_add_command_roundtrips() {
        // The parser checks that `--project` exists (and makes it absolute).
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let cases = [
            req("claude"),
            NewAgentReq {
                model: Some("claude-opus-4".into()),
                project: Some(a.path().to_path_buf()),
                use_env: vec!["GITHUB_TOKEN".into()],
                ..req("claude")
            },
            NewAgentReq {
                model: Some("openrouter/anthropic/claude-sonnet-4.5".into()),
                project: Some(b.path().to_path_buf()),
                branch: Some("feature/x".into()),
                name: Some("reviewer".into()),
                timeout_secs: Some(3600),
                permissions: Some("accept-edits".into()),
                use_env: vec!["OPENROUTER_API_KEY".into(), "GITHUB_TOKEN".into()],
                env_file: Some("/tmp/agent.env".into()),
                run_as_root: true,
                ..req("goose")
            },
            NewAgentReq {
                image: Some("ghcr.io/me/agent:1".into()),
                headless_prompt: Some("bump deps and run tests".into()),
                ..req("myagent")
            },
            NewAgentReq {
                tag: Some("rc11".into()),
                permissions: Some("allow-all".into()),
                headless_prompt: Some("fix the --headless flag".into()),
                ..req("codex")
            },
        ];
        for r in &cases {
            assert_eq!(&roundtrip(r), r, "{:?}", r.to_add_command());
        }
        // Skills have no flag: left out of the line, as picks are.
        let with_skills = NewAgentReq {
            skills: EntryPicks {
                picked: vec!["s1".into()],
                excluded: vec!["s2".into()],
            },
            ..cases[1].clone()
        };
        assert_eq!(
            with_skills.to_add_command().unwrap(),
            cases[1].to_add_command().unwrap()
        );
        assert_eq!(roundtrip(&with_skills), cases[1]);
        assert_eq!(
            cases[1].to_add_command().unwrap(),
            format!(
                "/add claude --model claude-opus-4 --project {} --use-env GITHUB_TOKEN",
                a.path().display()
            )
        );
    }

    #[test]
    fn check_fields_mirrors_the_sheets_rules() {
        let host = crate::validation::HostLimits {
            cpus: Some(4),
            memory_gb: Some(8.0),
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let ok = NewAgentReq {
            model: Some("anthropic/claude-x".into()),
            project: Some(dir.path().to_path_buf()),
            branch: Some("feat/x".into()),
            cpus: Some(4),
            memory_mb: Some(2560),
            timeout_secs: Some(60),
            ..req("claude")
        };
        assert!(check_fields(&ok, &host).is_ok());
        let msg = |r: NewAgentReq| check_fields(&r, &host).unwrap_err().message;
        assert_eq!(
            msg(NewAgentReq {
                cpus: Some(0),
                ..ok.clone()
            }),
            "vCPUs: Use a value from 1 to 4"
        );
        assert_eq!(
            msg(NewAgentReq {
                cpus: Some(999),
                ..ok.clone()
            }),
            "vCPUs: Use a value from 1 to 4"
        );
        assert_eq!(
            msg(NewAgentReq {
                memory_mb: Some(1280),
                ..ok.clone()
            }),
            "Memory: Use steps of 0.5"
        );
        assert_eq!(
            msg(NewAgentReq {
                memory_mb: Some(64 * 1024),
                ..ok.clone()
            }),
            "Memory: Use a value from 0.5 to 8"
        );
        assert_eq!(
            msg(NewAgentReq {
                timeout_secs: Some(0),
                ..ok.clone()
            }),
            "Timeout: Use a value from 1 to 4,294,967,295"
        );
        // A model outside the agent's list is passed as written; a space is not.
        assert!(check_fields(
            &NewAgentReq {
                model: Some("claude-next-9".into()),
                ..ok.clone()
            },
            &host
        )
        .is_ok());
        assert_eq!(
            msg(NewAgentReq {
                model: Some("my model".into()),
                ..ok.clone()
            }),
            "Model: No spaces"
        );
        // `/add --use-env foo-bar` from the palette: the Environment key rule.
        assert_eq!(
            msg(NewAgentReq {
                use_env: vec!["foo-bar".into()],
                ..ok.clone()
            }),
            "Environment key: Letters, digits and _ only"
        );
        assert_eq!(
            msg(NewAgentReq {
                branch: Some("a..b".into()),
                ..ok.clone()
            }),
            "Branch: Can't contain .."
        );
        assert_eq!(
            msg(NewAgentReq {
                headless_prompt: Some("  ".into()),
                ..ok.clone()
            }),
            "Prompt: Type the task for the agent"
        );
        assert_eq!(
            msg(NewAgentReq {
                name: Some("..".into()),
                ..ok.clone()
            }),
            "Name: Can't be . or .."
        );
        assert_eq!(
            msg(NewAgentReq {
                project: Some("rel/app".into()),
                ..ok.clone()
            }),
            format!(
                "Project: {}",
                if cfg!(windows) {
                    crate::validation::PROJECT_NOT_FULL_WINDOWS
                } else {
                    crate::validation::PROJECT_NOT_FULL
                }
            )
        );
        assert_eq!(
            msg(NewAgentReq {
                project: Some(dir.path().join("missing")),
                ..ok.clone()
            }),
            "Project: No folder at this path"
        );
        assert_eq!(
            msg(NewAgentReq {
                permissions: Some("yolo".into()),
                ..ok.clone()
            }),
            "Permissions: Use default, accept-edits or allow-all"
        );
        // Folder mode has no branch to check.
        let folder = NewAgentReq {
            project_mode: ProjectMode::Folder,
            branch: Some("a..b".into()),
            ..ok.clone()
        };
        assert!(check_fields(&folder, &host).is_ok());
    }

    #[test]
    fn resources_have_no_add_flags() {
        let r = NewAgentReq {
            cpus: Some(4),
            memory_mb: Some(8192),
            ..req("claude")
        };
        assert_eq!(r.to_add_command().unwrap(), "/add claude");
        assert_eq!(roundtrip(&r), req("claude"));
    }

    #[test]
    fn to_add_command_expands_tilde() {
        // `HOME` on Unix, the profile folder on Windows.
        let home = crate::fsio::home_var().expect("a home folder is set for tests");
        let r = NewAgentReq {
            project: Some("~/devdone-labs/nanosandbox".into()),
            ..req("claude")
        };
        assert_eq!(
            r.to_add_command().unwrap(),
            format!(
                "/add claude --project {}",
                PathBuf::from(&home)
                    .join("devdone-labs/nanosandbox")
                    .display()
            )
        );
        // An existing directory under ~ reads back (absolute) through the parser.
        let dir = tempfile::tempdir_in(&home).unwrap();
        let rel = dir.path().strip_prefix(&home).unwrap();
        let tilde = NewAgentReq {
            project: Some(PathBuf::from("~").join(rel)),
            ..req("claude")
        };
        assert_eq!(roundtrip(&tilde).project.as_deref(), Some(dir.path()));
    }

    #[test]
    fn to_add_command_refuses_values_with_spaces() {
        let spaced = tempfile::Builder::new()
            .prefix("my project ")
            .tempdir()
            .unwrap();
        let cases = [
            (
                "project",
                NewAgentReq {
                    project: Some(spaced.path().to_path_buf()),
                    ..req("claude")
                },
            ),
            (
                "env file",
                NewAgentReq {
                    env_file: Some("/tmp/my env".into()),
                    ..req("claude")
                },
            ),
            (
                "name",
                NewAgentReq {
                    name: Some("code review".into()),
                    ..req("claude")
                },
            ),
            (
                "branch",
                NewAgentReq {
                    branch: Some("a b".into()),
                    ..req("claude")
                },
            ),
            (
                "secret",
                NewAgentReq {
                    use_env: vec!["A B".into()],
                    ..req("claude")
                },
            ),
            (
                "prompt",
                NewAgentReq {
                    headless_prompt: Some("two\nlines".into()),
                    ..req("claude")
                },
            ),
        ];
        for (field, r) in cases {
            let err = r.to_add_command().expect_err(field);
            assert_eq!(err.field, field);
            let note = err.to_string();
            assert!(
                note.starts_with("Can't be expressed as a single /add line"),
                "{note}"
            );
        }
        assert_eq!(
            Unrepresentable { field: "project" }.to_string(),
            "Can't be expressed as a single /add line: project contains spaces"
        );
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn create_rejects_missing_provider_key() {
        // Headless: no terminal to sign in from, so a missing key is fatal.
        let headless = NewAgentReq {
            headless_prompt: Some("fix the tests".into()),
            ..req("claude")
        };
        let err = prepare(&headless, &no_env, &[], false, &EnvLayers::default())
            .err()
            .expect("rejected");
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert!(err.message.contains("ANTHROPIC_API_KEY"), "{}", err.message);
        assert!(
            err.message.contains("CLAUDE_CODE_OAUTH_TOKEN"),
            "{}",
            err.message
        );

        // An agent that cannot sign in or set up keys inside the agent is
        // rejected even interactively.
        let err = prepare(
            &req("oh-my-claude"),
            &no_env,
            &[],
            false,
            &EnvLayers::default(),
        )
        .err()
        .expect("rejected");
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert!(err.message.contains("ANTHROPIC_API_KEY"), "{}", err.message);

        // Interactive claude may sign in through the browser (TUI advisory).
        assert!(prepare(&req("claude"), &no_env, &[], false, &EnvLayers::default()).is_ok());
        // Gemini needs a key even interactively, and says why.
        let err = prepare(&req("gemini"), &no_env, &[], false, &EnvLayers::default())
            .err()
            .expect("rejected");
        assert!(err.message.contains("GEMINI_API_KEY"), "{}", err.message);
        assert!(
            err.message
                .contains("no longer works for personal Google accounts"),
            "{}",
            err.message
        );
        let gemini_key = |k: &str| (k == "GEMINI_API_KEY").then(|| "k".to_string());
        assert!(prepare(
            &req("gemini"),
            &gemini_key,
            &[],
            false,
            &EnvLayers::default()
        )
        .is_ok());
        // Interactive oh-my-openagent sets up its keys inside the agent...
        assert!(prepare(
            &req("oh-my-openagent"),
            &no_env,
            &[],
            false,
            &EnvLayers::default()
        )
        .is_ok());
        // ...but a headless one still needs a key.
        let omo_headless = NewAgentReq {
            headless_prompt: Some("fix the tests".into()),
            ..req("oh-my-openagent")
        };
        let err = prepare(&omo_headless, &no_env, &[], false, &EnvLayers::default())
            .err()
            .expect("rejected");
        assert!(
            err.message
                .contains("cannot sign in or set up keys inside the agent"),
            "{}",
            err.message
        );
        // An OAuth token in the app's environment satisfies the headless run.
        let oauth = |k: &str| (k == "CLAUDE_CODE_OAUTH_TOKEN").then(|| "t".to_string());
        assert!(prepare(&headless, &oauth, &[], false, &EnvLayers::default()).is_ok());
    }

    #[test]
    fn use_env_passes_names_and_rejects_unknown_keys() {
        let host = |k: &str| (k == "GITHUB_TOKEN").then(|| "ghp_x".to_string());
        let ok = NewAgentReq {
            use_env: vec!["GITHUB_TOKEN".into()],
            ..req("claude")
        };
        let p = prepare(&ok, &host, &[], false, &EnvLayers::default()).unwrap();
        assert_eq!(
            p.config.sandbox.env.get("GITHUB_TOKEN").map(String::as_str),
            Some("ghp_x")
        );
        let bad = NewAgentReq {
            use_env: vec!["NOPE".into()],
            ..req("claude")
        };
        let err = prepare(&bad, &host, &[], false, &EnvLayers::default())
            .err()
            .expect("rejected");
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert!(err.message.contains("NOPE"));
    }

    #[test]
    fn the_sheet_check_gives_creates_missing_credentials_message() {
        let headless = NewAgentReq {
            headless_prompt: Some("fix the tests".into()),
            ..req("claude")
        };
        // Word for word what Create answers.
        let want = missing_credentials("claude", None, true, &HashMap::new()).expect("needs a key");
        assert_eq!(
            credentials_check(&headless, &no_env, &[], &EnvLayers::default()),
            Some(want)
        );
        // Interactive Claude signs in inside the agent: nothing to say.
        assert_eq!(
            credentials_check(&req("claude"), &no_env, &[], &EnvLayers::default()),
            None
        );
        // A key the app finds, or one a picked entry sets, satisfies it.
        let key = |k: &str| (k == "ANTHROPIC_API_KEY").then(|| "sk".to_string());
        assert_eq!(
            credentials_check(&headless, &key, &[], &EnvLayers::default()),
            None
        );
        let picked = EnvLayers {
            app: Vec::new(),
            sandbox: vec![("ANTHROPIC_API_KEY".into(), "sk".into())],
            ..EnvLayers::default()
        };
        assert_eq!(credentials_check(&headless, &no_env, &[], &picked), None);
        // A --use-env key the app can't find, or an unreadable env file, has
        // its own message: the credentials check still answers.
        let more = NewAgentReq {
            use_env: vec!["NOPE".into()],
            env_file: Some("/nonexistent/.env".into()),
            ..headless.clone()
        };
        assert!(
            credentials_check(&more, &no_env, &[], &EnvLayers::default())
                .is_some_and(|m| m.contains("ANTHROPIC_API_KEY"))
        );
    }

    /// The resolver's source of `k` for these tests: everything found is "environment".
    fn env_source(k: &str, found: &[&str]) -> Option<CredentialSource> {
        found.contains(&k).then_some(CredentialSource::Environment)
    }

    #[test]
    fn the_credential_status_follows_the_model_not_the_agents_whole_list() {
        let anthropic = |k: &str| (k == "ANTHROPIC_API_KEY").then(|| "sk".to_string());
        let src = |k: &str| env_source(k, &["ANTHROPIC_API_KEY"]);
        // OpenCode with an OpenAI model, only ANTHROPIC_API_KEY set: the key
        // that applies is OPENAI_API_KEY, not found, and Create refuses.
        let opencode = NewAgentReq {
            model: Some("openai/gpt-5".into()),
            headless_prompt: Some("go".into()),
            ..req("opencode")
        };
        let s = credential_status(
            &opencode,
            &anthropic,
            &[],
            &EnvLayers::default(),
            &src,
            None,
        )
        .expect("answers");
        assert_eq!(
            s.keys,
            vec![CredentialKey {
                key: "OPENAI_API_KEY".into(),
                source: None
            }]
        );
        assert!(!s.sign_in);
        assert!(s
            .missing
            .as_deref()
            .is_some_and(|m| m.contains("OPENAI_API_KEY")));
        // Goose collapses a bare model to OpenRouter: one key, not four.
        let goose = NewAgentReq {
            model: Some("gpt-5".into()),
            ..req("goose")
        };
        let s = credential_status(&goose, &no_env, &[], &EnvLayers::default(), &src, None).unwrap();
        assert_eq!(
            s.keys.iter().map(|k| k.key.as_str()).collect::<Vec<_>>(),
            ["OPENROUTER_API_KEY"]
        );
        // Interactive Goose signs in inside the terminal: nothing missing.
        assert!(s.sign_in);
        assert_eq!(s.missing, None);
        // An OAuth-only model needs no key, also headless.
        let crush = NewAgentReq {
            model: Some("copilot/gpt-4o".into()),
            headless_prompt: Some("go".into()),
            ..req("crush")
        };
        let s = credential_status(&crush, &no_env, &[], &EnvLayers::default(), &src, None).unwrap();
        assert!(s.keys.is_empty());
        assert_eq!(s.missing, None);
        // A found key says where it comes from; a picked entry is the sandbox's own.
        let claude = NewAgentReq {
            headless_prompt: Some("go".into()),
            ..req("claude")
        };
        let s =
            credential_status(&claude, &anthropic, &[], &EnvLayers::default(), &src, None).unwrap();
        assert_eq!(s.keys[0].source, Some(CredentialSource::Environment));
        let picked = EnvLayers {
            app: Vec::new(),
            sandbox: vec![("ANTHROPIC_API_KEY".into(), "sk".into())],
            ..EnvLayers::default()
        };
        let s = credential_status(&claude, &no_env, &[], &picked, &src, None).unwrap();
        assert_eq!(s.keys[0].source, Some(CredentialSource::Sandbox));
        // An unreadable secret store is said as such.
        let s = credential_status(
            &claude,
            &no_env,
            &[],
            &EnvLayers::default(),
            &src,
            Some("bad key file".into()),
        )
        .unwrap();
        assert_eq!(s.store_problem.as_deref(), Some("bad key file"));
        // A default entry on the Secrets / Environment page is not the sandbox's own.
        let default = EnvLayers {
            app: vec![("ANTHROPIC_API_KEY".into(), "sk".into())],
            sandbox: Vec::new(),
            ..EnvLayers::default()
        };
        let s = credential_status(&claude, &no_env, &[], &default, &src, None).unwrap();
        assert_eq!(s.keys[0].source, Some(CredentialSource::Default));
        // An env file of the sandbox's own.
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join(".env");
        std::fs::write(&file, "ANTHROPIC_API_KEY=sk\n").expect("write");
        let with_file = NewAgentReq {
            env_file: Some(file),
            ..claude.clone()
        };
        let s = credential_status(
            &with_file,
            &anthropic,
            &[],
            &EnvLayers::default(),
            &src,
            None,
        )
        .unwrap();
        assert_eq!(s.keys[0].source, Some(CredentialSource::Sandbox));
    }

    #[test]
    fn an_unreadable_store_is_said_even_when_the_entries_cant_be_resolved() {
        let headless = NewAgentReq {
            model: Some("openai/gpt-5".into()),
            headless_prompt: Some("go".into()),
            ..req("opencode")
        };
        let s = credential_status_unresolved(&headless, "bad key file".into());
        assert_eq!(
            s.keys,
            vec![CredentialKey {
                key: "OPENAI_API_KEY".into(),
                source: None
            }]
        );
        assert_eq!(s.store_problem.as_deref(), Some("bad key file"));
        assert_eq!(s.missing, None);
        assert!(!s.sign_in);
    }

    #[test]
    fn prepare_labels_the_sandbox_and_builds_the_pane() {
        let host = |k: &str| (k == "ANTHROPIC_API_KEY").then(|| "sk".to_string());
        // The project must be an existing folder (validation::project_dir), a git repository here.
        let dir = tempfile::tempdir().expect("tempdir");
        git(dir.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(dir.path().join("README"), "hi").expect("write");
        git(dir.path(), &["add", "README"]);
        git(dir.path(), &["commit", "-q", "-m", "init"]);
        let app = dir.path().to_string_lossy().into_owned();
        let r = NewAgentReq {
            model: Some("claude-opus-4".into()),
            project: Some(app.clone().into()),
            ..req("claude")
        };
        let p = prepare(&r, &host, &[], true, &EnvLayers::default()).unwrap();
        let labels = &p.config.sandbox.labels;
        assert_eq!(
            labels.get(label_keys::AGENT).map(String::as_str),
            Some("claude")
        );
        assert_eq!(
            labels.get(label_keys::MODEL).map(String::as_str),
            Some("claude-opus-4")
        );
        assert_eq!(
            labels.get(label_keys::PROJECT).map(String::as_str),
            Some(app.as_str())
        );
        assert!(p.name.starts_with("claude-") && p.name.len() == "claude-".len() + 8);
        assert_eq!(p.config.sandbox.name, p.name);
        assert!(p.config.interactive);
        assert_eq!(p.config.model.as_deref(), Some("claude-opus-4"));
        assert_eq!(p.config.agent_type, Some(sandbox::AgentType::Claude));
        let proj = p.config.sandbox.project.as_ref().unwrap();
        assert!(proj.auto_sync);
        assert_eq!(p.pane.sandbox, p.name);
        assert_eq!(p.pane.mode, PaneMode::Interactive);
        assert_eq!(first_step(&p), "Cloning project");
    }

    #[test]
    fn a_custom_image_without_an_agent_runs_a_login_shell() {
        let shell = NewAgentReq {
            image: Some("alpine:latest".into()),
            ..req("shell")
        };
        let p = prepare(&shell, &|_| None, &[], false, &EnvLayers::default()).unwrap();
        assert_eq!(p.config.agent_type, None);
        assert!(p.config.interactive);
        assert_eq!(p.config.sandbox.command.as_deref(), Some("/bin/sh"));
        assert_eq!(p.config.sandbox.command_args, vec!["-l".to_string()]);

        // A known agent keeps its own command, even on a custom image.
        let host = |k: &str| (k == "ANTHROPIC_API_KEY").then(|| "sk".to_string());
        let claude = NewAgentReq {
            image: Some("my/claude:dev".into()),
            ..req("claude")
        };
        let p = prepare(&claude, &host, &[], false, &EnvLayers::default()).unwrap();
        assert_eq!(p.config.sandbox.command, None);

        // Headless keeps the agent command path (it needs a prompt anyway).
        let headless = NewAgentReq {
            headless_prompt: Some("hi".into()),
            ..shell
        };
        let p = prepare(&headless, &|_| None, &[], false, &EnvLayers::default()).unwrap();
        assert_eq!(p.config.sandbox.command, None);
    }

    /// Records kills; `Sync` so the create's progress thread can share it.
    struct FakeKiller(Mutex<Vec<String>>);

    impl SandboxKiller for FakeKiller {
        fn wait_down(&self, _: &str, _: std::time::Duration) -> bool {
            true
        }
        fn kill(&self, sandbox: &str) -> Result<(), ApiError> {
            self.0
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(sandbox.to_string());
            Ok(())
        }
    }

    /// What `place` was told: name, files, project, whether its pane still loads.
    type Placed = (String, String, Option<String>, bool);

    struct Harness {
        ws: Workspace,
        root: tempfile::TempDir,
        killer: FakeKiller,
        notified: AtomicUsize,
        notices: Mutex<Vec<String>>,
        placed: Mutex<Vec<Placed>>,
        clock: std::sync::atomic::AtomicU64,
    }

    impl Harness {
        fn new() -> Self {
            Self {
                ws: Workspace::default(),
                root: tempfile::tempdir().unwrap(),
                killer: FakeKiller(Mutex::new(Vec::new())),
                notified: AtomicUsize::new(0),
                notices: Mutex::new(Vec::new()),
                placed: Mutex::new(Vec::new()),
                clock: std::sync::atomic::AtomicU64::new(1_000),
            }
        }

        fn run(&self, f: impl FnOnce(&CreateEnv<'_>)) {
            let notify = || {
                self.notified.fetch_add(1, Ordering::SeqCst);
            };
            let env = CreateEnv {
                ws: &self.ws,
                sandboxes_root: self.root.path().join("sandboxes"),
                recent_file: self.root.path().join("desktop/recent.json"),
                killer: &self.killer,
                notify: &notify,
                notice: &|text| {
                    self.notices
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .push(text)
                },
                now_ms: 42,
                clock: &|| self.clock.fetch_add(100, Ordering::SeqCst),
                place: &|name, picks, project| {
                    // Its agent has not started: the pane still loads.
                    let loading = self
                        .ws
                        .snapshot()
                        .panes
                        .iter()
                        .any(|p| matches!(p.status, PaneStatus::Loading { .. }));
                    self.placed.lock().unwrap_or_else(|p| p.into_inner()).push((
                        name.to_string(),
                        picks.files.join(","),
                        project.map(str::to_string),
                        loading,
                    ));
                },
            };
            f(&env);
        }

        fn status(&self, id: u32) -> Option<PaneStatus> {
            self.ws
                .snapshot()
                .panes
                .into_iter()
                .find(|p| p.id == id)
                .map(|p| p.status)
        }

        fn killed(&self) -> Vec<String> {
            self.killer
                .0
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone()
        }
    }

    fn prepared(name: &str) -> Prepared {
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = name.into();
        Prepared {
            config,
            name: name.into(),
            pane: NewPane {
                sandbox: name.into(),
                agent: Some("claude".into()),
                ..NewPane::default()
            },
            resume_branch: false,
            resume_repo_branches: Vec::new(),
            start_from: Vec::new(),
            starting: None,
            artifacts: ArtifactPicks::default(),
        }
    }

    fn created(name: &str, project: Option<sandbox::ProjectMount>) -> CreatedAgent {
        CreatedAgent {
            name: name.into(),
            pid: 1,
            project,
            exec_pty: Some((
                PathBuf::from("/x/exec.sock"),
                "claude".into(),
                vec!["--model".into(), "opus".into()],
            )),
            starting: None,
        }
    }

    fn fake_mount(source: &str) -> sandbox::ProjectMount {
        sandbox::ProjectMount {
            source_path: PathBuf::from(source),
            layout: sandbox::ProjectLayout::NoGit,
            worktree_base: None,
            created_branches: vec![(PathBuf::from(source), "nanosb/a3f9c1d2".into())],
            deferred_branch: None,
            skipped_loose: Vec::new(),
        }
    }

    #[test]
    fn project_mode_defaults_to_git_for_older_requests() {
        let old: NewAgentReq = serde_json::from_str(
            r#"{"agent":"claude","model":null,"project":"/code/app","branch":null,"name":null,"headless_prompt":null,"cpus":null,"memory_mb":null,"timeout_secs":null,"permissions":null,"use_env":[],"env_file":null,"image":null,"tag":null,"run_as_root":false}"#,
        )
        .unwrap();
        assert_eq!(old.project_mode, ProjectMode::Git);
        assert!(!old.works_in_folder());
        let folder = NewAgentReq {
            project: Some("/code/app".into()),
            project_mode: ProjectMode::Folder,
            ..req("claude")
        };
        let json = serde_json::to_string(&folder).unwrap();
        assert!(json.contains(r#""project_mode":"folder""#), "{json}");
        assert_eq!(serde_json::from_str::<NewAgentReq>(&json).unwrap(), folder);
        assert!(folder.works_in_folder());
        // Folder without a project is just no project.
        let none = NewAgentReq {
            project_mode: ProjectMode::Folder,
            ..req("claude")
        };
        assert!(!none.works_in_folder());
    }

    #[test]
    fn folder_mode_has_no_add_line() {
        let r = NewAgentReq {
            project: Some("/code/app".into()),
            project_mode: ProjectMode::Folder,
            ..req("claude")
        };
        let err = r.to_add_command().unwrap_err();
        assert_eq!(
            err.to_string(),
            "Can't be expressed as a single /add line: /add always works in a git clone of the project"
        );
    }

    #[test]
    fn folder_mode_mounts_the_folder_with_no_clone_or_branch() {
        let host = |k: &str| (k == "ANTHROPIC_API_KEY").then(|| "sk".to_string());
        // The project must be an existing folder (validation::project_dir), a git repository here.
        let dir = tempfile::tempdir().expect("tempdir");
        git(dir.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(dir.path().join("README"), "hi").expect("write");
        git(dir.path(), &["add", "README"]);
        git(dir.path(), &["commit", "-q", "-m", "init"]);
        let app = dir.path().to_string_lossy().into_owned();
        let r = NewAgentReq {
            project: Some(app.clone().into()),
            project_mode: ProjectMode::Folder,
            // A branch left over from Git repo mode is ignored.
            branch: Some("feature/x".into()),
            ..req("claude")
        };
        let p = prepare(&r, &host, &[], true, &EnvLayers::default()).unwrap();
        assert_eq!(
            p.config.sandbox.workspace_mode,
            sandbox::WorkspaceMode::Shared
        );
        let proj = p.config.sandbox.project.as_ref().unwrap();
        assert_eq!(proj.path, PathBuf::from(&app));
        assert_eq!(proj.branch, None);
        // Mounted in a folder of its own, where the agent runs.
        assert_eq!(proj.mount_point, project_mount_point(Path::new(&app)));
        assert!(proj
            .mount_point
            .starts_with(&format!("{}/", sandbox::deploy::GUEST_HOME)));
        assert_eq!(p.config.sandbox.workdir, proj.mount_point);
        assert!(!clones_project(&p.config));
        assert_eq!(first_step(&p), "Preparing sandbox");
        assert!(p.pane.folder);
        assert_eq!(p.pane.branch, None);
        assert_eq!(p.pane.project.as_deref(), Some(app.as_str()));
        // The deploy plan mounts the folder itself, read-write, at its own
        // folder under the home, where the agent runs; its trust is kept there.
        let dir = tempfile::tempdir().unwrap();
        let (plan, rc) = nanosb_host::agent::deploy_plan_for(&p.config, dir.path()).unwrap();
        assert_eq!(plan.mounts[0].host_path, PathBuf::from(&app));
        assert_eq!(
            plan.mounts[0].guest_path,
            project_mount_point(Path::new(&app))
        );
        assert_eq!(rc.workdir, plan.mounts[0].guest_path);
        let claude = plan
            .config_files
            .iter()
            .find(|f| f.relative_path == "claude/.claude.json")
            .expect("claude config");
        let v: serde_json::Value = serde_json::from_slice(&claude.content).unwrap();
        assert_eq!(
            v["projects"][plan.mounts[0].guest_path.as_str()]["hasTrustDialogAccepted"],
            true
        );
        assert!(!plan.mounts[0].readonly);

        // Git repo mode is unchanged: a clone, on the named branch.
        let git = NewAgentReq {
            project_mode: ProjectMode::Git,
            ..r
        };
        let p = prepare(&git, &host, &[], true, &EnvLayers::default()).unwrap();
        assert_eq!(
            p.config.sandbox.workspace_mode,
            sandbox::WorkspaceMode::Isolated
        );
        assert!(clones_project(&p.config));
        assert_eq!(first_step(&p), "Cloning project");
        assert!(!p.pane.folder);
        assert_eq!(p.pane.branch.as_deref(), Some("feature/x"));
    }

    /// A folder that is not a git repository is worked on in place even
    /// when Git repo was asked for (`/add --project <plain folder>`): its
    /// copy would be the only copy of the work, deleted at `/kill`.
    #[test]
    fn a_plain_folder_is_always_folder_mode() {
        let host = |k: &str| (k == "ANTHROPIC_API_KEY").then(|| "sk".to_string());
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notes.md"), "n").unwrap();
        let r = NewAgentReq {
            project: Some(dir.path().to_path_buf()),
            project_mode: ProjectMode::Git,
            ..req("claude")
        };
        let p = prepare(&r, &host, &[], true, &EnvLayers::default()).unwrap();
        assert_eq!(
            p.config.sandbox.workspace_mode,
            sandbox::WorkspaceMode::Shared
        );
        assert!(p.pane.folder);
        assert_eq!(first_step(&p), "Preparing sandbox");
        // Its recreate needs no clone or branch either.
        let ok = check_recreate(
            "claude-1",
            Some(r.clone()),
            None,
            None,
            PaneClone::Missing,
            None,
        );
        assert!(ok.is_ok());
        // But a pane still holding an old copy of it is refused (the
        // teardown would delete the copy, the only copy of that work).
        let old = NewAgentReq {
            branch: Some("nanosb/abc".into()),
            ..r
        };
        let err =
            check_recreate("claude-1", Some(old), None, None, PaneClone::Copied, None).unwrap_err();
        assert_eq!(err.message, RECREATE_NOT_GIT);
    }

    /// What the folder's repository is, is noted before the sandbox runs.
    #[cfg(unix)]
    #[test]
    fn a_folders_repository_is_noted_before_its_sandbox_starts() {
        use crate::branch_changes::tests::git;
        let h = Harness::new();
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("app");
        crate::repos::tests::repository(&folder);
        let url = crate::repos::tests::URL;
        git(&folder, &["remote", "add", "origin", url]);
        let host = |k: &str| (k == "ANTHROPIC_API_KEY").then(|| "sk".to_string());
        let r = NewAgentReq {
            project: Some(folder.clone()),
            project_mode: ProjectMode::Folder,
            name: Some("claude-folder02".into()),
            ..req("claude")
        };
        let p = prepare(&r, &host, &[], true, &EnvLayers::default()).unwrap();
        let id = h.ws.add_creating(p.pane.clone(), first_step(&p));
        h.run(|env| {
            run_create(env, id, p, PathBuf::from("/x"), &|r| {
                git(&folder, &["remote", "set-url", "origin", "elsewhere"]);
                Ok(created(&r.name, None))
            })
            .unwrap();
        });
        let desktop = h.root.path().join("desktop");
        let noted = crate::folder_git::noted(&desktop, "claude-folder02", &folder).unwrap();
        let start = noted.repos[0].start.as_ref().unwrap();
        assert_eq!(start.origin.as_deref(), Some(url));
    }

    /// A folder-mode create holds no clone: `/kill` stops the sandbox and
    /// never touches the folder; the folder is recorded as recent.
    #[test]
    fn a_folder_sandbox_is_killed_without_touching_the_folder() {
        let h = Harness::new();
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("notes.txt"), "mine").unwrap();
        let host = |k: &str| (k == "ANTHROPIC_API_KEY").then(|| "sk".to_string());
        let r = NewAgentReq {
            project: Some(folder.path().to_path_buf()),
            project_mode: ProjectMode::Folder,
            name: Some("claude-folder01".into()),
            artifacts: ArtifactPicks {
                files: vec!["/f/a.txt".into()],
                ..Default::default()
            },
            ..req("claude")
        };
        let p = prepare(&r, &host, &[], true, &EnvLayers::default()).unwrap();
        let id = h.ws.add_creating(p.pane.clone(), first_step(&p));
        h.run(|env| {
            run_create(env, id, p, PathBuf::from("/x"), &|r| {
                assert_eq!(
                    r.config.sandbox.workspace_mode,
                    sandbox::WorkspaceMode::Shared
                );
                Ok(created(&r.name, None))
            })
            .unwrap();
        });
        let pane =
            h.ws.snapshot()
                .panes
                .into_iter()
                .find(|p| p.id == id)
                .unwrap();
        assert!(pane.folder);
        // Its files are put there while the pane still loads: before its agent.
        let project = Some(folder.path().display().to_string());
        assert_eq!(
            *h.placed.lock().unwrap(),
            vec![("claude-folder01".into(), "/f/a.txt".into(), project, true)]
        );
        assert!(h.ws.persisted().panes[0].folder, "saved as folder");
        assert!(h.ws.take_project(id).is_none(), "no clone to tear down");
        let recent = crate::recent::read(&h.root.path().join("desktop/recent.json"));
        assert_eq!(recent[0].path, folder.path().display().to_string());

        let teardown =
            crate::agents::kill_and_teardown(&h.killer, "claude-folder01", None).unwrap();
        assert!(!teardown.message("claude-folder01").is_empty());
        assert_eq!(h.killed(), vec!["claude-folder01".to_string()]);
        let left: Vec<_> = std::fs::read_dir(folder.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, vec![std::ffi::OsString::from("notes.txt")]);
        assert_eq!(
            std::fs::read_to_string(folder.path().join("notes.txt")).unwrap(),
            "mine"
        );
    }

    #[test]
    fn a_folder_sandbox_can_be_recreated_without_a_clone_or_branch() {
        let stored = NewAgentReq {
            project: Some("/code/app".into()),
            project_mode: ProjectMode::Folder,
            ..req("claude")
        };
        // No pane holding a clone, no branch, not even a git repository: the
        // work is the folder itself, so nothing needs carrying over.
        let ok = check_recreate(
            "claude-1",
            Some(stored.clone()),
            None,
            None,
            PaneClone::Missing,
            None,
        )
        .unwrap();
        assert_eq!(ok.project_mode, ProjectMode::Folder);
        assert_eq!(ok.name.as_deref(), Some("claude-1"));
        // The same project as a Git repo sandbox is still refused.
        let git = NewAgentReq {
            project_mode: ProjectMode::Git,
            branch: Some("nanosb/abc".into()),
            ..stored
        };
        let err = check_recreate("claude-1", Some(git), None, None, PaneClone::Missing, None)
            .unwrap_err();
        assert_eq!(err.message, RECREATE_NO_PANE);
    }

    #[test]
    fn a_recreate_asks_the_host_to_resume_the_branch() {
        let h = Harness::new();
        for resume in [false, true] {
            let mut p = prepared("claude-resume01");
            p.resume_branch = resume;
            let id = h.ws.add_creating(p.pane.clone(), first_step(&p));
            let seen = Mutex::new(None);
            h.run(|env| {
                let result = run_create(env, id, p, PathBuf::from("/x"), &|r| {
                    *seen.lock().unwrap_or_else(|p| p.into_inner()) = Some(r.resume_branch);
                    Err(anyhow::anyhow!("stopped by the test"))
                });
                assert!(result.is_err());
            });
            assert_eq!(*seen.lock().unwrap(), Some(resume));
        }
    }

    #[test]
    fn a_multi_repo_recreate_passes_each_recorded_branch_to_the_host() {
        let h = Harness::new();
        let recorded = vec![
            (PathBuf::from("/code/multi/api"), "feature/x".to_string()),
            (PathBuf::from("/code/multi/web"), "feature/x-2".to_string()),
        ];
        let mut p = prepared("claude-multi001");
        p.resume_branch = true;
        p.resume_repo_branches = recorded.clone();
        let id = h.ws.add_creating(p.pane.clone(), first_step(&p));
        let seen = Mutex::new(None);
        h.run(|env| {
            let result = run_create(env, id, p, PathBuf::from("/x"), &|r| {
                *seen.lock().unwrap_or_else(|p| p.into_inner()) =
                    Some(r.resume_repo_branches.clone());
                Err(anyhow::anyhow!("stopped by the test"))
            });
            assert!(result.is_err());
        });
        assert_eq!(*seen.lock().unwrap(), Some(recorded));
    }

    #[test]
    fn create_reports_steps_and_wires_the_pane() {
        let h = Harness::new();
        let p = prepared("claude-a3f9c1d2");
        let id = h.ws.add_creating(p.pane.clone(), first_step(&p));
        let seen: Mutex<Vec<(String, Option<String>)>> = Mutex::new(Vec::new());
        h.run(|env| {
            run_create(env, id, p, PathBuf::from("/bin/nanosb-runtime"), &|r| {
                // The host gets the exe and the branch label (ruling 2a).
                seen.lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push((r.exe.display().to_string(), r.branch_label.clone()));
                if let Some(cb) = &r.on_progress {
                    cb(&CreateProgress::step(CreateStep::Planning));
                    cb(&CreateProgress::booting("admission", None, None));
                    cb(&CreateProgress::booting("image", Some("cached".into()), None));
                    cb(&CreateProgress::booting("vm", None, None));
                    cb(&CreateProgress::booting("guest", None, None));
                    cb(&CreateProgress::step(CreateStep::WaitingExec));
                }
                // The supervisor wrote its state (the creation fingerprint).
                let dir = h.root.path().join("sandboxes").join(&r.name);
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(
                    dir.join("state.json"),
                    r#"{"sandbox_name":"x","state":"running","pid":1,"exit_code":null,"started_at":"t0","config_hash":"","supervisor_pid":null}"#,
                )
                .unwrap();
                Ok(created(&r.name, Some(fake_mount("/code/app"))))
            })
            .unwrap();
        });
        assert_eq!(
            *seen.lock().unwrap(),
            vec![(
                "/bin/nanosb-runtime".to_string(),
                Some(label_keys::BRANCH.to_string())
            )]
        );
        // desktop-pane.json holds the agent's interactive command (ruling 2b).
        let cmd = crate::commands::pty::read_pane_command(
            &h.root.path().join("sandboxes/claude-a3f9c1d2"),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            cmd,
            PaneCommand {
                program: "claude".into(),
                args: vec!["--model".into(), "opus".into()]
            }
        );
        // The clone belongs to the pane (ruling 2c): /kill tears it down and
        // workspace.json saves it; the pane shows its branch.
        let saved = h.ws.persisted();
        let pane = &saved.panes[0];
        assert_eq!(pane.branch.as_deref(), Some("nanosb/a3f9c1d2"));
        assert!(pane.project_clone.is_some(), "persisted with its clone");
        assert!(h.ws.take_project(id).is_some());
        // The pane attaches its terminal now.
        assert_eq!(
            h.status(id),
            Some(PaneStatus::Loading {
                step: crate::store::ATTACH_STEP.into()
            })
        );
        // Every step before attaching is done, in order; the image keeps
        // its outcome; skipped phases have no time.
        let startup = h.ws.snapshot().panes[0]
            .startup
            .clone()
            .expect("startup steps");
        use crate::startup::StartupStepState::{Active, Done};
        let states: Vec<_> = startup
            .steps
            .iter()
            .map(|s| (s.label.as_str(), s.state))
            .collect();
        assert_eq!(
            states,
            [
                ("Preparing sandbox", Done),
                ("Checking resources", Done),
                ("Image", Done),
                ("Root filesystem", Done),
                ("Network", Done),
                ("Starting microVM", Done),
                ("Guest boot", Done),
                ("Starting agent", Done),
                ("Attaching terminal", Active),
            ]
        );
        let image = &startup.steps[2];
        assert_eq!(image.detail.as_deref(), Some("cached"));
        assert!(image.elapsed_ms.is_some());
        assert_eq!(startup.steps[3].elapsed_ms, None, "rootfs was skipped");
        // Once connected the steps are gone.
        h.ws.set_status(id, PaneStatus::Connected);
        assert_eq!(h.ws.snapshot().panes[0].startup, None);
        // Recent projects record the source path.
        let recent = crate::recent::read(&h.root.path().join("desktop/recent.json"));
        assert_eq!(recent[0].path, "/code/app");
        assert_eq!(recent[0].last_used_ms, 42);
        assert!(h.killed().is_empty());
        assert!(
            h.notified.load(Ordering::SeqCst) >= 2,
            "steps and result broadcast"
        );
        assert!(h.ws.is_created(id), "a successful create is destroyable");
        assert!(
            h.ws.created_sandboxes()
                .contains_key(&h.ws.sandbox_of(id).unwrap()),
            "and its sandbox is one the desktop's /gc may collect"
        );
    }

    #[test]
    fn skipped_top_level_files_are_noticed_once_per_create() {
        use sandbox::{LooseSkipReason, SkippedLooseItem};
        let h = Harness::new();
        let p = prepared("claude-loose001");
        let id = h.ws.add_creating(p.pane.clone(), first_step(&p));
        h.run(|env| {
            run_create(env, id, p, PathBuf::from("/bin/nanosb-runtime"), &|r| {
                let mut pm = fake_mount("/code/multi");
                pm.skipped_loose = vec![
                    SkippedLooseItem {
                        path: PathBuf::from("big.bin"),
                        reason: LooseSkipReason::TooLarge,
                    },
                    SkippedLooseItem {
                        path: PathBuf::from("link.txt"),
                        reason: LooseSkipReason::Symlink,
                    },
                ];
                Ok(created(&r.name, Some(pm)))
            })
            .unwrap();
        });
        assert_eq!(
            *h.notices.lock().unwrap(),
            vec!["claude-loose001: Not copied into the sandbox: big.bin (over 50 MB), link.txt (a symlink)".to_string()]
        );

        // Nothing skipped: no notice.
        let h = Harness::new();
        let p = prepared("claude-loose002");
        let id = h.ws.add_creating(p.pane.clone(), first_step(&p));
        h.run(|env| {
            run_create(env, id, p, PathBuf::from("/bin/nanosb-runtime"), &|r| {
                Ok(created(&r.name, Some(fake_mount("/code/app"))))
            })
            .unwrap();
        });
        assert!(h.notices.lock().unwrap().is_empty());
    }

    #[test]
    fn failed_create_is_not_destroyable() {
        let h = Harness::new();
        // New agent / `/add` named an already-running foreign sandbox.
        let p = prepared("someone-elses");
        let id = h.ws.add_creating(p.pane.clone(), first_step(&p));
        assert!(!h.ws.is_created(id), "not before the create finishes");
        h.run(|env| {
            run_create(env, id, p, PathBuf::from("x"), &|_| {
                Err(anyhow::anyhow!("sandbox someone-elses is already running"))
            })
            .unwrap_err();
        });
        assert!(matches!(h.status(id), Some(PaneStatus::Error { .. })));
        assert!(!h.ws.is_created(id));
        assert!(
            !h.ws.persisted().panes[0].created,
            "not persisted as created"
        );
        assert!(
            matches!(
                crate::commands::projects_cmd::ask_destroy(&h.ws),
                crate::commands::workspace::CommandOutcome::Message { .. }
            ),
            "/destroy lists nothing"
        );

        // A failure after the spawn (pane command not writable) does not mark it either.
        std::fs::create_dir_all(h.root.path().join("sandboxes")).unwrap();
        std::fs::write(h.root.path().join("sandboxes/claude-fail0002"), "x").unwrap();
        let p = prepared("claude-fail0002");
        let id2 = h.ws.add_creating(p.pane.clone(), first_step(&p));
        h.run(|env| {
            finish_create(env, id2, created("claude-fail0002", None)).unwrap_err();
        });
        assert!(!h.ws.is_created(id2));
        assert!(
            h.ws.created_sandboxes().is_empty(),
            "a failed create is never /gc-able"
        );
    }

    #[test]
    fn a_failed_create_shows_on_the_pane() {
        let h = Harness::new();
        let p = prepared("claude-deadbeef");
        let id = h.ws.add_creating(p.pane.clone(), first_step(&p));
        h.run(|env| {
            let err = run_create(env, id, p, PathBuf::from("x"), &|_| {
                Err(anyhow::anyhow!(
                    "Supervisor did not start: timed out (the supervisor was stopped and the project clone removed)"
                ))
            })
            .unwrap_err();
            assert!(err.message.contains("Supervisor did not start"));
        });
        match h.status(id) {
            Some(PaneStatus::Error { msg }) => assert!(msg.contains("clone removed"), "{msg}"),
            other => panic!("expected Error, got {other:?}"),
        }
        assert!(h.killed().is_empty(), "the host already cleaned up");
    }

    /// Task 53: the dev app's create failed because `$NANOSB_HOME/guest-bin`
    /// had no exec agent. The pane keeps that cause: opening its terminal
    /// afterwards (what made the UI say "The runtime could not be reached")
    /// is refused and changes nothing.
    #[test]
    fn a_create_without_the_exec_agent_keeps_its_cause_and_has_no_terminal() {
        let h = Harness::new();
        let p = prepared("claude-4ed436ca");
        let id = h.ws.add_creating(p.pane.clone(), first_step(&p));
        let cause = "Interactive mode needs the exec agent: exec agent not found at \
                     /h/.nanosandbox-dev/guest-bin/exec-agent; build it with: …";
        h.run(|env| {
            run_create(env, id, p, PathBuf::from("x"), &|_| {
                Err(anyhow::anyhow!(cause))
            })
            .unwrap_err();
        });
        assert!(h.ws.create_failed(id));
        let err =
            crate::commands::pty::refuse_failed_create(&h.ws, id, "claude-4ed436ca").unwrap_err();
        assert_eq!(err.code, crate::error::ApiErrorCode::Conflict);
        assert_eq!(
            err.message,
            "claude-4ed436ca was not created, so it has no terminal"
        );
        match h.status(id) {
            Some(PaneStatus::Error { msg }) => assert_eq!(msg, cause),
            other => panic!("expected Error, got {other:?}"),
        }
        assert!(
            h.ws.snapshot().panes[0].startup.is_some(),
            "the failed step stays"
        );
        // A pane whose session ended in an error (no start-up steps) is not a failed create.
        h.ws.set_status(id, PaneStatus::Connected);
        h.ws.set_status(
            id,
            PaneStatus::Error {
                msg: "stream lost".into(),
            },
        );
        assert!(!h.ws.create_failed(id));
        assert!(crate::commands::pty::refuse_failed_create(&h.ws, id, "claude-4ed436ca").is_ok());
    }

    /// The runtime program was deleted under the helper (a dev build's
    /// `target/` cleaned): the spawn failure says so with the path.
    #[test]
    fn a_missing_runtime_program_is_named_on_a_spawn_failure() {
        let h = Harness::new();
        let p = prepared("claude-noexe");
        let id = h.ws.add_creating(p.pane.clone(), first_step(&p));
        let exe = h.root.path().join("target/release/nanosb-runtime");
        h.run(|env| {
            run_create(env, id, p, exe.clone(), &|_| {
                Err(anyhow::anyhow!(
                    "Failed to spawn supervisor: No such file or directory (os error 2)"
                ))
            })
            .unwrap_err();
        });
        let want = format!(
            "The runtime program is missing ({}). Repair the installation or restart the app.\nFailed to spawn supervisor: No such file or directory (os error 2)",
            exe.display()
        );
        assert_eq!(h.status(id), Some(PaneStatus::Error { msg: want }));
        assert!(h.ws.create_failed(id));
        // A program that is there: the host's text is kept as it is.
        let ok = h.root.path().join("nanosb-runtime");
        std::fs::write(&ok, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&ok, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        assert_eq!(
            spawn_failure("Failed to spawn supervisor: busy".into(), &ok),
            "Failed to spawn supervisor: busy"
        );
    }

    /// Failed after its supervisor came up (the host stopped it and tore
    /// its clone down; its state.json stays): still a failed create (Retry,
    /// never Start), and the folder it left is marked as its own for the
    /// Retry to remove. The host already cleaned up: nothing is killed here.
    #[test]
    fn a_create_that_fails_after_the_spawn_is_a_failed_create_with_its_leftover() {
        let h = Harness::new();
        let p = prepared("claude-afterspawn");
        let id = h.ws.add_creating(p.pane.clone(), first_step(&p));
        h.ws.keep_request(id, NewAgentReq::default());
        let dir = h.root.path().join("sandboxes/claude-afterspawn");
        h.run(|env| {
            run_create(env, id, p, PathBuf::from("x"), &|r| {
                if let Some(cb) = &r.on_progress {
                    cb(&CreateProgress::step(CreateStep::Planning));
                    cb(&CreateProgress::booting("admission", None, None));
                }
                // The supervisor recorded the failure, then the host stopped it.
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(
                    dir.join("state.json"),
                    r#"{"sandbox_name":"claude-afterspawn","state":"error","pid":null,"exit_code":1,"started_at":"0","config_hash":"","supervisor_pid":null}"#,
                )
                .unwrap();
                Err(anyhow::anyhow!(
                    "Supervisor did not start: the VM exited (code 1): Couldn't find or load libkrunfw.5.dylib"
                ))
            })
            .unwrap_err();
        });
        assert!(h.ws.create_failed(id));
        assert!(matches!(h.status(id), Some(PaneStatus::Error { .. })));
        assert!(
            h.ws.snapshot().panes[0].startup.is_some(),
            "the failed step stays"
        );
        assert!(h.killed().is_empty(), "the host already stopped it");
        let (sandbox, rec) = h.ws.retry_request(id).unwrap();
        assert_eq!(sandbox, "claude-afterspawn");
        assert!(rec.leftover, "its own stopped folder");
        // A failure before the spawn (no boot phase) leaves nothing of its
        // own, even if a folder of that name exists (another sandbox's).
        let p = prepared("claude-afterspawn");
        let id = h.ws.add_creating(p.pane.clone(), first_step(&p));
        h.ws.keep_request(id, NewAgentReq::default());
        h.run(|env| {
            run_create(env, id, p, PathBuf::from("x"), &|_| {
                Err(anyhow::anyhow!(
                    "exec agent not found at /h/guest-bin/exec-agent"
                ))
            })
            .unwrap_err();
        });
        assert!(h.ws.create_failed(id));
        assert!(!h.ws.retry_request(id).unwrap().1.leftover);
    }

    /// Another start was faster, or nobody asked before: the pane asks, and a new try
    /// takes the question away.
    #[test]
    fn a_home_in_use_is_a_question_on_the_pane() {
        let h = Harness::new();
        let p = prepared("claude-homeless");
        let id = h.ws.add_creating(p.pane.clone(), first_step(&p));
        let used = nanosb_host::home_volume::InUse {
            volume: "shop".into(),
            by: Some("web".into()),
        };
        let asked = || {
            h.ws.snapshot().panes[0]
                .startup
                .clone()
                .unwrap()
                .home_in_use
        };
        h.run(|env| {
            let create = |_| Err(used.clone().into());
            let e = run_create(env, id, p, PathBuf::from("x"), &create).unwrap_err();
            assert_eq!(e.code, ApiErrorCode::HomeInUse);
        });
        assert!(h.ws.create_failed(id));
        let home = HomeInUse {
            volume: "shop".into(),
            by: Some("web".into()),
        };
        assert_eq!(asked(), Some(home));
        let again = prepared("claude-homeless");
        h.run(|env| {
            let create = |_| Err(anyhow::anyhow!("no disk space"));
            let e = run_create(env, id, again, PathBuf::from("x"), &create).unwrap_err();
            assert_eq!(e.code, ApiErrorCode::Internal);
        });
        assert_eq!(asked(), None);
    }

    #[test]
    fn a_failed_boot_marks_its_step_failed() {
        let h = Harness::new();
        let p = prepared("claude-bootfail");
        let id = h.ws.add_creating(p.pane.clone(), first_step(&p));
        h.run(|env| {
            run_create(env, id, p, PathBuf::from("x"), &|r| {
                if let Some(cb) = &r.on_progress {
                    cb(&CreateProgress::step(CreateStep::Planning));
                    cb(&CreateProgress::booting(
                        "image",
                        Some("pulling ghcr.io/x 3/10 MB".into()),
                        Some((3, 10)),
                    ));
                }
                Err(anyhow::anyhow!(
                    "Supervisor did not start: image pull failed"
                ))
            })
            .unwrap_err();
        });
        assert!(matches!(h.status(id), Some(PaneStatus::Error { .. })));
        let startup = h.ws.snapshot().panes[0]
            .startup
            .clone()
            .expect("kept on failure");
        let failed: Vec<_> = startup
            .steps
            .iter()
            .filter(|s| s.state == crate::startup::StartupStepState::Failed)
            .map(|s| s.label.as_str())
            .collect();
        assert_eq!(failed, ["Image"]);
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    #[test]
    fn a_failure_after_the_sandbox_exists_kills_it_and_tears_down_the_clone() {
        let h = Harness::new();
        let src = tempfile::tempdir().unwrap();
        git(src.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(src.path().join("README"), "hi").unwrap();
        git(src.path(), &["add", "README"]);
        git(src.path(), &["commit", "-q", "-m", "init"]);
        let mut pm = sandbox::ProjectMount::detect(src.path()).unwrap();
        // Clones go to a temp dir, never the real `~/.nanosandbox/clones`.
        let clones = tempfile::tempdir().unwrap();
        let clone = pm
            .setup_in(clones.path(), "fail0001", &sandbox::BranchStrategy::Auto)
            .unwrap();

        // The pane command cannot be written: `sandboxes/<name>` is a file.
        std::fs::create_dir_all(h.root.path().join("sandboxes")).unwrap();
        std::fs::write(h.root.path().join("sandboxes/claude-fail0001"), "x").unwrap();
        let p = prepared("claude-fail0001");
        let id = h.ws.add_creating(p.pane.clone(), first_step(&p));
        h.run(|env| {
            let err = finish_create(env, id, created("claude-fail0001", Some(pm))).unwrap_err();
            assert!(err.message.contains(PANE_COMMAND_FILE), "{}", err.message);
        });
        assert_eq!(h.killed(), vec!["claude-fail0001".to_string()]);
        assert!(!clone.exists(), "clone torn down");
        assert!(matches!(h.status(id), Some(PaneStatus::Error { .. })));
        assert!(h.ws.take_project(id).is_none());
    }

    #[test]
    fn a_pane_closed_during_the_create_kills_the_new_sandbox() {
        let h = Harness::new();
        let p = prepared("claude-gone0001");
        let id = h.ws.add_creating(p.pane.clone(), first_step(&p));
        h.ws.drop_pane(id);
        h.run(|env| {
            let err = finish_create(env, id, created("claude-gone0001", None)).unwrap_err();
            assert!(err.message.contains("was closed"), "{}", err.message);
        });
        assert_eq!(h.killed(), vec!["claude-gone0001".to_string()]);
    }

    #[test]
    fn generated_names_are_unique_slugs() {
        let a = generate_name("Oh My Claude!");
        assert!(a.starts_with("oh-my-claude-"), "{a}");
        assert_ne!(generate_name("claude"), generate_name("claude"));
    }

    fn a_pane(id: u32, sandbox: &str, project: &Path, branch: Option<&str>) -> crate::store::Pane {
        crate::store::Pane {
            project_id: None,
            folders: Vec::new(),
            id,
            sandbox: sandbox.into(),
            agent: Some("claude".into()),
            display_name: None,
            model: None,
            project: Some(project.display().to_string()),
            branch: branch.map(str::to_string),
            folder: false,
            mode: PaneMode::Interactive,
            status: PaneStatus::Connected,
            startup: None,
            stopping: None,
            stopping_before: None,
            resumable: false,
        }
    }

    fn repo_with_commit(dir: &Path) {
        git(dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("a"), "1").unwrap();
        git(dir, &["add", "a"]);
        git(dir, &["commit", "-q", "-m", "i"]);
    }

    /// A name used by a sandbox (running or stopped: a folder with state)
    /// or by another pane is refused; a Retry's own name is not.
    #[test]
    fn a_name_in_use_is_refused_and_a_retry_keeps_its_own() {
        let root = tempfile::tempdir().unwrap();
        let stopped = root.path().join("claude-old");
        std::fs::create_dir_all(&stopped).unwrap();
        std::fs::write(stopped.join("state.json"), "{}").unwrap();
        // A folder with no state (nothing ran there) is no sandbox.
        std::fs::create_dir_all(root.path().join("claude-empty")).unwrap();
        let panes = [a_pane(4, "claude-new", Path::new("/src/app"), None)];
        assert!(name_taken(root.path(), &panes, None, "claude-old"));
        assert!(name_taken(root.path(), &panes, None, "claude-new"));
        assert!(!name_taken(root.path(), &panes, None, "claude-empty"));
        assert!(!name_taken(root.path(), &panes, None, "claude-free"));
        // Retry of pane 4 (sandbox claude-new, with a leftover folder).
        std::fs::create_dir_all(root.path().join("claude-new")).unwrap();
        std::fs::write(root.path().join("claude-new/state.json"), "{}").unwrap();
        assert!(!name_taken(
            root.path(),
            &panes,
            Some((4, "claude-new")),
            "claude-new"
        ));
        assert!(name_taken(
            root.path(),
            &panes,
            Some((4, "claude-new")),
            "claude-old"
        ));

        let host = |k: &str| (k == "ANTHROPIC_API_KEY").then(|| "sk".to_string());
        let taken = |n: &str| name_taken(root.path(), &panes, None, n);
        let r = NewAgentReq {
            name: Some("claude-old".into()),
            ..req("claude")
        };
        let err = prepare_with(&r, &host, &[], false, &EnvLayers::default(), &taken)
            .err()
            .unwrap();
        assert_eq!(err.message, "A sandbox named claude-old already exists");
        // The sheet is told the same before Create.
        let volumes = VolumeRegistry::with_root("no-volumes".into());
        let ctx = CheckContext {
            sandboxes_root: root.path(),
            panes: &panes,
            env: &[],
            secrets: &[],
            free: FreeResources::default(),
            volumes: &volumes,
        };
        assert_eq!(
            create_check(&r, &ctx).errors,
            [CheckMessage {
                field: CheckField::Name,
                message: "A sandbox named claude-old already exists".into()
            }]
        );
    }

    /// A generated name is drawn again while it is in use.
    #[test]
    fn a_generated_name_in_use_is_drawn_again() {
        let host = |k: &str| (k == "ANTHROPIC_API_KEY").then(|| "sk".to_string());
        let seen = Mutex::new(Vec::<String>::new());
        let taken = |n: &str| {
            let mut s = seen.lock().unwrap();
            s.push(n.to_string());
            s.len() < 3
        };
        let p = prepare_with(
            &req("claude"),
            &host,
            &[],
            false,
            &EnvLayers::default(),
            &taken,
        )
        .unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert_eq!(p.name, seen[2]);
        assert_eq!(p.pane.sandbox, p.name);
        let all = |_: &str| true;
        let err = prepare_with(
            &req("claude"),
            &host,
            &[],
            false,
            &EnvLayers::default(),
            &all,
        )
        .err()
        .unwrap();
        assert_eq!(
            err.message,
            "Could not find a free sandbox name — try again"
        );
    }

    /// Git repo on a folder with no git repository is refused (the sheet
    /// asks for Folder); `/add`, which can't say Folder, works in place.
    #[test]
    fn git_mode_needs_a_git_repository() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notes.md"), "n").unwrap();
        let r = NewAgentReq {
            project: Some(dir.path().to_path_buf()),
            project_mode: ProjectMode::Git,
            ..req("claude")
        };
        assert_eq!(
            check_new(&r, &[], None).unwrap_err().message,
            "Project: This folder isn't a git repository — choose Folder"
        );
        let folder = NewAgentReq {
            project_mode: ProjectMode::Folder,
            ..r.clone()
        };
        assert!(check_new(&folder, &[], None).is_ok());
        let (switched, note) = add_line_mode(r);
        assert_eq!(switched.project_mode, ProjectMode::Folder);
        assert_eq!(
            note,
            Some(format!(
                "No git repository in {} — the sandbox works in the folder directly",
                dir.path().display()
            ))
        );
        let repo = tempfile::tempdir().unwrap();
        repo_with_commit(repo.path());
        let git_req = NewAgentReq {
            project: Some(repo.path().to_path_buf()),
            ..req("claude")
        };
        assert!(check_new(&git_req, &[], None).is_ok());
        let (kept, note) = add_line_mode(git_req);
        assert_eq!((kept.project_mode, note), (ProjectMode::Git, None));
    }

    /// An existing branch gets the resolver's `-2` name (a note); a branch
    /// another sandbox's pane is on is refused, except for that pane's Retry.
    #[test]
    fn the_branch_check_says_what_happens() {
        let repo = tempfile::tempdir().unwrap();
        repo_with_commit(repo.path());
        git(repo.path(), &["branch", "feat/x"]);
        let c = check_branch(repo.path(), "feat/x", &[], None);
        assert_eq!(
            c.note.as_deref(),
            Some("Exists — the sandbox will use feat/x-2")
        );
        assert_eq!(c.error, None);
        assert_eq!(
            check_branch(repo.path(), "feat/y", &[], None),
            BranchCheck::default()
        );
        let panes = [a_pane(9, "claude-1", repo.path(), Some("feat/y"))];
        let used = check_branch(repo.path(), "feat/y", &panes, None);
        assert_eq!(
            used.error.as_deref(),
            Some("Branch feat/y is used by sandbox claude-1")
        );
        assert_eq!(
            check_branch(repo.path(), "feat/y", &panes, Some(9)).error,
            None
        );
        // An existing branch: the new clone gets feat/x-2, so no clash.
        let on_x = [a_pane(9, "claude-1", repo.path(), Some("feat/x"))];
        assert_eq!(check_branch(repo.path(), "feat/x", &on_x, None).error, None);
        let r = NewAgentReq {
            project: Some(repo.path().to_path_buf()),
            branch: Some("feat/y".into()),
            ..req("claude")
        };
        assert_eq!(
            check_new(&r, &panes, None).unwrap_err().message,
            "Branch feat/y is used by sandbox claude-1"
        );
        let volumes = VolumeRegistry::with_root("no-volumes".into());
        let ctx = CheckContext {
            sandboxes_root: repo.path(),
            panes: &panes,
            env: &[],
            secrets: &[],
            free: FreeResources::default(),
            volumes: &volumes,
        };
        let check = create_check(&r, &ctx);
        assert_eq!(check.errors[0].field, CheckField::Branch);
        let x = NewAgentReq {
            branch: Some("feat/x".into()),
            ..r
        };
        assert_eq!(
            create_check(&x, &ctx).notes,
            [CheckMessage {
                field: CheckField::Branch,
                message: "Exists — the sandbox will use feat/x-2".into()
            }]
        );
    }

    /// Two sandboxes on one branch would write over each other's work, also when one of
    /// them has the repository beside others.
    #[test]
    fn a_branch_is_used_by_a_sandbox_of_several_repositories() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("web");
        std::fs::create_dir(&repo).unwrap();
        repo_with_commit(&repo);
        let home = tmp.path().join("home");
        let list = [sandbox::gathered::Gathered {
            name: "web".into(),
            path: repo.clone(),
        }];
        let folder = sandbox::gathered::gather(&home, "box", &list).unwrap();
        let panes = [a_pane(3, "box", &folder, Some("feat/y"))];
        let user = |branch, own| gathered_user(&home, &repo, branch, &panes, own);
        assert_eq!(user("feat/y", None).as_deref(), Some("box"));
        assert_eq!(user("feat/y", Some(3)), None);
        assert_eq!(user("feat/z", None), None);
        let other = tmp.path().join("other");
        assert_eq!(gathered_user(&home, &other, "feat/y", &panes, None), None);
    }

    /// The env file, the picks and the free resources are told before Create.
    #[test]
    fn the_sheet_check_names_the_env_file_picks_and_free_resources() {
        let dir = tempfile::tempdir().unwrap();
        let volumes = VolumeRegistry::with_root("no-volumes".into());
        let ctx = |free| CheckContext {
            sandboxes_root: dir.path(),
            panes: &[],
            env: &[],
            secrets: &[],
            free,
            volumes: &volumes,
        };
        let gone = dir.path().join("gone.env");
        let r = NewAgentReq {
            env_file: Some(gone.clone()),
            picks: EntryPicks {
                picked: vec!["dddddddddddddddd".into()],
                excluded: Vec::new(),
            },
            cpus: Some(4),
            memory_mb: Some(4096),
            ..req("claude")
        };
        let c = create_check(&r, &ctx(FreeResources::default()));
        let fields: Vec<_> = c.errors.iter().map(|m| m.field).collect();
        assert_eq!(fields, [CheckField::EnvFile, CheckField::Picks]);
        // What Create would answer for the same file.
        assert_eq!(Some(c.errors[0].message.clone()), env_file_problem(&gone));
        assert!(
            c.errors[0].message.contains("gone.env"),
            "{}",
            c.errors[0].message
        );
        assert!(c.notes.is_empty());
        let tight = create_check(
            &r,
            &ctx(FreeResources {
                cpus: Some(2),
                memory_mb: Some(3 * 1024 + 512),
            }),
        );
        assert_eq!(
            tight.notes,
            [
                CheckMessage {
                    field: CheckField::Cpus,
                    message:
                        "Running sandboxes leave 2 vCPUs free — it may not start until one stops"
                            .into()
                },
                CheckMessage {
                    field: CheckField::Memory,
                    message:
                        "Running sandboxes leave 3.5 GB free — it may not start until one stops"
                            .into()
                }
            ]
        );
        let roomy = create_check(
            &r,
            &ctx(FreeResources {
                cpus: Some(4),
                memory_mb: Some(4096),
            }),
        );
        assert!(roomy.notes.is_empty());
    }
}
