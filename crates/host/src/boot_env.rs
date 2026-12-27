//! The environment of a sandbox that is started again. Its values are in none
//! of its files, only their names and where they came from ([`Origin`]): each
//! start looks them up there, and says which it can't find.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use crate::deploy::Origin;

/// The variables of whoever looks an environment up.
#[derive(Clone, Copy)]
pub struct Host<'a> {
    get: &'a dyn Fn(&str) -> Option<String>,
    /// Asked for what `get` does not have, and no env file either.
    rest: &'a dyn Fn(&str) -> Option<String>,
    /// What it has now counts: it is whoever made the sandbox, and starts it. The
    /// variables of a helper may be older ones, or another project's.
    users: bool,
    /// It is the user's shell, whose variables they see.
    shell: bool,
}

impl<'a> Host<'a> {
    /// The shell in which the user starts the sandbox: what it has now counts.
    pub fn of_user(get: &'a dyn Fn(&str) -> Option<String>) -> Self {
        Self {
            get,
            rest: &|_| None,
            users: true,
            shell: true,
        }
    }

    /// An app that starts a sandbox which it made of a sandbox.yml: its process, as
    /// then, and its own stores for what is still missing.
    pub fn of_maker(
        get: &'a dyn Fn(&str) -> Option<String>,
        rest: &'a dyn Fn(&str) -> Option<String>,
    ) -> Self {
        Self {
            get,
            rest,
            users: true,
            shell: false,
        }
    }

    fn value(&self, name: &str) -> Option<String> {
        (self.get)(name).or_else(|| (self.rest)(name))
    }

    /// Any other process: a value counts only if it is the one of the last run.
    pub fn of_other(get: &'a dyn Fn(&str) -> Option<String>) -> Self {
        Self {
            get,
            rest: &|_| None,
            users: false,
            shell: false,
        }
    }
}

/// A variable of this process.
pub fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// What a start finds of the environment its sandbox had.
#[derive(Clone, Default)]
pub struct Found {
    pub env: HashMap<String, String>,
    /// Names without a value.
    pub missing: BTreeSet<String>,
    /// Names whose value was given by hand (or by a program). The host has a
    /// variable of that name, but nothing says that it is the same value.
    pub unsure: BTreeSet<String>,
    /// An earlier version started it and did not record whether it had an
    /// environment, or not its names. It starts, with [`unknown_notice`].
    pub unnamed: bool,
    /// Why a file it came from can't be read.
    pub problems: Vec<String>,
    /// Names of a sandbox.yml with another value than in the last run, which came from
    /// where the app looks last ([`Host::of_maker`]).
    pub moved: BTreeSet<String>,
    /// It was looked up for a user in their shell ([`Host::of_user`]).
    pub users: bool,
}

// Names only: a value never gets into a log.
impl std::fmt::Debug for Found {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Found")
            .field("env", &self.env.keys().collect::<BTreeSet<_>>())
            .field("missing", &self.missing)
            .field("unsure", &self.unsure)
            .field("unnamed", &self.unnamed)
            .field("problems", &self.problems)
            .field("moved", &self.moved)
            .finish()
    }
}

impl Found {
    /// What of the names on record has no value, or `None` when all have one.
    pub fn lacks(&self) -> Option<String> {
        let list = |names: &BTreeSet<String>| {
            let said = names.iter().map(|name| match name.as_str() {
                REGISTRY_LOGIN => format!("the registry login ({REGISTRY_LOGIN})"),
                name => name.to_string(),
            });
            said.collect::<Vec<_>>().join(", ")
        };
        let mut said = Vec::new();
        if !self.missing.is_empty() {
            said.push(format!("no value for {}", list(&self.missing)));
        }
        if !self.unsure.is_empty() {
            let names = list(&self.unsure);
            said.push(match self.users {
                true => {
                    format!("{names} is set here, but perhaps not to the value the sandbox had")
                }
                // (Whoever reads this does not see that process's variables.)
                false => format!("the value of {names} may have changed since its last run"),
            });
        }
        if said.is_empty() {
            return None;
        }
        said.extend(self.problems.iter().cloned());
        Some(said.join("; "))
    }

