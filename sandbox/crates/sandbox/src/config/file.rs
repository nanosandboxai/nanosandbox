//! Sandbox config file (sandbox.yml) parsing and merge logic.

use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;

use runtime_config::{
    Mount, MountType, NetworkConfig, NetworkMode, NetworkScope, PortMapping, ProjectConfig,
    SandboxConfig, WorkspaceMode,
};

use super::{AgentSandboxConfig, ClaudeSettings, McpServerConfig};

/// Represents a parsed `sandbox.yml` file.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SandboxFile {
    /// Default configuration inherited by all sandboxes.
    #[serde(default)]
    pub defaults: SandboxDefaults,
    /// Named sandbox definitions.
    #[serde(default)]
    pub sandboxes: HashMap<String, SandboxDefinition>,
}

/// Defaults block — all fields optional to allow partial override.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SandboxDefaults {
    pub image: Option<String>,
    pub cpus: Option<u32>,
    pub memory: Option<u32>,
    pub timeout: Option<u32>,
    pub disk: Option<u64>,
    pub max_pids: Option<u32>,
    /// Run agent commands as root inside the guest VM.
    /// Accepts both snake_case (`run_as_root`) and camelCase (`runAsRoot`).
    #[serde(alias = "runAsRoot")]
    pub run_as_root: Option<bool>,
    #[serde(default)]
    pub env: Option<HashMap<String, String>>,
    /// Path to a .env file to load environment variables from.
    pub env_file: Option<String>,
    pub network: Option<NetworkDef>,
    pub mounts: Option<Vec<MountDef>>,
    pub mcp: Option<HashMap<String, McpServerConfig>>,
    pub project: Option<ProjectDef>,
    /// Agent definition name from registry.
    pub agent: Option<String>,
    /// Skill names from registry.
    pub skills: Option<Vec<String>>,
    /// Enable auto/headless mode.
    pub auto_mode: Option<bool>,
    /// Run the agent interactively on a TTY console (default false = headless).
    pub interactive: Option<bool>,
    /// Agent permission level.
    pub permissions: Option<super::Permissions>,
    /// Task prompt for headless mode.
    pub prompt: Option<String>,
    /// Model identifier (e.g., "claude-sonnet-4-5-20250929"). Inherited by sandboxes.
    pub model: Option<String>,
    /// Claude-specific settings (theme, etc.).
    pub claude: Option<ClaudeSettingsDef>,
    /// Host project sharing mode (`isolated` default, `shared` legacy).
    pub workspace: Option<WorkspaceDef>,
    pub docker: Option<DockerDef>,
    /// Activity monitoring (per-sandbox REPLACES defaults).
    pub monitor: Option<MonitorDef>,
    /// Working directory for the guest command (default: the guest home).
    pub workdir: Option<String>,
    /// Inline agent-native config files (guest-relative keys, verbatim bodies).
    pub agent_config: Option<HashMap<String, String>>,
}

/// Per-sandbox definition — same fields as defaults plus a name override.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SandboxDefinition {
    /// Display name override (defaults to the map key).
    pub name: Option<String>,
    pub image: Option<String>,
    pub cpus: Option<u32>,
    pub memory: Option<u32>,
    pub timeout: Option<u32>,
    pub disk: Option<u64>,
    pub max_pids: Option<u32>,
    /// Run agent commands as root inside the guest VM.
    /// Accepts both snake_case (`run_as_root`) and camelCase (`runAsRoot`).
    #[serde(alias = "runAsRoot")]
    pub run_as_root: Option<bool>,
    #[serde(default)]
    pub env: Option<HashMap<String, String>>,
    /// Path to a .env file to load environment variables from.
    pub env_file: Option<String>,
    pub network: Option<NetworkDef>,
    pub mounts: Option<Vec<MountDef>>,
    pub mcp: Option<HashMap<String, McpServerConfig>>,
    pub project: Option<ProjectDef>,
    /// Agent definition name from registry.
    pub agent: Option<String>,
    /// Skill names from registry.
    pub skills: Option<Vec<String>>,
    /// Enable auto/headless mode.
    pub auto_mode: Option<bool>,
    /// Run the agent interactively on a TTY console (default false = headless).
    pub interactive: Option<bool>,
    /// Agent permission level.
    pub permissions: Option<super::Permissions>,
    /// Task prompt for headless mode.
    pub prompt: Option<String>,
    /// Agent type (determines CLI command and config format). Per-sandbox only.
    #[serde(rename = "type")]
    pub agent_type: Option<String>,
    /// Model identifier (e.g., "claude-sonnet-4-5-20250929").
    pub model: Option<String>,
    /// Claude-specific settings (theme, etc.).
    pub claude: Option<ClaudeSettingsDef>,
    /// Host project sharing mode (`isolated` default, `shared` legacy).
    pub workspace: Option<WorkspaceDef>,
    pub docker: Option<DockerDef>,
    /// Activity monitoring (per-sandbox REPLACES defaults).
    pub monitor: Option<MonitorDef>,
    /// Working directory for the guest command (default: the guest home).
    pub workdir: Option<String>,
    /// Inline agent-native config files (guest-relative keys, verbatim bodies).
    pub agent_config: Option<HashMap<String, String>>,
}

/// Host project sharing mode in YAML.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceDef {
    pub mode: Option<WorkspaceMode>,
    /// Give each boot a CoW clone of the rootfs (default false).
    pub fresh_rootfs: Option<bool>,
}

/// Network configuration in YAML.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkDef {
    pub enabled: Option<bool>,
    pub mode: Option<NetworkMode>,
    pub scope: Option<NetworkScope>,
    pub ports: Option<Vec<String>>,
    pub dns: Option<Vec<String>>,
}

/// Docker-in-VM configuration in YAML.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct DockerDef {
    pub enabled: Option<bool>,
    pub runtime: Option<runtime_config::DockerRuntime>,
    pub storage_driver: Option<runtime_config::DockerStorageDriver>,
    pub data_size_bytes: Option<u64>,
    pub network: Option<runtime_config::DockerNetwork>,
    pub daemon_json: Option<HashMap<String, serde_json::Value>>,
    pub preload_images: Option<Vec<String>>,
    pub rootless: Option<bool>,
    pub socket: Option<String>,
}

/// Activity-monitoring configuration in YAML. No export destination can be
/// set here (spec 10A.1): unknown fields are rejected.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct MonitorDef {
    pub enabled: Option<bool>,
    /// Alias for `layers.pty`; setting both to different values is an error.
    pub pty: Option<bool>,
    /// Which layers run; every unset layer is on.
    pub layers: Option<MonitorLayersDef>,
    /// Deprecated and ignored: accepted so old files still load.
    pub require: Option<Vec<runtime_config::MonitorSource>>,
    pub keep: Option<bool>,
    pub max_size_bytes: Option<u64>,
    pub redact: Option<MonitorRedactDef>,
}

/// `monitor.layers` in YAML. Every field is optional: an unset layer stays
/// unset (on unless a host policy default says otherwise).
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct MonitorLayersDef {
    pub net: Option<bool>,
    pub fs: Option<bool>,
    pub proc: Option<bool>,
    pub exec: Option<bool>,
    pub pty: Option<bool>,
    pub console: Option<bool>,
}

/// `monitor.redact` in YAML.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct MonitorRedactDef {
    pub extra_patterns: Option<Vec<String>>,
}

/// Mount definition in YAML.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MountDef {
    pub host: String,
    pub container: String,
    #[serde(default)]
    pub readonly: bool,
    #[serde(default, rename = "type")]
    pub mount_type: Option<MountType>,
}

/// Claude-specific settings in YAML.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaudeSettingsDef {
    /// UI theme: "dark", "light", "dark-ansi", "light-ansi",
    /// "dark-colorblind", or "light-colorblind".
    pub theme: Option<String>,
}

/// Project mount definition in YAML.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectDef {
    pub path: Option<String>,
    pub branch: Option<String>,
    pub mount_point: Option<String>,
    pub auto_sync: Option<bool>,
}

/// Parse a sandbox.yml string into a SandboxFile.
pub fn parse_sandbox_file(content: &str) -> Result<SandboxFile, String> {
    serde_yaml::from_str(content).map_err(|e| format!("Failed to parse sandbox.yml: {}", e))
}

/// Expand `${VAR}` references in a string from the host environment.
/// Returns an error if a referenced variable is not set.
pub fn expand_env_vars(input: &str) -> Result<String, String> {
    expand_env_vars_with(input, &|name| std::env::var(name).ok())
}

/// [`expand_env_vars`] reading variables through `lookup` instead of the
/// process environment.
pub fn expand_env_vars_with(
    input: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<String, String> {
    let mut result = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '$' && chars.peek() == Some(&'{') {
            chars.next(); // consume '{'
            let mut var_name = String::new();
            loop {
                match chars.next() {
                    Some('}') => break,
                    Some(ch) => var_name.push(ch),
                    None => {
                        return Err(format!("Unterminated variable reference: ${{{}", var_name))
                    }
                }
            }
            match lookup(&var_name) {
                Some(val) => result.push_str(&val),
                None => return Err(format!("Environment variable '{}' is not set", var_name)),
            }
        } else {
            result.push(c);
        }
    }

    Ok(result)
}

/// Expand `${VAR}` references that are set in the host environment and leave
/// the others as written.
///
/// Used for MCP `env`, `headers` and `url`: before expansion existed these
/// values reached the agent's config verbatim, and several agents expand
/// `${VAR}` themselves from the guest environment, so an unset host variable
/// must not become an error.
pub fn expand_env_vars_lenient(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("${") {
        result.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find('}') {
            Some(end) => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(val) if !name.is_empty() => result.push_str(&val),
                    _ => result.push_str(&rest[start..start + 2 + end + 1]),
                }
                rest = &after[end + 1..];
            }
            None => {
                result.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    result.push_str(rest);
    result
}

/// Load environment variables from a .env file.
///
/// Lines are parsed as KEY=VALUE. Empty lines and lines starting with `#` are
/// skipped. The path is resolved relative to `config_dir` if not absolute.
pub fn load_env_file(path: &str, config_dir: &Path) -> Result<HashMap<String, String>, String> {
    let resolved = resolve_config_path(path, config_dir);

    let content = std::fs::read_to_string(&resolved)
        .map_err(|e| format!("Failed to read env_file '{}': {}", resolved.display(), e))?;

    let mut vars = HashMap::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            vars.insert(key.trim().to_string(), value.trim().to_string());
        }
    }
    Ok(vars)
}

/// Parse a port string like "8080:80" or "3000:3000/udp" into a PortMapping.
fn parse_port(s: &str) -> Result<PortMapping, String> {
    let (port_part, proto) = if let Some((p, pr)) = s.rsplit_once('/') {
        (p, pr.to_string())
    } else {
        (s, "tcp".to_string())
    };

    let (host, container) = port_part
        .split_once(':')
        .ok_or_else(|| format!("Invalid port mapping '{}': expected host:container", s))?;

    let host_port: u16 = host
        .parse()
        .map_err(|_| format!("Invalid host port '{}' in '{}'", host, s))?;
    let container_port: u16 = container
        .parse()
        .map_err(|_| format!("Invalid container port '{}' in '{}'", container, s))?;

    Ok(PortMapping {
        host_port,
        container_port,
        protocol: proto,
        bind_address: None,
    })
}

