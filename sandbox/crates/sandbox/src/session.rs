//! Session persistence for runtime.
//!
//! Allows users to quit the TUI and later resume where they left off.
//! A session captures the state of all agent panels (project clones,
//! branches, agent state directories) so that a new VM can be booted
//! with the same filesystem state.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use uuid::Uuid;

use crate::config::{AgentSandboxConfig, McpServerConfig};

/// Schema version for forward compatibility.
pub const SESSION_VERSION: u32 = 1;

/// Persisted session state for one project directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    /// Schema version.
    pub version: u32,
    /// When the session was first created.
    pub created_at: DateTime<Utc>,
    /// When the session was last suspended (updated on each /quit).
    pub updated_at: DateTime<Utc>,
    /// The canonical project path this session is bound to.
    pub project_path: PathBuf,
    /// SHA-256 hex digest of the sandbox.yml content at session creation time.
    /// Used to detect config changes between sessions.
    pub config_hash: String,
    /// Per-panel state.
    pub panels: Vec<SessionPanel>,
}

/// Persisted state for a single agent panel.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionPanel {
    /// Agent type key ("claude", "codex", "goose", "cursor", etc.).
    pub agent_name: String,
    /// Display name shown in the panel title (falls back to agent_name).
    pub display_name: Option<String>,
    /// Short sandbox ID (first 8 chars of UUID) — used to locate clone dir.
    pub sandbox_short_id: String,
    /// Full sandbox config needed to recreate the sandbox. Saved without the
    /// values of variables ([`Session::save_with_id`]); [`give_back`] fills them in.
    pub config: crate::config::AgentSandboxConfig,
    /// Absolute host path to the project clone directory.
    /// `None` if no project was mounted.
    pub clone_path: Option<PathBuf>,
    /// Branches created in source repos, as `(source_repo_path, branch_name)` pairs.
    pub branches: Vec<(PathBuf, String)>,
    /// The clone was made by another program, whose sandbox the panel joined.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub made_elsewhere: bool,
    /// Whether auto/headless mode was enabled.
    pub auto_mode: bool,
    /// Agent permission level.
    #[serde(default)]
    pub permissions: crate::config::Permissions,
    /// Agent type enum (serialized as string).
    #[serde(default)]
    pub agent_type: Option<crate::config::AgentType>,
    /// Model identifier.
    #[serde(default)]
    pub model: Option<String>,
    /// Task prompt for headless/auto mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Environment variable **keys** that were set for this panel.
    /// Values are NOT stored (security). On resume they are looked up again, and
    /// the ones that are not set are named.
    pub env_keys: Vec<String>,
    /// Where their values came from, so a resume does not take another value of
    /// the same name for them. A name that is missing here was derived. `None`:
    /// saved by an older nanosb.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_from: Option<HashMap<String, EnvFrom>>,
    /// Whether the panel was visible in the grid.
    pub visible: bool,
    /// Whether the user actually interacted with the agent (sent keystrokes).
    /// When false, the agent had no conversation so resume flags (--continue)
    /// should not be passed.
    #[serde(default)]
    pub had_interaction: bool,
    /// Explicit agent-native session ID selected by the user for resume.
    /// When set, CLI should prefer this ID over generic latest-continue flags.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_agent_session_id: Option<String>,
}

/// Where the value of a panel's variable came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvFrom {
    SandboxYml,
    /// `.env`, `--env-file` or `--env` of the start of nanosb.
    Startup,
    /// `/add --env-file`.
    PanelFile,
    /// `/env KEY=VALUE`.
    Typed,
    /// The environment nanosb runs in.
    Host,
}

impl std::fmt::Display for EnvFrom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::SandboxYml => "sandbox.yml",
            Self::Startup => "the startup env",
            Self::PanelFile => "/add --env-file",
            Self::Typed => "/env",
            Self::Host => "the host's environment",
        })
    }
}

/// Issues discovered when validating a saved session.
#[derive(Debug)]
pub struct SessionIssue {
    /// Panel index this issue relates to (or None for session-level).
    pub panel_idx: Option<usize>,
    /// Human-readable description of the issue.
    pub message: String,
    /// Whether the session can still be resumed despite this issue.
    pub recoverable: bool,
}

/// Session entry for listing session history.
#[derive(Debug, Clone)]
pub struct SessionListEntry {
    /// Unique session identifier.
    pub id: String,
    /// Session payload.
    pub session: Session,
    /// It is in [`crate::project::other_home`], where v0.3.0 left it: a resume goes
    /// on in a copy ([`Session::import`]).
    pub elsewhere: bool,
}

impl std::fmt::Display for SessionIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(idx) = self.panel_idx {
            write!(f, "Panel {}: {}", idx, self.message)
        } else {
            write!(f, "{}", self.message)
        }
    }
}

impl SessionPanel {
    /// The project the panel works on in its clone, as a resume takes it: what the
    /// clone's own record says, else what was saved for the panel, else the one its
    /// recorded branches are in; never the session's, which may be another. `Err`: why
    /// it can't be resumed, as it is not sure where its work belongs.
    pub fn project(&self) -> Result<PathBuf, String> {
        let saved = self.config.sandbox.project.as_ref().map(|p| p.path.clone());
        let Some(clone) = &self.clone_path else {
            return saved.ok_or("it has no project".to_string());
        };
        let there = clone.exists();
        let project = crate::project::leftover_clone_project(clone)
            .or(saved)
            .or_else(|| self.project_of_branches(clone, there))
            .ok_or("its project is not known")?;
        let real = project
            .canonicalize()
            .map_err(|e| format!("its project {}: {e}", project.display()))?;
        crate::ProjectMount::detect(&project)?;
        // They say where its work is saved. (Of a clone that is gone, only from
        // which branch the next one is made.)
        let inside = |repo: &Path| repo.canonicalize().is_ok_and(|r| r.starts_with(&real));
        if there && !self.branches.iter().all(|(repo, _)| inside(repo)) {
            let project = project.display();
            return Err(format!("its branches are not all of its project {project}"));
        }
        Ok(project)
    }

    /// Whether the panel's sandbox worked in the folder of its `project` itself, not
    /// in the clone that the session names: the TUI of v0.3.0 made the clone and did
    /// not use it. Its sandbox's saved mounts say so, in `sandbox_dir`; where that is
    /// gone, what a session of that version looks like.
    pub fn worked_in_the_folder(&self, project: &Path, sandbox_dir: &Path) -> bool {
        let Some(clone) = &self.clone_path else {
            return false;
        };
        let same = |a: &Path, b: &Path| {
            a == b
                || a.canonicalize()
                    .is_ok_and(|a| b.canonicalize().is_ok_and(|b| a == b))
        };
        if let Some(mounts) = saved_mounts(sandbox_dir) {
            let any = |dir: &Path| mounts.iter().any(|m| same(m, dir));
            return any(project) && !any(clone);
        }
        let in_clone = |m: &runtime_config::Mount| same(&m.host_path, clone);
        self.env_from.is_none()
            && self.config.sandbox.project.is_some()
            && !self.config.sandbox.mounts.iter().any(in_clone)
            && crate::project::project_of(clone).is_none()
    }