    /// What starts the sandbox `name` of `origin` in a terminal with the values its
    /// variables have there. A name with a source on record is looked up there.
    pub fn restart_command(&self, name: &str, origin: &Origin) -> String {
        let has_source = |k: &String| {
            !origin.given_keys.contains(k)
                && (origin.host_keys.contains(k) || origin.source == "manifest")
        };
        let mut said = "nanosb restart".to_string();
        for k in self.unsure.iter().filter(|k| !has_source(k)) {
            said.push_str(&format!(" -e {k}"));
        }
        for k in &self.missing {
            said.push_str(&format!(" -e {k}=VALUE"));
        }
        format!("{said} {}", shell_word(name))
    }
}

/// `name` as one word of a command to type.
pub fn shell_word(name: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "-_.".contains(c);
    if !name.is_empty() && name.chars().all(plain) {
        return name.to_string();
    }
    // (PowerShell has another way to say a quote.)
    let quote = if cfg!(windows) { "''" } else { r"'\''" };
    format!("'{}'", name.replace('\'', quote))
}

/// The runtime's variable for the `registry` of a spec, which the user never set by
/// that name.
const REGISTRY_LOGIN: &str = runtime_config::DOCKER_AUTH_ENV;

/// How the sandbox in `dir` was started last (none: nothing says).
pub fn origin(dir: &Path) -> Origin {
    std::fs::read(dir.join("origin.json"))
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default()
}

/// What the user has to know of a sandbox that runs, but whose environment nobody
/// knows ([`Origin::env_unknown`]).
pub fn unknown_notice(dir: &Path) -> Option<String> {
    let name = shell_word(&dir.file_name().unwrap_or_default().to_string_lossy());
    origin(dir).env_unknown.then(|| {
        format!(
            "An earlier version made this sandbox and did not record which environment variables it had, if any: they are not set now. If it needs some, stop it, then give them with `nanosb restart -e NAME=VALUE {name}` or `nanosb restart --env-file FILE {name}`."
        )
    })
}

/// The digest of the environment in a recorded config hash.
fn digest_of(config_hash: &str) -> Option<&str> {
    config_hash.split_once("+env:").map(|(_, env)| env)
}

/// Record in the folder `dir` of a new fork that it was made from the sandbox
/// `source`, whose files it still has.
pub fn forked(dir: &Path, source: &str) -> std::io::Result<()> {
    let state = crate::supervisor::client::SupervisorClient::at(dir.to_path_buf()).read_state();
    let mut origin = origin(dir);
    if let Some(state) = state {
        origin.env_digest = digest_of(&state.config_hash).map(str::to_string);
    }
    // (Of a fork of a fork: the first one, which its sandbox.yml names.)
    origin.forked_from.get_or_insert_with(|| source.to_string());
    std::fs::write(dir.join("origin.json"), origin.to_json())
}

/// Look up the environment the sandbox in `dir` had: `given` by whoever starts it
/// now, else where it came from, with the variables of the `host`.
///
/// A value that was given by hand has no source. It is taken from the host only if
/// the whole environment is then the last run's, by the keyed digest in
/// `state.json`: another program's variable of the same name is not it. So is every
/// value of a host that is not the user's shell ([`Host::of_other`]).
pub fn find(dir: &Path, given: Option<&HashMap<String, String>>, host: Host<'_>) -> Found {
    let last_run = crate::supervisor::client::SupervisorClient::at(dir.to_path_buf()).read_state();
    let salt = crate::apply::read_env_salt(dir);
    let origin = origin(dir);
    let recorded = match last_run {
        Some(state) => digest_of(&state.config_hash).map(str::to_string),
        None => origin.env_digest.clone(),
    };
    let is_last_run = |env: &HashMap<String, String>| -> Option<bool> {
        Some(crate::apply::env_digest(salt.as_ref()?, env) == *recorded.as_ref()?)
    };
    let found = find_in(dir, &origin, given, host, &is_last_run);
    if crate::deploy::save_only_asked(dir, std::time::SystemTime::now()) {
        // No workload runs in this start.
        return Found {
            env: found.env,
            ..Found::default()
        };
    }
    found
}