/// Resolve a SandboxFile into a list of (sandbox_key, AgentSandboxConfig) pairs.
///
/// `config_dir` is the directory containing the sandbox.yml file: relative
/// `project.path` and `mounts` paths start there, and become whole paths.
pub fn resolve_sandbox_configs(
    file: &SandboxFile,
    config_dir: &Path,
) -> Result<Vec<(String, AgentSandboxConfig)>, String> {
    resolve_with_scope(file, config_dir, &mut EnvFileScope::Process)
}

/// `env_file` values not already in the process environment, which
/// [`resolve_sandbox_configs_isolated`] uses for `${VAR}` expansion in
/// place of exporting them.
pub type EnvFileVars = HashMap<String, String>;

/// [`resolve_sandbox_configs`] without touching the process environment:
/// `env_file` values are kept in a local overlay for `${VAR}` expansion
/// (process environment first, as when they are exported only if unset)
/// and returned, so a caller can expand later references (e.g. registry MCP
/// env) the same way. For long-lived multi-threaded hosts (the desktop app).
pub fn resolve_sandbox_configs_isolated(
    file: &SandboxFile,
    config_dir: &Path,
) -> Result<(Vec<(String, AgentSandboxConfig)>, EnvFileVars), String> {
    let mut scope = EnvFileScope::Local(HashMap::new());
    let configs = resolve_with_scope(file, config_dir, &mut scope)?;
    let EnvFileScope::Local(vars) = scope else {
        unreachable!("the scope stays local")
    };
    Ok((configs, vars))
}

/// The entry `name` of the config file at `path`, for a start of a sandbox that it
/// made: variables of its `env` whose value can't be had any more (an unset
/// `${VAR}`, an `env_file` that is gone) are left out, and why is returned. `host`
/// looks up variables in place of the process environment, and `rest` those that
/// neither it nor an `env_file` has.
pub fn manifest_sandbox(
    path: &Path,
    name: &str,
    host: &dyn Fn(&str) -> Option<String>,
    rest: &dyn Fn(&str) -> Option<String>,
) -> Result<(AgentSandboxConfig, Vec<String>), String> {
    let content = std::fs::read_to_string(path)
        .map_err(|e| format!("Failed to read {}: {}", path.display(), e))?;
    let mut file = parse_sandbox_file(&content)?;
    file.sandboxes
        .retain(|key, def| def.name.as_deref().unwrap_or(key) == name);
    let mut scope = EnvFileScope::Restart {
        vars: HashMap::new(),
        host,
        rest,
        problems: Vec::new(),
    };
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut configs = resolve_with_scope(&file, dir, &mut scope)?;
    let EnvFileScope::Restart { problems, .. } = scope else {
        unreachable!("the scope stays what it is")
    };
    match (configs.pop(), configs.is_empty()) {
        (Some((_, config)), true) => Ok((config, problems)),
        (None, _) => Err(format!("{} has no sandbox '{name}'", path.display())),
        _ => Err(format!(
            "Sandbox name '{name}' is defined more than once in {}",
            path.display()
        )),
    }
}

/// Where `env_file` values go so `${VAR}` in `env:` resolves.
enum EnvFileScope<'a> {
    /// Exported into the process environment when unset (the CLI).
    Process,
    /// Kept in a local overlay (never exported).
    Local(EnvFileVars),
    /// As `Local`, with another lookup than the process environment, and what
    /// can't be had noted instead of refused ([`manifest_sandbox`]).
    Restart {
        vars: EnvFileVars,
        host: &'a dyn Fn(&str) -> Option<String>,
        rest: &'a dyn Fn(&str) -> Option<String>,
        problems: Vec<String>,
    },
}

impl EnvFileScope<'_> {
    fn absorb(&mut self, vars: &HashMap<String, String>) {
        for (k, v) in vars {
            let set = match self {
                EnvFileScope::Restart { host, .. } => host(k).is_some(),
                _ => std::env::var(k).is_ok(),
            };
            if set {
                continue;
            }
            match self {
                EnvFileScope::Process => std::env::set_var(k, v),
                EnvFileScope::Local(local) | EnvFileScope::Restart { vars: local, .. } => {
                    local.entry(k.clone()).or_insert_with(|| v.clone());
                }
            }
        }
    }

    fn expand(&self, input: &str) -> Result<String, String> {
        match self {
            EnvFileScope::Process => expand_env_vars(input),
            EnvFileScope::Local(local) => expand_env_vars_with(input, &|name| {
                std::env::var(name)
                    .ok()
                    .or_else(|| local.get(name).cloned())
            }),
            EnvFileScope::Restart {
                vars, host, rest, ..
            } => expand_env_vars_with(input, &|name| {
                let of_file = || vars.get(name).cloned();
                host(name).or_else(of_file).or_else(|| rest(name))
            }),
        }
    }

    /// Add an `env_file`, then the `env` beside it, to `env`.
    fn merge(
        &mut self,
        env: &mut HashMap<String, String>,
        env_file: Option<&str>,
        vars: Option<&HashMap<String, String>>,
        config_dir: &Path,
    ) -> Result<(), String> {
        if let Some(path) = env_file {
            match load_env_file(path, config_dir) {
                Ok(file_vars) => {
                    self.absorb(&file_vars);
                    env.extend(file_vars);
                }
                Err(why) => self.lacks(why)?,
            }
        }
        for (k, v) in vars.into_iter().flatten() {
            match self.expand(v) {
                Ok(v) => drop(env.insert(k.clone(), v)),
                Err(why) => {
                    self.lacks(why)?;
                    env.remove(k);
                }
            }
        }
        Ok(())
    }

    fn lacks(&mut self, why: String) -> Result<(), String> {
        match self {
            EnvFileScope::Restart { problems, .. } => {
                problems.push(why);
                Ok(())
            }
            _ => Err(why),
        }
    }
}

