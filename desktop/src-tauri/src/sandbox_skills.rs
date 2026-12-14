//! A sandbox's skills: which store skills it picks, and what the app wrote
//! for them.
//!
//! **File.** `$NANOSB_HOME/desktop/sandbox-skills/<sandbox>.json`
//! ([`SandboxSkills`], version 1, written to a temp file and renamed) for
//! every sandbox created in the app. A TUI, CLI or `sandbox.yml` sandbox
//! has none. Its own file, apart from the sandbox's env file
//! ([`crate::env_vars::SandboxEnvFile`]).
//!
//! **Create.** [`prepare_create`] resolves the request's picks plus the
//! store's defaults ([`skill_store::effective`]) to their stored `SKILL.md`
//! (no network), puts them into the agent config the deploy plan uses
//! (`nanosb_host::agent::resolved_or_default` plus the skills), and
//! returns the record [`record_created`] saves once the create succeeded.
//! The create writes every generated file as before (prompt files
//! included); `written` lists only the skill files ([`skill_paths`]),
//! relative to `<sandbox>/state`: the only files a later Apply may rewrite
//! or delete.
//!
//! **Delete.** Deleting a store skill drops its id from every file's picks
//! ([`drop_skill`]); the files already in `state/` stay until the
//! sandbox's skills are applied.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use sandbox::deploy::ConfigFile;
use sandbox::SkillDef;
use serde::{Deserialize, Serialize};

use crate::entry_store::EntryPicks;
use crate::error::{ApiError, ApiErrorCode};
use crate::skill_store::{self, SkillEntry};

/// The folder under `$NANOSB_HOME/desktop` holding one file per sandbox.
pub const SANDBOX_SKILLS_DIR: &str = "sandbox-skills";

/// The file version [`save`] writes.
pub const SANDBOX_SKILLS_VERSION: u32 = 1;

/// One sandbox's skills file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SandboxSkills {
    pub version: u32,
    /// Skills it picks and defaults it excludes (store ids).
    pub picks: EntryPicks,
    /// The skill files the app wrote, relative to `<sandbox>/state`
    /// (`.claude/skills/tdd/SKILL.md`).
    pub written: Vec<String>,
    /// The `content_hash` of each skill when it was written (id → hash).
    pub applied_hashes: BTreeMap<String, String>,
    /// Files were applied while it ran and it has not restarted since.
    pub restart_pending: bool,
    /// When the files were last written (epoch ms).
    pub applied_ms: u64,
}

impl Default for SandboxSkills {
    fn default() -> Self {
        Self {
            version: SANDBOX_SKILLS_VERSION,
            picks: EntryPicks::default(),
            written: Vec::new(),
            applied_hashes: BTreeMap::new(),
            restart_pending: false,
            applied_ms: 0,
        }
    }
}

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

/// Serializes read-modify-write of the files (create, delete, Apply).
static LOCK: Mutex<()> = Mutex::new(());

fn guard() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

/// `$NANOSB_HOME/desktop/sandbox-skills`.
pub fn dir(home: &Path) -> PathBuf {
    crate::persist::desktop_dir(home).join(SANDBOX_SKILLS_DIR)
}

/// `<dir>/<sandbox>.json`; a name that is not a plain file name is refused.
pub fn path(home: &Path, sandbox: &str) -> Result<PathBuf, ApiError> {
    let plain = !sandbox.is_empty()
        && sandbox != "."
        && sandbox != ".."
        && !sandbox.starts_with('.')
        && !sandbox.contains(['/', '\\', '\0', ':']);
    if !plain {
        return Err(conflict(format!("'{sandbox}' is not a sandbox name")));
    }
    Ok(dir(home).join(format!("{sandbox}.json")))
}

/// `sandbox`'s file (`None`: it has none). A file that can't be read or
/// parsed is an error.
pub fn load(home: &Path, sandbox: &str) -> Result<Option<SandboxSkills>, ApiError> {
    let file = path(home, sandbox)?;
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(conflict(format!("could not read {}: {e}", file.display()))),
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| conflict(format!("{} can't be read: {e}", file.display())))
}