fn find_in(
    dir: &Path,
    origin: &Origin,
    given: Option<&HashMap<String, String>>,
    host: Host<'_>,
    is_last_run: &dyn Fn(&HashMap<String, String>) -> Option<bool>,
) -> Found {
    let mut found = Found {
        users: host.shell,
        ..Found::default()
    };
    // Values of a host that may not be the user's: used only if they are the last
    // run's.
    let mut doubtful = HashMap::new();
    if origin.source == "manifest" {
        from_manifest(dir, origin, host, &mut found, &mut doubtful);
    }
    from_flags(origin, host, &mut found, &mut doubtful);
    let own = origin.own_env.iter().map(|(k, v)| (k.clone(), v.clone()));
    found.env.extend(own);
    if let Some(given) = given {
        found.env.extend(given.clone());
    }
    if found.env.contains_key(REGISTRY_LOGIN) {
        // Where the guest's agent puts it.
        let at = runtime_config::DOCKER_CONFIG_DIR.to_string();
        found.env.entry("DOCKER_CONFIG".into()).or_insert(at);
    }
    let named = !origin.env_keys.is_empty() || origin.names_env || origin.source == "manifest";
    let had_none = !origin.env_unknown && is_last_run(&found.env) == Some(true);
    found.unnamed = !named && given.is_none() && !had_none;
    if !origin.names_env {
        // Earlier versions recorded these too, as if they were the user's.
        for (name, value) in plan_constants() {
            if origin.env_keys.contains(&name) {
                found.env.entry(name).or_insert(value);
            }
        }
    }

    let lost: Vec<&String> = origin
        .env_keys
        .iter()
        .filter(|k| !found.env.contains_key(*k))
        .collect();
    // One the file or the host no longer has is gone, whatever else has its name.
    let from_host = |k: &String| match doubtful.get(k) {
        Some(value) => Some(value.clone()),
        None if origin.given_keys.contains(k) => host.value(k),
        None if origin.source == "manifest" || origin.host_keys.contains(k) => None,
        None if of_file(origin, k) => None,
        None => host.value(k),
    };
    let mut trial = found.env.clone();
    trial.extend(
        lost.iter()
            .filter_map(|k| Some(((*k).clone(), from_host(k)?))),
    );
    // (The last run may have been one without them.)
    let whole = origin.env_keys.iter().all(|k| trial.contains_key(k));
    if is_last_run(&trial) == Some(true) {
        found.moved.clear();
    }
    if lost.is_empty() || (whole && is_last_run(&trial) == Some(true)) {
        found.env = trial;
        return found;
    }
    for k in lost {
        match from_host(k) {
            Some(_) => found.unsure.insert(k.clone()),
            None => found.missing.insert(k.clone()),
        };
    }
    found
}

/// Whether `name` was in an env file, and nowhere else.
fn of_file(origin: &Origin, name: &String) -> bool {
    origin.names_env && !origin.env_files.is_empty() && !origin.given_keys.contains(name)
}

/// `nanosb run`: its files, then `-e NAME`. A `-e NAME=VALUE` is nowhere.
/// (A restart takes them too, of any sandbox.)
fn from_flags(
    origin: &Origin,
    host: Host<'_>,
    found: &mut Found,
    doubtful: &mut HashMap<String, String>,
) {
    for file in &origin.env_files {
        if Path::new(file).is_relative() {
            // The current folder may have another file of that name.
            found.problems.push(format!(
                "an earlier version saved its env file as `{file}`, without the folder"
            ));
            continue;
        }
        match crate::deploy::read_env_file(file) {
            Ok(vars) => found.env.extend(vars),
            Err(e) => found.problems.push(e.to_string()),
        }
    }
    for name in origin.given_keys.iter().chain(&origin.host_keys) {
        found.env.remove(name);
        doubtful.remove(name);
    }
    for name in &origin.host_keys {
        if let Some(value) = host.value(name) {
            let to = match host.users {
                true => &mut found.env,
                false => &mut *doubtful,
            };
            to.insert(name.clone(), value);
        }
    }
}