fn resolve_with_scope(
    file: &SandboxFile,
    config_dir: &Path,
    scope: &mut EnvFileScope<'_>,
) -> Result<Vec<(String, AgentSandboxConfig)>, String> {
    let mut results = Vec::new();
    // What is saved must mean the same folder wherever it is read.
    let config_dir = &whole_dir(config_dir)?;

    for (key, def) in &file.sandboxes {
        let defaults = &file.defaults;
        let name = def.name.clone().unwrap_or_else(|| key.clone());
        validate_name(&name)?;
        let mut config = SandboxConfig {
            name,
            ..SandboxConfig::default()
        };
        let mut agent_config = AgentSandboxConfig::default();

        // Image (required after merge). Bare names like "claude" are normalized
        // to the agents registry (ghcr.io/nanosandboxai/nanosandbox/claude:latest).
        config.image = def
            .image
            .clone()
            .or_else(|| defaults.image.clone())
            .map(|img| super::normalize_image(&img))
            .ok_or_else(|| {
                format!(
                    "Sandbox '{}' has no image defined (not in sandbox or defaults)",
                    key
                )
            })?;

        // Scalar fields: per-sandbox > defaults > SandboxConfig::default()
        if let Some(cpus) = def.cpus.or(defaults.cpus) {
            config.cpus = cpus;
        }
        if let Some(memory) = def.memory.or(defaults.memory) {
            config.memory_mb = memory;
        }
        if let Some(timeout) = def.timeout.or(defaults.timeout) {
            config.timeout_secs = timeout;
        }
        if let Some(disk) = def.disk.or(defaults.disk) {
            config.disk_quota_mb = disk;
        }
        if let Some(max_pids) = def.max_pids.or(defaults.max_pids) {
            config.max_pids = max_pids;
        }
        if let Some(run_as_root) = def.run_as_root.or(defaults.run_as_root) {
            config.run_as_root = run_as_root;
        }
        if let Some(mode) = def
            .workspace
            .as_ref()
            .and_then(|w| w.mode)
            .or_else(|| defaults.workspace.as_ref().and_then(|w| w.mode))
        {
            config.workspace_mode = mode;
            agent_config.own_disk = mode == WorkspaceMode::Isolated;
        }
        if let Some(fr) = def
            .workspace
            .as_ref()
            .and_then(|w| w.fresh_rootfs)
            .or_else(|| defaults.workspace.as_ref().and_then(|w| w.fresh_rootfs))
        {
            config.fresh_rootfs = fr;
        }
        if let Some(wd) = def.workdir.clone().or_else(|| defaults.workdir.clone()) {
            config.workdir = wd;
        }

        // Env vars merge order: defaults env_file → defaults env → per-sandbox env_file → per-sandbox env
        // env_file vars are injected into the process environment so that ${VAR} references
        // in env: sections resolve correctly without requiring the user to export them first.
        // (The isolated variant keeps them in a local overlay instead.)
        let mut env = HashMap::new();
        for (file, vars) in [
            (&defaults.env_file, &defaults.env),
            (&def.env_file, &def.env),
        ] {
            scope.merge(&mut env, file.as_deref(), vars.as_ref(), config_dir)?;
        }
        config.env = env;

        // Deprecation warning: check if any env var keys look like secrets
        let secret_suffixes = ["_KEY", "_TOKEN", "_SECRET", "_PASSWORD", "_CREDENTIAL"];
        for k in config.env.keys() {
            let upper = k.to_uppercase();
            if secret_suffixes.iter().any(|suffix| upper.ends_with(suffix)) {
                tracing::warn!(
                    "Sandbox '{}': env var '{}' looks like a secret. Consider using the 'secrets:' config section instead.",
                    key, k
                );
            }
        }

        // Network: per-sandbox overrides defaults at field level
        let net_def = def.network.as_ref();
        let net_defaults = defaults.network.as_ref();
        if net_def.is_some() || net_defaults.is_some() {
            let mut net = NetworkConfig::default();
            // Apply defaults first
            if let Some(nd) = net_defaults {
                if let Some(enabled) = nd.enabled {
                    net.enabled = enabled;
                }
                if let Some(mode) = nd.mode {
                    net.mode = mode;
                }
                if let Some(scope) = nd.scope {
                    net.scope = scope;
                }
                if let Some(ref ports) = nd.ports {
                    for p in ports {
                        net.port_mappings.push(parse_port(p)?);
                    }
                }
                if let Some(ref dns) = nd.dns {
                    net.dns = dns.clone();
                }
            }
            // Apply per-sandbox overrides
            if let Some(nd) = net_def {
                if let Some(enabled) = nd.enabled {
                    net.enabled = enabled;
                }
                if let Some(mode) = nd.mode {
                    net.mode = mode;
                }
                if let Some(scope) = nd.scope {
                    net.scope = scope;
                }
                if let Some(ref ports) = nd.ports {
                    // Per-sandbox ports REPLACE defaults
                    net.port_mappings.clear();
                    for p in ports {
                        net.port_mappings.push(parse_port(p)?);
                    }
                }
                if let Some(ref dns) = nd.dns {
                    net.dns = dns.clone();
                }
            }
            config.network = net;
        }

        // Docker: per-sandbox REPLACES defaults (no field-level merge).
        // When present, start from DockerConfig::default() and override each
        // explicitly-set field.
        let docker_def = def.docker.as_ref().or(defaults.docker.as_ref());
        if let Some(dd) = docker_def {
            let mut docker = runtime_config::DockerConfig::default();
            if let Some(enabled) = dd.enabled {
                docker.enabled = enabled;
            }
            if let Some(rt) = dd.runtime {
                docker.runtime = rt;
            }
            if let Some(storage_driver) = dd.storage_driver {
                docker.storage_driver = storage_driver;
            }
            if let Some(data_size_bytes) = dd.data_size_bytes {
                if data_size_bytes == 0 {
                    return Err(format!(
                        "Sandbox '{}': docker.data_size_bytes must be greater than 0",
                        key,
                    ));
                }
                docker.data_size_bytes = data_size_bytes;
            }
            if let Some(network) = dd.network {
                docker.network = network;
            }
            if let Some(ref daemon_json) = dd.daemon_json {
                docker.daemon_json = daemon_json.clone();
            }
            if let Some(ref preload_images) = dd.preload_images {
                docker.preload_images = preload_images.clone();
            }
            if let Some(rootless) = dd.rootless {
                docker.rootless = rootless;
            }
            if let Some(ref socket) = dd.socket {
                docker.socket = socket.clone();
            }
            docker
                .validate()
                .map_err(|e| format!("Sandbox '{}': {}", key, e))?;
            config.docker = Some(docker);
        }

        // Monitor: per-sandbox REPLACES defaults (same rule as docker). Absent
        // stays None, which means "defaults" (monitoring on).
        if let Some(md) = def.monitor.as_ref().or(defaults.monitor.as_ref()) {
            let mut monitor = runtime_config::MonitorConfig::default();
            if let Some(enabled) = md.enabled {
                monitor.enabled = enabled;
            }
            if let Some(l) = &md.layers {
                monitor.layers = runtime_config::MonitorLayers {
                    net: l.net,
                    fs: l.fs,
                    proc: l.proc,
                    exec: l.exec,
                    pty: l.pty,
                    console: l.console,
                };
            }
            match (md.pty, monitor.layers.pty) {
                (Some(a), Some(b)) if a != b => {
                    return Err(format!(
                        "Sandbox '{}': monitor.pty ({}) conflicts with monitor.layers.pty ({})",
                        key, a, b
                    ));
                }
                (Some(a), None) => monitor.layers.pty = Some(a),
                _ => {}
            }
            if let Some(ref require) = md.require {
                monitor.require = require.clone();
            }
            if let Some(keep) = md.keep {
                monitor.keep = keep;
            }
            let patterns: &[String] = md
                .redact
                .as_ref()
                .and_then(|r| r.extra_patterns.as_deref())
                .unwrap_or(&[]);
            nanosb_monitor::validate_monitor(md.max_size_bytes, patterns).map_err(|e| match e {
                nanosb_monitor::MonitorConfigError::MaxSizeTooSmall { min } => format!(
                    "Sandbox '{}': monitor.max_size_bytes must be at least {} (one 16 MiB segment)",
                    key, min,
                ),
                nanosb_monitor::MonitorConfigError::Pattern { index, reason } => format!(
                    "Sandbox '{}': monitor.redact.extra_patterns[{}]: {}",
                    key, index, reason
                ),
            })?;
            monitor.max_size_bytes = md.max_size_bytes;
            if let Some(p) = md.redact.as_ref().and_then(|r| r.extra_patterns.as_ref()) {
                monitor.redact_extra_patterns = p.clone();
            }
            config.monitor = Some(monitor);
        }

        // Mounts: per-sandbox REPLACES defaults
        let mount_defs = def.mounts.as_ref().or(defaults.mounts.as_ref());
        if let Some(mounts) = mount_defs {
            for m in mounts {
                let host_path = resolve_config_path(&m.host, config_dir);
                config.mounts.push(Mount {
                    mount_type: m.mount_type.unwrap_or(MountType::Bind),
                    ..Mount::bind(host_path, m.container.clone())
                });
                if let Some(last) = config.mounts.last_mut() {
                    last.readonly = m.readonly;
                }
            }
        }

        // MCP servers: merge (defaults first, per-sandbox overrides)
        let mut mcp = HashMap::new();
        if let Some(ref defaults_mcp) = defaults.mcp {
            for (k, v) in defaults_mcp {
                mcp.insert(k.clone(), v.clone());
            }
        }
        if let Some(ref def_mcp) = def.mcp {
            for (k, v) in def_mcp {
                mcp.insert(k.clone(), v.clone());
            }
        }
        for (name, srv) in mcp.iter_mut() {
            srv.validate(name)?;
            for v in srv.env.values_mut().chain(srv.headers.values_mut()) {
                *v = expand_env_vars_lenient(v);
            }
            if let Some(url) = srv.url.as_mut() {
                *url = expand_env_vars_lenient(url);
            }
        }
        agent_config.mcp_servers = mcp;

        // Project: per-sandbox overrides defaults entirely
        let proj_def = def.project.as_ref().or(defaults.project.as_ref());
        if let Some(proj) = proj_def {
            let path = if let Some(ref p) = proj.path {
                resolve_config_path(p, config_dir)
            } else {
                config_dir.to_path_buf()
            };

            config.project = Some(ProjectConfig {
                path,
                branch: proj.branch.clone(),
                mount_point: proj
                    .mount_point
                    .clone()
                    .unwrap_or_else(|| "/home/developer".to_string()),
                auto_sync: proj.auto_sync.unwrap_or(false),
            });
        }

        // Agent: per-sandbox overrides defaults
        agent_config.agent = def.agent.clone().or_else(|| defaults.agent.clone());

        // Skills: per-sandbox replaces defaults (not merge)
        agent_config.skills = def
            .skills
            .clone()
            .or_else(|| defaults.skills.clone())
            .unwrap_or_default();

        // Auto mode: per-sandbox overrides defaults
        agent_config.auto_mode = def.auto_mode.or(defaults.auto_mode).unwrap_or(false);

        // Interactive: per-sandbox overrides defaults
        agent_config.interactive = def.interactive.or(defaults.interactive).unwrap_or(false);

        // Permissions: per-sandbox overrides defaults
        agent_config.permissions = def
            .permissions
            .or(defaults.permissions)
            .unwrap_or(super::Permissions::Default);

        // Prompt: per-sandbox overrides defaults
        agent_config.prompt = def.prompt.clone().or_else(|| defaults.prompt.clone());

        // Validate: prompt is required when auto_mode is enabled.
        if agent_config.auto_mode && agent_config.prompt.is_none() {
            return Err(format!(
                "Sandbox '{}': 'prompt' is required when 'auto_mode' is true",
                key,
            ));
        }

        // Validate: interactive and auto_mode are mutually exclusive.
        if agent_config.interactive && agent_config.auto_mode {
            return Err(format!(
                "Sandbox '{}': 'interactive' and 'auto_mode' are mutually exclusive",
                key,
            ));
        }

        // Agent type: per-sandbox only (NOT inherited from defaults).
        if let Some(ref type_str) = def.agent_type {
            agent_config.agent_type = Some(
                type_str
                    .parse::<super::AgentType>()
                    .map_err(|e| format!("Sandbox '{}': {}", key, e))?,
            );
        }

        // Agent config: defaults then per-sandbox (per-sandbox wins per key).
        // Requires a resolved `type:` so paths can be validated against the
        // agent's allowed state dirs.
        let mut agent_config_map = HashMap::new();
        if let Some(ref defaults_ac) = defaults.agent_config {
            for (k, v) in defaults_ac {
                agent_config_map.insert(k.clone(), v.clone());
            }
        }
        if let Some(ref def_ac) = def.agent_config {
            for (k, v) in def_ac {
                agent_config_map.insert(k.clone(), v.clone());
            }
        }
        if !agent_config_map.is_empty() {
            let agent_type = agent_config.agent_type.ok_or_else(|| {
                format!(
                    "Sandbox '{}': 'agent_config' requires a resolved 'type:' (agent type)",
                    key
                )
            })?;
            crate::deploy::validate_agent_config(&agent_config_map, agent_type)
                .map_err(|e| format!("Sandbox '{}': {}", key, e))?;
        }
        agent_config.agent_config = agent_config_map;

        // Model: per-sandbox overrides defaults.
        agent_config.model = def.model.clone().or_else(|| defaults.model.clone());

        // Claude settings: per-sandbox overrides defaults field by field.
        let claude_theme = def
            .claude
            .as_ref()
            .and_then(|c| c.theme.clone())
            .or_else(|| defaults.claude.as_ref().and_then(|c| c.theme.clone()));
        if let Some(theme) = claude_theme {
            agent_config.claude_settings = Some(ClaudeSettings { theme: Some(theme) });
        }

        // Apply agent-type-aware compute defaults when the user has not
        // explicitly set cpus or memory in the sandbox.yml (either in the
        // per-sandbox block or in the defaults block).
        if let Some(agent_type) = agent_config.agent_type {
            let agent_defaults = super::agent_compute_for(agent_type);
            if def.cpus.is_none() && defaults.cpus.is_none() {
                config.cpus = agent_defaults.cpus;
            }
            if def.memory.is_none() && defaults.memory.is_none() {
                config.memory_mb = agent_defaults.memory_mb;
            }
        }

        // Validate model against known models if both type and model are set.
        if let (Some(agent_type), Some(ref model)) = (agent_config.agent_type, &agent_config.model)
        {
            if let Some(registry) = super::models::ModelsRegistry::load() {
                registry
                    .validate(agent_type.as_str(), model)
                    .map_err(|e| format!("Sandbox '{}': {}", key, e))?;
            }
        }

        agent_config.sandbox = config;
        agent_config.config_dir = Some(config_dir.clone());
        results.push((key.clone(), agent_config));
    }

    Ok(results)
}

/// The whole path of the folder `dir` (`""` is the current one), without `.` and
/// `..`: one text for a folder however it was named from wherever.
fn whole_dir(dir: &Path) -> Result<std::path::PathBuf, String> {
    use nanosb_platform::fs::path_file_id;
    use std::path::Component;
    let named = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    let whole = std::path::absolute(named).map_err(|e| format!("{}: {e}", dir.display()))?;
    if !whole.components().any(|c| c == Component::ParentDir) {
        return Ok(whole);
    }
    let mut short = std::path::PathBuf::new();
    for c in whole.components() {
        match c {
            Component::ParentDir => drop(short.pop()),
            c => short.push(c),
        }
    }
    // Not so where a link comes before the `..`.
    match (path_file_id(&short), path_file_id(&whole)) {
        (Ok(a), Ok(b)) if a == b => Ok(short),
        _ => Ok(match whole.canonicalize() {
            Ok(real) => nanosb_platform::path::simplify(&real),
            Err(_) => whole,
        }),
    }
}

/// The whole path of the config file `file`, in the folder its relative paths
/// start at.
pub fn whole_config_file(file: &Path) -> Result<std::path::PathBuf, String> {
    let dir = whole_dir(file.parent().unwrap_or(Path::new("")))?;
    Ok(match file.file_name() {
        Some(name) => dir.join(name),
        None => dir,
    })
}

/// A path from a config file: `~` expanded, absolute paths kept (`/x`, and on
/// Windows `C:\x`, `C:/x`, `\\server\share`), anything else relative to the
/// config file's directory. An unexpanded `~user` form is kept as written.
pub fn resolve_config_path(path: &str, config_dir: &Path) -> std::path::PathBuf {
    let expanded = shellexpand_tilde(path);
    if expanded.starts_with('~') {
        return std::path::PathBuf::from(expanded);
    }
    // `join` keeps an absolute right-hand side as is.
    config_dir.join(expanded)
}