    /// The folder above the recorded repositories whose clones are where `clone`
    /// is; of a clone that is gone also the one repository there is.
    fn project_of_branches(&self, clone: &Path, there: bool) -> Option<PathBuf> {
        let dir = clone.parent()?.file_name()?;
        let whose = |p: &&Path| crate::project::clones_dir(p).file_name() == Some(dir);
        let mut above = self.branches.iter().flat_map(|(repo, _)| repo.ancestors());
        let found = above.find(whose).map(Path::to_path_buf);
        found.or_else(|| match &self.branches[..] {
            [(repo, _)] if !there => Some(repo.clone()),
            _ => None,
        })
    }
}

/// The host folders that the last start of the sandbox in `dir` shared with it.
fn saved_mounts(dir: &Path) -> Option<Vec<PathBuf>> {
    let deploy = fs::read(dir.join("deploy.json")).ok()?;
    let deploy: serde_json::Value = serde_json::from_slice(&deploy).ok()?;
    let mounts = deploy["extra_mounts_json"].as_str()?;
    let mounts: Vec<serde_json::Value> = serde_json::from_str(mounts).ok()?;
    let host = |m: &serde_json::Value| m["host_path"].as_str().map(PathBuf::from);
    Some(mounts.iter().filter_map(host).collect())
}

/// A saved session that names a clone.
pub struct NamedIn {
    file: PathBuf,
    id: String,
    /// `None`: it can't be read, or a newer nanosb wrote it.
    session: Option<Session>,
}

impl NamedIn {
    /// Every saved session that names `clone`, of whatever project.
    pub fn all(clone: &Path) -> Vec<NamedIn> {
        Self::under(&sessions_root(), clone)
    }

    /// [`NamedIn::all`] of the sessions in [`crate::project::other_home`]: they are only
    /// to be read.
    pub fn elsewhere(clone: &Path) -> Vec<NamedIn> {
        let other = crate::project::other_home();
        other.map_or(Vec::new(), |home| {
            Self::under(&home.join("sessions"), clone)
        })
    }

    fn under(sessions: &Path, clone: &Path) -> Vec<NamedIn> {
        let entries = |dir: &Path| fs::read_dir(dir).into_iter().flatten().flatten();
        let same = |p: &Path| crate::project::same_place(p, clone);
        // (The home may have been written another way.)
        let tail = |sep: char| {
            let above = clone.parent().and_then(Path::file_name);
            let parts = [above, clone.file_name()].map(|n| n.unwrap_or_default().to_string_lossy());
            let path = format!("{sep}{}{sep}{}", parts[0], parts[1]);
            serde_json::to_string(&path).unwrap_or_default()[1..].to_string()
        };
        let written = [tail('/'), tail('\\')];
        let mut found = Vec::new();
        for file in entries(sessions).flat_map(|dir| entries(&dir.path())) {
            let id = file
                .file_name()
                .to_str()
                .and_then(parse_session_id_from_filename);
            let (Some(id), Ok(text)) = (id, fs::read_to_string(file.path())) else {
                continue;
            };
            let session = serde_json::from_str::<Session>(&text).ok();
            let session = session.filter(|s| s.version <= SESSION_VERSION);
            let names = match &session {
                Some(s) => s
                    .panels
                    .iter()
                    .any(|p| p.clone_path.as_deref().is_some_and(same)),
                None => written.iter().any(|w| text.contains(w)),
            };
            if names {
                let file = file.path();
                found.push(NamedIn { file, id, session });
            }
        }
        found
    }

    /// Whether a resume may go on in `clone`: not if every panel that names it is
    /// refused ([`SessionPanel::project`]).
    pub fn resumes(&self, clone: &Path) -> bool {
        self.session.as_ref().is_none_or(|s| {
            let mut panels = s.panels.iter();
            let same = |p: &Path| crate::project::same_place(p, clone);
            panels.any(|p| p.clone_path.as_deref().is_some_and(same) && p.project().is_ok())
        })
    }

    /// The command that goes on in it, and the folder to run it in, for a message.
    pub fn resume_command(&self) -> (String, String) {
        let of = self.session.as_ref().map(|s| s.project_path.display());
        let of = of.map_or("its project's folder".to_string(), |p| p.to_string());
        (format!("nanosb --session {}", self.id), of)
    }

    /// How the user goes on in it, for a message.
    pub fn how_to_resume(&self) -> String {
        let id = &self.id;
        let of = self.session.as_ref().map(|s| s.project_path.display());
        let of = of.map_or("its project's folder".to_string(), |p| p.to_string());
        let word = nanosb_platform::shell::word_or(id, "id");
        format!("the saved session {id} goes on in it (`nanosb --session {word}` in {of})")
    }

    /// The clone is saved and removed: take the panels that name it out of the
    /// session, and the session away with the last of them.
    pub fn forget(self, clone: &Path) -> Result<(), String> {
        let Some(mut session) = self.session else {
            return Ok(());
        };
        // (The clone is gone, so its other path can only be told by its end.)
        let end = |p: &Path| {
            Some((
                p.parent()?.file_name()?.to_owned(),
                p.file_name()?.to_owned(),
            ))
        };
        let of = |p: &SessionPanel| {
            let named = p.clone_path.as_deref();
            named.is_some_and(|p| p == clone || (!p.exists() && end(p) == end(clone)))
        };
        session.panels.retain(|p| !of(p));
        let done = match (session.is_empty(), self.file.parent()) {
            (false, Some(dir)) => serde_json::to_vec_pretty(&session.without_values())
                .map_err(std::io::Error::from)
                .and_then(|text| write_private(dir, &self.file, &text)),
            _ => fs::remove_file(&self.file),
        };
        done.map_err(|e| format!("{}: {e}", self.file.display()))
    }
}

// ── Path helpers ─────────────────────────────────────────────────────

/// Where sessions are saved, one folder for each project: `sessions` in
/// `$NANOSB_HOME` (default `~/.nanosandbox`).
fn sessions_root() -> PathBuf {
    nanosb_platform::sys::nanosb_home().join("sessions")
}

