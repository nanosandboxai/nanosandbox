//! `nanosb apply` orchestration, shared by the CLI (`nanosb apply`) and the
//! desktop app (Import sandbox.yml), with no VM engine (libkrun) linked.
//!
//! Per manifest entry: [`plan_apply`] builds the deploy plan and decides the
//! [`ApplyAction`] from the sandbox's saved state (the `--dry-run` answer),
//! then [`apply_planned`] stops a running sandbox, materializes the plan,
//! spawns the supervisor and waits for `Running` through an
//! [`ApplyBackend`] (a seam so the sequence is testable without a VM).
//! [`resolve_agent_configs`] resolves agent definitions and skills from the
//! agents registry first, as `nanosb apply` and the TUI do.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::deploy::{
    extract_boot_env, Origin, Spawned, SupervisorSpawn, SUPERVISOR_START_TIMEOUT_SECS,
};
use crate::home_volume;
use crate::starting::StartClaim;
use crate::supervisor::client::{Life, SupervisorClient};
use crate::supervisor::SandboxState;

/// How long a stopped sandbox gets to reach a terminal state; one still
/// running then is not recreated. The supervisor's `GRACEFUL_STOP_WAIT`:
/// the worst-case dockerd drain (25 s) plus the longest stop (the guest's
/// flush, the VM's end after SIGTERM, Windows' workspace sync: 50 s).
pub const STOP_WAIT_SECS: u64 = 25 + nanosb_protocol::exec_v2::stop_budget_secs(true) + 5;

/// SHA-256 hex digest of a string (used for deploy config hashing).
pub fn sha256_hex(data: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(data.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect()
}

/// Label keys the desktop app adds for its own views (`nanosb.agent`, …):
/// not part of a sandbox's configuration, so not part of [`config_hash`].
pub const FRONT_END_LABEL_PREFIX: &str = "nanosb.";

/// The configuration hash of a supervisor `config_json`: SHA-256 of the
/// config without its `env` (secret values live in the boot env, never in
/// `config_json`) and without front-end labels ([`FRONT_END_LABEL_PREFIX`]).
///
/// The ONE implementation: the supervisor records it in `state.json` and
/// [`plan_apply`] compares against it, so the two cannot drift. A config
/// that is not a JSON object hashes as-is.
pub fn config_hash(config_json: &str) -> String {
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(config_json) else {
        return sha256_hex(config_json);
    };
    let Some(obj) = value.as_object_mut() else {
        return sha256_hex(config_json);
    };
    obj.remove("env");
    let labels_empty = match obj.get_mut("labels").and_then(|l| l.as_object_mut()) {
        Some(labels) => {
            labels.retain(|k, _| !k.starts_with(FRONT_END_LABEL_PREFIX));
            labels.is_empty()
        }
        None => false,
    };
    if labels_empty {
        obj.remove("labels");
    }
    sha256_hex(&value.to_string())
}

/// The config hash supervisors recorded before [`config_hash`]: SHA-256 of
/// the raw `config_json` they were handed. `nanosb apply` hands over the
/// env-stripped `config_json` from the same serializer
/// ([`extract_boot_env`]), so for an unchanged config these bytes are
/// identical; [`plan_apply`] accepts it so the upgrade does not recreate
/// running sandboxes. Supervisors started by this version record
/// [`config_hash`] on every state write, so the fallback fades out.
pub fn legacy_config_hash(config_json: &str) -> String {
    sha256_hex(config_json)
}

/// Per-sandbox random key for the env digest (`<sandbox_dir>/env.salt`,
/// 32 bytes, mode 0600). Created when a sandbox is materialized or its
/// supervisor is spawned; never leaves the host.
pub const ENV_SALT_FILE: &str = "env.salt";

/// Separates [`config_hash`] from the env digest in a recorded hash.
const ENV_HASH_SEP: &str = "+env:";

/// HMAC-SHA256 (RFC 2104) of `msg` under `key`.
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let pad = |byte: u8| k.map(|b| b ^ byte);
    let mut inner = Sha256::new();
    inner.update(pad(0x36));
    inner.update(msg);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(pad(0x5c));
    outer.update(inner);
    outer.finalize().into()
}