/// Expand `~` at the start of a path to the user's home directory
/// (`~/x`; on Windows also `~\x`).
fn shellexpand_tilde(path: &str) -> String {
    if path.starts_with("~/") || path == "~" || (cfg!(windows) && path.starts_with("~\\")) {
        if let Some(home) = dirs::home_dir() {
            return path.replacen('~', &home.to_string_lossy(), 1);
        }
    }
    path.to_string()
}

/// Searches for `sandbox.yml` or `sandbox.yaml` in the given directory.
/// Returns `None` if no config file is found.
pub fn find_sandbox_file(dir: &Path) -> Option<std::path::PathBuf> {
    let yml = dir.join("sandbox.yml");
    if yml.exists() {
        return Some(yml);
    }
    let yaml = dir.join("sandbox.yaml");
    if yaml.exists() {
        return Some(yaml);
    }
    None
}

/// The sandbox file a `--config` entry names: the entry itself when it is a
/// file, or the `sandbox.yml`/`sandbox.yaml` inside it when it is a
/// directory; canonicalized so different spellings of one file compare equal.
fn resolved_sandbox_file(entry: &Path) -> Option<std::path::PathBuf> {
    let file = if entry.is_dir() {
        find_sandbox_file(entry)?
    } else {
        entry.to_path_buf()
    };
    std::fs::canonicalize(&file).ok()
}

/// Whether the sandbox file auto-detected in `dir` is already among
/// `config_paths` (given as files or directories, relative or absolute), so
/// it is not loaded twice.
pub fn sandbox_file_listed(config_paths: &[std::path::PathBuf], dir: &Path) -> bool {
    let Some(found) = resolved_sandbox_file(dir) else {
        return false;
    };
    config_paths
        .iter()
        .any(|p| resolved_sandbox_file(p).as_deref() == Some(found.as_path()))
}

/// Load a sandbox config file, parse it, expand env vars, and resolve
/// into a list of (sandbox_key, AgentSandboxConfig) pairs.
pub fn load_sandbox_file(path: &Path) -> Result<Vec<(String, AgentSandboxConfig)>, String> {
    let content = std::fs::read_to_string(path)
        .map_err(|e| format!("Failed to read {}: {}", path.display(), e))?;

    let file = parse_sandbox_file(&content)?;

    let config_dir = path.parent().unwrap_or(Path::new("."));
    resolve_sandbox_configs(&file, config_dir)
}

/// Load sandbox configs from multiple paths (directories or files).
/// Each path is resolved independently. Returns all sandbox configs
/// with collision detection on names.
pub fn load_sandbox_files(
    paths: &[std::path::PathBuf],
) -> Result<Vec<(String, AgentSandboxConfig)>, String> {
    load_files_with(paths, &mut |file| load_sandbox_file(file))
}

/// [`load_sandbox_files`] without touching the process environment (see
/// [`resolve_sandbox_configs_isolated`]); also returns the `env_file`
/// values of all files for later `${VAR}` expansion.
pub fn load_sandbox_files_isolated(
    paths: &[std::path::PathBuf],
) -> Result<(Vec<(String, AgentSandboxConfig)>, EnvFileVars), String> {
    let mut vars = EnvFileVars::new();
    let configs = load_files_with(paths, &mut |file| {
        let content = std::fs::read_to_string(file)
            .map_err(|e| format!("Failed to read {}: {}", file.display(), e))?;
        let parsed = parse_sandbox_file(&content)?;
        let config_dir = file.parent().unwrap_or(Path::new("."));
        let (configs, file_vars) = resolve_sandbox_configs_isolated(&parsed, config_dir)?;
        for (k, v) in file_vars {
            vars.entry(k).or_insert(v);
        }
        Ok(configs)
    })?;
    Ok((configs, vars))
}

type LoadOne<'a> = dyn FnMut(&Path) -> Result<Vec<(String, AgentSandboxConfig)>, String> + 'a;

fn load_files_with(
    paths: &[std::path::PathBuf],
    load_one: &mut LoadOne<'_>,
) -> Result<Vec<(String, AgentSandboxConfig)>, String> {
    let mut all_configs = Vec::new();
    let mut seen_names: HashMap<String, String> = HashMap::new();

    for path in paths {
        let file_path = if path.is_dir() {
            match find_sandbox_file(path) {
                Some(f) => f,
                None => return Err(format!("No sandbox.yml found in {}", path.display())),
            }
        } else {
            path.clone()
        };

        let configs = load_one(&file_path)?;
        let source = file_path.display().to_string();

        for (key, config) in configs {
            let name = &config.sandbox.name;
            if let Some(prev_source) = seen_names.get(name) {
                return Err(format!(
                    "Sandbox name '{}' defined in both {} and {}",
                    name, prev_source, source
                ));
            }
            seen_names.insert(name.clone(), source.clone());
            all_configs.push((key, config));
        }
    }

    Ok(all_configs)
}

/// Validate a sandbox name: lowercase alphanumeric + hyphens, max 64 chars.
pub fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("Sandbox name cannot be empty".to_string());
    }
    if name.len() > 64 {
        return Err(format!(
            "Sandbox name '{}' exceeds 64 character limit ({} chars)",
            name,
            name.len()
        ));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(format!(
            "Sandbox name '{}' contains invalid characters (allowed: lowercase a-z, 0-9, hyphens)",
            name
        ));
    }
    if name.starts_with('-') || name.ends_with('-') {
        return Err(format!(
            "Sandbox name '{}' cannot start or end with a hyphen",
            name
        ));
    }
    Ok(())
}