/// The name of `project_path`'s folder there.
fn project_hash(project_path: &Path) -> String {
    let mut hasher = DefaultHasher::new();
    project_path.to_string_lossy().as_ref().hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Compute the session directory for a given project path.
///
/// Returns `~/.nanosandbox/sessions/<path-hash>/` where `<path-hash>` is a
/// 16-character hex hash of the canonical project path.
pub fn session_dir(project_path: &Path) -> PathBuf {
    sessions_root().join(project_hash(project_path))
}

/// The project's folder in the home that is only read
/// ([`crate::project::other_home`]): v0.3.0 saved sessions there also with a
/// `NANOSB_HOME`.
fn other_session_dir(project_path: &Path) -> Option<PathBuf> {
    let home = crate::project::other_home()?;
    Some(home.join("sessions").join(project_hash(project_path)))
}

/// In a [`session_dir`]: that the session `id` of the other home was taken over
/// ([`Session::import`]). It stays when that one is deleted here, or the original
/// would be offered again.
fn imported_marker(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{IMPORTED_PREFIX}{id}"))
}

const IMPORTED_PREFIX: &str = "imported-";

/// The clones that any saved session names, of whatever project.
pub fn named_clones() -> std::collections::HashSet<PathBuf> {
    let entries = |dir: PathBuf| fs::read_dir(dir).into_iter().flatten().flatten();
    let files = entries(sessions_root()).flat_map(|dir| entries(dir.path()));
    let clones = files.flat_map(|file| {
        let text = fs::read_to_string(file.path()).unwrap_or_default();
        let session: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        let panels = session["panels"].as_array().cloned().unwrap_or_default();
        let named = |p: &serde_json::Value| p["clone_path"].as_str().map(PathBuf::from);
        panels.iter().filter_map(named).collect::<Vec<_>>()
    });
    clones.collect()
}

const LEGACY_SESSION_FILE: &str = "session.json";

/// Path to the legacy session metadata file within a session directory.
fn legacy_session_file(dir: &Path) -> PathBuf {
    dir.join(LEGACY_SESSION_FILE)
}

/// Path to a session metadata file for a specific session id.
fn session_file_for_id(dir: &Path, session_id: &str) -> PathBuf {
    dir.join(format!("session-{}.json", session_id))
}

fn parse_session_id_from_filename(name: &str) -> Option<String> {
    if name == LEGACY_SESSION_FILE {
        return Some("legacy".to_string());
    }

    if let Some(stripped) = name.strip_prefix("session-") {
        return stripped
            .strip_suffix(".json")
            .map(std::string::ToString::to_string);
    }

    None
}

fn session_file_from_id(dir: &Path, session_id: &str) -> PathBuf {
    if session_id == "legacy" {
        legacy_session_file(dir)
    } else {
        session_file_for_id(dir, session_id)
    }
}

fn generate_session_id() -> String {
    let ts = Utc::now().format("%Y%m%d%H%M%S");
    let short_uuid = Uuid::new_v4().simple().to_string();
    format!("{}-{}", ts, &short_uuid[..8])
}

/// Compute a SHA-256 hex digest of a string (used for config hashing).
pub fn config_hash(content: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    let hash = hasher.finalize();
    hash.iter().map(|b| format!("{:02x}", b)).collect()
}

/// Format a chrono Duration as a human-readable string.
pub fn format_age(dt: &DateTime<Utc>) -> String {
    let now = Utc::now();
    let duration = now.signed_duration_since(*dt);

    if duration.num_days() > 0 {
        format!("{}d ago", duration.num_days())
    } else if duration.num_hours() > 0 {
        format!("{}h ago", duration.num_hours())
    } else if duration.num_minutes() > 0 {
        format!("{}m ago", duration.num_minutes())
    } else {
        "just now".to_string()
    }
}

/// Write `file` in `dir`, whole or not at all and for the user only, in place of
/// an earlier one.
fn write_private(dir: &Path, file: &Path, content: &[u8]) -> std::io::Result<()> {
    // Created with mode 0600 on Unix.
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    nanosb_platform::sys::restrict_to_user(tmp.path(), false)?;
    tmp.write_all(content)?;
    tmp.as_file().sync_all()?;
    tmp.persist(file).map_err(|e| e.error)?;
    Ok(())
}

// ── What is not saved ────────────────────────────────────────────────

/// The servers of `config`, those of its resolved agent too.
fn servers_of(config: &mut AgentSandboxConfig) -> Vec<&mut HashMap<String, McpServerConfig>> {
    let resolved = config.resolved_agent.as_mut();
    std::iter::once(&mut config.mcp_servers)
        .chain(resolved.map(|r| &mut r.mcp_servers))
        .collect()
}

/// Stands for a value that is not saved, as an empty one can be meant.
const NOT_SAVED: &str = "(not saved)";

/// Take the values of variables out of `config`: its `env`, registry logins,
/// and what an MCP server is given (`env`, `headers`, `url`; the names in the
/// first two stay). Returns the names in `env`.
fn take_values(config: &mut AgentSandboxConfig) -> Vec<String> {
    for server in servers_of(config).into_iter().flat_map(|s| s.values_mut()) {
        let values = server.env.values_mut().chain(server.headers.values_mut());
        values
            .filter(|v| !v.is_empty())
            .for_each(|v| *v = NOT_SAVED.into());
        server.url = None;
    }
    if let Some(docker) = config.sandbox.docker.as_mut() {
        docker.registry_auths.clear();
    }
    std::mem::take(&mut config.sandbox.env)
        .into_keys()
        .collect()
}

/// Give the `config` of a saved session back what is not saved, from `now`: the
/// same sandbox in the sandbox.yml that is loaded this time, whose values win
/// over those an older nanosb saved. Returns the MCP servers that still lack
/// something; one without its address is left out.
pub fn give_back(config: &mut AgentSandboxConfig, now: Option<&AgentSandboxConfig>) -> Vec<String> {
    let mut lacking = std::collections::BTreeSet::new();
    if let Some(now) = now {
        config.sandbox.env.extend(now.sandbox.env.clone());
        if let (Some(docker), Some(now)) = (&mut config.sandbox.docker, &now.sandbox.docker) {
            docker.registry_auths.clone_from(&now.registry_auths);
        }
    }
    let known = |name: &str| {
        let now = now?;
        let resolved = now.resolved_agent.as_ref();
        let own = now.mcp_servers.get(name);
        own.or_else(|| resolved.and_then(|r| r.mcp_servers.get(name)))
    };
    for servers in servers_of(config) {
        servers.retain(|name, server| {
            if let Some(now) = known(name) {
                server.clone_from(now);
                return true;
            }
            let no_address = server.transport.is_remote() && server.url.is_none();
            let given = server.env.len() + server.headers.len();
            server.env.retain(|_, v| v != NOT_SAVED);
            server.headers.retain(|_, v| v != NOT_SAVED);
            if no_address || server.env.len() + server.headers.len() < given {
                lacking.insert(name.clone());
            }
            !no_address
        });
    }
    lacking.into_iter().collect()
}

/// Put the MCP servers `names`, which [`give_back`] found lacking, into `config` as
/// `saved` has them: so the next session has them too.
pub fn keep_lacking(
    config: &mut AgentSandboxConfig,
    mut saved: AgentSandboxConfig,
    names: &[String],
) {
    for (servers, saved) in servers_of(config).into_iter().zip(servers_of(&mut saved)) {
        for name in names {
            if let Some(server) = saved.remove(name) {
                servers.insert(name.clone(), server);
            }
        }
    }
}

// ── Session implementation ───────────────────────────────────────────

impl Session {
    /// Load a session from disk for the given project path.
    ///
    /// Returns `None` if no session file exists or if it cannot be parsed.
    pub fn load(project_path: &Path) -> Option<Self> {
        let latest = Self::list(project_path).into_iter().next();
        latest.map(|entry| entry.session)
    }

    /// Load a specific session from disk by session id.
    ///
    /// Returns `None` if the id does not exist or if the payload is invalid.
    pub fn load_by_id(project_path: &Path, session_id: &str) -> Option<Self> {
        let mut all = Self::list(project_path).into_iter();
        let found = all.find(|entry| entry.id == session_id);
        found.map(|entry| entry.session)
    }

    /// The session `id` of the project, to go on in. One of
    /// [`crate::project::other_home`] is taken over: it and the clones it names are
    /// copied into this home, and the originals stay as they are. `Err`: it was not,
    /// and why; `in_use` says why a clone can't be copied now (a sandbox writes to
    /// it).
    pub fn import(
        project_path: &Path,
        id: &str,
        in_use: &dyn Fn(&Path) -> Option<String>,
    ) -> Result<Session, String> {
        let find = || {
            let mut all = Self::list(project_path).into_iter();
            let entry = all.find(|entry| entry.id == id);
            entry.ok_or_else(|| format!("there is no session {id}"))
        };
        let own = |entry: &SessionListEntry| {
            let theirs = |p: &SessionPanel| {
                let clone = p.clone_path.as_deref();
                clone.is_some_and(|c| crate::project::in_other_home(c).is_some())
            };
            !entry.elsewhere && !entry.session.panels.iter().any(theirs)
        };
        let entry = find()?;
        if own(&entry) {
            return Ok(entry.session);
        }
        // Until the session is saved, nothing says whose the copies are.
        let mut held = crate::project::Importing::of(project_path)
            .map_err(|e| format!("its clones can't be copied: {e}"))?;
        // (Another program may have done it meanwhile.)
        let entry = find()?;
        if own(&entry) {
            return Ok(entry.session);
        }
        let mut session = entry.session;
        let mut made = Vec::new();
        let copied = session
            .take_clones(in_use, &mut held, &mut made)
            .and_then(|()| {
                let dir = session_dir(project_path);
                session.save_in(&dir, id)?;
                if !entry.elsewhere {
                    return Ok(());
                }
                fs::write(imported_marker(&dir, id), b"").map_err(|e| {
                    let _ = fs::remove_file(session_file_from_id(&dir, id));
                    format!("Failed to write session file: {e}")
                })
            });
        match copied {
            Ok(()) => Ok(session),
            Err(why) => {
                for clone in made {
                    let _ = fs::remove_dir_all(clone);
                }
                Err(why)
            }
        }
    }

    /// Let every panel name a copy of its clone, which is `made` in this home.
    fn take_clones(
        &mut self,
        in_use: &dyn Fn(&Path) -> Option<String>,
        held: &mut crate::project::Importing,
        made: &mut Vec<PathBuf>,
    ) -> Result<(), String> {
        for panel in &mut self.panels {
            let theirs = panel.clone_path.clone().filter(|clone| {
                // (One that is gone is made again from its branch, in this home.)
                clone.exists() && crate::project::in_other_home(clone).is_some()
            });
            let Some(theirs) = theirs else {
                continue;
            };
            let free = || match in_use(&theirs) {
                Some(why) => Err(why),
                None => Ok(()),
            };
            free()?;
            let own = crate::project::import_clone(&theirs, held)?;
            made.push(own.clone());
            // Somebody may have started one meanwhile.
            free()?;
            for mount in &mut panel.config.sandbox.mounts {
                if crate::project::same_place(&mount.host_path, &theirs) {
                    mount.host_path = own.clone();
                }
            }
            panel.clone_path = Some(own);
        }
        Ok(())
    }

    /// Every session saved in `dir` (a [`session_dir`]), failing on the first
    /// entry that cannot be read or parsed. For destructive callers that must
    /// fail closed: a session file it cannot read may reference the clone it
    /// is about to delete. Unlike [`Session::list`], sessions written by a
    /// newer version are included (they parsed, so their clone paths count).
    /// A missing directory is "no sessions".
    pub fn try_list_in(dir: &Path) -> Result<Vec<Session>, String> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(format!("cannot read {}: {e}", dir.display())),
        };
        let mut sessions = Vec::new();
        for entry in entries {
            let path = entry
                .map_err(|e| format!("cannot read {}: {e}", dir.display()))?
                .path();
            let is_session = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(parse_session_id_from_filename)
                .is_some();
            if !is_session || path.is_dir() {
                continue;
            }
            let content = fs::read_to_string(&path)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            let session = serde_json::from_str::<Session>(&content)
                .map_err(|e| format!("cannot parse {}: {e}", path.display()))?;
            sessions.push(session);
        }
        Ok(sessions)
    }

    /// [`Session::try_list_in`] the project's [`session_dir`].
    pub fn try_list(project_path: &Path) -> Result<Vec<Session>, String> {
        Self::try_list_in(&session_dir(project_path))
    }

    /// List all persisted sessions for a project (latest first), and after them the
    /// ones that v0.3.0 left in [`crate::project::other_home`], without those that
    /// were taken over.
    pub fn list(project_path: &Path) -> Vec<SessionListEntry> {
        let dir = session_dir(project_path);
        let mut sessions = Self::list_in(&dir, false);
        if let Some(other) = other_session_dir(project_path) {
            let mut others = Self::list_in(&other, true);
            others.retain(|entry| {
                let known = session_file_from_id(&dir, &entry.id).exists()
                    || imported_marker(&dir, &entry.id).exists();
                // A later version saves them in the home they are of.
                let old = entry.session.panels.iter().all(|p| p.env_from.is_none());
                old && !known
            });
            sessions.extend(others);
        }
        sessions
    }

    fn list_in(dir: &Path, elsewhere: bool) -> Vec<SessionListEntry> {
        let entries = fs::read_dir(dir).into_iter().flatten();

        let mut sessions = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }

            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };

            let Some(id) = parse_session_id_from_filename(name) else {
                continue;
            };

            let Ok(content) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(session) = serde_json::from_str::<Session>(&content) else {
                continue;
            };

            if session.version > SESSION_VERSION {
                continue;
            }

            sessions.push(SessionListEntry {
                id,
                session,
                elsewhere,
            });
        }

        sessions.sort_by_key(|s| std::cmp::Reverse(s.session.updated_at));
        sessions
    }

    /// Save this session to disk.
    ///
    /// Returns the generated session ID.
    pub fn save(&self) -> Result<String, String> {
        self.save_with_id(None)
    }

    /// Save this session to disk, optionally reusing an existing session id.
    ///
    /// When `session_id` is provided, the corresponding session file is overwritten.
    /// When `None`, a new session id is generated.
    ///
    /// The file holds the names of variables, never their values, and only the
    /// user can read it.
    pub fn save_with_id(&self, session_id: Option<&str>) -> Result<String, String> {
        let known = session_id.map(str::trim).filter(|id| !id.is_empty());
        let session_id = known.map_or_else(generate_session_id, str::to_string);
        self.save_in(&session_dir(&self.project_path), &session_id)?;
        Ok(session_id)
    }

    fn save_in(&self, dir: &Path, session_id: &str) -> Result<(), String> {
        fs::create_dir_all(dir).map_err(|e| format!("Failed to create session dir: {}", e))?;
        // Older nanosb left files in it that others could read.
        let _ = nanosb_platform::sys::restrict_to_user(dir, true);

        let file = session_file_from_id(dir, session_id);
        let content = serde_json::to_string_pretty(&self.without_values())
            .map_err(|e| format!("Failed to serialize session: {}", e))?;

        write_private(dir, &file, content.as_bytes())
            .map_err(|e| format!("Failed to write session file: {}", e))
    }

    /// This session as it is saved.
    fn without_values(&self) -> Self {
        let mut saved = self.clone();
        for panel in &mut saved.panels {
            panel.env_keys.extend(take_values(&mut panel.config));
            panel.env_keys.sort();
            panel.env_keys.dedup();
        }
        saved
    }

    /// Delete the session file and optionally every session of the project. Those in
    /// [`crate::project::other_home`] stay.
    pub fn delete(project_path: &Path, remove_all: bool) -> Result<(), String> {
        let dir = session_dir(project_path);
        if !remove_all {
            // Remove the latest session metadata file only.
            let latest = Self::list_in(&dir, false).into_iter().next();
            return latest.map_or(Ok(()), |latest| {
                fs::remove_file(session_file_from_id(&dir, &latest.id))
                    .map_err(|e| format!("Failed to remove session file: {}", e))
            });
        }
        let failed = |e| format!("Failed to remove session dir: {}", e);
        let mut taken = false;
        for entry in fs::read_dir(&dir).into_iter().flatten() {
            let entry = entry.map_err(failed)?;
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with(IMPORTED_PREFIX)
            {
                taken = true;
                continue;
            }
            match entry.path().is_dir() {
                true => fs::remove_dir_all(entry.path()),
                false => fs::remove_file(entry.path()),
            }
            .map_err(failed)?;
        }
        if !taken && dir.exists() {
            fs::remove_dir(&dir).map_err(failed)?;
        }
        Ok(())
    }

    /// Validate that the saved session state is consistent and resumable.
    pub fn validate(&self) -> Vec<SessionIssue> {
        let mut issues = Vec::new();

        // Check project path exists
        if !self.project_path.exists() {
            issues.push(SessionIssue {
                panel_idx: None,
                message: format!(
                    "Project path no longer exists: {}",
                    self.project_path.display()
                ),
                recoverable: false,
            });
            return issues;
        }

        for (idx, panel) in self.panels.iter().enumerate() {
            // Check clone directory
            if let Some(ref clone_path) = panel.clone_path {
                if !clone_path.exists() {
                    // Check whether the agent's commits survive under the
                    // namespaced ref. Use git2 (no shell, no hooks/fsmonitor);
                    // the source repo may be agent-adjacent, so never spawn git.
                    let branch_exists = panel.branches.first().is_some_and(|(repo, branch)| {
                        let short = branch
                            .trim_start_matches("refs/heads/")
                            .trim_start_matches("nanosb/");
                        let refname = format!("refs/nanosb/{}", short);
                        crate::user_repo::UserRepo::of(repo, Some(clone_path))
                            .and_then(|r| r.open())
                            .ok()
                            .and_then(|r| r.find_reference(&refname).ok().map(|_| ()))
                            .is_some()
                    });

                    if branch_exists {
                        issues.push(SessionIssue {
                            panel_idx: Some(idx),
                            message: format!(
                                "Clone dir missing but branch exists — will re-clone: {}",
                                clone_path.display()
                            ),
                            recoverable: true,
                        });
                    } else {
                        issues.push(SessionIssue {
                            panel_idx: Some(idx),
                            message: format!(
                                "Clone dir and branch both missing: {}",
                                clone_path.display()
                            ),
                            recoverable: false,
                        });
                    }
                }
            }
        }

        issues
    }

    /// Remove a panel from the session by its short sandbox ID.
    /// Returns true if the panel was found and removed.
    pub fn remove_panel(&mut self, sandbox_short_id: &str) -> bool {
        let before = self.panels.len();
        self.panels
            .retain(|p| p.sandbox_short_id != sandbox_short_id);
        self.panels.len() < before
    }

    /// Check if the session has any panels left.
    pub fn is_empty(&self) -> bool {
        self.panels.is_empty()
    }

    /// Get a summary string for display (e.g., "claude + goose, last active 3h ago").
    pub fn summary(&self) -> String {
        let agents: Vec<&str> = self.panels.iter().map(|p| p.agent_name.as_str()).collect();

        let agents_str = if agents.len() <= 3 {
            agents.join(" + ")
        } else {
            format!("{} agents", agents.len())
        };

        format!(
            "{}, last active {}",
            agents_str,
            format_age(&self.updated_at)
        )
    }
}