/// Keyed digest of an env map: HMAC-SHA256 under the sandbox's salt over the
/// canonical (key-sorted JSON) map, as hex. Without the salt the digest
/// reveals nothing about the values, so it may be stored in `state.json`.
pub fn env_digest<'a>(
    salt: &[u8; 32],
    env: impl IntoIterator<Item = (&'a String, &'a String)>,
) -> String {
    let sorted: std::collections::BTreeMap<&String, &String> = env.into_iter().collect();
    let canonical = serde_json::to_string(&sorted).unwrap_or_default();
    hmac_sha256(salt, canonical.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The sandbox's env salt, when [`ENV_SALT_FILE`] holds exactly 32 bytes.
pub fn read_env_salt(sandbox_dir: &Path) -> Option<[u8; 32]> {
    std::fs::read(sandbox_dir.join(ENV_SALT_FILE))
        .ok()?
        .try_into()
        .ok()
}

/// Create [`ENV_SALT_FILE`] (32 random bytes, 0600) unless it exists.
pub fn ensure_env_salt(sandbox_dir: &Path) -> std::io::Result<()> {
    use std::io::Write;
    let path = sandbox_dir.join(ENV_SALT_FILE);
    if read_env_salt(sandbox_dir).is_some() {
        return Ok(());
    }
    let mut salt = [0u8; 32];
    getrandom::fill(&mut salt).map_err(|e| std::io::Error::other(e.to_string()))?;
    nanosb_platform::sys::create_private_dir(sandbox_dir)?;
    let tmp = sandbox_dir.join(format!("{ENV_SALT_FILE}.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&tmp); // left by a crashed earlier attempt
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut f = opts.open(&tmp)?;
    // Windows has no mode bits: owner-only access comes from the DACL.
    #[cfg(windows)]
    nanosb_platform::sys::restrict_to_user(&tmp, false)?;
    f.write_all(&salt)?;
    f.sync_all()?;
    drop(f);
    // `hard_link` fails when a salt already exists, so a concurrent creator
    // never has its salt replaced; only a damaged (wrong-length) file is.
    let res = match std::fs::hard_link(&tmp, &path) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            if read_env_salt(sandbox_dir).is_some() {
                Ok(())
            } else {
                std::fs::rename(&tmp, &path)
            }
        }
        other => other,
    };
    let _ = std::fs::remove_file(&tmp);
    res
}

/// The hash a supervisor records in `state.json`: [`config_hash`], plus
/// `+env:<digest>` ([`env_digest`]) when the sandbox has an env salt. Env
/// values never appear in it.
pub fn recorded_hash<'a>(
    config_json: &str,
    env: impl IntoIterator<Item = (&'a String, &'a String)>,
    salt: Option<&[u8; 32]>,
) -> String {
    let cfg = config_hash(config_json);
    match salt {
        Some(salt) => format!("{cfg}{ENV_HASH_SEP}{}", env_digest(salt, env)),
        None => cfg,
    }
}

/// `(config part, env digest)` of a recorded hash.
fn split_recorded(hash: &str) -> (&str, Option<&str>) {
    match hash.split_once(ENV_HASH_SEP) {
        Some((cfg, env)) => (cfg, Some(env)),
        None => (hash, None),
    }
}

/// Merge registry resolution (full agent or skills-only) into sandbox config for bootstrap.
fn merge_resolved_agent_into_config(
    config: &mut sandbox::AgentSandboxConfig,
    mut resolved: sandbox::ResolvedAgentConfig,
) {
    // Merge: sandbox.yml MCPs override registry MCPs
    for (name, mcp) in &config.mcp_servers {
        resolved.mcp_servers.insert(name.clone(), mcp.clone());
    }
    config.mcp_servers = resolved.mcp_servers.clone();
    resolved.auto_mode = config.auto_mode;
    resolved.permissions = config.permissions;
    resolved.agent_type = config.agent_type;
    resolved.claude_settings = config.claude_settings.clone();
    config.resolved_agent = Some(resolved);
}

/// Resolve agent definitions + skills from the registry for every sandbox
/// config. An unknown skill is fatal: it would otherwise surface later as a
/// microVM timeout, so bail before any microVM is created. The `(None, None)`
/// no-registry hint stays non-fatal.
pub fn resolve_agent_configs(
    registry: Option<&sandbox::AgentsRegistryClient>,
    sandbox_configs: Vec<(String, sandbox::AgentSandboxConfig)>,
) -> anyhow::Result<Vec<(String, sandbox::AgentSandboxConfig)>> {
    resolve_agent_configs_with_env(registry, sandbox_configs, &|name| std::env::var(name).ok())
}

/// [`resolve_agent_configs`] expanding `${VAR}` in registry MCP env through
/// `lookup` (e.g. the process env plus a manifest's `env_file` values from
/// `sandbox::load_sandbox_files_isolated`) instead of the process env.
pub fn resolve_agent_configs_with_env(
    registry: Option<&sandbox::AgentsRegistryClient>,
    sandbox_configs: Vec<(String, sandbox::AgentSandboxConfig)>,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> anyhow::Result<Vec<(String, sandbox::AgentSandboxConfig)>> {
    let mut resolved_configs: Vec<(String, sandbox::AgentSandboxConfig)> = Vec::new();
    for (key, mut config) in sandbox_configs {
        match (registry, config.agent.as_ref()) {
            (Some(registry), Some(agent_name)) => {
                match registry.resolve_full_with_env(agent_name, &config.skills, lookup) {
                    Ok(resolved) => merge_resolved_agent_into_config(&mut config, resolved),
                    Err(e) => {
                        return Err(anyhow::anyhow!(
                            "failed to resolve agent '{}': {}",
                            agent_name,
                            e
                        ));
                    }
                }
            }
            (Some(registry), None) if !config.skills.is_empty() => {
                match registry.resolve_skills_only(&config.skills) {
                    Ok(resolved) => merge_resolved_agent_into_config(&mut config, resolved),
                    Err(e) => {
                        return Err(anyhow::anyhow!("failed to resolve sandbox skills: {}", e));
                    }
                }
            }
            (None, None) if !config.skills.is_empty() => {
                eprintln!(
                    "Warning: sandbox lists skills but no agents registry was found. \
Set NANOSB_REGISTRY_PATH or install the registry at ~/.nanosandbox/registries/ \
(sibling ../registries is also checked from the current directory)."
                );
            }
            _ => {}
        }
        resolved_configs.push((key, config));
    }
    Ok(resolved_configs)
}

/// What applying a manifest entry does to its sandbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyAction {
    /// No sandbox of that name has state: create it.
    Created,
    /// It exists and its config changed (or `--force`): stop it if running,
    /// re-materialize and start it again.
    Recreated,
    /// It exists, is stopped and its config is unchanged: start it.
    Started,
    /// It is running with the same config: nothing to do.
    Unchanged,
}

impl ApplyAction {
    /// The word `nanosb apply` prints (`created`, `recreated`, …).
    pub fn as_str(self) -> &'static str {
        match self {
            ApplyAction::Created => "created",
            ApplyAction::Recreated => "recreated",
            ApplyAction::Started => "started",
            ApplyAction::Unchanged => "unchanged",
        }
    }
}