/// Apply CLI flag overrides to a list of resolved sandbox configs.
/// CLI flags are the final layer of the merge order:
///   SandboxConfig::default() → defaults block → per-sandbox → CLI flags
#[allow(clippy::too_many_arguments)]
pub fn apply_cli_overrides(
    configs: &mut [(String, AgentSandboxConfig)],
    cpus: Option<u32>,
    memory: Option<u32>,
    timeout: Option<u32>,
    disk: Option<u64>,
    max_pids: Option<u32>,
    permissions: Option<super::Permissions>,
    cli_env: &[(String, String)],
) {
    for (_, config) in configs.iter_mut() {
        if let Some(cpus) = cpus {
            config.sandbox.cpus = cpus;
        }
        if let Some(memory) = memory {
            config.sandbox.memory_mb = memory;
        }
        if let Some(timeout) = timeout {
            config.sandbox.timeout_secs = timeout;
        }
        if let Some(disk) = disk {
            config.sandbox.disk_quota_mb = disk;
        }
        if let Some(max_pids) = max_pids {
            config.sandbox.max_pids = max_pids;
        }
        if let Some(perm) = permissions {
            config.permissions = perm;
        }
        // CLI --env / --env-file override all other env sources.
        for (k, v) in cli_env {
            config.sandbox.env.insert(k.clone(), v.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_minimal_config() {
        let yaml = r#"
sandboxes:
  claude:
    image: nanosb-claude:latest
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        assert_eq!(file.sandboxes.len(), 1);
        assert_eq!(
            file.sandboxes["claude"].image.as_deref(),
            Some("nanosb-claude:latest")
        );
    }

    #[test]
    fn test_parse_defaults_and_sandboxes() {
        let yaml = r#"
defaults:
  image: nanosb-claude:latest
  cpus: 2
  memory: 4096

sandboxes:
  claude:
    mcp:
      github:
        command: npx
        args: ["-y", "@modelcontextprotocol/server-github"]
  codex:
    image: nanosb-codex:latest
    cpus: 4
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        assert_eq!(file.defaults.image.as_deref(), Some("nanosb-claude:latest"));
        assert_eq!(file.defaults.cpus, Some(2));
        assert_eq!(file.defaults.memory, Some(4096));
        assert_eq!(file.sandboxes.len(), 2);
        assert_eq!(
            file.sandboxes["codex"].image.as_deref(),
            Some("nanosb-codex:latest")
        );
        assert_eq!(file.sandboxes["codex"].cpus, Some(4));
        assert!(file.sandboxes["claude"].image.is_none());
    }

    #[test]
    fn test_resolve_run_as_root_snake_and_camel() {
        let yaml = r#"
defaults:
  image: ghcr.io/nanosandboxai/nanosandbox/claude:rc23
  runAsRoot: true

sandboxes:
  a:
    # inherit defaults.runAsRoot=true
    cpus: 2
  b:
    run_as_root: false
"#;

        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert_eq!(configs.len(), 2);

        let a = configs
            .iter()
            .find(|(k, _)| k == "a")
            .map(|(_, cfg)| cfg)
            .unwrap();
        let b = configs
            .iter()
            .find(|(k, _)| k == "b")
            .map(|(_, cfg)| cfg)
            .unwrap();

        assert!(a.sandbox.run_as_root);
        assert!(!b.sandbox.run_as_root);
    }

    #[test]
    fn test_parse_workspace_mode() {
        let yaml = r#"
defaults:
  workspace:
    mode: shared

sandboxes:
  a:
    image: t:latest
  b:
    image: t:latest
    workspace:
      mode: isolated
      fresh_rootfs: true
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        let a = configs
            .iter()
            .find(|(k, _)| k == "a")
            .map(|(_, c)| c)
            .unwrap();
        let b = configs
            .iter()
            .find(|(k, _)| k == "b")
            .map(|(_, c)| c)
            .unwrap();
        assert_eq!(a.sandbox.workspace_mode, WorkspaceMode::Shared);
        assert_eq!(b.sandbox.workspace_mode, WorkspaceMode::Isolated);
        assert!(!a.own_disk && b.own_disk);
        assert!(!a.sandbox.fresh_rootfs);
        assert!(b.sandbox.fresh_rootfs);
    }

    #[test]
    fn test_parse_network_config() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
    network:
      enabled: true
      mode: tsi
      scope: public
      ports: ["8080:80", "3000:3000/udp"]
      dns: ["8.8.8.8"]
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let net = file.sandboxes["test"].network.as_ref().unwrap();
        assert_eq!(net.enabled, Some(true));
        assert_eq!(net.ports.as_ref().unwrap().len(), 2);
    }

    #[test]
    fn test_parse_project_config() {
        let yaml = r#"
sandboxes:
  agent:
    image: test:latest
    project:
      path: ~/repos/frontend
      branch: feature/work
      auto_sync: true
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let proj = file.sandboxes["agent"].project.as_ref().unwrap();
        assert_eq!(proj.path.as_deref(), Some("~/repos/frontend"));
        assert_eq!(proj.branch.as_deref(), Some("feature/work"));
        assert_eq!(proj.auto_sync, Some(true));
    }

    #[test]
    fn test_parse_name_override() {
        let yaml = r#"
sandboxes:
  claude:
    name: my-claude-sandbox
    image: test:latest
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        assert_eq!(
            file.sandboxes["claude"].name.as_deref(),
            Some("my-claude-sandbox")
        );
    }

    #[test]
    fn test_parse_invalid_yaml() {
        let yaml = "sandboxes: [this is not valid";
        let result = parse_sandbox_file(yaml);
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_empty_defaults() {
        let yaml = r#"
sandboxes:
  test:
    image: alpine:latest
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        assert!(file.defaults.image.is_none());
        assert!(file.defaults.cpus.is_none());
    }

    #[test]
    fn test_expand_env_vars_simple() {
        std::env::set_var("NANOSB_TEST_TOKEN", "abc123");
        let result = expand_env_vars("token=${NANOSB_TEST_TOKEN}").unwrap();
        assert_eq!(result, "token=abc123");
        std::env::remove_var("NANOSB_TEST_TOKEN");
    }

    #[test]
    fn test_expand_env_vars_missing() {
        let result = expand_env_vars("${NANOSB_NONEXISTENT_VAR_12345}");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("NANOSB_NONEXISTENT_VAR_12345"));
    }

    #[test]
    fn test_expand_env_vars_no_vars() {
        let result = expand_env_vars("plain string").unwrap();
        assert_eq!(result, "plain string");
    }

    #[test]
    fn test_expand_env_vars_multiple() {
        std::env::set_var("NANOSB_TEST_A", "hello");
        std::env::set_var("NANOSB_TEST_B", "world");
        let result = expand_env_vars("${NANOSB_TEST_A} ${NANOSB_TEST_B}").unwrap();
        assert_eq!(result, "hello world");
        std::env::remove_var("NANOSB_TEST_A");
        std::env::remove_var("NANOSB_TEST_B");
    }

    #[test]
    fn test_resolve_minimal() {
        let yaml = r#"
sandboxes:
  test:
    image: alpine:latest
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert_eq!(configs.len(), 1);
        assert_eq!(configs[0].0, "test");
        // Non-agent bare names get normalized to docker.io/library/
        assert_eq!(
            configs[0].1.sandbox.image,
            "docker.io/library/alpine:latest"
        );
        assert_eq!(configs[0].1.sandbox.name, "test");
    }

    #[test]
    fn test_resolve_defaults_merge() {
        let yaml = r#"
defaults:
  image: default:latest
  cpus: 2
  memory: 4096

sandboxes:
  a:
    cpus: 8
  b: {}
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        let a = configs.iter().find(|(k, _)| k == "a").unwrap();
        let b = configs.iter().find(|(k, _)| k == "b").unwrap();
        assert_eq!(a.1.sandbox.cpus, 8);
        assert_eq!(a.1.sandbox.memory_mb, 4096);
        assert_eq!(a.1.sandbox.image, "docker.io/library/default:latest");
        assert_eq!(b.1.sandbox.cpus, 2);
    }

    #[test]
    fn test_resolve_missing_image_errors() {
        let yaml = r#"
sandboxes:
  no_image: {}
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let result = resolve_sandbox_configs(&file, std::path::Path::new("/tmp"));
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("no_image"));
    }

    #[test]
    fn test_resolve_env_merge() {
        std::env::set_var("NANOSB_TEST_RESOLVE", "resolved");
        let yaml = r#"
defaults:
  env:
    SHARED: shared_value
    OVERRIDE: default_val

sandboxes:
  test:
    image: test:latest
    env:
      OVERRIDE: sandbox_val
      EXTRA: "${NANOSB_TEST_RESOLVE}"
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        let env = &configs[0].1.sandbox.env;
        assert_eq!(env["SHARED"], "shared_value");
        assert_eq!(env["OVERRIDE"], "sandbox_val");
        assert_eq!(env["EXTRA"], "resolved");
        std::env::remove_var("NANOSB_TEST_RESOLVE");
    }

    #[test]
    fn test_resolve_name_override() {
        let yaml = r#"
sandboxes:
  claude:
    name: my-claude
    image: test:latest
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert_eq!(configs[0].1.sandbox.name, "my-claude");
    }

    #[test]
    fn test_resolve_mcp_merge() {
        let yaml = r#"
defaults:
  mcp:
    github:
      command: npx
      args: ["-y", "@modelcontextprotocol/server-github"]
    filesystem:
      command: npx
      args: ["-y", "@modelcontextprotocol/server-filesystem"]

sandboxes:
  test:
    image: test:latest
    mcp:
      github:
        command: uvx
        args: ["different-github"]
      memory:
        command: npx
        args: ["-y", "@modelcontextprotocol/server-memory"]
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        let mcp = &configs[0].1.mcp_servers;
        assert_eq!(mcp.len(), 3);
        assert_eq!(mcp["github"].command, "uvx");
        assert_eq!(mcp["filesystem"].command, "npx");
        assert!(mcp.contains_key("memory"));
    }

    #[test]
    fn test_parse_port_tcp() {
        let pm = parse_port("8080:80").unwrap();
        assert_eq!(pm.host_port, 8080);
        assert_eq!(pm.container_port, 80);
        assert_eq!(pm.protocol, "tcp");
    }

    #[test]
    fn test_parse_port_udp() {
        let pm = parse_port("3000:3000/udp").unwrap();
        assert_eq!(pm.host_port, 3000);
        assert_eq!(pm.container_port, 3000);
        assert_eq!(pm.protocol, "udp");
    }

    #[test]
    fn test_find_sandbox_file_yml() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("sandbox.yml"), "sandboxes: {}").unwrap();
        let found = find_sandbox_file(dir.path());
        assert!(found.is_some());
        assert!(found.unwrap().ends_with("sandbox.yml"));
    }

    #[test]
    fn test_find_sandbox_file_yaml() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("sandbox.yaml"), "sandboxes: {}").unwrap();
        let found = find_sandbox_file(dir.path());
        assert!(found.is_some());
        assert!(found.unwrap().ends_with("sandbox.yaml"));
    }

    #[test]
    fn test_find_sandbox_file_none() {
        let dir = tempfile::tempdir().unwrap();
        let found = find_sandbox_file(dir.path());
        assert!(found.is_none());
    }

    #[test]
    fn test_load_sandbox_file_integration() {
        let dir = tempfile::tempdir().unwrap();
        let yaml = r#"
defaults:
  cpus: 2

sandboxes:
  test:
    image: alpine:latest
"#;
        let path = dir.path().join("sandbox.yml");
        std::fs::write(&path, yaml).unwrap();
        let configs = load_sandbox_file(&path).unwrap();
        assert_eq!(configs.len(), 1);
        assert_eq!(configs[0].1.sandbox.cpus, 2);
    }

    #[test]
    fn test_load_sandbox_files_name_collision() {
        let dir1 = tempfile::tempdir().unwrap();
        let dir2 = tempfile::tempdir().unwrap();
        let yaml = r#"
sandboxes:
  claude:
    image: test:latest
"#;
        std::fs::write(dir1.path().join("sandbox.yml"), yaml).unwrap();
        std::fs::write(dir2.path().join("sandbox.yml"), yaml).unwrap();

        let result = load_sandbox_files(&[dir1.path().to_path_buf(), dir2.path().to_path_buf()]);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("claude"));
    }

    #[test]
    fn test_apply_cli_overrides() {
        let yaml = r#"
sandboxes:
  test:
    image: alpine:latest
    cpus: 2
    memory: 4096
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let mut configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        apply_cli_overrides(
            &mut configs,
            Some(8),
            None,
            Some(1200),
            None,
            None,
            None,
            &[],
        );
        assert_eq!(configs[0].1.sandbox.cpus, 8);
        assert_eq!(configs[0].1.sandbox.memory_mb, 4096);
        assert_eq!(configs[0].1.sandbox.timeout_secs, 1200);
    }

    #[test]
    fn test_validate_name_valid() {
        assert!(validate_name("claude").is_ok());
        assert!(validate_name("my-sandbox-1").is_ok());
        assert!(validate_name("a").is_ok());
    }

    #[test]
    fn test_validate_name_invalid() {
        assert!(validate_name("").is_err());
        assert!(validate_name("HAS_UPPER").is_err());
        assert!(validate_name("has spaces").is_err());
        assert!(validate_name("-starts-with-hyphen").is_err());
        assert!(validate_name("ends-with-hyphen-").is_err());
        assert!(validate_name(&"a".repeat(65)).is_err());
    }

    #[test]
    fn test_yaml_agent_field() {
        let yaml = r#"
defaults:
  image: base:latest
  agent: python-developer
sandboxes:
  test: {}
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert_eq!(configs[0].1.agent, Some("python-developer".to_string()));
    }

    #[test]
    fn test_yaml_skills_field() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
    skills: [tdd, git-workflow]
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert_eq!(configs[0].1.skills, vec!["tdd", "git-workflow"]);
    }

    #[test]
    fn test_yaml_agent_per_sandbox_overrides_defaults() {
        let yaml = r#"
defaults:
  image: base:latest
  agent: python-developer
  skills: [tdd]
sandboxes:
  test:
    agent: rust-developer
    skills: [git-workflow, code-review]
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert_eq!(configs[0].1.agent, Some("rust-developer".to_string()));
        assert_eq!(configs[0].1.skills, vec!["git-workflow", "code-review"]);
    }

    #[test]
    fn test_yaml_agent_inherits_from_defaults() {
        let yaml = r#"
defaults:
  image: base:latest
  agent: python-developer
  skills: [tdd, git-workflow]
sandboxes:
  test: {}
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert_eq!(configs[0].1.agent, Some("python-developer".to_string()));
        assert_eq!(configs[0].1.skills, vec!["tdd", "git-workflow"]);
    }

    #[test]
    fn test_yaml_no_agent_no_skills() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert!(configs[0].1.agent.is_none());
        assert!(configs[0].1.skills.is_empty());
    }

    #[test]
    fn test_yaml_agent_with_mcp_full_config() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
    agent: python-developer
    skills: [tdd]
    mcp:
      github:
        command: npx
        args: ["-y", "@modelcontextprotocol/server-github"]
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert_eq!(configs[0].1.agent, Some("python-developer".to_string()));
        assert_eq!(configs[0].1.skills, vec!["tdd"]);
        assert!(configs[0].1.mcp_servers.contains_key("github"));
    }

    #[test]
    fn test_load_env_file_basic() {
        let dir = tempfile::tempdir().unwrap();
        let env_path = dir.path().join(".env");
        std::fs::write(&env_path, "FOO=bar\nBAZ=qux\n").unwrap();

        let vars = load_env_file(".env", dir.path()).unwrap();
        assert_eq!(vars["FOO"], "bar");
        assert_eq!(vars["BAZ"], "qux");
    }

    #[test]
    fn test_load_env_file_comments_and_blanks() {
        let dir = tempfile::tempdir().unwrap();
        let env_path = dir.path().join("test.env");
        std::fs::write(&env_path, "# comment\n\nKEY=value\n  # another\n").unwrap();

        let vars = load_env_file("test.env", dir.path()).unwrap();
        assert_eq!(vars.len(), 1);
        assert_eq!(vars["KEY"], "value");
    }

    #[test]
    fn test_load_env_file_not_found() {
        let result = load_env_file("missing.env", std::path::Path::new("/tmp"));
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("missing.env"));
    }

    #[test]
    fn test_yaml_env_file_in_defaults() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("defaults.env"),
            "DEFAULT_KEY=default_value\n",
        )
        .unwrap();

        let yaml = r#"
defaults:
  env_file: defaults.env
sandboxes:
  test:
    image: alpine:latest
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, dir.path()).unwrap();
        assert_eq!(configs[0].1.sandbox.env["DEFAULT_KEY"], "default_value");
    }

    #[test]
    fn test_yaml_env_file_per_sandbox() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("sandbox.env"), "SB_KEY=sb_value\n").unwrap();

        let yaml = r#"