/// `nanosb apply`: what its sandbox.yml says now, for the names it had.
fn from_manifest(
    dir: &Path,
    origin: &Origin,
    host: Host<'_>,
    found: &mut Found,
    doubtful: &mut HashMap<String, String>,
) {
    let Some(path) = origin.manifest_path.as_deref() else {
        return;
    };
    if Path::new(path).is_relative() {
        // The current folder may have another file of that name.
        return found.problems.push(format!(
            "an earlier version saved its file as `{path}`, without the folder: run `nanosb apply -f` with it once"
        ));
    }
    let folder = dir.file_name().unwrap_or_default().to_string_lossy();
    let name = origin.forked_from.as_deref().unwrap_or(&folder);
    type Get<'a> = &'a dyn Fn(&str) -> Option<String>;
    let read = |get: Get<'_>, rest: Get<'_>| {
        let (config, problems) = sandbox::manifest_sandbox(Path::new(path), name, get, rest)?;
        // With what the agent's plan adds to it (no files are written).
        let plan = crate::agent::deploy_plan_for(&config, dir);
        let (_, rc) = plan.map_err(|e| e.to_string())?;
        let mut env = rc.env;
        env.retain(|k, _| origin.env_keys.contains(k));
        Ok::<_, String>((env, problems))
    };
    let env = match read(host.get, host.rest) {
        Ok((env, problems)) => {
            found.problems = problems;
            env
        }
        Err(e) => return found.problems.push(e),
    };
    if host.users {
        if !host.shell {
            // What only the last place looked in had.
            let without = read(host.get, &|_| None).map(|(env, _)| env);
            let without = without.unwrap_or_default();
            let moved = env.iter().filter(|(k, v)| without.get(*k) != Some(v));
            found.moved = moved.map(|(k, _)| k.clone()).collect();
        }
        found.env = env;
        return;
    }
    // Which of them the host has a part in.
    let without = read(&|_| None, &|_| None)
        .map(|(env, _)| env)
        .unwrap_or_default();
    for (name, value) in env {
        match without.get(&name) == Some(&value) {
            true => found.env.insert(name, value),
            false => doubtful.insert(name, value),
        };
    }
}

/// What the plan of an agent sets to the same value for everybody.
fn plan_constants() -> HashMap<String, String> {
    use sandbox::{AgentType, Permissions};
    let of = |agent| {
        sandbox::deploy::AgentCommandBuilder::build_env(
            &agent,
            false,
            Permissions::Default,
            &HashMap::new(),
        )
    };
    let mut all = of(AgentType::Claude);
    all.extend(of(AgentType::Cursor));
    all
}

/// The variables of `env` that the plan of the agent in `config` set itself, such
/// as `TMPDIR`: the same for everybody, so their values are saved.
pub fn own_env(
    config: &sandbox::AgentSandboxConfig,
    env: &HashMap<String, String>,
) -> BTreeMap<String, String> {
    let user = &config.sandbox.env;
    let mut own: BTreeMap<String, String> = env
        .iter()
        .filter(|(k, v)| user.get(*k) != Some(v))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    // Goose's provider and model are derived from the agent's model, unless the
    // user named others.
    if config.agent_type == Some(sandbox::AgentType::Goose) {
        const GOOSE: [&str; 2] = ["GOOSE_PROVIDER", "GOOSE_MODEL"];
        let mut derived = user.clone();
        derived.retain(|k, _| !GOOSE.contains(&k.as_str()));
        crate::agent::resolve_goose_env(&mut derived, config.model.as_deref());
        for k in GOOSE {
            if let Some(v) = derived.get(k).filter(|v| user.get(k) == Some(v)) {
                own.insert(k.to_string(), v.clone());
            }
        }
    }
    own
}

#[cfg(test)]
#[path = "boot_env_tests.rs"]
mod tests;