/// Write `sandbox`'s file (temp file + rename) as version 1.
pub fn save(home: &Path, sandbox: &str, skills: &SandboxSkills) -> Result<(), ApiError> {
    let file = path(home, sandbox)?;
    let mut skills = skills.clone();
    skills.version = SANDBOX_SKILLS_VERSION;
    let text = serde_json::to_string_pretty(&skills)
        .map_err(|e| ApiError::internal(format!("could not encode {sandbox}'s skills: {e}")))?;
    write_atomic(&file, text.as_bytes())
        .map_err(|e| ApiError::internal(format!("could not save {}: {e}", file.display())))
}

fn write_atomic(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let parent = file.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let tmp = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, file)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Delete `sandbox`'s file (the sandbox is gone); none is fine.
pub fn forget(home: &Path, sandbox: &str) -> Result<(), ApiError> {
    let file = path(home, sandbox)?;
    let _g = guard();
    match std::fs::remove_file(&file) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(ApiError::internal(format!(
            "could not delete {}: {e}",
            file.display()
        ))),
    }
}

/// The sandboxes with a file, by name.
pub fn sandboxes(home: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir(home)) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            path.extension()
                .filter(|e| *e == "json")
                .and(path.file_stem())
                .and_then(|s| s.to_str())
                .filter(|s| !s.starts_with('.'))
                .map(str::to_string)
        })
        .collect();
    out.sort();
    out
}

/// Whether `relative_path` (a generator path, `claude/skills/tdd/SKILL.md`)
/// is a skill-bearing file.
fn is_skill_path(relative_path: &str) -> bool {
    let parts: Vec<&str> = relative_path.split('/').collect();
    match parts.as_slice() {
        [_, "skills", name, "SKILL.md"] => !name.is_empty(),
        ["cursor", "rules", file] => file
            .strip_prefix("nanosb-")
            .and_then(|f| f.strip_suffix(".mdc"))
            .is_some_and(|n| !n.is_empty()),
        ["goose", ".goosehints"] | ["aider", "CONVENTIONS.md"] => true,
        _ => false,
    }
}

/// The skill-bearing files of a [`sandbox::deploy::SkillsGenerator`]
/// output: `<agent>/skills/<name>/SKILL.md`, `cursor/rules/nanosb-<name>.mdc`
/// and the whole files `goose/.goosehints` and `aider/CONVENTIONS.md`.
/// Prompt files (`CLAUDE.md`, `AGENTS.md`, `GEMINI.md`, `CRUSH.md`,
/// `nanosandbox-agent.mdc`) and anything else are dropped.
pub fn skill_paths(files: &[ConfigFile]) -> Vec<ConfigFile> {
    files
        .iter()
        .filter(|f| is_skill_path(&f.relative_path))
        .cloned()
        .collect()
}

/// Where each of `files` lands, relative to `<sandbox>/state`
/// (`sandbox::deploy::merged_config_path`), sorted.
fn state_paths(files: &[ConfigFile]) -> Vec<String> {
    let mut out: Vec<String> = files
        .iter()
        .filter_map(|f| sandbox::deploy::merged_config_path(&f.relative_path))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The skills a sandbox with `picks` uses ([`skill_store::effective`]),
/// read from the store (no network), each under its store name. A skill
/// that can't be read is refused (`Conflict`) with its name.
fn resolve<'a>(
    home: &Path,
    entries: &'a [SkillEntry],
    picks: &EntryPicks,
) -> Result<Vec<(&'a SkillEntry, SkillDef)>, ApiError> {
    skill_store::effective(entries, picks)
        .into_iter()
        .map(|entry| {
            let mut def = skill_store::content(home, &entry.id).map_err(|e| {
                conflict(format!(
                    "Skill {} can't be read, so the sandbox can't get it: {}. Edit or delete it on the Skills page.",
                    entry.name, e.message
                ))
            })?;
            def.name = entry.name.clone();
            Ok((entry, def))
        })
        .collect()
}