sandboxes:
  test:
    image: alpine:latest
    env_file: sandbox.env
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, dir.path()).unwrap();
        assert_eq!(configs[0].1.sandbox.env["SB_KEY"], "sb_value");
    }

    #[test]
    fn test_yaml_env_file_merge_order() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("defaults.env"),
            "SHARED=from_defaults_file\nDEFAULT_ONLY=yes\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("sandbox.env"),
            "SHARED=from_sandbox_file\nSB_ONLY=yes\n",
        )
        .unwrap();

        let yaml = r#"
defaults:
  env_file: defaults.env
  env:
    SHARED: from_defaults_env
sandboxes:
  test:
    image: alpine:latest
    env_file: sandbox.env
    env:
      SHARED: from_sandbox_env
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, dir.path()).unwrap();
        // Per-sandbox inline env has highest priority
        assert_eq!(configs[0].1.sandbox.env["SHARED"], "from_sandbox_env");
        assert_eq!(configs[0].1.sandbox.env["DEFAULT_ONLY"], "yes");
        assert_eq!(configs[0].1.sandbox.env["SB_ONLY"], "yes");
    }

    #[test]
    fn test_yaml_agent_type_per_sandbox() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
    type: claude
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert_eq!(
            configs[0].1.agent_type,
            Some(crate::config::AgentType::Claude)
        );
    }

    #[test]
    fn test_yaml_interactive_per_sandbox() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
    interactive: true
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert!(configs[0].1.interactive);
    }

    #[test]
    fn test_yaml_interactive_defaults_inherited() {
        let yaml = r#"
defaults:
  interactive: true
sandboxes:
  test:
    image: test:latest
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert!(configs[0].1.interactive);
    }

    #[test]
    fn test_yaml_interactive_defaults_false() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert!(!configs[0].1.interactive);
    }

    #[test]
    fn test_yaml_interactive_and_auto_mode_rejected() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
    interactive: true
    auto_mode: true
    prompt: hi
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let err = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap_err();
        assert!(err.contains("mutually exclusive"), "got: {err}");
    }

    #[test]
    fn test_yaml_agent_type_invalid() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
    type: invalid-agent
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let result = resolve_sandbox_configs(&file, std::path::Path::new("/tmp"));
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("unknown agent type"));
    }

    #[test]
    fn test_yaml_model_per_sandbox() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
    type: claude
    model: claude-sonnet-4-5-20250929
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert_eq!(
            configs[0].1.model,
            Some("claude-sonnet-4-5-20250929".to_string())
        );
    }

    #[test]
    fn test_yaml_model_inherited_from_defaults() {
        let yaml = r#"
defaults:
  model: claude-sonnet-4-5-20250929
sandboxes:
  test:
    image: test:latest
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert_eq!(
            configs[0].1.model,
            Some("claude-sonnet-4-5-20250929".to_string())
        );
    }

    #[test]
    fn test_yaml_model_per_sandbox_overrides_defaults() {
        let yaml = r#"
defaults:
  model: claude-sonnet-4-5-20250929
sandboxes:
  test:
    image: test:latest
    type: claude
    model: claude-opus-4-20250514
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert_eq!(
            configs[0].1.model,
            Some("claude-opus-4-20250514".to_string())
        );
    }

    #[test]
    fn test_yaml_invalid_model_for_agent_type() {
        // Set up a temporary models.json so validation is active.
        let dir = tempfile::tempdir().unwrap();
        let models_path = dir.path().join("models.json");
        std::fs::write(
            &models_path,
            r#"{"version":1,"agents":{"claude":{"models":["claude-opus-4-6"]}}}"#,
        )
        .unwrap();

        let registry = crate::config::models::ModelsRegistry::load_from(&models_path)
            .expect("test models.json should parse");

        // Manually validate to test the rejection path — resolve_sandbox_configs
        // only validates when a models config file exists at the default path.
        let result = registry.validate("claude", "gpt-4.1");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("unknown model"));
    }

    #[test]
    fn test_yaml_model_without_type_skips_validation() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
    model: any-model-value
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert_eq!(configs[0].1.model, Some("any-model-value".to_string()));
        assert!(configs[0].1.agent_type.is_none());
    }

    #[test]
    fn test_workdir_is_honored() {
        let yaml = r#"
defaults:
  workdir: /some/custom/path
sandboxes:
  test:
    image: test:latest
    workdir: /another/path
  inherited:
    image: test:latest
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        let workdir = |name: &str| {
            configs
                .iter()
                .find(|(n, _)| n == name)
                .unwrap()
                .1
                .sandbox
                .workdir
                .clone()
        };
        assert_eq!(workdir("test"), "/another/path");
        assert_eq!(workdir("inherited"), "/some/custom/path");
    }

    #[test]
    fn test_default_workdir_remains_workspace() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert_eq!(configs[0].1.sandbox.workdir, "/home/developer");
    }

    #[test]
    fn test_apply_cli_overrides_with_env() {
        let yaml = r#"
sandboxes:
  test:
    image: alpine:latest
    env:
      EXISTING: original
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let mut configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        let cli_env = vec![
            ("NEW_KEY".to_string(), "new_value".to_string()),
            ("EXISTING".to_string(), "overridden".to_string()),
        ];
        apply_cli_overrides(&mut configs, None, None, None, None, None, None, &cli_env);
        assert_eq!(configs[0].1.sandbox.env["NEW_KEY"], "new_value");
        assert_eq!(configs[0].1.sandbox.env["EXISTING"], "overridden");
    }

    #[test]
    fn test_parse_docker_block() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
    docker:
      enabled: true
      runtime: containerd
      storage_driver: fuse-overlayfs
      data_size_bytes: 10737418240
      network: bridge
      daemon_json:
        log-level: debug
        storage:
          driver: overlay2
      preload_images: ["alpine", "busybox"]
      rootless: true
      socket: /run/docker.sock
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let docker = file.sandboxes["test"].docker.as_ref().unwrap();
        assert_eq!(docker.enabled, Some(true));
        assert_eq!(
            docker.runtime,
            Some(runtime_config::DockerRuntime::Containerd)
        );
        assert_eq!(
            docker.storage_driver,
            Some(runtime_config::DockerStorageDriver::FuseOverlayfs)
        );
        assert_eq!(docker.data_size_bytes, Some(10737418240));
        assert_eq!(docker.network, Some(runtime_config::DockerNetwork::Bridge));
        assert_eq!(docker.daemon_json.as_ref().unwrap().len(), 2);
        assert_eq!(docker.preload_images.as_ref().unwrap().len(), 2);
        assert_eq!(docker.rootless, Some(true));
        assert_eq!(docker.socket.as_deref(), Some("/run/docker.sock"));
    }

    fn resolve_monitor_yaml(yaml: &str) -> Result<runtime_config::SandboxConfig, String> {
        let file = parse_sandbox_file(yaml)?;
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp"))?;
        Ok(configs
            .into_iter()
            .find(|(k, _)| k == "a")
            .expect("sandbox a")
            .1
            .sandbox)
    }

    #[test]
    fn monitor_block_parses_and_resolves() {
        let cfg = resolve_monitor_yaml(
            r#"
sandboxes:
  a:
    image: alpine
    monitor:
      pty: false
      require: [net]
      max_size_bytes: 33554432
      redact: { extra_patterns: ["ACME-[0-9]{6}"] }
"#,
        )
        .unwrap();
        let m = cfg.monitor.clone().unwrap();
        assert!(m.enabled && m.layers.pty == Some(false));
        assert_eq!(m.require, vec![runtime_config::MonitorSource::Net]);
        assert_eq!(m.max_size_bytes, Some(33_554_432));
        assert_eq!(m.redact_extra_patterns, vec!["ACME-[0-9]{6}".to_string()]);
    }

    #[test]
    fn yaml_layers_parse() {
        let cfg = resolve_monitor_yaml(
            "sandboxes:\n  a:\n    image: alpine\n    monitor: {layers: {proc: false}}\n",
        )
        .unwrap();
        let l = cfg.monitor.unwrap().layers;
        assert_eq!(l.proc, Some(false));
        assert!(l.net.is_none() && l.fs.is_none() && l.exec.is_none() && l.console.is_none());
        assert!(l.pty.is_none());
    }

    #[test]
    fn yaml_explicit_true_stays_distinct_from_unset() {
        let cfg = resolve_monitor_yaml(
            "sandboxes:\n  a:\n    image: alpine\n    monitor: {layers: {proc: true}}\n",
        )
        .unwrap();
        let l = cfg.monitor.unwrap().layers;
        assert_eq!((l.proc, l.fs), (Some(true), None));
    }

    #[test]
    fn yaml_pty_alias_sets_layer() {
        let cfg = resolve_monitor_yaml(
            "sandboxes:\n  a:\n    image: alpine\n    monitor: {pty: false}\n",
        )
        .unwrap();
        assert_eq!(cfg.monitor.unwrap().layers.pty, Some(false));
    }

    #[test]
    fn yaml_pty_conflict_is_error() {
        let e = resolve_monitor_yaml(
            "sandboxes:\n  a:\n    image: alpine\n    monitor: {pty: true, layers: {pty: false}}\n",
        )
        .unwrap_err();
        assert!(e.contains("monitor.pty"), "{e}");
    }

    #[test]
    fn yaml_unknown_layer_is_rejected() {
        assert!(resolve_monitor_yaml(
            "sandboxes:\n  a:\n    image: alpine\n    monitor: {layers: {disk: false}}\n",
        )
        .is_err());
    }

    #[test]
    fn yaml_require_still_parses() {
        let cfg = resolve_monitor_yaml(
            "sandboxes:\n  a:\n    image: alpine\n    monitor: {require: [net, proc]}\n",
        )
        .unwrap();
        let m = cfg.monitor.unwrap();
        assert_eq!(m.layers, runtime_config::MonitorLayers::default());
    }

    #[test]
    fn monitor_absent_resolves_to_none_meaning_default_on() {
        let cfg = resolve_monitor_yaml("sandboxes:\n  a:\n    image: alpine\n").unwrap();
        assert!(cfg.monitor.is_none());
        let local = cfg.monitor_effective(runtime_config::FrontDoor::Local);
        let cloud = cfg.monitor_effective(runtime_config::FrontDoor::Supervised);
        assert!(local.enabled && local.pty && cloud.enabled && !cloud.pty);
        assert_eq!(local.max_size_bytes, 268_435_456);
    }

    #[test]
    fn monitor_per_sandbox_replaces_defaults() {
        let cfg = resolve_monitor_yaml(
            r#"
defaults:
  monitor: { keep: true, pty: true }
sandboxes:
  a:
    image: alpine
    monitor: { require: [fs] }
"#,
        )
        .unwrap();
        let m = cfg.monitor.unwrap();
        assert!(!m.keep && m.layers.pty.is_none());
        assert_eq!(m.require, vec![runtime_config::MonitorSource::Fs]);
        let inherited = resolve_monitor_yaml(
            "defaults:\n  monitor: { keep: true }\nsandboxes:\n  a:\n    image: alpine\n",
        )
        .unwrap();
        assert!(inherited.monitor.unwrap().keep);
    }

    #[test]
    fn monitor_rejects_bad_values() {
        let small = resolve_monitor_yaml(
            "sandboxes:\n  a:\n    image: alpine\n    monitor: { max_size_bytes: 1024 }\n",
        )
        .unwrap_err();
        assert!(small.contains("monitor.max_size_bytes"), "{small}");
        let bad = resolve_monitor_yaml(
            "sandboxes:\n  a:\n    image: alpine\n    monitor: { redact: { extra_patterns: [\"(\"] } }\n",
        )
        .unwrap_err();
        assert!(bad.contains("monitor.redact.extra_patterns[0]"), "{bad}");
        let broad = resolve_monitor_yaml(
            "sandboxes:\n  a:\n    image: alpine\n    monitor: { redact: { extra_patterns: [\".+\"] } }\n",
        )
        .unwrap_err();
        assert!(
            broad.contains("monitor.redact.extra_patterns[0]"),
            "{broad}"
        );
        let unknown = resolve_monitor_yaml(
            "sandboxes:\n  a:\n    image: alpine\n    monitor: { destination: \"http://x\" }\n",
        );
        assert!(
            unknown.is_err(),
            "sandbox.yml must not be able to set export destinations (spec 10A.1)"
        );
        let unknown_nested = resolve_monitor_yaml(
            "sandboxes:\n  a:\n    image: alpine\n    monitor: { redact: { destination: x } }\n",
        );
        assert!(unknown_nested.is_err());
    }

    #[test]
    fn test_docker_block_rejects_unknown_fields() {
        let yaml = r#"
sandboxes:
  test:
    image: alpine
    docker:
      enable: true
"#;
        let err = parse_sandbox_file(yaml).unwrap_err().to_string();
        assert!(err.contains("enable"), "{err}");
    }

    #[test]
    fn test_resolve_docker_per_sandbox_replaces_defaults() {
        let yaml = r#"
defaults:
  image: base:latest
  docker:
    enabled: true
    data_size_bytes: 21474836480

sandboxes:
  test:
    docker:
      runtime: containerd
      socket: /run/docker.sock
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        let docker = configs[0].1.sandbox.docker.clone().unwrap();
        // Per-sandbox docker REPLACES the defaults block entirely, so
        // defaults.enabled=true is not inherited.
        assert!(!docker.enabled);
        assert_eq!(docker.runtime, runtime_config::DockerRuntime::Containerd);
        assert_eq!(docker.socket, "/run/docker.sock");
        // Epic defaults for the rest.
        assert_eq!(
            docker.storage_driver,
            runtime_config::DockerStorageDriver::Overlay2
        );
        assert_eq!(docker.data_size_bytes, 20 * 1024 * 1024 * 1024);
        assert_eq!(docker.network, runtime_config::DockerNetwork::Host);
        assert!(docker.daemon_json.is_empty());
        assert!(docker.preload_images.is_empty());
        assert!(!docker.rootless);
    }

    #[test]
    fn test_resolve_docker_absent_means_none() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert!(configs[0].1.sandbox.docker.is_none());
    }

    #[test]
    fn test_resolve_docker_rejects_zero_data_size() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
    docker:
      enabled: true
      data_size_bytes: 0
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let err = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap_err();
        assert!(err.contains("docker.data_size_bytes"), "got: {err}");
    }

    #[test]
    fn test_resolve_docker_unknown_runtime_fails_loud() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
    docker:
      runtime: cri