/// Longer than a supervisor of v0.3.0 takes to restart its VM in place, when its state
/// names the old one.
const LOST_VM_WAIT: std::time::Duration = match cfg!(test) {
    true => std::time::Duration::from_millis(200),
    false => std::time::Duration::from_secs(10),
};

/// What became of the VM of a sandbox that v0.3.0 has running, by its supervisor.
#[derive(PartialEq)]
enum OldVm {
    /// It runs, for all that is known; or a later version runs it, which says itself
    /// what became of its VM.
    Runs,
    /// Nothing goes on in it, and no run of it left files in its root.
    Lost,
    /// It may hang.
    Unsure,
}

/// Whether anything goes on in the sandbox of `client`: v0.3.0 says `running` also when
/// the VM is gone, or when it hangs, since a device of it could not be started (on macOS
/// with any relative path in its sandbox.yml). What an apply is asked for is that it
/// runs; but making it again deletes its root, so in doubt it is left as it is.
/// (`within`: it may be restarting.)
fn old_vm(client: &SupervisorClient, within: std::time::Duration) -> OldVm {
    use nanosb_platform::process::ProcessHandle;
    let old = || {
        let state = client.read_state()?;
        let old = state.state == SandboxState::Running && state.supervisor_created.is_none();
        Some((state.pid.filter(|pid| old && *pid > 0)?, state.started_at))
    };
    let gone = || {
        old().filter(|(pid, _)| {
            ProcessHandle::open(*pid).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        })
    };
    let Some((pid, _)) = old() else {
        return OldVm::Runs;
    };
    let hangs = hangs(client.sandbox_dir(), pid);
    let Some(first) = gone() else {
        return hangs;
    };
    let until = std::time::Instant::now() + within;
    while std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if gone().as_ref() != Some(&first) {
            return OldVm::Runs;
        }
    }
    OldVm::Lost
}

/// Whether the VM `pid` of the sandbox in `sandbox_dir` hangs, by the log of its
/// supervisor of v0.3.0. That goes on through restarts in place, so an old failure stays
/// in it.
fn hangs(sandbox_dir: &Path, pid: i32) -> OldVm {
    let logs = sandbox_dir.join("logs");
    let log = std::fs::read(logs.join("supervisor.log")).unwrap_or_default();
    let log = String::from_utf8_lossy(&log);
    // Each start of its VM, and the line that says that it failed.
    let mut starts: Vec<(&str, Option<&str>)> = Vec::new();
    let mut nobodys = false;
    for line in log.lines() {
        if line.contains(" started for sandbox '") {
            starts.push((line, None));
        } else if line.contains("Failed to activate device: BadActivate") {
            match starts.last_mut() {
                Some((_, failed)) => *failed = Some(line),
                None => nobodys = true,
            }
        }
    }
    let its = |line: &str| line.contains(&format!("(pid: {pid})"));
    let failed = match starts.last() {
        Some((start, None)) if its(start) => return OldVm::Runs,
        Some((start, Some(failed))) if its(start) => *failed,
        // What runs now is not in the log.
        _ => {
            let any = nobodys || starts.iter().any(|(_, failed)| failed.is_some());
            return if any { OldVm::Unsure } else { OldVm::Runs };
        }
    };
    // Its guest never ran, so there is nothing of a user's in its root.
    let never_ran = starts.iter().all(|(_, failed)| failed.is_some());
    // `\x1b[2m2026-12-28T02:20:47.279704Z\x1b[0m ...`
    let at = failed.split_once('Z').and_then(|(at, _)| {
        let at = at.rsplit('m').next()?;
        chrono::DateTime::parse_from_rfc3339(&format!("{at}Z")).ok()
    });
    let silent = at.is_some_and(|at| {
        ["stdout.log", "stderr.log", "console.log"]
            .iter()
            .all(|file| {
                let written = logs.join(file).metadata().and_then(|m| m.modified());
                written.is_ok_and(|written| written <= std::time::SystemTime::from(at))
            })
    });
    // An exec channel could be asked; `nanosb apply` of v0.3.0 gave a sandbox none.
    let config = std::fs::read(sandbox_dir.join("config.json")).unwrap_or_default();
    let config: serde_json::Value = serde_json::from_slice(&config).unwrap_or_default();
    match never_ran && silent && config["vsock_socket"].is_null() {
        true => OldVm::Lost,
        false => OldVm::Unsure,
    }
}

/// What to do about a sandbox whose VM may hang ([`OldVm::Unsure`]).
fn may_hang(name: &str, sandbox_dir: &Path) -> String {
    let word = nanosb_platform::shell::word_or(name, "name");
    let ends = crate::agent::ends_with_run(sandbox_dir).unwrap_or_default();
    let said = format!(
        "a device of '{name}' could not be started, so it may hang (`nanosb logs {word}`). That is not certain, and it is left as it is. If nothing goes on in it, `nanosb apply --force --sandbox {word}` makes it again. {ends}"
    );
    said.trim_end().to_string()
}

