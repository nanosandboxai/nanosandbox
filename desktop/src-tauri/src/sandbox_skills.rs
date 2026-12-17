//! A sandbox's skills: which store skills it picks, and what the app wrote
//! for them.
//!
//! **File.** `$NANOSB_HOME/desktop/sandbox-skills/<sandbox>.json`
//! ([`SandboxSkills`], version 1, written to a temp file and renamed) for
//! every sandbox created or imported (Import sandbox.yml,
//! [`prepare_import`]) in the app. A TUI or CLI sandbox (`nanosb apply`
//! included) has none. Its own file, apart from the sandbox's env file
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
//! ([`drop_skill`]; a file that can't be read is skipped and named); the
//! files already in `state/` stay until the sandbox's skills are applied.
//!
//! **Apply.** [`apply`] writes a sandbox's skills into its `state/` folder
//! while it runs or is stopped: the skill files [`SkillsGenerator`] makes
//! for its agent (the record's `agent_type`, else [`Target`]: the saved
//! request's agent and prompt, else its `nanosb.agent` label; refused when
//! none is known), each
//! through `merged_config_path`, temp file + rename; then every path of
//! the previous `written` that is no longer produced is deleted. Nothing
//! that `written` does not list is ever deleted; Goose's `.goosehints` and
//! Aider's `CONVENTIONS.md` are always rewritten (without skills too),
//! never deleted. Every path must stay inside `state/` (no `..`, no link
//! among its folders). On an error it stops and names the path; the file
//! then keeps the old record plus what was already written, so nothing the
//! app wrote is left unlisted. Applied to a running sandbox it is
//! `restart_pending` until a start or restart asked for after it
//! ([`mark_started`]). A recreate removes the previous record's files it
//! no longer produces the same way ([`finish_recreate`]).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use sandbox::deploy::{ConfigFile, SkillsGenerator};
use sandbox::{AgentType, SkillDef};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::entry_store::EntryPicks;
use crate::error::{ApiError, ApiErrorCode};
use crate::new_agent::NewAgentReq;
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
    /// The agent name the skill files are generated with (an imported
    /// sandbox's resolved agent; `None`: the deploy plan's `default`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    /// The agent prompt they are generated with (an imported sandbox's
    /// `prompt`; `None`: the saved request's): part of Goose's and Aider's
    /// whole file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// The agent type the deploy plan made its files for
    /// (`config.agent_type`, else Claude), saved at create, import and
    /// recreate: Apply and the panel use it over the caller's guess
    /// ([`Target`]). `None`: a record from before it was saved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<AgentType>,
    /// Skill files the sandbox had that no store skill made (from its
    /// sandbox.yml, the TUI or the CLI): shown with a `sandbox.yml` chip,
    /// never written or removed by the app ([`adopt`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub yml: Vec<String>,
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
            agent_name: None,
            prompt: None,
            agent_type: None,
            yml: Vec::new(),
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