"#;
        let result = parse_sandbox_file(yaml);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("cri"));
    }

    #[test]
    fn test_resolve_docker_rejects_rootless_when_enabled() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
    docker:
      enabled: true
      rootless: true
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let err = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap_err();
        assert!(err.contains("rootless"), "got: {err}");
    }

    #[test]
    fn test_resolve_docker_rejects_forbidden_daemon_key() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
    docker:
      enabled: true
      daemon_json:
        iptables: true
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let err = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap_err();
        assert!(err.contains("iptables"), "got: {err}");
    }

    #[test]
    fn test_resolve_docker_rejects_unknown_daemon_key() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
    docker:
      enabled: true
      daemon_json:
        made-up-key: 1
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let err = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap_err();
        assert!(err.contains("not allowed"), "got: {err}");
    }

    #[test]
    fn test_resolve_docker_rejects_credential_preload() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
    docker:
      enabled: true
      preload_images: ["https://user:pass@registry.example/img:latest"]
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let err = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap_err();
        assert!(err.contains("preload"), "got: {err}");
    }

    #[test]
    fn test_resolve_docker_allows_safe_daemon_json() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
    docker:
      enabled: true
      daemon_json:
        log-driver: json-file
      preload_images: ["alpine:latest"]
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert!(configs[0].1.sandbox.docker.as_ref().unwrap().enabled);
    }

    #[test]
    fn test_resolve_docker_bridge_round_trips() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
    docker:
      enabled: true
      network: bridge
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        let docker = configs[0].1.sandbox.docker.as_ref().unwrap();
        assert_eq!(docker.network, runtime_config::DockerNetwork::Bridge);
        assert!(
            docker.validate().is_ok(),
            "bridge + enabled must validate, got: {:?}",
            docker.validate()
        );
    }

    #[test]
    fn test_resolve_docker_rejects_unknown_network() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
    docker:
      enabled: true
      network: overlay