// ── Tests ────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_s_id_is_one_word_of_the_command_that_resumes_it() {
        let how = |id: &str| {
            let (file, id) = (PathBuf::new(), id.to_string());
            NamedIn {
                file,
                id,
                session: None,
            }
            .how_to_resume()
        };
        assert!(how("a1-b2").contains("`nanosb --session a1-b2`"));
        let odd = match cfg!(windows) {
            true => r#"`nanosb --session "a b"`"#,
            false => "`nanosb --session 'a b'`",
        };
        assert!(how("a b").contains(odd), "{}", how("a b"));
    }

    fn make_test_session(project_path: &Path) -> Session {
        Session {
            version: SESSION_VERSION,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            project_path: project_path.to_path_buf(),
            config_hash: config_hash("test-config"),
            panels: vec![SessionPanel {
                agent_name: "claude".to_string(),
                display_name: None,
                sandbox_short_id: "abcd1234".to_string(),
                config: crate::config::AgentSandboxConfig {
                    sandbox: runtime_config::SandboxConfig::builder()
                        .name("test")
                        .image("test:latest")
                        .build(),
                    ..Default::default()
                },
                clone_path: Some(PathBuf::from("/tmp/nanosb-test-clone")),
                made_elsewhere: false,
                branches: vec![(PathBuf::from("/tmp/repo"), "nanosb/abcd1234".to_string())],
                auto_mode: false,
                permissions: crate::config::Permissions::Default,
                agent_type: None,
                model: None,
                prompt: None,
                env_keys: vec!["ANTHROPIC_API_KEY".to_string()],
                env_from: None,
                visible: true,
                had_interaction: false,
                selected_agent_session_id: None,
            }],
        }
    }

    /// v0.3.0 had its sessions, projects and settings in `~/.nanosandbox` also with
    /// a `NANOSB_HOME`.
    #[cfg(unix)]
    #[test]
    fn what_v0_3_0_left_in_the_users_home_is_found_with_a_nanosb_home() {
        let home = crate::project::tests::TestHome::new();
        let project = tempfile::TempDir::new().unwrap();
        let project = project.path().canonicalize().unwrap();
        let old = make_test_session(&project);
        let clone = old.panels[0].clone_path.clone().unwrap();
        let id = old.save().unwrap();
        crate::ProjectRegistry::load().register(&project);
        let legacy = session_dir(&project);
        std::fs::write(
            crate::settings::UserSettings::config_path(),
            "[gitsync]\nauto_sync = true\n",
        )
        .unwrap();

        let custom = legacy.ancestors().nth(3).unwrap().join("custom");
        std::env::set_var("NANOSB_HOME", &custom);
        assert_eq!(session_dir(&project).ancestors().nth(2).unwrap(), custom);
        assert_eq!(Session::list(&project)[0].id, id);
        assert!(Session::load_by_id(&project, &id).is_some());
        // What this home removes is asked of its own sessions only.
        assert!(Session::try_list(&project).unwrap().is_empty());
        assert!(!named_clones().contains(&clone) && NamedIn::all(&clone).is_empty());
        assert!(crate::settings::UserSettings::load().gitsync.auto_sync);
        let mut projects = crate::ProjectRegistry::load();
        assert_eq!(projects.list().len(), 1);
        // One that is forgotten does not come back.
        assert!(projects.forget(&project));
        assert!(crate::ProjectRegistry::load().list().is_empty());

        // What is saved and deleted is of the custom home.
        old.save_with_id(Some("mine")).unwrap();
        let ids = |of: &Path| -> Vec<String> {
            Session::list(of)
                .into_iter()
                .map(|entry| entry.id)
                .collect()
        };
        assert_eq!(ids(&project), ["mine", &id]);
        Session::delete(&project, true).unwrap();
        assert_eq!(ids(&project), [&*id]);
        assert_eq!(std::fs::read_dir(&legacy).unwrap().count(), 1);
        drop(home);
    }

    /// A session of the other home goes on in a copy, and that home is not touched.
    #[cfg(unix)]
    #[test]
    fn a_session_of_the_other_home_is_copied_with_its_clone() {
        let home = crate::project::tests::TestHome::new();
        let project = home.dir.path().join("app");
        std::fs::create_dir(&project).unwrap();
        let clone = crate::project::clones_dir(&project).join("abcd1234");
        std::fs::create_dir_all(clone.join("src")).unwrap();
        std::fs::write(clone.join("src/work.txt"), "work").unwrap();
        std::os::unix::fs::symlink("src/work.txt", clone.join("link")).unwrap();
        let mut old = make_test_session(&project);
        old.panels[0].clone_path = Some(clone.clone());
        let mount = crate::Mount::virtiofs(&clone, "/home/developer");
        old.panels[0].config.sandbox.mounts.push(mount);
        let id = old.save().unwrap();
        let theirs = session_file_from_id(&session_dir(&project), &id);
        let before = std::fs::read(&theirs).unwrap();

        let custom = home.dir.path().join("custom");
        std::env::set_var("NANOSB_HOME", &custom);
        let own = custom
            .join("clones")
            .join(clone.parent().unwrap().file_name().unwrap());
        // A sandbox writes to it, before or since the copy began.
        for free in [0, 1] {
            let asked = std::cell::Cell::new(0);
            let in_use = |at: &Path| {
                assert_eq!(at, clone);
                asked.set(asked.get() + 1);
                (asked.get() > free).then(|| "web runs in it".to_string())
            };
            let why = Session::import(&project, &id, &in_use).unwrap_err();
            assert_eq!(why, "web runs in it");
            let left = std::fs::read_dir(&own).map_or(0, |d| d.count());
            assert_eq!((left, session_dir(&project).exists()), (0, false));
        }

        let taken = Session::import(&project, &id, &|_| None).unwrap();
        let copy = own.join("abcd1234");
        let panel = &taken.panels[0];
        assert_eq!(panel.clone_path.as_ref(), Some(&copy));
        assert_eq!(panel.config.sandbox.mounts[0].host_path, copy);
        assert_eq!(std::fs::read(copy.join("link")).unwrap(), b"work");
        assert!(copy.join("link").is_symlink());
        let listed = Session::list(&project);
        assert_eq!((listed.len(), listed[0].elsewhere), (1, false));
        assert_eq!(listed[0].session.updated_at, old.updated_at);
        // Work in the copy, a save and a deletion stay here.
        std::fs::write(copy.join("src/work.txt"), "more").unwrap();
        taken.save_with_id(Some(&id)).unwrap();
        Session::delete(&project, true).unwrap();
        assert!(
            Session::list(&project).is_empty(),
            "it is not offered again"
        );
        assert_eq!(std::fs::read(&theirs).unwrap(), before);
        assert_eq!(std::fs::read(clone.join("src/work.txt")).unwrap(), b"work");
        let theirs = std::fs::read_dir(clone.parent().unwrap()).unwrap();
        assert_eq!(theirs.count(), 1);
    }

    /// Until a session names the copy, a gc or cleanup neither sweeps nor removes it.
    #[cfg(unix)]
    #[test]
    fn a_copy_that_is_being_made_is_left_alone() {
        use crate::project::{being_imported, clones_in, sweep_removed, Importing};
        let home = crate::project::tests::TestHome::new();
        let project = home.dir.path().join("app");
        let clone = crate::project::clones_dir(&project).join("abcd1234");
        std::fs::create_dir_all(&clone).unwrap();
        std::fs::write(clone.join("work"), "w").unwrap();
        // The home is reached through a link, and the session has the other path.
        let real = home.dir.path().join(".nanosandbox");
        let moved = home.dir.path().join("moved");
        std::fs::rename(&real, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &real).unwrap();
        let hash = clone.parent().unwrap().file_name().unwrap().to_owned();
        let by_the_other_path = moved.join("clones").join(&hash).join("abcd1234");
        std::env::set_var("NANOSB_HOME", home.dir.path().join("custom"));

        let mut held = Importing::of(&project).unwrap();
        let own = crate::project::clones_dir(&project);
        std::fs::create_dir_all(own.join(".importing-abcd1234-1")).unwrap();
        for of in [&clone, &by_the_other_path] {
            let copy = crate::project::import_clone(of, &mut held).unwrap();
            assert!(sweep_removed(&own).is_empty());
            assert!(own.join(".importing-abcd1234-1").exists());
            assert_eq!(clones_in(&own).unwrap(), std::slice::from_ref(&copy));
            assert!(being_imported(&copy).is_some());
            std::fs::remove_dir_all(copy).unwrap();
        }
        drop(held);
        // (A program that another test starts has the lock too, until it runs.)
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while being_imported(&own.join("abcd1234")).is_some() {
            assert!(std::time::Instant::now() < until, "it is still locked");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // What is left of one that was cut short goes.
        sweep_removed(&own);
        assert!(!own.join(".importing-abcd1234-1").exists());
        assert!(clone.join("work").exists());
        // A program of the other home is at it.
        for what in ["removing", "resetting", "saving"] {
            let marker = clone.with_file_name(format!(".{what}-abcd1234"));
            let _at_it = nanosb_platform::sys::lock_exclusive(&marker).unwrap();
            let mut held = Importing::of(&project).unwrap();
            let why = crate::project::import_clone(&clone, &mut held).unwrap_err();
            assert!(why.contains("Try again in a moment"), "{what}: {why}");
            assert!(clones_in(&own).unwrap().is_empty());
        }
    }

    /// The TUI of v0.3.0 mounted the project's folder, not the clone it made; one
    /// that it resumed worked in the clone.
    #[test]
    fn a_panel_of_v0_3_0_worked_in_the_projects_folder() {
        let tmp = tempfile::TempDir::new().unwrap();
        let (project, dir) = (tmp.path().join("app"), tmp.path().join("sandbox"));
        let clone = tmp.path().join("clones/0123456789abcdef/a1");
        for folder in [&project, &dir, &clone] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let mut panel = make_test_session(&project).panels.remove(0);
        panel.clone_path = Some(clone.clone());
        panel.env_from = None;
        panel.config.sandbox.mounts.clear();
        panel.config.sandbox.project = Some(crate::ProjectConfig {
            path: project.clone(),
            branch: None,
            mount_point: "/home/developer".into(),
            auto_sync: false,
        });
        let mounted = |folder: &Path| {
            let mounts = serde_json::json!([{ "tag": "nanosb-0", "host_path": folder }]);
            let deploy = serde_json::json!({ "extra_mounts_json": mounts.to_string() });
            std::fs::write(dir.join("deploy.json"), deploy.to_string()).unwrap();
        };
        mounted(&project);
        assert!(panel.worked_in_the_folder(&project, &dir));
        mounted(&clone);
        assert!(!panel.worked_in_the_folder(&project, &dir));
        // Its sandbox was removed.
        std::fs::remove_file(dir.join("deploy.json")).unwrap();
        assert!(panel.worked_in_the_folder(&project, &dir));
        let mount = crate::Mount::virtiofs(&clone, "/home/developer");
        panel.config.sandbox.mounts.push(mount);
        assert!(!panel.worked_in_the_folder(&project, &dir));
        // A session of a later version.
        panel.config.sandbox.mounts.clear();
        panel.env_from = Some(Default::default());
        assert!(!panel.worked_in_the_folder(&project, &dir));
    }

    /// The same folder by two paths is looked at once.
    #[cfg(unix)]
    #[test]
    fn a_home_by_another_path_has_its_sessions_once() {
        let _home = crate::project::tests::TestHome::new();
        let state = nanosb_platform::sys::nanosb_home();
        std::fs::create_dir_all(&state).unwrap();
        let link = state.with_file_name("link");
        std::os::unix::fs::symlink(&state, &link).unwrap();
        std::env::set_var("NANOSB_HOME", &link);
        assert_eq!(crate::project::other_home(), None);
        assert_eq!(
            crate::project::in_other_home(&state.join("clones/a/b")),
            None
        );
        // A session that names a clone by the first path keeps it.
        let clone = state.join("clones/0123456789abcdef/a1");
        std::fs::create_dir_all(&clone).unwrap();
        let mut session = make_test_session(&state);
        session.panels[0].clone_path = Some(clone);
        session.save().unwrap();
        let by_link = link.join("clones/0123456789abcdef/a1");
        assert_eq!(NamedIn::all(&by_link).len(), 1);
    }

    #[test]
    fn try_list_in_fails_closed_on_unparseable_session() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path().join("sessions");
        // Missing dir: no sessions.
        assert!(Session::try_list_in(&dir).unwrap().is_empty());
        std::fs::create_dir_all(&dir).unwrap();
        let s = make_test_session(Path::new("/tmp/p"));
        std::fs::write(
            dir.join("session-1.json"),
            serde_json::to_string(&s).unwrap(),
        )
        .unwrap();
        std::fs::write(dir.join("unrelated.txt"), "x").unwrap();
        let got = Session::try_list_in(&dir).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(
            got[0].panels[0].clone_path,
            Some(PathBuf::from("/tmp/nanosb-test-clone"))
        );
        // A corrupt session file is an error, not "skip".
        std::fs::write(dir.join("session-2.json"), "{not json").unwrap();
        let err = Session::try_list_in(&dir).unwrap_err();
        assert!(err.contains("session-2.json"), "{err}");
    }

    fn server(json: serde_json::Value) -> McpServerConfig {
        serde_json::from_value(json).unwrap()
    }

    /// A panel whose config has a value everywhere one can be.
    fn session_with_values(project: &Path) -> Session {
        let mut s = make_test_session(project);
        let config = &mut s.panels[0].config;
        config.sandbox.env = [("A".to_string(), "marker-env".to_string())].into();
        let local = serde_json::json!({"command": "c", "env": {"T": "marker-local", "EMPTY": ""}});
        let remote = serde_json::json!({
            "type": "http", "url": "https://h/marker-url", "headers": {"X": "marker-header"}
        });
        config.mcp_servers.insert("local".into(), server(local));
        config
            .mcp_servers
            .insert("plain".into(), server(serde_json::json!({"command": "p"})));
        let resolved = serde_json::json!({
            "agent_name": "a", "prompt": "", "skills": [], "mcp_servers": {"remote": remote}
        });
        config.resolved_agent = Some(serde_json::from_value(resolved).unwrap());
        config.sandbox.docker = Some(runtime_config::DockerConfig {
            registry_auths: vec![serde_json::from_value(serde_json::json!({
                "host": "r", "username": "u", "password": "marker-login"
            }))
            .unwrap()],
            ..Default::default()
        });
        s
    }

    #[test]
    fn what_is_saved_holds_names_and_no_values() {
        let s = session_with_values(Path::new("/tmp/p"));
        assert!(serde_json::to_string(&s).unwrap().contains("marker-login"));
        let saved = s.without_values();
        let text = serde_json::to_string(&saved).unwrap();
        assert!(!text.contains("marker-"), "{text}");
        assert_eq!(saved.panels[0].env_keys, ["A", "ANTHROPIC_API_KEY"]);
        let _: Session = serde_json::from_str(&text).unwrap();
    }

    #[test]
    fn what_was_not_saved_is_given_back_or_named() {
        let whole = session_with_values(Path::new("/tmp/p")).panels.remove(0);
        let saved = session_with_values(Path::new("/tmp/p")).without_values();
        let saved = &saved.panels[0].config;

        let mut config = saved.clone();
        assert!(give_back(&mut config, Some(&whole.config)).is_empty());
        let json = |c: &AgentSandboxConfig| serde_json::to_value(c).unwrap();
        assert_eq!(json(&config), json(&whole.config));

        // No sandbox.yml this time.
        let mut config = saved.clone();
        assert_eq!(give_back(&mut config, None), ["local", "remote"]);
        let env = &config.mcp_servers["local"].env;
        assert_eq!(
            env.iter().collect::<Vec<_>>(),
            [(&"EMPTY".into(), &"".into())]
        );
        assert_eq!(config.mcp_servers["plain"].command, "p");
        let mut again = config.clone();
        keep_lacking(
            &mut again,
            saved.clone(),
            &["local".into(), "remote".into()],
        );
        assert_eq!(json(&again)["mcp_servers"], json(saved)["mcp_servers"]);
        assert_eq!(
            json(&again)["resolved_agent"],
            json(saved)["resolved_agent"]
        );
        assert!(config.resolved_agent.unwrap().mcp_servers.is_empty());

        // An older nanosb saved the values.
        let mut config = whole.config.clone();
        assert!(give_back(&mut config, None).is_empty());
        assert_eq!(json(&config), json(&whole.config));
    }

    /// The file is new, the old one with its open mode is gone.
    #[test]
    fn a_session_file_is_replaced_by_one_for_the_user_only() {
        let tmp = tempfile::TempDir::new().unwrap();
        let file = tmp.path().join("session-1.json");
        std::fs::write(&file, "older and longer").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        write_private(tmp.path(), &file, b"new").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn test_session_dir_deterministic() {
        // (Others change it meanwhile.)
        let _home = crate::project::tests::TestHome::new();
        let path = Path::new("/home/user/my-project");
        let dir1 = session_dir(path);
        let dir2 = session_dir(path);
        assert_eq!(dir1, dir2);
    }

    #[test]
    fn test_session_dir_different_paths() {
        // (Others change it meanwhile.)
        let _home = crate::project::tests::TestHome::new();
        let dir1 = session_dir(Path::new("/home/user/project-a"));
        let dir2 = session_dir(Path::new("/home/user/project-b"));
        assert_ne!(dir1, dir2);
    }

    #[test]
    fn test_config_hash_deterministic() {
        let h1 = config_hash("sandbox:\n  image: claude:latest\n");
        let h2 = config_hash("sandbox:\n  image: claude:latest\n");
        assert_eq!(h1, h2);
    }

    #[test]
    fn test_config_hash_different_content() {
        let h1 = config_hash("image: claude:latest");
        let h2 = config_hash("image: goose:latest");
        assert_ne!(h1, h2);
    }

    #[test]
    fn test_session_serialize_roundtrip() {
        let session = make_test_session(Path::new("/tmp/test-project"));
        let json = serde_json::to_string_pretty(&session).unwrap();
        let restored: Session = serde_json::from_str(&json).unwrap();

        assert_eq!(restored.version, session.version);
        assert_eq!(restored.project_path, session.project_path);
        assert_eq!(restored.config_hash, session.config_hash);
        assert_eq!(restored.panels.len(), 1);
        assert_eq!(restored.panels[0].agent_name, "claude");
        assert_eq!(restored.panels[0].sandbox_short_id, "abcd1234");
    }

    #[test]
    fn test_session_save_and_load() {
        // (Others change it meanwhile.)
        let _home = crate::project::tests::TestHome::new();
        let tmp = tempfile::TempDir::new().unwrap();
        let project_path = tmp.path().join("my-project");
        std::fs::create_dir_all(&project_path).unwrap();

        let mut session = make_test_session(&project_path);
        // Manually set clone_path to None so validation doesn't complain
        session.panels[0].clone_path = None;

        session.save().unwrap();
        let loaded = Session::load(&project_path).unwrap();

        assert_eq!(loaded.version, SESSION_VERSION);
        assert_eq!(loaded.panels.len(), 1);
        assert_eq!(loaded.panels[0].agent_name, "claude");

        // Cleanup
        Session::delete(&project_path, true).unwrap();
        assert!(Session::load(&project_path).is_none());
    }

    #[test]
    fn test_list_and_load_by_id() {
        // (Others change it meanwhile.)
        let _home = crate::project::tests::TestHome::new();
        let tmp = tempfile::TempDir::new().unwrap();
        let project_path = tmp.path().join("my-project");
        std::fs::create_dir_all(&project_path).unwrap();

        let mut first = make_test_session(&project_path);
        first.panels[0].clone_path = None;
        first.updated_at = Utc::now() - chrono::Duration::minutes(5);
        first.save().unwrap();

        let mut second = make_test_session(&project_path);
        second.panels[0].clone_path = None;
        second.updated_at = Utc::now();
        second.save().unwrap();

        let listed = Session::list(&project_path);
        assert_eq!(listed.len(), 2);

        // list() returns latest first
        assert!(listed[0].session.updated_at >= listed[1].session.updated_at);

        let id = listed[0].id.clone();
        let loaded = Session::load_by_id(&project_path, &id).unwrap();
        assert_eq!(loaded.version, SESSION_VERSION);
        assert_eq!(loaded.panels.len(), 1);

        Session::delete(&project_path, true).unwrap();
    }

    #[test]
    fn test_save_with_id_overwrites_existing_session_file() {
        // (Others change it meanwhile.)
        let _home = crate::project::tests::TestHome::new();
        let tmp = tempfile::TempDir::new().unwrap();
        let project_path = tmp.path().join("my-project");
        std::fs::create_dir_all(&project_path).unwrap();

        let mut first = make_test_session(&project_path);
        first.panels[0].clone_path = None;
        let id = first.save().unwrap();

        let mut second = make_test_session(&project_path);
        second.panels[0].clone_path = None;
        second.panels[0].agent_name = "codex".to_string();
        let reused_id = second.save_with_id(Some(&id)).unwrap();

        assert_eq!(reused_id, id);
        let listed = Session::list(&project_path);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, id);

        let loaded = Session::load_by_id(&project_path, &listed[0].id).unwrap();
        assert_eq!(loaded.panels[0].agent_name, "codex");

        Session::delete(&project_path, true).unwrap();
    }

    #[test]
    fn test_remove_panel() {
        let mut session = make_test_session(Path::new("/tmp/test"));
        assert_eq!(session.panels.len(), 1);
        assert!(session.remove_panel("abcd1234"));
        assert!(session.is_empty());
        assert!(!session.remove_panel("nonexistent"));
    }

    #[test]
    fn test_summary() {
        let session = make_test_session(Path::new("/tmp/test"));
        let summary = session.summary();
        assert!(summary.contains("claude"));
        assert!(summary.contains("ago") || summary.contains("just now"));
    }

    #[test]
    fn test_format_age() {
        let now = Utc::now();
        assert_eq!(format_age(&now), "just now");

        let two_hours_ago = now - chrono::Duration::hours(2);
        assert_eq!(format_age(&two_hours_ago), "2h ago");

        let three_days_ago = now - chrono::Duration::days(3);
        assert_eq!(format_age(&three_days_ago), "3d ago");
    }

    #[test]
    fn test_delete_session() {
        // (Others change it meanwhile.)
        let _home = crate::project::tests::TestHome::new();
        let tmp = tempfile::TempDir::new().unwrap();
        let project_path = tmp.path().join("my-project");
        std::fs::create_dir_all(&project_path).unwrap();

        let mut session = make_test_session(&project_path);
        session.panels[0].clone_path = None;
        session.save().unwrap();

        let sess_dir = session_dir(&project_path);

        // Delete with remove_agent_state=true removes entire session dir
        Session::delete(&project_path, true).unwrap();
        assert!(!sess_dir.exists());
    }
}