/// The action for an entry: no saved state → create; `force` or a changed
/// config hash → recreate; running → unchanged; else start.
pub fn decide_action(
    state_hash: Option<&str>,
    desired_hash: &str,
    running: bool,
    force: bool,
) -> ApplyAction {
    match state_hash {
        None => ApplyAction::Created,
        Some(_) if force => ApplyAction::Recreated,
        Some(hash) if hash != desired_hash => ApplyAction::Recreated,
        Some(_) if running => ApplyAction::Unchanged,
        Some(_) => ApplyAction::Started,
    }
}

/// A planned manifest entry: the deploy plan, the supervisor payload and the
/// action ([`plan_apply`]).
pub struct ApplyPlan {
    pub name: String,
    pub sandbox_dir: PathBuf,
    pub plan: sandbox::deploy::DeployPlan,
    pub rc: runtime_config::SandboxConfig,
    pub config_json: String,
    pub boot_env_json: String,
    /// What the agent's plan added to the entry's environment.
    pub own_env: std::collections::BTreeMap<String, String>,
    pub extra_mounts_json: String,
    pub action: ApplyAction,
    /// The Docker wiring planned into `rc` ([`crate::deploy::plan_docker`]);
    /// its files are created only right before a spawn
    /// ([`crate::deploy::materialize_docker`]).
    pub docker: crate::deploy::DockerWiring,
    /// The sandbox's supervisor was alive when planned.
    pub running: bool,
    /// [`recorded_hash`] of `config_json` and the env under the sandbox's
    /// current salt (what its supervisor records once the salt exists).
    pub desired_hash: String,
    /// What the user has to know of where the sandbox works
    /// ([`crate::deploy::place_workspace`]).
    pub notice: Option<String>,
    /// What the user loses with the run that the apply ends
    /// ([`crate::agent::ends_with_run`]): in a terminal they are asked first.
    pub ends: Option<String>,
    /// The sandbox is made again only because it works in another folder than the one of
    /// this file, which is otherwise the same.
    only_folder: bool,
    /// The project's path as an earlier version saved it, when that is another
    /// text for the same folder ([`as_recorded`]).
    old_project: Option<PathBuf>,
    /// The apply will do nothing but say `notice`: it would lose work.
    pub refused: bool,
    /// The home volume that a new sandbox gets.
    home: Option<home_volume::Home>,
}

impl ApplyPlan {
    /// Why the sandbox is left as it is unless the user says yes to a new one, where they
    /// can't be asked: nothing but the folder of the file is another one, as with a fresh
    /// checkout, and files end with the run that works in the first.
    pub fn left_alone(&self) -> Option<String> {
        let ends = self.ends.as_ref().filter(|_| self.only_folder)?;
        let word = nanosb_platform::shell::word_or(&self.name, "name");
        Some(format!(
            "{} Nothing else changed, so it is left as it is: nobody can be asked here. `nanosb apply --yes --sandbox {word}` makes it again for this folder. {ends}",
            self.notice.as_deref().unwrap_or_default()
        ).trim_start().to_string())
    }

    /// All that the user has to know before the apply.
    pub fn said(&self) -> Option<String> {
        let said: Vec<_> = self.notice.iter().chain(&self.ends).cloned().collect();
        (!said.is_empty()).then(|| said.join(" "))
    }
}

/// `rc` with the paths of its file as the last apply of it saved them, in the
/// sandbox's records: earlier versions put them after the folder as the file was
/// named (`app` for `-f sandbox.yml`, `work/app` for `-f work/sandbox.yml`). `None`
/// when that was not a file in `config_dir`, by `is_it` of the folder in its name and
/// `config_dir`.
fn as_recorded(
    rc: &runtime_config::SandboxConfig,
    config_dir: Option<&Path>,
    sandbox_dir: &Path,
    is_it: &dyn Fn(&Path, &Path) -> bool,
) -> Option<runtime_config::SandboxConfig> {
    let read = |file: &str| std::fs::read(sandbox_dir.join(file)).ok();
    let origin: Origin = serde_json::from_slice(&read("origin.json")?).ok()?;
    let manifest = PathBuf::from(origin.manifest_path?);
    let (named, config_dir) = (manifest.parent()?, config_dir?);
    if !is_it(named, config_dir) {
        return None;
    }
    // Those that were whole in the file already stay as they are.
    let saved: runtime_config::SandboxConfig =
        serde_json::from_slice(&read("config.json")?).ok()?;
    let saved: Vec<&Path> = (saved.mounts.iter().map(|m| m.host_path.as_path()))
        .chain(saved.project.iter().map(|p| p.path.as_path()))
        .collect();
    let mut rc = rc.clone();
    let paths = (rc.mounts.iter_mut().map(|m| &mut m.host_path))
        .chain(rc.project.iter_mut().map(|p| &mut p.path));
    for path in paths {
        if saved.iter().any(|s| s.as_os_str() == path.as_os_str()) {
            continue;
        }
        // (As text: `path: .` was saved as `.`, or `work/.`.)
        if path.as_os_str() == config_dir.as_os_str() {
            *path = named.to_path_buf();
            continue;
        }
        // As text: `./app` is saved with its `./`.
        let from = config_dir.join("");
        let rest = match (path.to_str(), from.to_str()) {
            (Some(p), Some(from)) => p.strip_prefix(from).map(PathBuf::from),
            _ => None,
        };
        if let Some(rest) = rest {
            *path = named.join(rest);
        }
    }
    Some(rc)
}