"#;
        // The unknown variant is rejected by serde while deserializing the
        // DockerDef, so the failure surfaces at parse time (same as the
        // unknown-runtime test above).
        let result = parse_sandbox_file(yaml);
        assert!(
            result.is_err(),
            "expected unknown docker network to be rejected, got: {:?}",
            result
        );
        let err = result.unwrap_err().to_lowercase();
        assert!(
            err.contains("network") || err.contains("overlay"),
            "expected error to mention network/overlay, got: {err}"
        );
    }

    #[test]
    fn test_resolve_docker_bridge_disabled_is_ok() {
        let yaml = r#"
sandboxes:
  test:
    image: test:latest
    docker:
      enabled: false
      network: bridge
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        let docker = configs[0].1.sandbox.docker.as_ref().unwrap();
        assert!(!docker.enabled);
        assert_eq!(docker.network, runtime_config::DockerNetwork::Bridge);
    }

    #[test]
    fn test_parse_rejects_unknown_sandbox_field() {
        let yaml = r#"
sandboxes:
  s:
    image: alpine
    interactivee: true
"#;
        let err = parse_sandbox_file(yaml).unwrap_err();
        assert!(err.contains("interactivee"), "got: {err}");
    }

    #[test]
    fn test_parse_rejects_unknown_top_level_key() {
        let yaml = r#"
frobnicate: 1
sandboxes:
  s:
    image: alpine
"#;
        assert!(parse_sandbox_file(yaml).is_err());
    }

    #[test]
    fn test_parse_rejects_unknown_defaults_field() {
        let yaml = r#"
defaults:
  cpus: 2
  memroy: 512
sandboxes:
  s:
    image: alpine
"#;
        let err = parse_sandbox_file(yaml).unwrap_err();
        assert!(err.contains("memroy"), "got: {err}");
    }

    #[test]
    fn test_resolve_remote_mcp_server() {
        std::env::set_var("NANOSB_TEST_MCP_TOKEN", "tok-123");
        let yaml = r#"
sandboxes:
  s:
    image: alpine
    mcp:
      linear:
        type: http
        url: https://mcp.linear.app/mcp
        headers:
          Authorization: "Bearer ${NANOSB_TEST_MCP_TOKEN}"
      legacy:
        type: sse
        url: https://example.com/sse
      fetch:
        command: uvx
        args: [mcp-server-fetch]
        env:
          KEEP: "${NANOSB_TEST_MCP_UNSET_VAR}"
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        let mcp = &configs[0].1.mcp_servers;
        assert_eq!(mcp["linear"].transport, crate::config::McpTransport::Http);
        assert_eq!(
            mcp["linear"].url.as_deref(),
            Some("https://mcp.linear.app/mcp")
        );
        assert_eq!(mcp["linear"].headers["Authorization"], "Bearer tok-123");
        assert_eq!(mcp["legacy"].transport, crate::config::McpTransport::Sse);
        assert_eq!(mcp["fetch"].transport, crate::config::McpTransport::Stdio);
        // An unset host variable stays as written for the agent to expand.
        assert_eq!(mcp["fetch"].env["KEEP"], "${NANOSB_TEST_MCP_UNSET_VAR}");
    }

    #[test]
    fn test_stdio_mcp_args_optional() {
        let yaml = r#"
sandboxes:
  s:
    image: alpine
    mcp:
      memory:
        command: mcp-memory
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        assert!(configs[0].1.mcp_servers["memory"].args.is_empty());
    }

    #[test]
    fn test_resolve_rejects_mismatched_mcp_fields() {
        for (server, want) in [
            ("type: http", "needs a url"),
            (
                "type: http\n        url: ftp://x",
                "must start with https://",
            ),
            (
                "type: http\n        url: https://x\n        command: npx",
                "not command",
            ),
            ("args: [x]", "needs a command"),
            (
                "command: npx\n        url: https://x",
                "need type http or sse",
            ),
        ] {
            let yaml = format!(
                "sandboxes:\n  s:\n    image: alpine\n    mcp:\n      bad:\n        {server}\n"
            );
            let file = parse_sandbox_file(&yaml).unwrap();
            let err = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap_err();
            assert!(
                err.contains("'bad'") && err.contains(want),
                "{server}: {err}"
            );
        }
    }

    #[test]
    fn test_parse_rejects_unknown_mcp_type() {
        let yaml = r#"
sandboxes:
  s:
    image: alpine
    mcp:
      x:
        type: websocket
        url: https://x
"#;
        assert!(parse_sandbox_file(yaml).is_err());
    }

    #[test]
    fn test_expand_env_vars_lenient() {
        std::env::set_var("NANOSB_TEST_LENIENT", "v");
        assert_eq!(
            expand_env_vars_lenient("a ${NANOSB_TEST_LENIENT} ${NANOSB_TEST_NOPE_42} ${} ${x"),
            "a v ${NANOSB_TEST_NOPE_42} ${} ${x"
        );
    }

    #[test]
    fn test_parse_rejects_unknown_mcp_field() {
        let yaml = r#"
sandboxes:
  s:
    image: alpine
    mcp:
      github:
        command: npx
        args: []
        commmand: npx
"#;
        assert!(parse_sandbox_file(yaml).is_err());
    }

    #[test]
    fn test_yaml_agent_config_parses_on_defaults_and_sandbox() {
        let yaml = r#"
defaults:
  image: base:latest
  agent_config:
    .omo/omo.jsonc: |
      {"categories": {"default": {"model": "a"}}}
sandboxes:
  test:
    type: oh-my-openagent
    agent_config:
      .claude/settings.json: |
        {"theme": "dark"}
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        assert_eq!(
            file.defaults.agent_config.as_ref().unwrap()[".omo/omo.jsonc"],
            "{\"categories\": {\"default\": {\"model\": \"a\"}}}\n"
        );
        assert_eq!(
            file.sandboxes["test"].agent_config.as_ref().unwrap()[".claude/settings.json"],
            "{\"theme\": \"dark\"}\n"
        );
    }

    #[test]
    fn test_yaml_agent_config_merges_defaults_then_sandbox() {
        let yaml = r#"
defaults:
  image: base:latest
  agent_config:
    .omc/config.json: from-defaults
    .claude/settings.json: from-defaults
sandboxes:
  test:
    type: oh-my-claude
    agent_config:
      .claude/settings.json: from-sandbox
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let configs = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap();
        let ac = &configs[0].1.agent_config;
        assert_eq!(ac[".omc/config.json"], "from-defaults");
        assert_eq!(ac[".claude/settings.json"], "from-sandbox");
    }

    #[test]
    fn test_yaml_agent_config_requires_type() {
        let yaml = r#"
sandboxes:
  test:
    image: base:latest
    agent_config:
      .omo/omo.jsonc: "{}"
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let err = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap_err();
        assert!(err.contains("requires a resolved 'type:'"), "got: {err}");
    }

    #[test]
    fn test_yaml_agent_config_rejects_traversal_key() {
        let yaml = r#"
sandboxes:
  test:
    image: base:latest
    type: oh-my-openagent
    agent_config:
      ../escape: "{}"
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let err = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap_err();
        assert!(err.contains(".."), "got: {err}");
    }

    #[test]
    fn test_yaml_agent_config_rejects_outside_prefix() {
        let yaml = r#"
sandboxes:
  test:
    image: base:latest
    type: oh-my-openagent
    agent_config:
      /etc/passwd: "{}"
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let err = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap_err();
        assert!(err.contains("relative to the guest home"), "got: {err}");
    }

    #[test]
    fn test_yaml_agent_config_rejects_oversized_file() {
        let big = "x".repeat(256 * 1024 + 1);
        let yaml = format!(
            r#"
sandboxes:
  test:
    image: base:latest
    type: oh-my-openagent
    agent_config:
      .omo/big.json: "{}"
"#,
            big
        );
        let file = parse_sandbox_file(&yaml).unwrap();
        let err = resolve_sandbox_configs(&file, std::path::Path::new("/tmp")).unwrap_err();
        assert!(err.contains("256 KiB"), "got: {err}");
    }

    #[test]
    fn test_yaml_agent_config_unknown_field_still_rejected() {
        let yaml = r#"
sandboxes:
  test:
    image: base:latest
    type: oh-my-openagent
    agent_config:
      .omo/omo.jsonc: "{}"
    agent_configg: {}
"#;
        let err = parse_sandbox_file(yaml).unwrap_err();
        assert!(err.contains("agent_configg"), "got: {err}");
    }

    #[test]
    fn test_parse_accepts_known_fields_and_aliases() {
        let yaml = r#"
defaults:
  image: alpine
  cpus: 2
  memory: 512
  timeout: 60
  disk: 1024
  max_pids: 128
  runAsRoot: true
  env:
    FOO: bar
  env_file: .env
  network:
    enabled: true
    mode: tsi
    scope: public
    ports: ["8080:80"]
    dns: ["8.8.8.8"]
  mounts:
    - host: /tmp
      container: /mnt
      readonly: true
      type: bind
  mcp:
    github:
      command: npx
      args: ["-y", "@modelcontextprotocol/server-github"]
      env:
        TOKEN: abc
      enabled: true
  project:
    path: ~/repos/frontend
    branch: main
    mount_point: /home/developer
    auto_sync: true
  agent: python-developer
  skills: [tdd]
  auto_mode: false
  interactive: false
  permissions: default
  prompt: hi
  model: claude-sonnet-4-5-20250929
  claude:
    theme: dark
  workspace:
    mode: isolated
    fresh_rootfs: true
  workdir: /home/developer

sandboxes:
  s:
    name: my-sandbox
    image: alpine
    type: claude
    run_as_root: false
    interactive: true
    model: claude-opus-4-20250514
    skills: [git-workflow]
    env:
      BAR: baz
    mcp:
      filesystem:
        command: npx
        args: ["-y", "@modelcontextprotocol/server-filesystem"]
    workspace:
      mode: shared
      fresh_rootfs: false
    network:
      enabled: false
      mode: bridge
      scope: any
      ports: ["3000:3000/udp"]
      dns: ["1.1.1.1"]
    mounts:
      - host: /data
        container: /data
        readonly: false
        type: bind
    claude:
      theme: light
    project:
      path: ~/repos/backend
      branch: dev
      mount_point: /home/developer
      auto_sync: false
"#;
        assert!(parse_sandbox_file(yaml).is_ok());
    }

    #[test]
    fn isolated_load_expands_env_file_vars_without_exporting_them() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("iso.env"),
            "NANOSB_ISO_TEST_A1B2=from-file\n",
        )
        .unwrap();
        let file = dir.path().join("sandbox.yml");
        std::fs::write(
            &file,
            "defaults:\n  image: t:latest\n  env_file: iso.env\nsandboxes:\n  a:\n    env:\n      COPY: \"x-${NANOSB_ISO_TEST_A1B2}\"\n",
        )
        .unwrap();
        let (configs, vars) = load_sandbox_files_isolated(std::slice::from_ref(&file)).unwrap();
        assert!(
            std::env::var_os("NANOSB_ISO_TEST_A1B2").is_none(),
            "the process environment is untouched"
        );
        let env = &configs[0].1.sandbox.env;
        assert_eq!(env.get("COPY").map(String::as_str), Some("x-from-file"));
        assert_eq!(
            env.get("NANOSB_ISO_TEST_A1B2").map(String::as_str),
            Some("from-file")
        );
        assert_eq!(
            vars.get("NANOSB_ISO_TEST_A1B2").map(String::as_str),
            Some("from-file")
        );
        // Same configs as the exporting loader (which the CLI keeps).
        let exported = load_sandbox_files(&[file]).unwrap();
        assert_eq!(exported[0].1.sandbox.env, *env);
        std::env::remove_var("NANOSB_ISO_TEST_A1B2");
    }

    // ---- WIN-51: config paths on every OS ----

    #[test]
    fn config_paths_relative_absolute_and_tilde() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path();
        assert_eq!(resolve_config_path("data", cfg), cfg.join("data"));
        assert_eq!(resolve_config_path("./a/b", cfg), cfg.join("./a/b"));
        let abs = cfg.join("abs dir").join("caf\u{e9}");
        let abs_s = abs.to_string_lossy().to_string();
        assert_eq!(resolve_config_path(&abs_s, Path::new("/elsewhere")), abs);
        let home = dirs::home_dir().unwrap();
        let got = resolve_config_path("~/x", cfg);
        assert!(got.starts_with(&home), "{got:?}");
        assert!(got.ends_with("x"));
    }

    #[test]
    fn env_file_absolute_with_spaces_and_long_path() {
        let dir = tempfile::tempdir().unwrap();
        let mut deep = dir.path().join("My Env Files");
        while deep.as_os_str().len() < 300 {
            deep.push("a-rather-long-directory-name-0123456789");
        }
        std::fs::create_dir_all(&deep).unwrap();
        let f = deep.join("vars.env");
        std::fs::write(&f, "A=1\n# c\nB = two words\n").unwrap();
        let vars = load_env_file(&f.to_string_lossy(), Path::new("/unused")).unwrap();
        assert_eq!(vars.get("A").map(String::as_str), Some("1"));
        assert_eq!(vars.get("B").map(String::as_str), Some("two words"));
        // Relative to the config directory.
        let rel = load_env_file("vars.env", &deep).unwrap();
        assert_eq!(rel.len(), 2);
    }

    #[cfg(windows)]
    #[test]
    fn config_paths_windows_forms() {
        let cfg = Path::new(r"C:\cfg dir");
        for p in [r"D:\data\x", "D:/data/x", r"\\server\share\x"] {
            assert_eq!(resolve_config_path(p, cfg), Path::new(p), "{p}");
        }
        assert_eq!(
            resolve_config_path(r"sub\dir", cfg),
            Path::new(r"C:\cfg dir\sub\dir")
        );
        let home = dirs::home_dir().unwrap();
        let got = resolve_config_path(r"~\proj", cfg);
        assert!(got.starts_with(&home), "{got:?}");
        assert!(got.ends_with("proj"));
    }

    #[cfg(windows)]
    #[test]
    fn mounts_host_and_project_path_windows() {
        let yaml = r#"
sandboxes:
  w:
    image: alpine:latest
    mounts:
      - host: 'D:\shared data\in'
        container: /in
      - host: D:/fwd/x
        container: /fwd
      - host: rel\sub
        container: /rel
      - host: '~\docs'
        container: /docs
    project:
      path: 'E:\code\my repo'
"#;
        let file = parse_sandbox_file(yaml).unwrap();
        let cfg = Path::new(r"C:\Users\me\proj");
        let configs = resolve_sandbox_configs(&file, cfg).unwrap();
        let c = &configs[0].1;
        let hosts: Vec<String> = c
            .sandbox
            .mounts
            .iter()
            .map(|m| m.host_path.to_string_lossy().into_owned())
            .collect();
        let home = dirs::home_dir().unwrap();
        assert_eq!(hosts[0], r"D:\shared data\in");
        assert_eq!(hosts[1], "D:/fwd/x");
        assert_eq!(hosts[2], r"C:\Users\me\proj\rel\sub");
        assert!(Path::new(&hosts[3]).starts_with(&home), "{hosts:?}");
        assert_eq!(
            c.sandbox.project.as_ref().unwrap().path,
            Path::new(r"E:\code\my repo")
        );
    }

    #[test]
    fn a_folder_has_one_whole_path() {
        let tmp = tempfile::tempdir().unwrap();
        let root = nanosb_platform::path::simplify(&tmp.path().canonicalize().unwrap());
        let work = root.join("work");
        std::fs::create_dir_all(work.join("app")).unwrap();
        for named in ["work", "work/.", "work/app/..", "./work/../work"] {
            let whole = whole_dir(&root.join(named)).unwrap();
            assert_eq!(whole.as_os_str(), work.as_os_str(), "{named}");
        }
        assert_eq!(
            whole_config_file(&root.join("work/../work/sandbox.yml")).unwrap(),
            work.join("sandbox.yml")
        );
        let here = std::env::current_dir().unwrap();
        assert_eq!(whole_dir(Path::new("")).unwrap(), here);
        assert_eq!(whole_dir(Path::new("a")).unwrap(), here.join("a"));
        // `..` after a link is above what the link leads to.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(work.join("app"), root.join("link")).unwrap();
            assert_eq!(whole_dir(&root.join("link/..")).unwrap(), work);
        }
    }

    /// `--config sandbox.yml` run from the directory that holds it names the
    /// same file the CWD auto-detection finds, however it is spelled.
    #[test]
    fn sandbox_file_listed_matches_the_same_file_however_named() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sandbox.yml");
        std::fs::write(&file, "sandboxes: {}\n").unwrap();
        let other = tempfile::tempdir().unwrap();
        let other_file = other.path().join("sandbox.yml");
        std::fs::write(&other_file, "sandboxes: {}\n").unwrap();

        // A different spelling of the same file (as `--config` may give it).
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let respelled = dir.path().join("sub").join("..").join("sandbox.yml");
        assert!(
            sandbox_file_listed(&[respelled], dir.path()),
            "respelled path"
        );
        assert!(
            sandbox_file_listed(std::slice::from_ref(&file), dir.path()),
            "absolute file"
        );
        assert!(
            sandbox_file_listed(&[dir.path().to_path_buf()], dir.path()),
            "the directory"
        );
        assert!(
            !sandbox_file_listed(&[other_file], dir.path()),
            "another file"
        );
        assert!(!sandbox_file_listed(&[], dir.path()), "nothing listed");
        let empty = tempfile::tempdir().unwrap();
        assert!(
            !sandbox_file_listed(&[file], empty.path()),
            "no sandbox file in dir"
        );
    }
}