/// Resolve `picks` (plus the store's defaults it does not exclude) for
/// `config`'s create: their stored content goes into the agent config the
/// deploy plan uses (`nanosb_host::agent::resolved_or_default` plus the
/// skills; left unset when there are none, as before). Returns the record
/// [`record_created`] saves once the create succeeded: the picks, the
/// skill files the plan writes (relative to `state/`) and each skill's
/// hash. An agent with no skill files (the oh-my agents) gets none
/// written, and its create goes on.
pub fn prepare_create(
    home: &Path,
    entries: &[SkillEntry],
    picks: &EntryPicks,
    config: &mut sandbox::AgentSandboxConfig,
) -> Result<SandboxSkills, ApiError> {
    let resolved = resolve(home, entries, picks)?;
    let applied_hashes: BTreeMap<String, String> = resolved
        .iter()
        .map(|(e, _)| (e.id.clone(), e.content_hash.clone()))
        .collect();
    let skills: Vec<SkillDef> = resolved.into_iter().map(|(_, def)| def).collect();
    if !skills.is_empty() {
        let mut agent = nanosb_host::agent::resolved_or_default(config);
        agent.skills = skills;
        config.resolved_agent = Some(agent);
    }
    // The files the deploy plan generates for this agent (its default
    // agent type, as the plan's).
    let agent = nanosb_host::agent::resolved_or_default(config);
    let agent_type = config.agent_type.unwrap_or(sandbox::AgentType::Claude);
    let files = sandbox::deploy::SkillsGenerator::generate_all(
        &agent.skills,
        &agent_type,
        &agent.agent_name,
        &agent.prompt,
    );
    let written = if agent.skills.is_empty() {
        Vec::new()
    } else {
        state_paths(&skill_paths(&files))
    };
    Ok(SandboxSkills {
        picks: picks.clone(),
        written,
        applied_hashes,
        ..SandboxSkills::default()
    })
}

/// Save `record` ([`prepare_create`]) for the created `sandbox`, applied
/// at `now_ms`.
pub fn record_created(
    home: &Path,
    sandbox: &str,
    record: SandboxSkills,
    now_ms: u64,
) -> Result<(), ApiError> {
    let _g = guard();
    save(
        home,
        sandbox,
        &SandboxSkills {
            applied_ms: now_ms,
            restart_pending: false,
            ..record
        },
    )
}

/// Remove skill `id` (deleted from the store) from every sandbox's picks
/// and excludes; returns the names of the sandboxes whose file changed.
/// Their files in `state/` are left for Apply.
pub fn drop_skill(home: &Path, id: &str) -> Result<Vec<String>, ApiError> {
    let _g = guard();
    let mut updated = Vec::new();
    for name in sandboxes(home) {
        let Some(mut file) = load(home, &name)? else {
            continue;
        };
        let before = file.picks.clone();
        file.picks.picked.retain(|p| p != id);
        file.picks.excluded.retain(|p| p != id);
        if file.picks != before {
            save(home, &name, &file)?;
            updated.push(name);
        }
    }
    Ok(updated)
}

/// The sandboxes whose skills include `id`: picked, or a default
/// (`entries`) they do not exclude. A file that can't be read is skipped.
pub fn usage(home: &Path, entries: &[SkillEntry], id: &str) -> Vec<String> {
    sandboxes(home)
        .into_iter()
        .filter(|name| {
            load(home, name).ok().flatten().is_some_and(|f| {
                skill_store::effective(entries, &f.picks)
                    .iter()
                    .any(|e| e.id == id)
            })
        })
        .collect()
}

#[cfg(test)]
#[path = "sandbox_skills_tests.rs"]
mod tests;