/// Whether `named` can be a name of the folder `dir`: a whole path is one or not. The
/// folder that a relative one started at is not known: it is one if it leads to
/// `dir` from there or from a folder above, or has the same end.
fn names_folder(named: &Path, dir: &Path) -> bool {
    use std::path::Component;
    let is_dir = |path: &Path| is_folder(path, dir);
    if named.is_absolute() {
        return is_dir(named);
    }
    if dir.ancestors().any(|above| is_dir(&above.join(named))) {
        return true;
    }
    let mut end = PathBuf::new();
    for c in named.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => drop(end.pop()),
            c => end.push(c),
        }
    }
    dir.ends_with(end)
}

/// Whether `path` is the folder `dir`, by whatever name.
fn is_folder(path: &Path, dir: &Path) -> bool {
    use nanosb_platform::fs::path_file_id;
    let ids = (path_file_id(path), path_file_id(dir));
    path == dir || matches!(ids, (Ok(a), Ok(b)) if a == b)
}

/// The paths that `nanosb apply` of an earlier version saved for the sandbox in
/// `sandbox_dir` without the folder they start at, each as code.
fn folderless(sandbox_dir: &Path) -> Vec<String> {
    let read = |file: &str| std::fs::read(sandbox_dir.join(file)).unwrap_or_default();
    let origin: Origin = serde_json::from_slice(&read("origin.json")).unwrap_or_default();
    let saved = serde_json::from_slice::<runtime_config::SandboxConfig>(&read("config.json"));
    let Some(saved) = saved.ok().filter(|_| origin.manifest_path.is_some()) else {
        return Vec::new();
    };
    let mounts = saved.mounts.iter().map(|m| &m.host_path);
    let paths = mounts.chain(saved.project.iter().map(|p| &p.path));
    // (`~name/x` was never a path from the file's folder.)
    let relative = |p: &&PathBuf| p.is_relative() && !p.to_string_lossy().starts_with('~');
    let shown = |p: &PathBuf| match p.as_os_str().is_empty() {
        true => "`.`".to_string(),
        false => format!("`{}`", p.display()),
    };
    let mut shown: Vec<_> = paths.filter(relative).map(shown).collect();
    shown.dedup();
    shown
}