/// [`load`] for a recreate or an Apply: a damaged file is refused with the
/// way out (its agent, prompt and listed files can't be known).
pub fn load_for_recreate(home: &Path, sandbox: &str) -> Result<Option<SandboxSkills>, ApiError> {
    load(home, sandbox).map_err(|e| {
        conflict(format!(
            "{}. Delete it, then pick the sandbox's skills again and Apply them (an imported sandbox: import its sandbox.yml again).",
            e.message
        ))
    })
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

/// Write `file` through a new temp file beside it and a rename. The temp
/// file has a random name and is opened with `O_CREAT|O_EXCL|O_NOFOLLOW`:
/// an entry already there (a link planted in a folder the guest can
/// write) is never opened, let alone followed. A `file` that is a link is
/// refused, not replaced.
pub(crate) fn write_atomic(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_atomic_mode(file, bytes, 0o644)
}

/// [`write_atomic`] with the new file's `mode` (0600 for a file that holds
/// secret values).
pub(crate) fn write_atomic_mode(file: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let parent = file.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    refuse_link(file)?;
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let mut tries = 0;
    let (tmp, mut f) = loop {
        let suffix = crate::entry_store::random_id(&|_| false)
            .map_err(|e| std::io::Error::other(e.message))?;
        let tmp = parent.join(format!(".{name}.{suffix}.tmp"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)
        {
            Ok(f) => break (tmp, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 8 => tries += 1,
            Err(e) => return Err(e),
        }
    };
    let result = (|| {
        f.write_all(bytes)?;
        f.sync_all()?;
        refuse_link(file)?;
        std::fs::rename(&tmp, file)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// An error when `file` is a link.
fn refuse_link(file: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(file) {
        Ok(m) if m.file_type().is_symlink() => Err(std::io::Error::other(format!(
            "{} is a link; it is not written through",
            file.display()
        ))),
        _ => Ok(()),
    }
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

/// Save `picks` as `sandbox`'s choice without writing any file into its
/// `state/` (the panel's error dialog, before a Recreate: the recreate then
/// creates it with them). Its `written`, `applied_hashes` and `applied_ms`
/// stay, so the view counts the change as pending until it is applied or
/// the sandbox is recreated. A sandbox with no record gets one with just
/// the picks; a damaged record is refused (as [`load`]). `agent_type`,
/// when given (an import that started it), is saved too.
pub fn save_picks(
    home: &Path,
    sandbox: &str,
    picks: &EntryPicks,
    agent_type: Option<AgentType>,
) -> Result<(), ApiError> {
    let _g = guard();
    let mut file = load(home, sandbox)?.unwrap_or_default();
    file.picks = picks.clone();
    if agent_type.is_some() {
        file.agent_type = agent_type;
    }
    save(home, sandbox, &file)
}

/// The New sandbox sheet's check before Create (`agent_check`): the
/// message [`prepare_create`] would refuse with when a skill the sandbox
/// would get (picked, or a default it does not exclude) can't be read,
/// else `None`.
pub fn check_picks(home: &Path, entries: &[SkillEntry], picks: &EntryPicks) -> Option<String> {
    resolve(home, entries, picks).err().map(|e| e.message)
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
    // Goose's and Aider's whole file is listed without skills too: Apply
    // rewrites it.
    let written = state_paths(&skill_paths(&plan_skill_files(config)));
    Ok(SandboxSkills {
        picks: picks.clone(),
        written,
        applied_hashes,
        agent_type: Some(plan_agent_type(config)),
        ..SandboxSkills::default()
    })
}

/// [`prepare_create`] for the app's recreate of a sandbox with the record
/// `saved`: its picks with the store's current content, generated with the
/// agent name and prompt the record keeps (an imported sandbox's; a
/// sandbox created in the app has none and is unchanged), which the new
/// record keeps too, so a later Apply makes the same whole file. The
/// request's own prompt, when it has one, is what the deploy plan uses, so
/// the record then names that one. A read-only imported sandbox has no
/// record, so it is never given one here.
pub fn prepare_recreate(
    home: &Path,
    entries: &[SkillEntry],
    saved: &SandboxSkills,
    config: &mut sandbox::AgentSandboxConfig,
) -> Result<SandboxSkills, ApiError> {
    let mut prompt = saved.prompt.clone();
    if saved.agent_name.is_some() || saved.prompt.is_some() {
        let mut agent = nanosb_host::agent::resolved_or_default(config);
        if let Some(name) = &saved.agent_name {
            agent.agent_name = name.clone();
        }
        if let Some(p) = &saved.prompt {
            agent.prompt = p.clone();
        }
        if let Some(own) = config.prompt.clone().filter(|p| !p.is_empty()) {
            prompt = Some(own);
        }
        config.resolved_agent = Some(agent);
    }
    let record = prepare_create(home, entries, &saved.picks, config)?;
    Ok(SandboxSkills {
        agent_name: saved.agent_name.clone(),
        prompt,
        ..record
    })
}

/// [`prepare_create`] for an Import sandbox.yml entry (`picks`: the store
/// skills its `skills:` names map to; the store's other defaults
/// excluded): the store skills join the agent config the registry resolved
/// (a registry agent's own skills stay; a store skill of the same name
/// replaces one). `written` lists only the store skills' files (and
/// Goose's or Aider's whole file), the files a later Apply may rewrite or
/// delete: a registry agent's own skill files are never the app's to
/// remove. The record keeps the agent name and prompt the files are made
/// with, so Apply makes the same whole file.
///
/// `Ok(None)`: the app can't manage this sandbox's skills — a Goose or
/// Aider registry agent with skills of its own, which live in the same
/// whole file as the store's and which Apply can't rebuild. Its skills are
/// still written now; the sandbox gets no record (read-only in the app).
pub fn prepare_import(
    home: &Path,
    entries: &[SkillEntry],
    picks: &EntryPicks,
    config: &mut sandbox::AgentSandboxConfig,
) -> Result<Option<SandboxSkills>, ApiError> {
    let resolved = resolve(home, entries, picks)?;
    let applied_hashes: BTreeMap<String, String> = resolved
        .iter()
        .map(|(e, _)| (e.id.clone(), e.content_hash.clone()))
        .collect();
    let skills: Vec<SkillDef> = resolved.into_iter().map(|(_, def)| def).collect();
    let mut agent = nanosb_host::agent::resolved_or_default(config);
    agent
        .skills
        .retain(|s| !skills.iter().any(|k| k.name == s.name));
    let own_skills = !agent.skills.is_empty();
    if !skills.is_empty() {
        agent.skills.extend(skills.iter().cloned());
        config.resolved_agent = Some(agent.clone());
    }
    // The prompt the deploy plan uses: the entry's own, else the agent's.
    let prompt = config
        .prompt
        .clone()
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| agent.prompt.clone());
    let agent_type = plan_agent_type(config);
    let generated = |list: &[SkillDef]| {
        state_paths(&skill_paths(&SkillsGenerator::generate_all(
            list,
            &agent_type,
            &agent.agent_name,
            &prompt,
        )))
    };
    if own_skills && generated(&[probe_skill()]).iter().any(|p| is_whole_file(p)) {
        return Ok(None);
    }
    Ok(Some(SandboxSkills {
        picks: picks.clone(),
        written: generated(&skills),
        applied_hashes,
        agent_name: Some(agent.agent_name.clone()),
        prompt: Some(prompt),
        agent_type: Some(agent_type),
        ..SandboxSkills::default()
    }))
}

/// Save the record of an imported `sandbox` whose create or recreate
/// failed after it may have written `record`'s files: `written` is the
/// previous record's plus `record`'s (nothing the app may have written is
/// left unlisted), and `applied_hashes` keeps only the skills whose hash
/// is the same in both (the others show as not applied).
pub fn record_failed(
    home: &Path,
    sandbox: &str,
    record: SandboxSkills,
    now_ms: u64,
) -> Result<(), ApiError> {
    let _g = guard();
    let old = load(home, sandbox).ok().flatten().unwrap_or_default();
    let applied_hashes = record
        .applied_hashes
        .iter()
        .filter(|(id, h)| old.applied_hashes.get(*id) == Some(*h))
        .map(|(id, h)| (id.clone(), h.clone()))
        .collect();
    save(
        home,
        sandbox,
        &SandboxSkills {
            written: union(&old.written, &record.written),
            applied_hashes,
            applied_ms: now_ms,
            restart_pending: false,
            ..record
        },
    )
}

/// The agent type the deploy plan generates `config`'s files for (its
/// default: Claude).
fn plan_agent_type(config: &sandbox::AgentSandboxConfig) -> AgentType {
    config.agent_type.unwrap_or(AgentType::Claude)
}

/// The skill files the deploy plan generates for `config` (its default
/// agent type, as the plan's).
fn plan_skill_files(config: &sandbox::AgentSandboxConfig) -> Vec<ConfigFile> {
    let agent = nanosb_host::agent::resolved_or_default(config);
    let agent_type = plan_agent_type(config);
    skill_paths(&SkillsGenerator::generate_all(
        &agent.skills,
        &agent_type,
        &agent.agent_name,
        &agent.prompt,
    ))
}

/// Before a recreate of the sandbox at `sandbox_dir` (its `state/` kept)
/// writes the skill files of `config` ([`prepare_create`] ran on it): the
/// create writes them following links, so each must stay inside `state/`
/// with no link on the way or at the file, and must not be a file the
/// app did not write (`previous`, the old record's `written`) unless it
/// has the same bytes. Run it again once the old sandbox stopped (its
/// guest can't change `state/` then).
pub fn check_recreate(
    sandbox_dir: &Path,
    previous: &[String],
    config: &sandbox::AgentSandboxConfig,
) -> Result<(), ApiError> {
    let state = sandbox_dir.join("state");
    for f in plan_skill_files(config) {
        let Some(rel) = sandbox::deploy::merged_config_path(&f.relative_path) else {
            continue;
        };
        check_target(&inside(&state, &rel)?, &rel, &f.content, previous)?;
    }
    Ok(())
}

/// [`check_recreate`] for an Import sandbox.yml entry recreated with
/// `record` ([`prepare_import`]; `previous`: the old record's `written`):
/// the store skills' files must not land on a file the app did not write;
/// the registry agent's own skill files are the sandbox.yml's to write, so
/// they are checked for links only. The import stops and recreates in one
/// step, so this runs once, before it.
pub fn check_import_recreate(
    sandbox_dir: &Path,
    previous: &[String],
    record: &SandboxSkills,
    config: &sandbox::AgentSandboxConfig,
) -> Result<(), ApiError> {
    let own: Vec<String> = state_paths(&plan_skill_files(config))
        .into_iter()
        .filter(|p| !record.written.contains(p))
        .collect();
    check_recreate(sandbox_dir, &union(previous, &own), config)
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

/// What [`drop_skill`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Dropped {
    /// The sandboxes whose file changed.
    pub updated: Vec<String>,
    /// The sandboxes whose file can't be read or saved (left as they are;
    /// an id the store no longer has is ignored there anyway).
    pub unreadable: Vec<String>,
}

/// Remove skill `id` (deleted from the store) from every sandbox's picks
/// and excludes. A file that can't be read or saved is skipped and named;
/// the others are still updated. Their files in `state/` are left for
/// Apply.
pub fn drop_skill(home: &Path, id: &str) -> Result<Dropped, ApiError> {
    let _g = guard();
    let mut out = Dropped::default();
    for name in sandboxes(home) {
        let mut file = match load(home, &name) {
            Ok(Some(f)) => f,
            Ok(None) => continue,
            Err(_) => {
                out.unreadable.push(name);
                continue;
            }
        };
        let before = file.picks.clone();
        file.picks.picked.retain(|p| p != id);
        file.picks.excluded.retain(|p| p != id);
        if file.picks != before {
            match save(home, &name, &file) {
                Ok(()) => out.updated.push(name),
                Err(_) => out.unreadable.push(name),
            }
        }
    }
    Ok(out)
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

// ── Apply ─────────────────────────────────────────────────────────────────

/// The agent name the desktop's deploy plan uses (`config.agent` unset:
/// `nanosb_host::agent::resolved_or_default`).
const PLAN_AGENT_NAME: &str = "default";

/// The agent a sandbox's skill files are generated for, as its create did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub agent_type: AgentType,
    /// The agent prompt (a headless request's prompt, else empty): part of
    /// Goose's and Aider's whole file.
    pub prompt: String,
}

impl Target {
    /// From the sandbox's saved request, else its `nanosb.agent` label
    /// ([`agent_label`], or its pane's). `None` when neither names a known
    /// agent (a custom image, a registry agent's own name): never guessed,
    /// as files made for the wrong agent would replace its real ones. A
    /// record's `agent_type` wins over it ([`target_for`]).
    pub fn of(req: Option<&NewAgentReq>, agent_label: Option<&str>) -> Option<Self> {
        let agent = req.map(|r| r.agent.as_str()).or(agent_label)?;
        Some(Self {
            agent_type: agent.parse::<AgentType>().ok()?,
            prompt: req
                .and_then(|r| r.headless_prompt.clone())
                .unwrap_or_default(),
        })
    }

    /// The skill-bearing files for `skills`: (path relative to `state/`,
    /// content), sorted by path.
    fn files(&self, skills: &[SkillDef]) -> Vec<(String, Vec<u8>)> {
        self.files_as(skills, PLAN_AGENT_NAME, &self.prompt)
    }

    /// [`Self::files`] made with `agent_name` and `prompt` (an imported
    /// sandbox's record).
    fn files_as(
        &self,
        skills: &[SkillDef],
        agent_name: &str,
        prompt: &str,
    ) -> Vec<(String, Vec<u8>)> {
        let all = SkillsGenerator::generate_all(skills, &self.agent_type, agent_name, prompt);
        let mut out: Vec<(String, Vec<u8>)> = skill_paths(&all)
            .into_iter()
            .filter_map(|f| {
                sandbox::deploy::merged_config_path(&f.relative_path).map(|p| (p, f.content))
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out.dedup_by(|a, b| a.0 == b.0);
        out
    }

    /// Whether the agent gets skill files at all (the oh-my agents don't).
    pub fn supported(&self) -> bool {
        !self.files(&[probe_skill()]).is_empty()
    }
}

/// The `nanosb.agent` label of the sandbox at `sandbox_dir`, from its
/// saved `config.json` (written at every create, by the app, the TUI or
/// the CLI); `None` when it has none or the file can't be read.
pub fn agent_label(sandbox_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(sandbox_dir.join("config.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value
        .get("labels")?
        .get(crate::dto::label_keys::AGENT)?
        .as_str()
        .filter(|a| !a.is_empty())
        .map(str::to_string)
}

/// The agent a sandbox's skill files are made for: its record's
/// `agent_type`, else `fallback` (the caller's: [`Target::of`]); its
/// prompt is the fallback's. `None`: it can't be told.
pub(crate) fn target_for(
    record: Option<&SandboxSkills>,
    fallback: Option<&Target>,
) -> Option<Target> {
    match record.and_then(|r| r.agent_type) {
        Some(agent_type) => Some(Target {
            agent_type,
            prompt: fallback.map(|t| t.prompt.clone()).unwrap_or_default(),
        }),
        None => fallback.cloned(),
    }
}

fn probe_skill() -> SkillDef {
    SkillDef {
        name: PROBE.into(),
        description: String::new(),
        content: String::new(),
        version: String::new(),
        tags: Vec::new(),
        when_to_use: String::new(),
        allowed_tools: Vec::new(),
        user_invocable: None,
        paths: Vec::new(),
    }
}

const PROBE: &str = "x";

/// What [`apply`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ApplyResult {
    /// Files written (each rewritten, changed or not).
    pub written: u32,
    /// Files deleted (written before, no longer produced).
    pub removed: u32,
    /// The sandbox runs: its agent loads them after a restart.
    pub running: bool,
}

/// A sandbox's skills for its side panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SandboxSkillsView {
    pub sandbox: String,
    /// Its skills can be changed: created or imported in the app, or any
    /// other sandbox the app can adopt ([`adopt`]). Goose and Aider
    /// sandboxes the app did not create stay read-only.
    pub managed: bool,
    /// Its agent gets skill files (`false` for the oh-my agents).
    pub supported: bool,
    /// The store skills it uses now (defaults not excluded + picked).
    pub effective: Vec<SkillEntry>,
    pub picks: EntryPicks,
    /// Skills whose pick or content differs from what was applied.
    pub pending_changes: u32,
    /// Their ids, sorted (`pending_changes` of them): the panel counts
    /// each skill once with its own staged ticks.
    pub pending_ids: Vec<String>,
    /// Applied while it ran; not restarted since.
    pub restart_pending: bool,
    /// Skill files it has that no store skill made (its sandbox.yml's, the
    /// TUI's or the CLI's; names only): shown with a `sandbox.yml` chip.
    /// Read-only sandboxes list all their skill files here.
    pub readonly_files: Vec<String>,
    /// The app can recreate it (it has a saved request: created in the
    /// app). An imported sandbox can't: its failed Apply offers no
    /// Recreate, only importing its sandbox.yml again.
    pub can_recreate: bool,
}

/// Whether `rel` is a whole file Apply rewrites but never deletes.
fn is_whole_file(rel: &str) -> bool {
    rel == ".config_goose/.goosehints" || rel == ".aider/CONVENTIONS.md"
}

/// `rel` under `state`, refused (`Conflict`, naming it) unless it is a
/// plain relative path (no `..`, `.`, root) and no folder on the way
/// (`state` included) is a link: the guest can write `state/`, and a link
/// there must not lead the app's writes or deletes out of it.
pub(crate) fn inside(state: &Path, rel: &str) -> Result<PathBuf, ApiError> {
    use std::path::Component;
    let refused = |why: &str| {
        conflict(format!(
            "{rel} {why}, so the sandbox's files were not changed. Recreate the sandbox to start from clean files."
        ))
    };
    let p = Path::new(rel);
    if rel.is_empty() || !p.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(refused("is not a path inside the sandbox's state folder"));
    }
    let mut cur = state.to_path_buf();
    let folders: Vec<_> = p
        .parent()
        .map(|d| d.components().collect())
        .unwrap_or_default();
    for (i, c) in std::iter::once(None)
        .chain(folders.into_iter().map(Some))
        .enumerate()
    {
        if let Some(c) = c {
            cur.push(c);
        }
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => {
                let shown = if i == 0 {
                    "state".to_string()
                } else {
                    cur.strip_prefix(state)
                        .unwrap_or(&cur)
                        .display()
                        .to_string()
                };
                return Err(conflict(format!(
                    "{shown} in the sandbox's state folder is a link, so {rel} was not written or deleted. Recreate the sandbox to start from clean files."
                )));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => return Err(conflict(format!("could not check {rel}: {e}"))),
        }
    }
    Ok(state.join(p))
}

/// Write `rel` under `state`: its folders are created, then the path is
/// checked again ([`inside`]: a folder swapped for a link meanwhile is
/// refused) right before [`write_atomic`].
fn write_file(state: &Path, rel: &str, bytes: &[u8]) -> Result<(), ApiError> {
    let file = inside(state, rel)?;
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| conflict(format!("could not write {rel}: {e}")))?;
    }
    let file = inside(state, rel)?;
    write_atomic(&file, bytes).map_err(|e| conflict(format!("could not write {rel}: {e}")))
}

/// The store skill a skill path is for (`.claude/skills/<name>/SKILL.md`,
/// `.cursor/rules/nanosb-<name>.mdc`), else the path.
fn skill_of(rel: &str) -> &str {
    let parts: Vec<&str> = rel.split('/').collect();
    match parts.as_slice() {
        [.., "skills", name, "SKILL.md"] => name,
        [.., file] => file
            .strip_prefix("nanosb-")
            .and_then(|f| f.strip_suffix(".mdc"))
            .unwrap_or(rel),
        [] => rel,
    }
}

/// Before anything is written: `rel` (at `file`, generated as `bytes`)
/// may be written. A link is refused. A file the app did not write
/// (`written` does not list it) is refused unless it already has exactly
/// `bytes` (then it is taken back); Goose's and Aider's whole files are
/// the app's (the deploy plan made them).
fn check_target(file: &Path, rel: &str, bytes: &[u8], written: &[String]) -> Result<(), ApiError> {
    match std::fs::symlink_metadata(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(conflict(format!("could not check {rel}: {e}"))),
        Ok(m) if m.file_type().is_symlink() => Err(conflict(format!(
            "{rel} in the sandbox is a link, so the app does not write it. Remove it or recreate the sandbox."
        ))),
        // A folder, FIFO, socket or device: never opened (a FIFO would
        // block the read) and never replaced.
        Ok(m) if !m.is_file() => Err(conflict(format!(
            "{rel} in the sandbox is not a regular file, so the app does not write it. Remove it or recreate the sandbox."
        ))),
        Ok(_) if is_whole_file(rel) || written.iter().any(|w| w == rel) => Ok(()),
        // Read only when the length already matches.
        Ok(m) if m.len() == bytes.len() as u64
            && std::fs::read(file).is_ok_and(|b| b == bytes) =>
        {
            Ok(())
        }
        Ok(_) => Err(conflict(format!(
            "Skill {}: {rel} already exists in the sandbox and was not added by the app. Rename the store skill or remove that file, then try again.",
            skill_of(rel)
        ))),
    }
}

/// Delete `rel` (gone already is fine) and, for a `<x>/skills/<name>/SKILL.md`,
/// its folder when that is now empty.
fn remove(state: &Path, rel: &str) -> Result<(), ApiError> {
    let file = inside(state, rel)?;
    match std::fs::remove_file(&file) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(conflict(format!("could not delete {rel}: {e}"))),
    }
    if rel.ends_with("/SKILL.md") && rel.contains("/skills/") {
        if let Some(dir) = file.parent() {
            // Only an empty folder goes; anything else in it stays.
            let _ = std::fs::remove_dir(dir);
        }
    }
    Ok(())
}

/// `a` ∪ `b`, sorted.
fn union(a: &[String], b: &[String]) -> Vec<String> {
    let mut out: Vec<String> = a.iter().chain(b).cloned().collect();
    out.sort();
    out.dedup();
    out
}

/// Of `previous` (a record's `written`), the paths `now` does not list,
/// whole files excepted.
fn stale(previous: &[String], now: &[String]) -> Vec<String> {
    previous
        .iter()
        .filter(|p| !now.contains(p) && !is_whole_file(p))
        .cloned()
        .collect()
}

/// Apply `picks` to `sandbox` (its folder `sandbox_dir`): see the module
/// doc. Its files are made for the record's `agent_type`, else `target`
/// (the caller's: [`Target::of`]); when neither is known it is refused
/// before anything changes. `running`: the sandbox runs now
/// (`restart_pending`).
/// A file that can't be read is refused (as [`load_for_recreate`]): the
/// agent name and prompt it keeps, and the paths it lists, can't be known.
#[allow(clippy::too_many_arguments)]
pub fn apply(
    home: &Path,
    sandbox_dir: &Path,
    sandbox: &str,
    entries: &[SkillEntry],
    picks: &EntryPicks,
    target: Option<&Target>,
    running: bool,
    now_ms: u64,
) -> Result<ApplyResult, ApiError> {
    let _g = guard();
    let old = load_for_recreate(home, sandbox)?.unwrap_or_default();
    let target = target_for(Some(&old), target).ok_or_else(|| {
        conflict(format!(
            "The app can't tell which agent {sandbox} runs, so its skills were not changed. Recreate it in the app, or import its sandbox.yml again."
        ))
    })?;
    let resolved = resolve(home, entries, picks)?;
    let applied_hashes: BTreeMap<String, String> = resolved
        .iter()
        .map(|(e, _)| (e.id.clone(), e.content_hash.clone()))
        .collect();
    let skills: Vec<SkillDef> = resolved.into_iter().map(|(_, def)| def).collect();
    let state = sandbox_dir.join("state");
    // An imported sandbox's record names the agent and prompt its files
    // were made with.
    let files = target.files_as(
        &skills,
        old.agent_name.as_deref().unwrap_or(PLAN_AGENT_NAME),
        old.prompt.as_deref().unwrap_or(&target.prompt),
    );
    let produced: Vec<String> = files.iter().map(|(p, _)| p.clone()).collect();
    let to_remove = stale(&old.written, &produced);
    // Every path is checked before anything changes.
    let mut targets = Vec::with_capacity(files.len());
    for (rel, bytes) in &files {
        check_target(&inside(&state, rel)?, rel, bytes, &old.written)?;
        targets.push((rel, bytes));
    }
    for rel in &to_remove {
        inside(&state, rel)?;
    }
    let keep_listed = |written: Vec<String>| SandboxSkills {
        written,
        ..old.clone()
    };
    let mut done: Vec<String> = Vec::new();
    for (rel, bytes) in targets {
        if let Err(e) = write_file(&state, rel, bytes) {
            save(home, sandbox, &keep_listed(union(&old.written, &done)))?;
            return Err(e);
        }
        done.push(rel.clone());
    }
    // Every file is written: the old ones are listed until deleted.
    save(home, sandbox, &keep_listed(union(&old.written, &produced)))?;
    for (i, rel) in to_remove.iter().enumerate() {
        if let Err(e) = remove(&state, rel) {
            save(
                home,
                sandbox,
                &keep_listed(union(&produced, &to_remove[i..])),
            )?;
            return Err(e);
        }
    }
    let kept: Vec<String> = old
        .written
        .iter()
        .filter(|p| is_whole_file(p))
        .cloned()
        .collect();
    save(
        home,
        sandbox,
        &SandboxSkills {
            version: SANDBOX_SKILLS_VERSION,
            picks: picks.clone(),
            written: union(&produced, &kept),
            applied_hashes,
            restart_pending: running,
            applied_ms: now_ms,
            agent_name: old.agent_name.clone(),
            prompt: old.prompt.clone(),
            agent_type: Some(target.agent_type),
            yml: old.yml.clone(),
        },
    )?;
    Ok(ApplyResult {
        written: u32::try_from(produced.len()).unwrap_or(u32::MAX),
        removed: u32::try_from(to_remove.len()).unwrap_or(u32::MAX),
        running,
    })
}

/// After a recreate of `sandbox` (`state/` kept) created with `record`
/// ([`prepare_create`]): delete the files of the previous record
/// (`previous`, its `written`) that it no longer produces, then save
/// `record`, applied at `now_ms`. A path that can't be deleted stays
/// listed and the first error is returned (after the save).
pub fn finish_recreate(
    home: &Path,
    sandbox_dir: &Path,
    sandbox: &str,
    previous: &[String],
    record: SandboxSkills,
    now_ms: u64,
) -> Result<(), ApiError> {
    let _g = guard();
    let state = sandbox_dir.join("state");
    let mut kept = Vec::new();
    let mut first = None;
    for rel in stale(previous, &record.written) {
        if let Err(e) = remove(&state, &rel) {
            kept.push(rel);
            first.get_or_insert(e);
        }
    }
    let written = union(&record.written, &kept);
    save(
        home,
        sandbox,
        &SandboxSkills {
            written,
            applied_ms: now_ms,
            restart_pending: false,
            ..record
        },
    )?;
    first.map_or(Ok(()), Err)
}

/// `sandbox` started (or restarted) from a request made at `started_ms`:
/// a pending restart applied before then is done. `true` when it cleared
/// one.
pub fn mark_started(home: &Path, sandbox: &str, started_ms: u64) -> Result<bool, ApiError> {
    let _g = guard();
    let Some(mut file) = load(home, sandbox)? else {
        return Ok(false);
    };
    if !file.restart_pending || started_ms < file.applied_ms {
        return Ok(false);
    }
    file.restart_pending = false;
    save(home, sandbox, &file)?;
    Ok(true)
}

/// The skill folders of `target`'s agent under `state`: the names of the
/// skills in them (`<root>/<name>/SKILL.md`; Cursor: its rule files but
/// the app's prompt rule; Goose and Aider: their whole file, `.goosehints`
/// or `CONVENTIONS.md`, when it exists), sorted.
fn skill_files_in(state: &Path, target: &Target) -> Vec<String> {
    let mut out = Vec::new();
    for (rel, _) in target.files(&[probe_skill()]) {
        let dir_form = format!("/{PROBE}/SKILL.md");
        if let Some(root) = rel.strip_suffix(&dir_form) {
            let Ok(entries) = std::fs::read_dir(state.join(root)) else {
                continue;
            };
            out.extend(entries.flatten().filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                e.path().join("SKILL.md").is_file().then_some(name)
            }));
        } else if let Some(root) = rel.strip_suffix(&format!("/nanosb-{PROBE}.mdc")) {
            let Ok(entries) = std::fs::read_dir(state.join(root)) else {
                continue;
            };
            out.extend(entries.flatten().filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                (name.ends_with(".mdc") && name != "nanosandbox-agent.mdc").then_some(name)
            }));
        } else if is_whole_file(&rel) && state.join(&rel).is_file() {
            // Goose's and Aider's skills live in one whole file.
            if let Some(name) = Path::new(&rel).file_name() {
                out.push(name.to_string_lossy().into_owned());
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// The record a sandbox the app did not create starts from, so its skills
/// can be managed too: each store skill whose files the sandbox already has
/// byte for byte counts as picked and applied (its files `written`); the
/// other skill files it has are its own (`yml`: listed with a sandbox.yml
/// chip, never touched; Apply refuses a store skill that would overwrite
/// one); the store's defaults it lacks are excluded, so nothing is staged
/// until a box is ticked. `None` when the agent can't be told or keeps its
/// skills in one whole file with other text (Goose, Aider): those stay
/// read-only.
pub fn adopt(
    home: &Path,
    sandbox_dir: &Path,
    entries: &[SkillEntry],
    target: &Target,
) -> Option<SandboxSkills> {
    if target
        .files(&[probe_skill()])
        .iter()
        .any(|(rel, _)| is_whole_file(rel))
    {
        return None;
    }
    let state = sandbox_dir.join("state");
    let mut rec = SandboxSkills {
        agent_type: Some(target.agent_type),
        ..SandboxSkills::default()
    };
    let mut adopted: Vec<&SkillEntry> = Vec::new();
    for entry in entries {
        let Ok(mut def) = skill_store::content(home, &entry.id) else {
            continue;
        };
        def.name = entry.name.clone();
        let files = target.files(&[def]);
        let present = !files.is_empty()
            && files.iter().all(|(rel, bytes)| {
                inside(&state, rel).is_ok_and(|f| {
                    std::fs::symlink_metadata(&f).is_ok_and(|m| m.is_file())
                        && std::fs::read(&f).is_ok_and(|b| &b == bytes)
                })
            });
        if present {
            rec.written.extend(files.into_iter().map(|(rel, _)| rel));
            rec.applied_hashes
                .insert(entry.id.clone(), entry.content_hash.clone());
            adopted.push(entry);
        }
    }
    rec.written.sort();
    rec.written.dedup();
    rec.picks = EntryPicks {
        picked: adopted
            .iter()
            .filter(|e| !e.default)
            .map(|e| e.id.clone())
            .collect(),
        excluded: entries
            .iter()
            .filter(|e| e.default && !adopted.iter().any(|a| a.id == e.id))
            .map(|e| e.id.clone())
            .collect(),
    };
    rec.yml = skill_files_in(&state, target)
        .into_iter()
        .filter(|name| !adopted.iter().any(|a| skill_file_is(name, &a.name)))
        .collect();
    Some(rec)
}

/// Whether the skill file `file` (a folder name, or a Cursor rule file)
/// is skill `name`'s.
fn skill_file_is(file: &str, name: &str) -> bool {
    file == name || file == format!("nanosb-{name}.mdc")
}

/// `sandbox`'s skills for its panel. `managed`: created or imported in
/// the app (its picks can change); else its skill files are listed
/// read-only. Its agent is the record's, else `target` ([`target_for`]);
/// an agent that can't be told is not `supported`. `can_recreate`: it has
/// a saved request. A file that can't be read is an error.
pub fn view(
    home: &Path,
    sandbox_dir: &Path,
    sandbox: &str,
    entries: &[SkillEntry],
    managed: bool,
    target: Option<&Target>,
    can_recreate: bool,
) -> Result<SandboxSkillsView, ApiError> {
    path(home, sandbox)?;
    // A sandbox the app did not create is managed from the record it would
    // start from ([`adopt`]); one that can't be adopted stays read-only.
    let base = if managed {
        None
    } else {
        target.and_then(|t| adopt(home, sandbox_dir, entries, t))
    };
    let managed = managed || base.is_some();
    if !managed {
        return Ok(SandboxSkillsView {
            sandbox: sandbox.to_string(),
            managed,
            supported: target.is_some_and(Target::supported),
            effective: Vec::new(),
            picks: EntryPicks::default(),
            pending_changes: 0,
            pending_ids: Vec::new(),
            restart_pending: false,
            readonly_files: target
                .map(|t| skill_files_in(&sandbox_dir.join("state"), t))
                .unwrap_or_default(),
            can_recreate,
        });
    }
    let mut file = match base {
        Some(b) => b,
        None => load(home, sandbox)?.unwrap_or_default(),
    };
    let supported = target_for(Some(&file), target).is_some_and(|t| t.supported());
    // A start since the Apply (in the app or not: the TUI, the CLI, a start
    // while the app was closed) loaded the files.
    if file.restart_pending {
        let started =
            nanosb_host::supervisor::client::SupervisorClient::at(sandbox_dir.to_path_buf())
                .read_state()
                .and_then(|s| crate::watchers::parse_started_at_ms(&s.started_at));
        if let Some(ms) = started {
            if mark_started(home, sandbox, ms)? {
                file.restart_pending = false;
            }
        }
    }
    let effective: Vec<SkillEntry> = skill_store::effective(entries, &file.picks)
        .into_iter()
        .cloned()
        .collect();
    let mut pending_ids: Vec<String> = effective
        .iter()
        .filter(|e| file.applied_hashes.get(&e.id) != Some(&e.content_hash))
        .map(|e| e.id.clone())
        .chain(
            file.applied_hashes
                .keys()
                .filter(|id| !effective.iter().any(|e| &e.id == *id))
                .cloned(),
        )
        .collect();
    pending_ids.sort();
    pending_ids.dedup();
    Ok(SandboxSkillsView {
        sandbox: sandbox.to_string(),
        managed,
        supported,
        effective,
        picks: file.picks,
        pending_changes: u32::try_from(pending_ids.len()).unwrap_or(u32::MAX),
        pending_ids,
        restart_pending: file.restart_pending,
        readonly_files: file.yml,
        can_recreate,
    })
}

#[cfg(test)]
#[path = "sandbox_skills_tests.rs"]
mod tests;