/// Save the project's path in the records of the sandbox in `sandbox_dir` as `new`,
/// the same folder by its whole path: what looks for a sandbox's work on its own
/// disk compares the two.
fn name_project(sandbox_dir: &Path, new: &Path) -> anyhow::Result<()> {
    let file = sandbox_dir.join("config.json");
    let mut config: serde_json::Value = serde_json::from_slice(&std::fs::read(&file)?)?;
    config["project"]["path"] = serde_json::to_value(new)?;
    let tmp = sandbox_dir.join(format!("config.json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, config.to_string())?;
    Ok(std::fs::rename(&tmp, &file)?)
}

/// Plan one entry against the sandbox state in `sandbox_dir` (its state
/// directory). No side effects: this is the `--dry-run` answer.
pub fn plan_apply(
    config: &sandbox::AgentSandboxConfig,
    sandbox_dir: &Path,
    force: bool,
) -> anyhow::Result<ApplyPlan> {
    plan_apply_on(config, sandbox_dir, force, cfg!(windows))
}

/// [`plan_apply`] on Windows or not.
fn plan_apply_on(
    config: &sandbox::AgentSandboxConfig,
    sandbox_dir: &Path,
    force: bool,
    windows: bool,
) -> anyhow::Result<ApplyPlan> {
    plan_apply_in(config, sandbox_dir, force, windows, Path::new("/proc"))
}

/// [`plan_apply_on`]; `proc`: `/proc`, where there is one.
fn plan_apply_in(
    config: &sandbox::AgentSandboxConfig,
    sandbox_dir: &Path,
    force: bool,
    windows: bool,
    proc: &Path,
) -> anyhow::Result<ApplyPlan> {
    let mut config = config.clone();
    let kept = crate::agent::keep_place(sandbox_dir, &mut config.sandbox);
    let volumes = crate::volumes::VolumeRegistry::new();
    let (home, homeless) = match home_volume::attach(&mut config, sandbox_dir, &volumes) {
        Ok(home) => (home, None),
        // A file with several agents for one project has always worked, and nobody can
        // be asked: the others start as they did before there were homes.
        Err(e) => {
            let used = e.downcast::<home_volume::InUse>()?;
            (
                None,
                Some(format!(
                    "{used}: this sandbox gets a home that ends with it. Write `home_volume: copy` to start it with a copy, or `home_volume: false` to have it so without this notice."
                )),
            )
        }
    };
    let homeless = homeless.or_else(|| home.as_ref().and_then(|h| h.notice()));
    let config = &config;
    let (plan, mut rc) = crate::agent::deploy_plan_for(config, sandbox_dir)?;
    // The records are asked in their own words.
    let config_dir = config.config_dir.as_deref();
    let folderless = folderless(sandbox_dir);
    let origin = crate::boot_env::origin(sandbox_dir);
    let base = (origin.manifest_path.as_deref())
        .filter(|_| !folderless.is_empty())
        .and_then(|manifest| crate::agent::folder_of_run(sandbox_dir, manifest, proc));
    let base = base.as_deref();
    // `base` is where a relative name starts; else it is as far as the name says.
    let its_folder = |named: &Path, dir: &Path| match base.filter(|_| named.is_relative()) {
        Some(base) => is_folder(&base.join(named), dir),
        None => names_folder(named, dir),
    };
    let mut recorded =
        as_recorded(&rc, config_dir, sandbox_dir, &its_folder).unwrap_or_else(|| rc.clone());
    let notice =
        crate::deploy::place_workspace(sandbox_dir, &mut recorded, config.own_disk, windows);
    rc.workspace_mode = recorded.workspace_mode;
    // Said by the dry run and the desktop's preview; the apply itself refuses.
    let refused = crate::deploy::refuse_disk_loss_on(sandbox_dir, &recorded, windows);
    let (refused, notice) = match refused {
        Err(why) => (true, Some(why)),
        Ok(()) => (false, notice),
    };
    let mut extra_mounts = crate::agent::extra_mounts_from_plan(&plan);
    // Pure: Docker wiring is planned (and hashed) here, so `--dry-run`
    // reports the same action as a real apply.
    let docker = crate::deploy::plan_docker(&mut rc, sandbox_dir)?;
    if let Some(agent_mount) = docker.agent_mount.clone() {
        // The guest init aborts the extra-mount loop on the first failure;
        // `/agent` always resolves, so mount it first.
        extra_mounts.insert(0, agent_mount);
    }
    let own_env = crate::boot_env::own_env(config, &rc.env);
    let config_json_full = serde_json::to_string(&rc)?;
    let (config_json, boot_env_json) = extract_boot_env(&config_json_full)?;
    // What the supervisor records for this config_json and env.
    let salt = read_env_salt(sandbox_dir);
    let desired_hash = recorded_hash(&config_json, &rc.env, salt.as_ref());
    let (_, desired_env) = split_recorded(&desired_hash);
    let extra_mounts_json = serde_json::to_string(&extra_mounts)?;
    let old_form = |is_it: &dyn Fn(&Path, &Path) -> bool| -> anyhow::Result<_> {
        Ok(match as_recorded(&rc, config_dir, sandbox_dir, is_it) {
            Some(old) => Some(extract_boot_env(&serde_json::to_string(&old)?)?.0),
            None => None,
        })
    };
    let as_if_here = old_form(&|_, _| true)?;
    let old_form = old_form(&its_folder)?;
    let project = |rc: &runtime_config::SandboxConfig| rc.project.clone().map(|p| p.path);
    let old_project = project(&recorded).filter(|old| Some(old) != project(&rc).as_ref());

    let client = SupervisorClient::at(sandbox_dir.to_path_buf());
    let state = client.read_state();
    // One that is ending is a stopped one: its start waits for that.
    let running = client.life() == Life::Up;
    // Same config when the config parts match, or a pre-upgrade supervisor
    // recorded the legacy hash of this very config_json, or either is that of its
    // old form ([`as_recorded`]). Same env when both
    // sides have an env digest and they match; a side without one (no salt
    // yet, or recorded before env digests) is "unknown" and never forces a
    // recreate.
    let mut only_folder = false;
    let stored = state.as_ref().map(|s| {
        let (stored_cfg, stored_env) = split_recorded(&s.config_hash);
        let is = |json: &str| {
            stored_cfg == config_hash(json) || s.config_hash == legacy_config_hash(json)
        };
        // Its paths were made whole, and no start of it wrote a state since.
        let not_started = || {
            crate::agent::config_before_whole(sandbox_dir).is_some_and(|(whole, before)| {
                config_hash(&config_json) == config_hash(&whole)
                    && stored_cfg == config_hash(&before)
            })
        };
        let same_config = is(&config_json) || old_form.as_deref().is_some_and(is) || not_started();
        let same_env = match (stored_env, desired_env) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        };
        only_folder = !same_config && same_env && as_if_here.as_deref().is_some_and(is);
        if same_config && same_env {
            desired_hash.as_str()
        } else {
            s.config_hash.as_str()
        }
    });
    let mut action = decide_action(stored, &desired_hash, running, force);
    let mut of_old_run = None;
    if action == ApplyAction::Unchanged {
        match old_vm(&client, LOST_VM_WAIT) {
            // A new start mounts them, but the root of this run ends with it.
            OldVm::Runs if running => {
                let lacks = crate::agent::older_run_lacks(sandbox_dir);
                of_old_run = crate::agent::older_run_note(sandbox_dir, &lacks);
            }
            OldVm::Runs => {}
            OldVm::Lost => action = ApplyAction::Recreated,
            OldVm::Unsure => of_old_run = Some(may_hang(&config.sandbox.name, sandbox_dir)),
        }
    }
    // Paths without their folder may lead to another one than this file's.
    let own_disk =
        old_project.is_some() && rc.workspace_mode == runtime_config::WorkspaceMode::Isolated;
    let goes_on = match action {
        ApplyAction::Unchanged => true,
        ApplyAction::Started => windows && own_disk,
        _ => false,
    };
    let elsewhere = match (base, config_dir) {
        _ if folderless.is_empty() => None,
        (Some(base), Some(here)) if action == ApplyAction::Recreated => {
            let named = origin.manifest_path.as_deref().map(Path::new);
            let its = base.join(named.and_then(Path::parent).unwrap_or(Path::new("")));
            (!is_folder(&its, here)).then(|| {
                format!(
                    "it works in {} now, and is made again for {}.",
                    its.display(),
                    here.display()
                )
            })
        }
        (None, Some(here)) if goes_on => Some(format!(
            "an earlier version saved {} of it without the folder that starts at, so it is not known here whether it works in {} or in another folder. If that is another one, `nanosb apply --force --sandbox {}` makes it again for this one.",
            folderless.join(", "),
            here.display(),
            nanosb_platform::shell::word_or(&config.sandbox.name, "name")
        )),
        _ => None,
    };
    // Said by the dry run too, while the files can still be copied.
    let ends = (action == ApplyAction::Recreated && !refused)
        .then(|| crate::agent::ends_with_run(sandbox_dir))
        .flatten();
    // (A folder that is not known counts as this one.)
    let only_folder = only_folder && base.is_some() && !force;
    // By what is done in the end. Its files stay, and the disk its size.
    let too_large = (action != ApplyAction::Unchanged)
        .then(|| crate::supervisor::disk_swap::larger_than(sandbox_dir, rc.disk_quota_mb))
        .flatten()
        .map(|(has, given)| crate::supervisor::disk_swap::keeps_its_size(sandbox_dir, has, given));
    let notice: Vec<_> = [notice, kept, homeless, elsewhere, of_old_run, too_large]
        .into_iter()
        .flatten()
        .collect();
    let notice = (!notice.is_empty()).then(|| notice.join(" "));
    Ok(ApplyPlan {
        name: config.sandbox.name.clone(),
        sandbox_dir: sandbox_dir.to_path_buf(),
        plan,
        rc,
        config_json,
        boot_env_json,
        own_env,
        extra_mounts_json,
        action,
        docker,
        running,
        desired_hash,
        notice,
        ends,
        only_folder,
        old_project,
        refused,
        home,
    })
}

/// The steps [`apply_planned`] performs (a seam so the sequence is testable).
pub trait ApplyBackend {
    /// Stop sandbox `name` (state in `dir`) and wait for it to stop.
    fn stop(&self, name: &str, dir: &Path) -> anyhow::Result<()>;
    /// Materialize the deploy plan into the sandbox state dir.
    fn materialize(
        &self,
        starting: &StartClaim,
        plan: &sandbox::deploy::DeployPlan,
    ) -> anyhow::Result<()>;
    /// Claim the start of the sandbox in `dir` ([`crate::starting`]), `stopped`
    /// by this apply a moment ago.
    fn claim(&self, dir: &Path, stopped: bool) -> anyhow::Result<StartClaim>;
    /// Make the home volume of the new sandbox in `dir`, and claim it for its start.
    fn make_home(&self, home: &home_volume::Home, dir: &Path)
        -> anyhow::Result<home_volume::Claim>;
    /// Spawn the supervisor.
    fn spawn(&self, sp: &SupervisorSpawn, starting: &StartClaim) -> anyhow::Result<Spawned>;
    /// Wait until the sandbox whose supervisor was `spawned` reports `Running`.
    fn wait_running(&self, name: &str, dir: &Path, spawned: &Spawned) -> anyhow::Result<()>;
    /// Stop a supervisor spawned by this apply whose start failed; returns
    /// what was done, for the error message.
    fn abort(&self, name: &str, pid: u32) -> String;
}

/// The real backend: the supervisor control socket, the on-disk plan and a
/// detached supervisor process spawned from `exe` (the default supervisor
/// executable when `None`, as `nanosb apply`).
#[derive(Debug, Clone, Default)]
pub struct SupervisorBackend {
    pub exe: Option<PathBuf>,
    /// For a copy of a home volume that is in use.
    pub flush: Option<home_volume::Flush>,
}

impl ApplyBackend for SupervisorBackend {
    fn make_home(
        &self,
        home: &home_volume::Home,
        dir: &Path,
    ) -> anyhow::Result<home_volume::Claim> {
        home_volume::make(home, dir, self.flush)
    }

    fn stop(&self, _name: &str, dir: &Path) -> anyhow::Result<()> {
        let client = SupervisorClient::at(dir.to_path_buf());
        client.stop(true).map_err(|e| anyhow::anyhow!("{}", e))?;
        wait_stopped(&client, STOP_WAIT_SECS);
        // Never stage files or respawn over a live VM: that would unlink its
        // exec socket and rewrite its agent.
        if client.life() == Life::Up {
            anyhow::bail!("sandbox is still running after {STOP_WAIT_SECS}s; not recreating it");
        }
        Ok(())
    }

    fn claim(&self, dir: &Path, stopped: bool) -> anyhow::Result<StartClaim> {
        use crate::starting::{claim, claim_within, STOPPED_WAIT};
        match stopped {
            true => claim_within(dir, STOPPED_WAIT),
            false => claim(dir),
        }
    }

    fn materialize(
        &self,
        starting: &StartClaim,
        plan: &sandbox::deploy::DeployPlan,
    ) -> anyhow::Result<()> {
        crate::agent::materialize_plan(starting, plan)
    }

    fn spawn(&self, sp: &SupervisorSpawn, starting: &StartClaim) -> anyhow::Result<Spawned> {
        let exe = match &self.exe {
            Some(exe) => exe.clone(),
            None => crate::agent::supervisor_exe_default()?,
        };
        // The VM a killed supervisor left.
        crate::supervisor::vm::end_orphan(&sp.sandbox_dir).map_err(anyhow::Error::msg)?;
        crate::agent::spawn_supervisor_with_pid(&exe, sp, starting)
    }

    fn wait_running(&self, _name: &str, dir: &Path, spawned: &Spawned) -> anyhow::Result<()> {
        crate::deploy::wait_for_running_at(
            &SupervisorClient::at(dir.to_path_buf()),
            spawned,
            Duration::from_secs(SUPERVISOR_START_TIMEOUT_SECS),
            &mut |_| {},
        )
    }

    fn abort(&self, name: &str, pid: u32) -> String {
        crate::agent::abort_spawned(&crate::agent::ControlStopper::default(), name, pid, None)
    }
}

/// Poll until the supervisor has stopped (no state, `Stopped` or `Error`) or
/// `timeout_secs` elapse; it returns either way.
pub fn wait_stopped(client: &SupervisorClient, timeout_secs: u64) {
    // And as long as a save of its work moves on (Windows).
    let mut wait =
        crate::supervisor::save_progress::StopWait::new(Duration::from_secs(timeout_secs));
    loop {
        match client.read_state() {
            None => return,
            Some(state) if matches!(state.state, SandboxState::Stopped | SandboxState::Error) => {
                return;
            }
            _ => {}
        }
        if wait.over(client.sandbox_dir()) {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// A failed [`apply_planned`]: the error, and the pid of a supervisor it
/// spawned (still running unless the apply aborted it).
#[derive(Debug)]
pub struct ApplyFailure {
    pub error: anyhow::Error,
    pub spawned: Option<u32>,
}

/// Apply a planned entry: nothing for [`ApplyAction::Unchanged`]; otherwise
/// stop it if it was running, materialize the plan (not for
/// [`ApplyAction::Started`]), spawn the supervisor with a `manifest` origin
/// (`manifest_path`, env key names only) and wait for `Running`. Returns the
/// spawned supervisor's pid (`None` when unchanged).
///
/// With `abort_on_failure`, a supervisor whose start failed after the spawn
/// is stopped again ([`ApplyBackend::abort`]) and the error says so;
/// `nanosb apply` leaves it be.
pub fn apply_planned(
    p: &ApplyPlan,
    manifest_path: &str,
    backend: &dyn ApplyBackend,
    abort_on_failure: bool,
) -> Result<Option<u32>, ApplyFailure> {
    apply_planned_on(p, manifest_path, backend, abort_on_failure, cfg!(windows))
}

/// [`apply_planned`] on Windows or not.
fn apply_planned_on(
    p: &ApplyPlan,
    manifest_path: &str,
    backend: &dyn ApplyBackend,
    abort_on_failure: bool,
    windows: bool,
) -> Result<Option<u32>, ApplyFailure> {
    let fail = |error: anyhow::Error| ApplyFailure {
        error,
        spawned: None,
    };
    if p.action == ApplyAction::Unchanged {
        return Ok(None);
    }
    // Before anything is stopped or written.
    let refuse_disk_loss = || {
        if let (true, Some(_), Some(project)) = (windows, &p.old_project, &p.rc.project) {
            name_project(&p.sandbox_dir, &project.path).map_err(fail)?;
        }
        crate::deploy::refuse_disk_loss_on(&p.sandbox_dir, &p.rc, windows)
            .map_err(|why| fail(anyhow::Error::msg(why)))
    };
    if p.running {
        refuse_disk_loss()?;
        backend.stop(&p.name, &p.sandbox_dir).map_err(fail)?;
    }
    // Held until it runs. Nothing is staged under one that runs again by now.
    let starting = backend.claim(&p.sandbox_dir, p.running).map_err(fail)?;
    if !p.running {
        // After the claim: that somebody else starts it is said first.
        refuse_disk_loss()?;
    }
    if p.action != ApplyAction::Started {
        backend.materialize(&starting, &p.plan).map_err(fail)?;
    }
    // Held until it runs.
    let home = p.home.as_ref();
    let home = home
        .map(|home| backend.make_home(home, &p.sandbox_dir))
        .transpose()
        .map_err(fail)?;
    // No VM runs now (stopped above, or never started).
    if let Err(e) = crate::deploy::materialize_docker(&p.rc, &starting, &p.docker) {
        if let Some(home) = home {
            home.give_up();
        }
        return Err(fail(e));
    }
    // From whatever folder it is started again.
    let manifest = std::path::absolute(manifest_path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| manifest_path.to_string());
    let mut origin = Origin::manifest(Some(manifest), p.rc.env.keys().cloned().collect());
    origin.own_env = p.own_env.clone();
    let sp = SupervisorSpawn {
        name: p.name.clone(),
        sandbox_dir: p.sandbox_dir.clone(),
        config_json: p.config_json.clone(),
        extra_mounts_json: p.extra_mounts_json.clone(),
        boot_env_json: p.boot_env_json.clone(),
        origin_json: origin.to_json(),
        timeout_secs: p.rc.timeout_secs,
    };
    // (Once it was spawned its record names the home, and the next apply starts it with
    // that.)
    let spawned = match backend.spawn(&sp, &starting) {
        Ok(spawned) => spawned,
        Err(e) => {
            if let Some(home) = home {
                home.give_up();
            }
            return Err(fail(e));
        }
    };
    let pid = spawned.pid;
    match backend.wait_running(&p.name, &p.sandbox_dir, &spawned) {
        Ok(()) => Ok(Some(pid)),
        Err(e) if abort_on_failure => {
            let cleanup = backend.abort(&p.name, pid);
            Err(ApplyFailure {
                error: anyhow::anyhow!("{e} ({cleanup})"),
                spawned: None,
            })
        }
        Err(error) => Err(ApplyFailure {
            error,
            spawned: Some(pid),
        }),
    }
}

#[cfg(test)]
#[path = "apply_tests.rs"]
mod tests;
