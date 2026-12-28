//! FFI-free deploy helpers shared by the CLI and host-side consumers.

use nanosb_platform::shell;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::starting::StartClaim;

/// Guest vsock port the exec agent listens on (bridged to a host socket).
pub const EXEC_VSOCK_PORT: u32 = 1024;

/// How long a start may go without getting any further ([`StartWatch`]) before
/// it is given up, and how long its exec channel may take to come up. The start
/// as a whole has no limit: a large image on a slow connection takes its time.
pub const SUPERVISOR_START_TIMEOUT_SECS: u64 = 300;

/// Host directory holding the cross-compiled guest binaries (exec agent).
///
/// Resolution order: `NANOSB_GUEST_BIN_DIR`, then `<NANOSB_RUNTIME_DIR>/guest-bin`
/// (an installation with its own files, `runtime_config::RUNTIME_DIR_ENV`),
/// then `$NANOSB_HOME/guest-bin` when `NANOSB_HOME` is an install root
/// (absolute, existing: `runtime_config::install_root`, the rule `libkrunfw`
/// follows too), then `~/.nanosandbox/guest-bin` (on Windows
/// `%USERPROFILE%\.nanosandbox\guest-bin`). A `NANOSB_HOME` that is not an
/// install root is ignored on every OS.
#[cfg(unix)]
pub fn guest_bin_dir() -> PathBuf {
    guest_bin_dir_in(
        std::env::var_os("NANOSB_GUEST_BIN_DIR").as_deref(),
        runtime_config::runtime_dir().as_deref(),
        std::env::var_os("NANOSB_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// [`guest_bin_dir`] on Windows: the same order and the same `NANOSB_HOME`
/// rule, with the user's profile directory
/// ([`nanosb_platform::sys::user_home`]) in place of `$HOME`.
#[cfg(windows)]
pub fn guest_bin_dir() -> PathBuf {
    guest_bin_dir_in(
        std::env::var_os("NANOSB_GUEST_BIN_DIR").as_deref(),
        runtime_config::runtime_dir().as_deref(),
        std::env::var_os("NANOSB_HOME").as_deref(),
        Some(nanosb_platform::sys::user_home().as_os_str()),
    )
}

/// [`guest_bin_dir`] for explicit values: `NANOSB_GUEST_BIN_DIR`, then
/// `<runtime_dir>/guest-bin`, then [`guest_bin_dir_for`]'s rules.
pub fn guest_bin_dir_in(
    guest_bin: Option<&std::ffi::OsStr>,
    runtime_dir: Option<&Path>,
    nanosb_home: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> PathBuf {
    match (guest_bin, runtime_dir) {
        (None, Some(dir)) => dir.join("guest-bin"),
        _ => guest_bin_dir_for(guest_bin, nanosb_home, home),
    }
}
/// [`guest_bin_dir`] for explicit `NANOSB_GUEST_BIN_DIR`, `NANOSB_HOME` and
/// `HOME` values.
pub fn guest_bin_dir_for(
    guest_bin: Option<&std::ffi::OsStr>,
    nanosb_home: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> PathBuf {
    if let Some(dir) = guest_bin {
        return PathBuf::from(dir);
    }
    if let Some(root) = runtime_config::install_root(nanosb_home) {
        return root.join("guest-bin");
    }
    let home = home
        .filter(|h| !h.is_empty())
        .unwrap_or(std::ffi::OsStr::new("/tmp"));
    Path::new(home).join(".nanosandbox").join("guest-bin")
}

/// Where the exec agent is looked for, in order.
///
/// Unix: `<guest bin dir>/exec-agent` only. Windows adds the directory of the
/// running executable (and of its resolved target, for a winget command
/// alias): the Windows release zip ships the x86_64 musl agent as
/// `bin\exec-agent` next to `nanosb.exe`, `krun.dll` and `krun-init`, and the
/// installer copies `bin\` as is, so a normal install needs no `guest-bin`.
/// Then `<NANOSB_RUNTIME_DIR>\bin\exec-agent`: the desktop app's runtime
/// folder (`desktop\runtime\<version>`, every file in `bin\`), for the
/// app's own process (`nanosb-desktop.exe` lives in another folder). Then
/// `%NANOSB_HOME%\bin\exec-agent` (the CLI installation's `bin\`).
pub fn exec_agent_candidates() -> Vec<PathBuf> {
    #[allow(unused_mut)]
    let mut c = vec![guest_bin_dir().join("exec-agent")];
    #[cfg(windows)]
    {
        let mut add = |p: PathBuf| {
            if !c.contains(&p) {
                c.push(p);
            }
        };
        if let Ok(exe) = std::env::current_exe() {
            let resolved = std::fs::canonicalize(&exe).ok();
            for e in std::iter::once(exe).chain(resolved) {
                if let Some(dir) = e.parent() {
                    add(dir.join("exec-agent"));
                }
            }
        }
        if let Some(dir) = runtime_config::runtime_dir() {
            add(dir.join("bin").join("exec-agent"));
        }
        add(nanosb_platform::sys::nanosb_home()
            .join("bin")
            .join("exec-agent"));
    }
    c
}

/// Path to the guest exec-agent binary for the host architecture, if staged.
pub fn exec_agent_path() -> Option<PathBuf> {
    exec_agent_candidates().into_iter().find(|p| p.exists())
}

/// How to build the agent, for the "not found" error.
#[cfg(not(windows))]
const AGENT_BUILD_HINT: &str = "cd guest/crates/exec-agent && \
     RUSTFLAGS=\"-C linker=rust-lld\" cargo build \
     --target aarch64-unknown-linux-musl --release";
#[cfg(windows)]
const AGENT_BUILD_HINT: &str = "cd guest/crates/exec-agent && \
     RUSTFLAGS=\"-C linker=rust-lld\" cargo build \
     --target x86_64-unknown-linux-musl --release \
     (or reinstall: the release zip ships it as bin\\exec-agent)";

/// Stage the exec agent into `dest` for injection into the guest.
///
/// Returns the guest-visible path to run as PID 1.
pub fn stage_exec_agent(dest: &Path) -> anyhow::Result<String> {
    let src = exec_agent_path().ok_or_else(|| {
        let looked: Vec<String> = exec_agent_candidates()
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        anyhow::anyhow!(
            "exec agent not found (looked in {}); build it with:\n  {}\n  \
             then copy it to {}",
            looked.join(", "),
            AGENT_BUILD_HINT,
            guest_bin_dir().display()
        )
    })?;
    std::fs::create_dir_all(dest)?;
    install_file_atomically(&src, &dest.join("exec-agent"))?;
    Ok(EXEC_AGENT_GUEST_PATH.to_string())
}

/// Guest-visible path of the staged exec agent: its own read-only share, so
/// the workload cannot replace the binary init later runs as root (the exec
/// agent and the kernel-sensor relay; activity-monitoring design §6.6 item 2). The
/// writable `agent` share at `/agent` only carries the boot env file.
pub const EXEC_AGENT_GUEST_PATH: &str = "/.nanosb-bin/exec-agent";
/// Host directory (under the sandbox directory) and guest target of that share.
pub const AGENT_BIN_DIR: &str = "agent-bin";
pub const AGENT_BIN_TARGET: &str = "/.nanosb-bin";

/// Where to stage the exec agent for `sandbox_dir`.
pub fn agent_bin_dir(sandbox_dir: &Path) -> std::path::PathBuf {
    sandbox_dir.join(AGENT_BIN_DIR)
}

/// The read-only share holding the exec agent.
pub fn agent_bin_mount(sandbox_dir: &Path) -> runtime_config::ExtraMount {
    runtime_config::ExtraMount {
        tag: runtime_config::AGENT_BIN_MOUNT_TAG.to_string(),
        host_path: agent_bin_dir(sandbox_dir).to_string_lossy().to_string(),
        target: AGENT_BIN_TARGET.to_string(),
        readonly: true,
        give: false,
    }
}

/// Where a sandbox of an earlier version has the exec agent: in the writable
/// `agent` share.
pub const EARLIER_EXEC_AGENT_PATH: &str = "/agent/exec-agent";

/// Whether `command` runs the staged exec agent, of this version or an earlier
/// one.
pub fn is_exec_agent(command: &str) -> bool {
    command == EXEC_AGENT_GUEST_PATH || command == EARLIER_EXEC_AGENT_PATH
}

/// Give a sandbox that an earlier version recorded the exec agent's own
/// read-only share: its config and mounts are changed as they are run, the
/// records stay. [`refresh_exec_agent`] puts the program there.
pub fn use_agent_share(
    config: &mut runtime_config::SandboxConfig,
    extra_mounts: &mut Vec<runtime_config::ExtraMount>,
    sandbox_dir: &Path,
) {
    let earlier = |p: &Option<String>| p.as_deref() == Some(EARLIER_EXEC_AGENT_PATH);
    if !earlier(&config.command) && !earlier(&config.exec_agent) {
        return;
    }
    let own = runtime_config::AGENT_BIN_MOUNT_TAG;
    // (A client's own command of that name, without the share, stays.)
    let Some(at) = extra_mounts.iter().position(|m| m.tag == "agent") else {
        return;
    };
    for path in [&mut config.command, &mut config.exec_agent] {
        if earlier(path) {
            *path = Some(EXEC_AGENT_GUEST_PATH.to_string());
        }
    }
    if !extra_mounts.iter().any(|m| m.tag == own) {
        extra_mounts.insert(at + 1, agent_bin_mount(sandbox_dir));
    }
}

/// Argument that turns the exec agent into an idle placeholder workload.
pub const EXEC_AGENT_IDLE_ARG: &str = "idle";

/// Install `src` at `target` (mode 0755) without disturbing a running guest;
/// see [`install_bytes`].
fn install_file_atomically(src: &Path, target: &Path) -> anyhow::Result<()> {
    install_bytes(&std::fs::read(src)?, target)
}

/// Install `body` at `target` (mode 0755) without disturbing a running guest:
/// identical content is left alone, and new content is written to a temp file
/// and renamed over `target`, so a process executing the old file over
/// virtiofs keeps its open inode instead of seeing it truncated.
fn install_bytes(body: &[u8], target: &Path) -> anyhow::Result<()> {
    // The guest can write to this folder (the `agent` share): never read,
    // chmod or write through a link it may have left there, and read nothing
    // that cannot be identical.
    let current = std::fs::symlink_metadata(target).ok();
    let unchanged = current
        .as_ref()
        .is_some_and(|m| m.is_file() && m.len() == body.len() as u64)
        && std::fs::read(target).is_ok_and(|cur| cur == body);
    if !unchanged {
        if current.is_some_and(|m| m.is_dir()) {
            std::fs::remove_dir_all(target)?;
        }
        let file_name = target
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let tmp = target.with_file_name(format!(".{file_name}.tmp.{}", std::process::id()));
        let staged = (|| -> std::io::Result<()> {
            if std::fs::symlink_metadata(&tmp).is_ok_and(|m| m.is_dir()) {
                std::fs::remove_dir_all(&tmp)?;
            }
            let _ = std::fs::remove_file(&tmp);
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)?;
            std::io::Write::write_all(&mut f, body)?;
            drop(f);
            nanosb_platform::sys::set_executable(&tmp)?;
            std::fs::rename(&tmp, target)
        })();
        if let Err(e) = staged {
            // Never leave a partial temp file behind next to the target.
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
    }
    // Unchanged content may still have lost its exec bit; restore it.
    nanosb_platform::sys::set_executable(target)?;
    Ok(())
}

/// Where a sandbox's env/secrets came from, recorded so that a later start can
/// find them again ([`crate::boot_env`]) without persisting any secret values.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct Origin {
    /// `"manifest"` (declared in sandbox.yml) or `"cli"` (`nanosb run` flags).
    pub source: String,
    /// Env **key names** only (never values) to re-resolve on restart.
    #[serde(default)]
    pub env_keys: Vec<String>,
    /// `--env-file` path(s) to re-read on restart.
    #[serde(default)]
    pub env_files: Vec<String>,
    /// Path to the declaring `sandbox.yml`, when `source == "manifest"`.
    #[serde(default)]
    pub manifest_path: Option<String>,
    /// Those of `env_keys` taken from the host's variable of the same name
    /// (`-e NAME`), to be read again.
    #[serde(default)]
    pub host_keys: Vec<String>,
    /// Those of `env_keys` whose value was in the command itself
    /// (`-e NAME=VALUE`): it is saved nowhere.
    #[serde(default)]
    pub given_keys: Vec<String>,
    /// What the agent's plan set itself, with its values: not the user's.
    #[serde(default)]
    pub own_env: std::collections::BTreeMap<String, String>,
    /// `env_keys` has the names of the whole environment, also when it is empty.
    /// (Earlier versions did not record them for every sandbox.)
    #[serde(default)]
    pub names_env: bool,
    /// It was started although nobody knows whether it had an environment
    /// ([`crate::boot_env::unknown_notice`]), until somebody says so.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub env_unknown: bool,
    /// The sandbox it was made from (a fork, a restore), and the digest of what
    /// that one ran with, until it has run itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_digest: Option<String>,
    /// The relative paths that `nanosb restart --from` made whole, until the
    /// next `nanosb apply`: another `--from` can take another folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative: Option<RelativePaths>,
}

/// Paths as `nanosb apply` of an earlier version saved them.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default, PartialEq, Eq)]
pub struct RelativePaths {
    /// The `sandbox.yml`, as it was named.
    pub manifest_path: String,
    /// Each path by its place in the sandbox's records.
    pub paths: std::collections::BTreeMap<String, String>,
}

impl Origin {
    pub fn cli(env_keys: Vec<String>, env_files: Vec<String>) -> Self {
        Self {
            source: "cli".to_string(),
            env_keys,
            env_files,
            names_env: true,
            ..Self::default()
        }
    }

    pub fn manifest(manifest_path: Option<String>, env_keys: Vec<String>) -> Self {
        Self {
            source: "manifest".to_string(),
            env_keys,
            manifest_path,
            names_env: true,
            ..Self::default()
        }
    }

    /// The origin of an environment that a program gave (an SDK, the TUI, the
    /// desktop app, `nanosb supervise`): the names in `boot_env_json`.
    pub fn given(boot_env_json: &str) -> Self {
        let mut env: std::collections::BTreeMap<String, String> =
            serde_json::from_str(boot_env_json).unwrap_or_default();
        // What the runtime set with a registry login: the same for everybody.
        let own = env.contains_key(runtime_config::DOCKER_AUTH_ENV)
            && env.get("DOCKER_CONFIG").map(String::as_str)
                == Some(runtime_config::DOCKER_CONFIG_DIR);
        let own_env = own.then(|| env.remove_entry("DOCKER_CONFIG")).flatten();
        Self {
            own_env: own_env.into_iter().collect(),
            ..Self::cli(env.into_keys().collect(), Vec::new())
        }
    }

    /// `given` was given to a start. With `flags` (`-e` as typed, and env files) it is
    /// looked for there from now on. What a program gave has no source: a name that
    /// has one on record keeps it, and one that it took from an env file on record
    /// (the desktop does) stays that file's.
    pub fn now_from(
        &mut self,
        given: &std::collections::HashMap<String, String>,
        flags: Option<(&[String], &[String])>,
    ) {
        let mut of_files = std::collections::HashMap::new();
        if flags.is_none() {
            let files = self.env_files.iter().filter(|f| Path::new(f).is_absolute());
            of_files.extend(files.filter_map(|f| read_env_file(f).ok()).flatten());
        }
        for (name, value) in given {
            if flags.is_some() {
                self.host_keys.retain(|k| k != name);
                self.given_keys.retain(|k| k != name);
                self.own_env.remove(name);
            }
            if self.env_keys.contains(name) || self.own_env.get(name) == Some(value) {
                continue;
            }
            self.env_keys.push(name.clone());
            if flags.is_none() && of_files.get(name) != Some(value) {
                self.given_keys.push(name.clone());
            }
        }
        self.env_keys.sort();
        if let Some((args, files)) = flags {
            self.env_files.retain(|f| !files.contains(f));
            self.env_files.extend(files.iter().cloned());
            *self = std::mem::take(self).with_flags(args);
        }
    }

    /// The names that its env files have now are on record from now on: one that goes
    /// later is missed.
    pub fn record_files(&mut self) {
        if !self.names_env {
            return;
        }
        let files = self.env_files.iter().filter(|f| Path::new(f).is_absolute());
        let vars = files.filter_map(|f| read_env_file(f).ok()).flatten();
        for (name, _) in vars {
            if !self.env_keys.contains(&name) && !self.own_env.contains_key(&name) {
                self.env_keys.push(name);
            }
        }
        self.env_keys.sort();
    }

    /// Those of `-e` ([`Self::host_keys`], [`Self::given_keys`]) as they were
    /// typed: a later one of the same name wins.
    pub fn with_flags(mut self, env_args: &[String]) -> Self {
        for arg in env_args {
            let (name, by_hand) = match arg.split_once('=') {
                Some((name, _)) => (name, true),
                None => (arg.as_str(), false),
            };
            self.host_keys.retain(|k| k != name);
            self.given_keys.retain(|k| k != name);
            match by_hand {
                true => self.given_keys.push(name.to_string()),
                false => self.host_keys.push(name.to_string()),
            }
            if !self.env_keys.iter().any(|k| k == name) {
                self.env_keys.push(name.to_string());
            }
        }
        self
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_string())
    }
}

/// The variables of a `.env`-style file of `nanosb run`, in its order.
pub fn read_env_file(path: &str) -> anyhow::Result<Vec<(String, String)>> {
    const MAX_ENV_FILE: u64 = 1 << 20;
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            anyhow::bail!("env file '{}' is a symlink; refusing", path)
        }
        Ok(m) if !m.is_file() => anyhow::bail!("env file '{}' is not a regular file", path),
        Ok(m) if m.len() > MAX_ENV_FILE => {
            anyhow::bail!("env file '{}' is too large ({} bytes)", path, m.len())
        }
        Ok(_) => {}
        Err(e) => anyhow::bail!("failed to access env file '{}': {}", path, e),
    }
    let content = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("Failed to read env file '{}': {}", path, e))?;
    let lines = content.lines().map(str::trim);
    Ok(lines
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect())
}

/// Limits for inline `agent_config` files (see plan §4.2).
const AGENT_CONFIG_MAX_FILES: usize = 32;
const AGENT_CONFIG_MAX_FILE_BYTES: usize = 256 * 1024;
const AGENT_CONFIG_MAX_TOTAL_BYTES: usize = 1024 * 1024;

/// Validate an `agent_config` key: relative, non-empty, no NUL, no `..`.
fn validate_agent_config_key(key: &str) -> anyhow::Result<()> {
    if key.is_empty() {
        anyhow::bail!("agent_config key must not be empty");
    }
    if key.contains('\0') {
        anyhow::bail!("agent_config key must not contain NUL bytes");
    }
    let p = Path::new(key);
    if p.is_absolute() {
        anyhow::bail!("agent_config key must be relative, got absolute: {key}");
    }
    for comp in p.components() {
        match comp {
            std::path::Component::ParentDir => {
                anyhow::bail!("agent_config key must not contain '..': {key}")
            }
            std::path::Component::CurDir => {
                anyhow::bail!("agent_config key must not contain '.': {key}")
            }
            _ => {}
        }
    }
    if key.split('/').any(|c| c == "." || c.is_empty()) {
        anyhow::bail!("agent_config key must not contain '.' or empty path components: {key}");
    }
    Ok(())
}

/// Reject writing through a symlinked parent component under `root`.
fn reject_symlink_parents(root: &Path, target: &Path) -> anyhow::Result<()> {
    // Reject a symlinked target too: `std::fs::write` follows it, so a link
    // planted at the planned file path could redirect the write outside the
    // sandbox directory.
    if let Ok(meta) = std::fs::symlink_metadata(target) {
        if meta.file_type().is_symlink() {
            anyhow::bail!("agent_config target is a symlink: {}", target.display());
        }
    }
    let rel = target
        .strip_prefix(root)
        .map_err(|_| anyhow::anyhow!("agent_config target escapes the sandbox dir"))?;
    let mut cur = root.to_path_buf();
    for comp in rel.parent().unwrap_or(Path::new("")).components() {
        cur.push(comp);
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_symlink() => {
                anyhow::bail!(
                    "agent_config parent component is a symlink: {}",
                    cur.display()
                )
            }
            Ok(_) => {}
            Err(_) => break, // component not yet created; nothing to check
        }
    }
    Ok(())
}

/// Split a serialized sandbox config into (config without env, env JSON object).
///
/// Secrets must not be persisted to disk nor placed on the supervisor command
/// line; the env is delivered separately via the supervisor's process environment.
/// Docker registry credentials are secrets too: they move out of
/// `docker.registry_auths` into the env (`NANOSB_DOCKER_AUTH`, `DOCKER_CONFIG`).
pub fn extract_boot_env(config_json: &str) -> anyhow::Result<(String, String)> {
    let mut cfg: runtime_config::SandboxConfig = serde_json::from_str(config_json)?;
    let mut env = std::mem::take(&mut cfg.env);
    if let Some(docker) = cfg.docker.as_mut() {
        docker.move_registry_auths_into_env(&mut env);
    }
    Ok((serde_json::to_string(&cfg)?, serde_json::to_string(&env)?))
}

/// Everything needed to spawn a supervisor for a `SandboxSpec`, computed once so
/// `nanosb supervise` and the helper (`create_sandbox`) never diverge.
#[derive(Debug, Clone)]
pub struct SupervisorSpawn {
    pub name: String,
    pub sandbox_dir: PathBuf,
    pub config_json: String,
    pub extra_mounts_json: String,
    pub boot_env_json: String,
    pub origin_json: String,
    pub timeout_secs: u32,
}

/// Prepare the on-disk wiring + spawn payload for a sandbox spec: stage the
/// guest exec-agent, set the vsock `exec.sock`, and build the `agent` virtiofs
/// extra mount. Shared by every entry point that spawns a supervisor.
pub fn prepare_supervisor_spawn(
    spec: &nanosb_protocol::SandboxSpec,
    starting: &StartClaim,
) -> anyhow::Result<SupervisorSpawn> {
    let name = spec
        .name
        .clone()
        .ok_or_else(|| anyhow::anyhow!("spec.name is required"))?;
    nanosb_protocol::check_sandbox_name(&name)?;
    let mut config = crate::spec::spec_to_config(spec)?;

    let sandbox_dir = crate::supervisor::sandbox_dir(&name);
    starting.check(&sandbox_dir)?;

    // Materialize inline agent config files and append file mounts after the
    // spec's existing mounts so they override directory mounts.
    if !spec.agent_config.is_empty() {
        if spec.agent_config.len() > AGENT_CONFIG_MAX_FILES {
            anyhow::bail!("agent_config exceeds the {AGENT_CONFIG_MAX_FILES}-file limit");
        }
        let home = config
            .home
            .clone()
            .unwrap_or_else(|| "/home/developer".to_string());
        let agent_config_dir = sandbox_dir.join("agent-config");
        let mut total_bytes = 0usize;
        for (key, body) in &spec.agent_config {
            validate_agent_config_key(key)?;
            if body.len() > AGENT_CONFIG_MAX_FILE_BYTES {
                anyhow::bail!("agent_config file '{key}' exceeds the 256 KiB limit");
            }
            total_bytes += body.len();
            if total_bytes > AGENT_CONFIG_MAX_TOTAL_BYTES {
                anyhow::bail!("agent_config exceeds the 1 MiB total limit");
            }
            let host_file = agent_config_dir.join(key);
            reject_symlink_parents(&sandbox_dir, &host_file)?;
            if let Some(parent) = host_file.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&host_file, body)?;
            let guest_path = format!("{home}/{key}");
            let mut mount = runtime_config::Mount::virtiofs(&host_file, &guest_path);
            mount.file = true;
            mount.readonly = false;
            config.mounts.push(mount);
        }
    }

    let mut extra_mounts = vec![
        wire_exec_agent(&mut config, starting)?,
        agent_bin_mount(&sandbox_dir),
    ];
    // The exec channel is already wired above, so this only adds the data disk;
    // it is the same call the local front doors (`apply`, the TUI) make.
    extra_mounts.extend(wire_docker(&mut config, starting)?);

    let extra_mounts_json = serde_json::to_string(&extra_mounts)?;
    let config_json = serde_json::to_string(&config)?;
    let (config_json, boot_env_json) = extract_boot_env(&config_json)?;
    let origin_json = Origin::given(&boot_env_json).to_json();

    Ok(SupervisorSpawn {
        name,
        sandbox_dir,
        config_json,
        extra_mounts_json,
        boot_env_json,
        origin_json,
        timeout_secs: config.timeout_secs,
    })
}

/// Pure half of the exec-agent wiring (no I/O): point the vsock fields at
/// `<sandbox_dir>/exec.sock` and return the `agent` virtiofs extra mount for
/// `<sandbox_dir>/agent`.
///
/// With no workload `command` the agent becomes PID 1 and serves exec directly;
/// with a workload, the workload stays PID 1 (exit/stdio/signal contract) and
/// the agent runs resident alongside it (`exec_agent`). Running the agent also
/// moves the boot env into the guest env file instead of the kernel cmdline.
///
/// With Docker enabled the agent always runs resident: the guest init starts a
/// resident agent before it drops to the spec `user`, and the agent needs root
/// to bootstrap dockerd (mount the data disk, start the daemon). With no
/// command, the workload is then the agent's `idle` placeholder (run as the
/// spec user); exec sessions run as root unless they ask for the workload
/// user (`ExecOptions::workload_user`).
pub fn plan_exec_agent(
    config: &mut runtime_config::SandboxConfig,
    sandbox_dir: &Path,
) -> runtime_config::ExtraMount {
    let agent_dir = sandbox_dir.join("agent");
    let exec_sock = sandbox_dir.join("exec.sock");
    config.vsock_socket = Some(exec_sock.to_string_lossy().to_string());
    config.vsock_port = Some(EXEC_VSOCK_PORT);
    if config.command.is_none() && docker_enabled(config) {
        config.exec_agent = Some(EXEC_AGENT_GUEST_PATH.to_string());
        config.command = Some(EXEC_AGENT_GUEST_PATH.to_string());
        config.command_args = vec![EXEC_AGENT_IDLE_ARG.to_string()];
    } else if config.command.is_none() {
        config.command = Some(EXEC_AGENT_GUEST_PATH.to_string());
        config.command_args = vec![EXEC_VSOCK_PORT.to_string()];
    } else {
        config.exec_agent = Some(EXEC_AGENT_GUEST_PATH.to_string());
    }
    runtime_config::ExtraMount {
        tag: "agent".to_string(),
        host_path: agent_dir.to_string_lossy().to_string(),
        target: "/agent".to_string(),
        readonly: false,
        give: false,
    }
}

/// Side-effect half of the exec-agent wiring, for a sandbox about to be
/// (re)spawned with no VM running: stage the binary (atomic, skipped when
/// identical) and clear a stale `exec.sock` left by a previous VM, so
/// `wait_for_exec_channel` cannot mistake it for the new listener. Never call
/// it for a running sandbox: that socket is the live libkrun listener (libkrun
/// itself also unlinks the path right before binding at boot).
pub fn materialize_exec_agent(starting: &StartClaim) -> anyhow::Result<()> {
    let sandbox_dir = starting.dir();
    std::fs::create_dir_all(sandbox_dir.join("agent"))?;
    stage_exec_agent(&agent_bin_dir(sandbox_dir))?;
    let _ = std::fs::remove_file(sandbox_dir.join("exec.sock"));
    Ok(())
}

/// The guest agent of the running runtime, read once: a supervisor keeps
/// booting its sandbox with the agent it started with, also when an update
/// replaces the installed file before an in-place restart.
pub struct RuntimeAgent(Result<Vec<u8>, String>);

impl RuntimeAgent {
    /// Read the installed agent.
    pub fn load() -> Self {
        Self(match exec_agent_path() {
            Some(p) => std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display())),
            None => Err(format!("none in {}", guest_bin_dir().display())),
        })
    }
}

/// Give a sandbox the guest agent of the runtime that is about to boot its
/// VM. The supervisor calls it before every boot (the first one and an
/// in-place restart), so a sandbox made by an earlier version never boots
/// with that version's agent, which may not know how this runtime boots it.
///
/// The program goes to its own share ([`agent_bin_mount`]), or to the `agent`
/// share of a sandbox that has only that. Both shares always end up in
/// `sandbox_dir`: a restored or forked sandbox never shares another sandbox's
/// copy. A no-op without them. When this runtime's agent is missing or cannot
/// be read, the sandbox's own copy is kept ([`AgentRefresh::Kept`]).
pub fn refresh_exec_agent(
    sandbox_dir: &Path,
    extra_mounts: &mut [runtime_config::ExtraMount],
    vm_running: bool,
    agent: &RuntimeAgent,
) -> anyhow::Result<AgentRefresh> {
    let (own, env) = (runtime_config::AGENT_BIN_MOUNT_TAG, "agent");
    if !extra_mounts.iter().any(|m| m.tag == own || m.tag == env) {
        return Ok(AgentRefresh::NotUsed);
    }
    if vm_running {
        anyhow::bail!("the sandbox's VM is still running; its guest agent was not replaced");
    }
    let env_dir = sandbox_dir.join("agent");
    let mut dir = env_dir.clone();
    for mount in extra_mounts.iter_mut() {
        if mount.tag == own {
            dir = agent_bin_dir(sandbox_dir);
            mount.host_path = dir.to_string_lossy().to_string();
        } else if mount.tag == env {
            std::fs::create_dir_all(&env_dir)?;
            mount.host_path = env_dir.to_string_lossy().to_string();
        }
    }
    let target = dir.join("exec-agent");
    // A link is not a copy: it could name any file of the host.
    let is_copy = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file());
    let earlier = env_dir.join("exec-agent");
    if agent.0.is_err() && !is_copy(&target) && is_copy(&earlier) {
        // Of the version that made the sandbox.
        std::fs::create_dir_all(&dir)?;
        install_file_atomically(&earlier, &target)?;
    }
    match &agent.0 {
        Ok(body) => {
            std::fs::create_dir_all(&dir)?;
            install_bytes(body, &target)?;
            Ok(AgentRefresh::Current)
        }
        Err(why) if is_copy(&target) => Ok(AgentRefresh::Kept(why.clone())),
        Err(why) => anyhow::bail!("this runtime's guest agent cannot be used: {why}"),
    }
}

/// What [`refresh_exec_agent`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentRefresh {
    /// The sandbox has no share for the exec agent.
    NotUsed,
    /// The copy is this runtime's agent.
    Current,
    /// This runtime's agent is missing or unreadable (why); the sandbox keeps
    /// its copy.
    Kept(String),
}

/// Mark the shares that are the sandbox's own (`<sandbox_dir>/state/…`), whose
/// root-owned files the guest gives to the workload user at boot
/// ([`runtime_config::ExtraMount::give`]). A project, a clone or any other
/// folder stays unmarked.
pub fn mark_state_shares(sandbox_dir: &Path, extra_mounts: &mut [runtime_config::ExtraMount]) {
    let state = std::fs::canonicalize(sandbox_dir.join("state")).ok();
    for m in extra_mounts {
        m.give = match (&state, std::fs::canonicalize(&m.host_path)) {
            (Some(state), Ok(host)) => host.starts_with(state),
            _ => false,
        };
    }
}

/// The file in a sandbox's folder that says what became of the work only its
/// guest holds (Windows' isolated workspace), run by run: `{run, state:
/// running|saved|unsaved, head?, ref?, why?}`. `run` is the run's `started_at`.
const WORK_RECORD: &str = "work.json";

/// The run `run` has a guest that works: until a save says otherwise, its work
/// is only on its disk. Only for a sandbox that keeps such work.
pub fn record_work_running(sandbox_dir: &Path, run: &str) -> std::io::Result<()> {
    record_work_running_on(sandbox_dir, run, cfg!(windows))
}

fn record_work_running_on(sandbox_dir: &Path, run: &str, windows: bool) -> std::io::Result<()> {
    if !holds_work(sandbox_dir, windows) {
        return Ok(());
    }
    let text = serde_json::json!({ "run": run, "state": "running" }).to_string();
    write_whole(&sandbox_dir.join(WORK_RECORD), text.as_bytes())
}

/// Record what the save at the end of the run `run` came to: `Ok((head, to))`,
/// all of it, the sandbox's branch at commit `head`, in the project's ref `to`;
/// or why not.
///
/// `Err((why, stuck))`: `stuck` when saving again does not change it (see
/// [`work_stuck`]).
pub fn record_work(
    sandbox_dir: &Path,
    run: &str,
    work: Result<(String, String), (String, bool)>,
) -> std::io::Result<()> {
    let text = match work {
        Ok((head, to)) => {
            serde_json::json!({ "run": run, "state": "saved", "head": head, "ref": plain(&to) })
        }
        Err((why, stuck)) => {
            serde_json::json!({ "run": run, "state": "unsaved", "why": plain(&why), "stuck": stuck })
        }
    };
    write_whole(&sandbox_dir.join(WORK_RECORD), text.to_string().as_bytes())
}

/// [`record_work`] of a complete save. `ignored` names what git ignores in the
/// sandbox, which stayed there (empty: nothing); `more` are the refs its other work is
/// in, and their commits.
pub fn record_saved(
    sandbox_dir: &Path,
    run: &str,
    head: &str,
    to: &str,
    ignored: &str,
    more: &[(String, String)],
) -> std::io::Result<()> {
    let text = serde_json::json!({
        "run": run, "state": "saved", "head": head, "ref": plain(to), "ignored": plain(ignored),
        "more": more.iter().map(|(name, id)| [plain(name), plain(id)]).collect::<Vec<_>>(),
    });
    write_whole(&sandbox_dir.join(WORK_RECORD), text.to_string().as_bytes())
}

/// Whether the last save ended every program in the sandbox before its last part
/// ([`record_saved`]), so that nothing was written after it.
pub(crate) fn ended_programs_first(sandbox_dir: &Path) -> bool {
    record_of(sandbox_dir, WORK_RECORD).is_ok_and(|r| r.get("ignored").is_some())
}

/// The workload of the run `run` ran, whether its guest answered or not:
/// unless a save says otherwise, its work is only on its disk. Leaves a
/// record of that run as it is.
pub fn record_work_ran(sandbox_dir: &Path, run: &str) -> std::io::Result<()> {
    record_work_ran_on(sandbox_dir, run, cfg!(windows))
}

fn record_work_ran_on(sandbox_dir: &Path, run: &str, windows: bool) -> std::io::Result<()> {
    let record = std::fs::read_to_string(sandbox_dir.join(WORK_RECORD)).unwrap_or_default();
    let this_run = serde_json::from_str::<serde_json::Value>(&record)
        .ok()
        .and_then(|v| v.get("run")?.as_str().map(str::to_string))
        .is_some_and(|r| r == run);
    match this_run {
        true => Ok(()),
        false => record_work_running_on(sandbox_dir, run, windows),
    }
}

/// The VM of the run `run` ended by itself before a save: its work stayed on
/// its disk. Only where that run's guest worked ([`record_work_running`]).
pub fn record_work_ended(sandbox_dir: &Path, run: &str) -> std::io::Result<()> {
    let record = std::fs::read_to_string(sandbox_dir.join(WORK_RECORD))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    let running = record.as_ref().is_some_and(|r| {
        r.get("run").and_then(|v| v.as_str()) == Some(run)
            && r.get("state").and_then(|v| v.as_str()) == Some("running")
    });
    match running {
        true => record_work(sandbox_dir, run, Err((ENDED_WITH_WORKLOAD.into(), false))),
        false => Ok(()),
    }
}

/// The file in a sandbox's folder that keeps the name of the branch its isolated
/// workspace works on, where its `sandbox.yml` names none.
const WORKSPACE_BRANCH: &str = "workspace-branch";

/// Give the isolated workspace of the sandbox in `sandbox_dir` (Windows) one
/// branch for the sandbox's life: `nanosb/<id>`, chosen at its first start and
/// kept beside its disk. Saves go to `refs/nanosb/<id>`. A `branch:` of the
/// user's stays as it is. A sandbox an earlier version made works on the branch
/// of its own first start, which the runtime then asks its guest for (as after
/// an `Err`, which leaves the branch open).
pub fn keep_workspace_branch(
    sandbox_dir: &Path,
    config: &mut runtime_config::SandboxConfig,
) -> std::io::Result<()> {
    keep_workspace_branch_on(sandbox_dir, config, cfg!(windows))
}

fn keep_workspace_branch_on(
    sandbox_dir: &Path,
    config: &mut runtime_config::SandboxConfig,
    windows: bool,
) -> std::io::Result<()> {
    let isolated = config.workspace_mode == runtime_config::WorkspaceMode::Isolated;
    let Some(project) = config.project.as_mut().filter(|_| windows && isolated) else {
        return Ok(());
    };
    if project.branch.is_some() {
        return Ok(());
    }
    let file = sandbox_dir.join(WORKSPACE_BRANCH);
    let kept = std::fs::read_to_string(&file).unwrap_or_default();
    let is_ours = |name: &str| {
        let id = name.strip_prefix("nanosb/").unwrap_or_default();
        id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit())
    };
    if is_ours(kept.trim()) {
        project.branch = Some(kept.trim().to_string());
        return Ok(());
    }
    let mut id = [0u8; 4];
    getrandom::fill(&mut id).map_err(|e| std::io::Error::other(e.to_string()))?;
    let id: String = id.iter().map(|b| format!("{b:02x}")).collect();
    let name = format!("nanosb/{id}");
    write_whole(&file, name.as_bytes())?;
    project.branch = Some(name);
    Ok(())
}

/// The file that asks the next start of a sandbox to run without its workload,
/// only for its work to be saved at the stop after it.
const SAVE_ONLY: &str = "save-only";

/// Ask the next start of the sandbox in `sandbox_dir` to boot without its
/// workload, only to save the work its disk alone holds. Only where it holds
/// such work (Windows' isolated workspace).
pub fn ask_save_only(sandbox_dir: &Path) -> std::io::Result<bool> {
    if !holds_work(sandbox_dir, cfg!(windows)) {
        return Ok(false);
    }
    std::fs::write(sandbox_dir.join(SAVE_ONLY), b"").map(|()| true)
}

/// Whether this start, of a supervisor that began at `began`, is one
/// [`ask_save_only`] asked for: only a request of the last two minutes counts,
/// and it counts once; an older one (a start that never came) is dropped.
pub fn take_save_only(sandbox_dir: &Path, began: std::time::SystemTime) -> bool {
    let asked = save_only_asked(sandbox_dir, began);
    drop_save_only(sandbox_dir);
    asked
}

/// [`take_save_only`], which leaves the request. No workload runs in such a start,
/// so nothing of its environment is needed.
pub fn save_only_asked(sandbox_dir: &Path, began: std::time::SystemTime) -> bool {
    std::fs::symlink_metadata(sandbox_dir.join(SAVE_ONLY))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| began.duration_since(t).ok().or(Some(Duration::ZERO)))
        .is_some_and(|age| age < SAVE_ONLY_FRESH)
        && holds_work(sandbox_dir, cfg!(windows))
}

/// Forget a start only to save that was asked for and did not come.
pub fn drop_save_only(sandbox_dir: &Path) {
    let _ = std::fs::remove_file(sandbox_dir.join(SAVE_ONLY));
}

/// How long a request for a start only to save waits for that start.
const SAVE_ONLY_FRESH: Duration = Duration::from_secs(120);

/// Whether what keeps the sandbox's work on its disk is something saving again
/// does not change (a commit that fails, a repository inside the project,
/// names git refuses): it has to be fixed in the sandbox first.
pub fn work_stuck(sandbox_dir: &Path) -> bool {
    work_stuck_on(sandbox_dir, cfg!(windows))
}

fn work_stuck_on(sandbox_dir: &Path, windows: bool) -> bool {
    no_save_reaches_on(sandbox_dir, windows)
        || std::fs::read_to_string(sandbox_dir.join(WORK_RECORD))
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .is_some_and(|v| v.get("stuck").and_then(|s| s.as_bool()) == Some(true))
}

const ENDED_WITH_WORKLOAD: &str =
    "its VM ended before its work could be saved: its workload ended, or the VM stopped by itself";

/// Write `path` whole or not at all: by a new file renamed over it. It is on the disk
/// before it is there under its name, so a computer that stops leaves one of the two.
fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension(format!("new-{}", std::process::id()));
    let done = std::fs::File::create(&tmp)
        .and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all()))
        .and_then(|()| std::fs::rename(&tmp, path));
    // (Windows opens no folder like that; a rename lost there leaves the old record.)
    #[cfg(unix)]
    if let Some(dir) = path.parent().filter(|_| done.is_ok()) {
        std::fs::File::open(dir)?.sync_all()?;
    }
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

/// Unicode's format characters (Cf) that change how text shows: bidi controls,
/// zero widths, the byte order mark.
fn is_format(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// Text the guest had a say in, without control characters, and not long.
fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| (!c.is_control() || *c == '\n') && !is_format(*c))
        .take(4000)
        .collect()
}

/// [`holds_work`] on this system.
pub fn holds_work_here(sandbox_dir: &Path) -> bool {
    holds_work(sandbox_dir, cfg!(windows))
}

/// The project of the sandbox in `sandbox_dir` when its workspace is on its own
/// disk ([`holds_work`]). `Err`: its records can't be read, so nobody knows.
pub(crate) fn workspace_on_its_disk(
    sandbox_dir: &Path,
    windows: bool,
) -> Result<Option<runtime_config::ProjectConfig>, String> {
    if !holds_work(sandbox_dir, windows) {
        return Ok(None);
    }
    let config = record_of(sandbox_dir, "config.json")?;
    let project = config.get("project").cloned().unwrap_or_default();
    serde_json::from_value(project)
        .map(Some)
        .map_err(|e| format!("its config.json could not be read: {e}"))
}

fn record_of(sandbox_dir: &Path, file: &str) -> Result<serde_json::Value, String> {
    let text = std::fs::read(sandbox_dir.join(file)).map_err(|e| e.to_string());
    text.and_then(|t| serde_json::from_slice(&t).map_err(|e| e.to_string()))
        .map_err(|e| format!("its {file} could not be read: {e}"))
}

/// For a sandbox an earlier version made on Windows (0.4.0-rc1 to rc5), by the
/// desktop or the TUI before its clone was the workspace there too, or by
/// `nanosb apply` with a copy of a folder that is no repository: what the user
/// has to know when it starts.
pub fn older_workspace_notice(sandbox_dir: &Path) -> Option<String> {
    older_workspace_notice_on(sandbox_dir, cfg!(windows))
}

fn older_workspace_notice_on(sandbox_dir: &Path, windows: bool) -> Option<String> {
    if let Some(copy) = folder_copy(sandbox_dir, windows) {
        return Some(folder_copy_notice(&copy));
    }
    let own = own_disk_workspace(sandbox_dir, windows).ok().flatten();
    own.filter(|(_, older)| *older).map(|_| {
        "An earlier version made this sandbox: it works on a copy of the project on its own disk, which Changes, Sync, Discard and Create PR do not show. Stop it to save its work to the project (under refs/nanosb/). To work in the clone the app shows, copy out what git ignores there, stop it and choose Recreate, then Recreate anyway (TUI: `/restart --discard-unsaved`): the agent's conversations and sign-ins stay."
            .to_string()
    })
}

/// [`workspace_on_its_disk`], and whether the sandbox is such an older one.
fn own_disk_workspace(
    sandbox_dir: &Path,
    windows: bool,
) -> Result<Option<(runtime_config::ProjectConfig, bool)>, String> {
    let Some(project) = workspace_on_its_disk(sandbox_dir, windows)? else {
        return Ok(None);
    };
    let deploy = record_of(sandbox_dir, "deploy.json")?;
    let mounts = deploy.get("extra_mounts_json").and_then(|m| m.as_str());
    let mounts: Vec<runtime_config::ExtraMount> = serde_json::from_str(mounts.unwrap_or_default())
        .map_err(|e| format!("its deploy.json could not be read: {e}"))?;
    // `nanosb apply` plans the project folder itself there.
    let older = mounts.iter().any(|m| {
        m.target.trim_end_matches('/') == project.mount_point.trim_end_matches('/')
            && Path::new(&m.host_path) != project.path
    });
    Ok(Some((project, older)))
}

/// Where the last save put the work of a sandbox whose workspace is on its own
/// disk, for a message. `None` when it has no such workspace, or its work is not
/// all saved ([`unsaved_work`]).
pub fn saved_work(sandbox_dir: &Path) -> Option<String> {
    saved_work_on(sandbox_dir, cfg!(windows))
}

/// What a stop says of a complete save: where the work is, and how the user gets it.
pub fn saved_at_stop(sandbox_dir: &Path) -> Option<String> {
    saved_at_stop_on(sandbox_dir, cfg!(windows))
}

fn saved_at_stop_on(sandbox_dir: &Path, windows: bool) -> Option<String> {
    let at = saved_work_on(sandbox_dir, windows)?;
    let merge = match at.split_once(" (commit ") {
        Some((to, _)) if to.starts_with("refs/nanosb") && shell::is_plain(to) => {
            format!(" (`git merge {to}`)")
        }
        _ => String::new(),
    };
    Some(format!("Its work was saved to the project as {at}{merge}."))
}

pub(crate) fn saved_work_on(sandbox_dir: &Path, windows: bool) -> Option<String> {
    if !holds_work(sandbox_dir, windows) || unsaved_work_on(sandbox_dir, windows).is_some() {
        return None;
    }
    let record = std::fs::read_to_string(sandbox_dir.join(WORK_RECORD)).ok()?;
    let record: serde_json::Value = serde_json::from_str(&record).ok()?;
    let text = |k: &str| record.get(k)?.as_str().map(str::to_string);
    let id = text("head")?;
    let head: String = id.chars().take(12).collect();
    // Another sandbox on a branch of that name can have moved it on since (on macOS and
    // Windows also one that differs only in letter case).
    let project = workspace_on_its_disk(sandbox_dir, windows).ok().flatten();
    let at = text("ref").map(|to| {
        let now = project.and_then(|p| sandbox::project::ref_that_holds(&p.path, &to, &id));
        now.unwrap_or(to)
    });
    Some(match at {
        // (The user may copy it: an agent can choose the name of a branch.)
        Some(to) => format!("{} (commit {head})", shell::cleaned(&to)),
        // Saved by an earlier version, which did not say where.
        None => format!("commit {head} (`git for-each-ref refs/nanosb` lists where)"),
    })
}

/// Whether the sandbox in `sandbox_dir` keeps work that only its guest holds:
/// a project in an isolated workspace, on Windows.
fn holds_work(sandbox_dir: &Path, windows: bool) -> bool {
    if !windows {
        return false;
    }
    let text = match std::fs::read(sandbox_dir.join("config.json")) {
        Ok(text) => text,
        // Never started, unless a run of it left a record.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return sandbox_dir.join(WORK_RECORD).exists()
        }
        // Unreadable: it may.
        Err(_) => return true,
    };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&text) else {
        return true;
    };
    let project = v.get("project").is_some_and(|p| !p.is_null());
    let shared = v.get("workspace_mode").and_then(|m| m.as_str()) == Some("shared");
    project && !shared
}

/// Why the sandbox in `sandbox_dir` has work its project lacks, if it has: a
/// remove asks before it deletes that. A run whose guest never came up did no
/// work, and leaves the record of the one before as it was.
pub fn unsaved_work(sandbox_dir: &Path) -> Option<String> {
    unsaved_work_on(sandbox_dir, cfg!(windows))
}

pub(crate) fn unsaved_work_on(sandbox_dir: &Path, windows: bool) -> Option<String> {
    let told = |why: &str| {
        format!(
            "its work is not all in the project ({}). Start it, then stop it, to save its work, or remove it anyway",
            plain(why).trim()
        )
    };
    let record = std::fs::read_to_string(sandbox_dir.join(WORK_RECORD))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    let field = |k: &str| {
        record
            .as_ref()
            .and_then(|r| r.get(k)?.as_str().map(str::to_string))
    };
    // Its guest has a copy of the folder, and no repository to save it to.
    if no_save_reaches_on(sandbox_dir, windows) {
        return Some(
            "its work is not in the project (the project folder is no git repository, and nothing can be saved from the sandbox's own disk into such a folder: start it and copy out what you need)"
                .to_string(),
        );
    }
    if field("state").as_deref() == Some("unsaved") {
        return Some(told(&field("why").unwrap_or_default()));
    }
    if !holds_work(sandbox_dir, windows) {
        return None;
    }
    let Some(state) = field("state") else {
        return Some(told(
            "it was made before the app recorded saves of its work",
        ));
    };
    let last =
        crate::supervisor::client::SupervisorClient::at(sandbox_dir.to_path_buf()).read_state();
    let this_run = last.as_ref().map(|s| s.started_at.clone()) == field("run");
    // A later run whose guest never came up changed nothing.
    let idle = !this_run && last.as_ref().is_some_and(|s| !s.exec_ready);
    if state != "saved" || !(this_run || idle) {
        return Some(told(
            "no complete save of its last run is recorded: it was stopped by force, or its supervisor or this computer stopped meanwhile",
        ));
    }
    let Some(head) = field("head") else {
        return Some(told("the record of its last save names no commit"));
    };
    // Saved, as far as the project is there to have it.
    match own_disk_workspace(sandbox_dir, windows) {
        Err(why) => Some(told(&why)),
        Ok(Some((p, _))) if !p.path.is_dir() => Some(told(&format!(
            "the project's folder is not there: {}",
            p.path.display()
        ))),
        // The user may have deleted the ref, or made the project anew.
        Ok(Some((p, _))) => {
            let more = record.as_ref().and_then(|r| r.get("more")?.as_array());
            let more = more.into_iter().flatten();
            let mut ids = vec![head];
            ids.extend(more.filter_map(|m| m.get(1)?.as_str().map(str::to_string)));
            match sandbox::project::missing_commits(&p.path, &ids).as_deref() {
                Ok([]) => None,
                Ok([id, more @ ..]) => Some(told(&format!(
                    "no branch, tag or other ref of the project has the commit {}{} any more that its last save brought",
                    id.chars().take(12).collect::<String>(),
                    match more.len() {
                        0 => String::new(),
                        n => format!(" and {n} more"),
                    }
                ))),
                Err(e) => Some(told(&format!("the project could not be looked at: {e}"))),
            }
        }
        Ok(None) => None,
    }
}

/// Why the sandbox in `sandbox_dir` is not deleted unless the user says so
/// (`--discard-unsaved`, *Remove anyway*): its workspace is on its own disk
/// (Windows). A record that everything was saved is no leave to delete it: a
/// save never brings what git ignores. `None`: the host has its work.
pub fn kept_work(sandbox_dir: &Path) -> Option<String> {
    kept_work_on(sandbox_dir, cfg!(windows))
}

pub(crate) fn kept_work_on(sandbox_dir: &Path, windows: bool) -> Option<String> {
    // Until the new sandbox runs, a failed create must not lose the disk.
    work_now_on(sandbox_dir, windows).or_else(|| given_up_work(sandbox_dir))
}

/// [`kept_work`] without what the user gave up in this process
/// ([`give_up_disk_work`]): what making the sandbox again has to ask about. The word
/// was given for that one time: a `nanosb run` under the name asks again.
pub fn asked_work(sandbox_dir: &Path) -> Option<String> {
    asked_work_on(sandbox_dir, cfg!(windows))
}

pub(crate) fn asked_work_on(sandbox_dir: &Path, windows: bool) -> Option<String> {
    let given_up = || match given_up_record(sandbox_dir)?.get("by") {
        Some(by) if *by == this_process() => None,
        _ => given_up_work(sandbox_dir),
    };
    work_now_on(sandbox_dir, windows).or_else(given_up)
}

/// [`kept_work`] by the records of the sandbox as it is, whatever was given up.
fn work_now_on(sandbox_dir: &Path, windows: bool) -> Option<String> {
    use crate::supervisor::client::{Life, SupervisorClient};
    if holds_work(sandbox_dir, windows) && !no_save_reaches_on(sandbox_dir, windows) {
        let client = SupervisorClient::at(sandbox_dir.to_path_buf());
        // Its own supervisor asks before a boot: nothing runs then.
        let own = std::process::id() as i32;
        let life = match client.read_state() {
            Some(s) if s.supervisor_pid == Some(own) => Life::Down,
            _ => client.life(),
        };
        let now = match life {
            Life::Up => Some("it runs, and its work is on its own disk. Stop it to save its work, or remove it anyway"),
            Life::Ending => Some("it is stopping, and what is on its own disk is being saved. Wait until it has stopped, or remove it anyway"),
            Life::Down => None,
        };
        if let Some(now) = now {
            return Some(now.to_string());
        }
    }
    work_on_disk(sandbox_dir, windows)
}

/// [`kept_work`], whether the sandbox runs or not.
fn work_on_disk(sandbox_dir: &Path, windows: bool) -> Option<String> {
    if let Some(why) = unsaved_work_on(sandbox_dir, windows) {
        return Some(why);
    }
    if let Some(at) = saved_work_on(sandbox_dir, windows) {
        let record = record_of(sandbox_dir, WORK_RECORD).unwrap_or_default();
        match record.get("ignored").and_then(|i| i.as_str()) {
            Some("") => {
                return Some(format!(
                    "its last save brought its commits and changed files to the project as {at}, and git ignores no file there. Copy out what else you need from its disk, or remove it anyway"
                ))
            }
            Some(ignored) => {
                return Some(format!(
                    "its last save brought its commits to the project as {at}, but not the files git ignores, which are only on its disk: {ignored}. Copy out what you need, or remove it anyway"
                ))
            }
            // Of an earlier version, whose save ended no program first.
            None => {}
        }
        return Some(format!(
            "its last save brought its commits to the project as {at}, but not the files git ignores, nor anything written after the save: those are only on its disk. Copy out what you need, or remove it anyway"
        ));
    }
    // Its config says nothing of a workspace there, or nobody knows: one that
    // was made again under this name leaves its record.
    let recorded = windows && sandbox_dir.join(WORK_RECORD).exists();
    (recorded || holds_work(sandbox_dir, windows)).then(|| {
        "its disk has a project's work, and nobody knows whether all of it was saved. Copy out what you need, or remove it anyway"
            .to_string()
    })
}

/// Whether a boot with `config` makes the sandbox's writable disk anew: the disk
/// can't change its size, and `fresh_rootfs` wants a new one each time (the
/// runtime's `prepare_writable_disk`).
fn replaces_disk(sandbox_dir: &Path, config: &runtime_config::SandboxConfig) -> bool {
    let Ok(disk) = std::fs::metadata(sandbox_dir.join("rw.ext4")) else {
        return false;
    };
    config.fresh_rootfs || disk.len() != disk_bytes(config.disk_quota_mb)
}

/// The size of the writable disk of a sandbox with the `disk` limit `quota_mb`,
/// as the supervisor and the runtime's `writable_disk_bytes` make it.
pub fn disk_bytes(quota_mb: u64) -> u64 {
    let mb = match quota_mb {
        0 => crate::capacity::sandbox_disk_quota_mb().unwrap_or(0),
        mb => mb,
    };
    match mb {
        0 => (16 * 1024) << 20,
        mb => mb.max(64) << 20,
    }
}

/// Refuse a start of the sandbox in `sandbox_dir` as `config` that would delete
/// or hide a project's work on its disk ([`kept_work`]). Every start comes by
/// here twice: before its files are written over the last one's, and in the
/// supervisor before each boot.
pub fn refuse_disk_loss(
    sandbox_dir: &Path,
    config: &runtime_config::SandboxConfig,
) -> Result<(), String> {
    refuse_disk_loss_on(sandbox_dir, config, cfg!(windows))
}

pub(crate) fn refuse_disk_loss_on(
    sandbox_dir: &Path,
    config: &runtime_config::SandboxConfig,
    windows: bool,
) -> Result<(), String> {
    let Some(why) = work_left_behind(sandbox_dir, config, windows) else {
        return Ok(());
    };
    let name = sandbox_dir.file_name().unwrap_or_default();
    let name = name.to_string_lossy();
    let what = match replaces_disk(sandbox_dir, config) {
        true if config.fresh_rootfs => "`fresh_rootfs` would delete its disk",
        true => "another `disk` size would delete its disk",
        false => "it would no longer work on what its disk has",
    };
    let how = save_by_cli_on(sandbox_dir, &name, windows);
    Err(format!("'{name}' was not started: {what}, and {why}{how}"))
}

/// Why what the disk of the sandbox in `sandbox_dir` has of its project can't be
/// given up now ([`give_up_disk_work`]): something of it runs. Its stop saves that
/// work or says why it can't, and the user has not seen which.
pub fn stop_before_giving_up(sandbox_dir: &Path) -> Option<String> {
    stop_before_giving_up_on(sandbox_dir, cfg!(windows))
}

fn stop_before_giving_up_on(sandbox_dir: &Path, windows: bool) -> Option<String> {
    use crate::supervisor::client::{Life, SupervisorClient};
    let runs = || SupervisorClient::at(sandbox_dir.to_path_buf()).life() != Life::Down;
    (holds_work(sandbox_dir, windows) && runs()).then(|| {
        "It works on its own disk. Stop it first: that saves its work. Recreate then says what the new sandbox would not have."
            .to_string()
    })
}

/// What [`give_up_disk_work`] took from the records, until the new sandbox runs: who
/// gave it up (`by`), for which disk (`disk`), and the records themselves.
const GIVEN_UP: &str = "given-up.json";

fn given_up_record(sandbox_dir: &Path) -> Option<serde_json::Value> {
    match std::fs::read(sandbox_dir.join(GIVEN_UP)) {
        // One that can't be read is there all the same.
        Ok(text) => Some(serde_json::from_slice(&text).unwrap_or_default()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => Some(serde_json::Value::Null),
    }
}

/// Whether what the sandbox's disk has was given up, and the disk is still there:
/// nothing saves that any more, as its records are gone.
pub fn is_given_up(sandbox_dir: &Path) -> bool {
    work_now_on(sandbox_dir, cfg!(windows)).is_none() && given_up_work(sandbox_dir).is_some()
}

/// What to say of work that was given up while its disk is there. `None` once the disk
/// was made anew: a create that failed after that has taken the work with it.
fn given_up_work(sandbox_dir: &Path) -> Option<String> {
    let record = given_up_record(sandbox_dir)?;
    let gone = record
        .get("disk")
        .is_some_and(|disk| !disk.is_null() && *disk != disk_mark(sandbox_dir));
    // One that is set aside meanwhile comes back (`disk_swap`).
    let aside = crate::supervisor::disk_swap::is_set_aside(sandbox_dir);
    (!gone || aside).then(|| {
        "it was being made again without what its own disk has, and has not run since: the disk still has that work. Make it again, or remove it anyway"
            .to_string()
    })
}

/// Which file the writable disk is; null: there is none.
fn disk_mark(sandbox_dir: &Path) -> serde_json::Value {
    let disk = sandbox_dir.join("rw.ext4");
    let Ok(id) = nanosb_platform::fs::path_file_id(&disk) else {
        return serde_json::Value::Null;
    };
    // A new file may get the number of the one before.
    let made = std::fs::metadata(&disk).and_then(|m| m.created()).ok();
    let made = made.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    serde_json::json!([format!("{id:?}"), made.map(|d| d.as_nanos().to_string())])
}

fn this_process() -> serde_json::Value {
    let pid = std::process::id();
    let made = nanosb_platform::process::ProcessHandle::open(pid as i32)
        .and_then(|h| h.creation_stamp())
        .ok();
    serde_json::json!([pid, made])
}

/// The sandbox in `sandbox_dir` runs: what was given up for it is no longer asked
/// about.
pub fn forget_given_up(sandbox_dir: &Path) {
    let _ = std::fs::remove_file(sandbox_dir.join(GIVEN_UP));
}

/// The user said to make the sandbox in `sandbox_dir` again without what its own
/// disk has of its project ([`kept_work`]): making it again no longer asks about
/// that. A remove still does, until the new sandbox runs ([`forget_given_up`]).
/// Only once nothing of it runs. The disk itself (installed packages) and
/// `state/` (conversations, sign-ins) stay; a start as before
/// (`nanosb restart`) still finds the work on it.
pub fn give_up_disk_work(sandbox_dir: &Path) -> std::io::Result<()> {
    give_up_disk_work_on(sandbox_dir, cfg!(windows))
}

fn give_up_disk_work_on(sandbox_dir: &Path, windows: bool) -> std::io::Result<()> {
    if work_now_on(sandbox_dir, windows).is_some() {
        let text = |file: &str| {
            let text = std::fs::read(sandbox_dir.join(file)).unwrap_or_default();
            String::from_utf8_lossy(&text).into_owned()
        };
        let mut taken = serde_json::Map::new();
        for file in ["config.json", "deploy.json", WORK_RECORD, WORKSPACE_BRANCH] {
            taken.insert(file.to_string(), text(file).into());
        }
        taken.insert("by".into(), this_process());
        taken.insert("disk".into(), disk_mark(sandbox_dir));
        let taken = serde_json::Value::Object(taken).to_string();
        write_whole(&sandbox_dir.join(GIVEN_UP), taken.as_bytes())?;
    } else if let Some(mut before) = given_up_record(sandbox_dir) {
        // Given up before, by a create that failed: the word is this one's now.
        if !before.is_object() {
            before = serde_json::json!({});
        }
        before["by"] = this_process();
        write_whole(&sandbox_dir.join(GIVEN_UP), before.to_string().as_bytes())?;
    }
    match std::fs::read(sandbox_dir.join("config.json")) {
        Ok(text) => {
            // One that can't be read says nothing, and the new start writes its own.
            let config = serde_json::from_slice::<serde_json::Value>(&text).ok();
            let mut config = config.filter(|c| c.is_object()).unwrap_or_default();
            config["workspace_mode"] = "shared".into();
            write_whole(
                &sandbox_dir.join("config.json"),
                config.to_string().as_bytes(),
            )?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    for file in [WORKSPACE_BRANCH, WORK_RECORD] {
        match std::fs::remove_file(sandbox_dir.join(file)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

/// [`kept_work`] as a sentence for the app: "Its … ."
pub fn kept_work_sentence(why: &str) -> String {
    let (first, rest) = match (why.strip_prefix("its "), why.strip_prefix("it ")) {
        (Some(rest), _) => ("Its", rest),
        (_, Some(rest)) => ("It", rest),
        _ => ("Its disk:", why),
    };
    let rest = rest.split(". Start it").next().unwrap_or(rest);
    let rest = rest.split(", or remove it anyway").next().unwrap_or(rest);
    format!("{first} {rest}.")
}

/// [`kept_work`] as the refusal to delete the sandbox, with the way through.
pub fn refuse_removal(sandbox_dir: &Path) -> Result<(), String> {
    refuse_removal_on(sandbox_dir, cfg!(windows))
}

pub(crate) fn refuse_removal_on(sandbox_dir: &Path, windows: bool) -> Result<(), String> {
    let Some(why) = kept_work_on(sandbox_dir, windows) else {
        return Ok(());
    };
    let name = sandbox_dir.file_name().unwrap_or_default();
    let name = name.to_string_lossy();
    Err(format!(
        "sandbox '{name}' was kept: {why} (`nanosb rm --discard-unsaved {}`)",
        shell::word_or(&name, "name")
    ))
}

/// Whether no save can bring the work on the sandbox's own disk to its project:
/// one an earlier version made with a copy of a folder that is no repository
/// itself (it may hold some).
pub fn no_save_reaches(sandbox_dir: &Path) -> bool {
    no_save_reaches_on(sandbox_dir, cfg!(windows))
}

fn no_save_reaches_on(sandbox_dir: &Path, windows: bool) -> bool {
    folder_copy(sandbox_dir, windows).is_some()
}

/// The project of a sandbox that works on a copy of a folder that is no git
/// repository, on its own disk (Windows, made by an earlier version).
fn folder_copy(sandbox_dir: &Path, windows: bool) -> Option<runtime_config::ProjectConfig> {
    let own = workspace_on_its_disk(sandbox_dir, windows).ok().flatten();
    own.filter(|p| is_no_repository(&p.path))
}

/// A folder without a `.git` of its own, as the runtime tells them apart.
fn is_no_repository(path: &Path) -> bool {
    path.is_dir() && !path.join(".git").exists()
}

fn folder_copy_notice(project: &runtime_config::ProjectConfig) -> String {
    format!(
        "An earlier version made this sandbox: it works on a copy of {} on its own disk. That folder is no git repository, so its work can't be saved there. Copy out what you need, remove the sandbox (`nanosb rm --discard-unsaved`), then create it again.",
        project.path.display()
    )
}

/// Where `nanosb apply` has the sandbox in `sandbox_dir` work: in the project
/// folder itself, on every system, whatever is in it (macOS and Linux never do
/// anything else: the folder is mounted). Only Windows can also keep a clone on
/// the sandbox's own disk, and does so in two cases:
///
/// - the file says so (`own_disk`: `workspace.mode: isolated`) and the project is
///   a git repository; into any other folder nothing could be saved back,
/// - the sandbox has one already: work may be there alone, so it stays.
///
/// Sets `config`'s mode accordingly. Returns what to tell the user, where it is
/// not what the file says or the sandbox differs from a new one.
pub(crate) fn place_workspace(
    sandbox_dir: &Path,
    config: &mut runtime_config::SandboxConfig,
    own_disk: bool,
    windows: bool,
) -> Option<String> {
    use runtime_config::WorkspaceMode;
    if !windows || config.workspace_mode == WorkspaceMode::Shared {
        return None;
    }
    let project = config.project.as_ref()?;
    let there = workspace_on_its_disk(sandbox_dir, windows).ok().flatten();
    if let Some(there) = there.filter(|p| same_place(p, project)) {
        if is_no_repository(&there.path) {
            return Some(folder_copy_notice(&there));
        }
        return (!own_disk).then(|| own_disk_notice(sandbox_dir, &there, windows));
    }
    if own_disk && !is_no_repository(&project.path) {
        return None;
    }
    let notice = own_disk.then(|| {
        format!(
            "{} is no git repository, so the sandbox can't keep it on its own disk (`mode: isolated`): it works in the folder itself, and what it changes or deletes there is changed at once.",
            project.path.display()
        )
    });
    config.workspace_mode = WorkspaceMode::Shared;
    notice
}

fn own_disk_notice(
    sandbox_dir: &Path,
    project: &runtime_config::ProjectConfig,
    windows: bool,
) -> String {
    let saved = match saved_work_on(sandbox_dir, windows) {
        Some(at) => format!("its last stop saved its commits as {at}"),
        None => "each stop saves its commits to the project, under refs/nanosb/".to_string(),
    };
    let name = sandbox_dir.file_name().unwrap_or_default();
    let name = name.to_string_lossy();
    format!(
        "this sandbox was made with a clone of {} on its own disk and keeps it; {saved}. A new one works in the folder itself, as on macOS and Linux. To change over: stop it, copy out what git ignores, `nanosb rm --discard-unsaved {}`, and apply again. To keep it this way, write `mode: isolated` under `workspace:`.",
        project.path.display(),
        shell::word_or(&name, "name")
    )
}

/// The same project at the same place in the guest.
fn same_place(a: &runtime_config::ProjectConfig, b: &runtime_config::ProjectConfig) -> bool {
    let at = |p: &runtime_config::ProjectConfig| p.mount_point.trim_end_matches('/').to_string();
    a.path == b.path && at(a) == at(b)
}

/// [`refuse_disk_loss`] in the supervisor. Who started it was asked already, also about
/// what was given up in that process.
pub fn refuse_disk_loss_at_boot(
    sandbox_dir: &Path,
    config: &runtime_config::SandboxConfig,
) -> Result<(), String> {
    match work_now_on(sandbox_dir, cfg!(windows)) {
        Some(_) => refuse_disk_loss(sandbox_dir, config),
        None => Ok(()),
    }
}

/// Why the sandbox in `sandbox_dir` can't be made again as `config`: it would
/// no longer work on what its own disk has, or the disk would go
/// ([`replaces_disk`]).
pub(crate) fn work_left_behind(
    sandbox_dir: &Path,
    config: &runtime_config::SandboxConfig,
    windows: bool,
) -> Option<String> {
    let isolated = config.workspace_mode == runtime_config::WorkspaceMode::Isolated;
    let goes_on = match (workspace_on_its_disk(sandbox_dir, windows), &config.project) {
        (Ok(None), _) => true,
        (Ok(Some(old)), Some(new)) => isolated && same_place(&old, new),
        (Ok(Some(_)), None) | (Err(_), _) => false,
    };
    match goes_on && !replaces_disk(sandbox_dir, config) {
        true => None,
        false => asked_work_on(sandbox_dir, windows),
    }
}

/// The project whose work the sandbox in `sandbox_dir` has on its own disk (on `windows`;
/// the TUI of 0.4.0-rc1 to rc5 made it so there): who goes on with that work starts the
/// sandbox as it is. Made again it would work in the host's clone, without what is there.
pub fn project_on_its_disk(sandbox_dir: &Path, windows: bool) -> Option<PathBuf> {
    let there = workspace_on_its_disk(sandbox_dir, windows).ok().flatten()?;
    let starts = sandbox_dir.join("deploy.json").is_file();
    (starts && asked_work_on(sandbox_dir, windows).is_some()).then_some(there.path)
}

/// To add to [`kept_work`] for a user of the command line: how to save the
/// work of the sandbox `name`. Empty when nothing does.
pub fn save_by_cli(sandbox_dir: &Path, name: &str) -> String {
    save_by_cli_on(sandbox_dir, name, cfg!(windows))
}

pub(crate) fn save_by_cli_on(sandbox_dir: &Path, name: &str, windows: bool) -> String {
    if no_save_reaches_on(sandbox_dir, windows) {
        return String::new();
    }
    let name = shell::word_or(name, "name");
    if work_now_on(sandbox_dir, windows).is_none() {
        return format!(" (`nanosb rm --discard-unsaved {name}`)");
    }
    match saved_work_on(sandbox_dir, windows) {
        Some(_) => format!(" (`nanosb rm --discard-unsaved {name}`)"),
        None if crate::supervisor::client::SupervisorClient::at(sandbox_dir.to_path_buf())
            .is_running() =>
        {
            format!(" (`nanosb stop {name}` saves it)")
        }
        None => format!(" (`nanosb restart {name}`, then `nanosb stop {name}`, saves it)"),
    }
}

/// Why a sandbox can't start whose `clone` could not get files of its own. (The clone is
/// named beside the command, which can't have every path.)
fn not_its_own(clone: &str, why: &dyn std::fmt::Display, over_a_limit: bool) -> String {
    let why = format!("its project clone {clone} shares files with your repository, and could not be given its own: {why}");
    // Too large to check within the limits: it can't start, but its work can be saved.
    match over_a_limit {
        true => format!(
            "{why}. `{} --no-limits`, run in the project folder, saves its work to the project; then remove this sandbox and create it again",
            sandbox::project::cleanup_command(clone)
        ),
        false => why,
    }
}

/// Before a boot: the project clones of the sandbox in `sandbox_dir` have
/// object files of their own, no second names of the user's repository's.
///
/// Once done for a clone, later boots skip it. `done` hears how many files were
/// looked at, now and then: an old clone may have many.
pub fn own_clone_files(sandbox_dir: &Path, done: &dyn Fn(usize)) -> Result<usize, String> {
    let mut files = 0;
    for clone in crate::clone_ops::clones_of(sandbox_dir) {
        if sandbox::project::is_owned(&clone) || sandbox::project::in_other_home(&clone).is_some() {
            continue;
        }
        sandbox::clone_worker::met_a_limit();
        files += sandbox::clone_git::own_files(&clone, done).map_err(|e| {
            not_its_own(
                &clone.to_string_lossy(),
                &e,
                sandbox::clone_worker::met_a_limit(),
            )
        })?;
        sandbox::project::mark_owned(&clone);
    }
    Ok(files)
}

/// [`plan_exec_agent`] + [`materialize_exec_agent`], for front doors that
/// always (re)spawn (the spec path, the TUI).
pub fn wire_exec_agent(
    config: &mut runtime_config::SandboxConfig,
    starting: &StartClaim,
) -> anyhow::Result<runtime_config::ExtraMount> {
    materialize_exec_agent(starting)?;
    Ok(plan_exec_agent(config, starting.dir()))
}

/// Config -> wire `monitor` block (inverse of the mapping in
/// [`crate::spec::spec_to_config`]). Helper for builders that turn a
/// `SandboxConfig` into a `SandboxSpec`, so the block reaches `nanosb
/// supervise` intact. No production builder exists in this repo today (the
/// cloud node agent and shim build specs in their own repositories).
pub fn monitor_spec_from_config(
    c: &runtime_config::SandboxConfig,
) -> Option<nanosb_protocol::MonitorConfig> {
    c.monitor.as_ref().map(|m| nanosb_protocol::MonitorConfig {
        enabled: m.enabled,
        layers: nanosb_protocol::MonitorLayers {
            net: m.layers.net,
            fs: m.layers.fs,
            proc: m.layers.proc,
            exec: m.layers.exec,
            pty: m.layers.pty,
            console: m.layers.console,
        },
        require: m
            .require
            .iter()
            .map(|s| match s {
                runtime_config::MonitorSource::Net => nanosb_protocol::MonitorSource::Net,
                runtime_config::MonitorSource::Fs => nanosb_protocol::MonitorSource::Fs,
                runtime_config::MonitorSource::Proc => nanosb_protocol::MonitorSource::Proc,
                runtime_config::MonitorSource::Exec => nanosb_protocol::MonitorSource::Exec,
                runtime_config::MonitorSource::Pty => nanosb_protocol::MonitorSource::Pty,
                runtime_config::MonitorSource::Console => nanosb_protocol::MonitorSource::Console,
            })
            .collect(),
        keep: m.keep,
        max_size_bytes: m.max_size_bytes,
        redact_extra_patterns: m.redact_extra_patterns.clone(),
    })
}

/// What [`plan_docker`] decided; feed it to [`materialize_docker`].
#[derive(Debug, Clone, Default)]
pub struct DockerWiring {
    /// The `agent` extra mount when the plan wired the exec-agent; the caller
    /// must mount it FIRST.
    pub agent_mount: Option<runtime_config::ExtraMount>,
}

/// Pure half of the Docker wiring shared by every front door (spec/helper,
/// `nanosb apply`, the TUI). Strict no-op unless `config.docker.enabled`.
///
/// When enabled: adds the `/var/lib/docker` data disk mount and, if the exec
/// channel is not wired yet (`vsock_socket` unset), plans the exec-agent via
/// [`plan_exec_agent`] (the agent is what bootstraps dockerd in the guest).
/// No I/O, so `nanosb apply` can hash the final config (and `--dry-run` report
/// the same action as a real apply) without touching a running sandbox.
pub fn plan_docker(
    config: &mut runtime_config::SandboxConfig,
    sandbox_dir: &Path,
) -> anyhow::Result<DockerWiring> {
    if !docker_enabled(config) {
        return Ok(DockerWiring::default());
    }
    let agent_mount = if config.vsock_socket.is_none() {
        Some(plan_exec_agent(config, sandbox_dir))
    } else {
        None
    };
    add_docker_data_mount(config, sandbox_dir)?;
    Ok(DockerWiring { agent_mount })
}

/// Side-effect half of the Docker wiring: create/grow the data disk image and,
/// when the plan wired the exec-agent, [`materialize_exec_agent`]. Run it only
/// right before (re)spawning the sandbox, never for a running one.
pub fn materialize_docker(
    config: &runtime_config::SandboxConfig,
    starting: &StartClaim,
    wiring: &DockerWiring,
) -> anyhow::Result<()> {
    if !docker_enabled(config) {
        return Ok(());
    }
    if wiring.agent_mount.is_some() {
        materialize_exec_agent(starting)?;
    }
    create_docker_data_image(config, starting.dir())
}

/// [`plan_docker`] + [`materialize_docker`], for front doors that always
/// (re)spawn (the spec path, the TUI). Returns the `agent` extra mount when it
/// wired one; the caller must mount it FIRST.
pub fn wire_docker(
    config: &mut runtime_config::SandboxConfig,
    starting: &StartClaim,
) -> anyhow::Result<Option<runtime_config::ExtraMount>> {
    let wiring = plan_docker(config, starting.dir())?;
    materialize_docker(config, starting, &wiring)?;
    Ok(wiring.agent_mount)
}

fn docker_enabled(config: &runtime_config::SandboxConfig) -> bool {
    config.docker.as_ref().is_some_and(|d| d.enabled)
}

/// The data disk is sparse, so oversubscription is allowed; warn (never fail)
/// when the host filesystem has less free space than the disk's apparent size.
fn warn_if_low_free_space(dir: &Path, data_size_bytes: u64) {
    if let Some(free) = nanosb_platform::sys::disk_free_bytes(dir) {
        if free < data_size_bytes {
            eprintln!(
                "warning: docker data disk is {} bytes but only {} bytes are free on {}; \
                 the sparse image can run out of host space",
                data_size_bytes,
                free,
                dir.display()
            );
        }
    }
}

/// When Docker is enabled, allocate a sparse raw ext4 data disk for
/// `/var/lib/docker` and register it as a disk-image mount on the config
/// ([`create_docker_data_image`] + [`add_docker_data_mount`]).
///
/// Idempotent across restarts: the image is created only if missing, grown
/// (never shrunk) if smaller than the requested size, and a mount is added only
/// if no `/var/lib/docker` disk-image mount already exists. Strict no-op when
/// Docker is absent or disabled. The image is sparse and not reserved up front; see
/// `warn_if_low_free_space`. Guest-side mkfs/mount lives in the exec-agent.
pub fn ensure_docker_data_disk(
    config: &mut runtime_config::SandboxConfig,
    sandbox_dir: &std::path::Path,
) -> anyhow::Result<()> {
    create_docker_data_image(config, sandbox_dir)?;
    add_docker_data_mount(config, sandbox_dir)
}

/// `docker.data_size_bytes` when Docker is enabled; errors on zero.
fn docker_data_size(config: &runtime_config::SandboxConfig) -> anyhow::Result<Option<u64>> {
    match config.docker.as_ref() {
        Some(docker) if docker.enabled => {
            if docker.data_size_bytes == 0 {
                anyhow::bail!("docker.data_size_bytes must be non-zero");
            }
            Ok(Some(docker.data_size_bytes))
        }
        _ => Ok(None),
    }
}

/// I/O half of [`ensure_docker_data_disk`]: create the sparse image if
/// missing, grow it (never shrink) if smaller than requested.
pub fn create_docker_data_image(
    config: &runtime_config::SandboxConfig,
    sandbox_dir: &std::path::Path,
) -> anyhow::Result<()> {
    let Some(size) = docker_data_size(config)? else {
        return Ok(());
    };
    std::fs::create_dir_all(sandbox_dir)?;
    let image = sandbox_dir.join("docker-data.img");
    warn_if_low_free_space(sandbox_dir, size);
    if !image.exists() {
        // Sparse on every host: NTFS allocates an extended file otherwise.
        let file = std::fs::File::create(&image)?;
        nanosb_platform::sys::set_sparse(&file)?;
        file.set_len(size)?;
    } else {
        let len = std::fs::metadata(&image)?.len();
        if len < size {
            std::fs::OpenOptions::new()
                .write(true)
                .open(&image)?
                .set_len(size)?;
        }
    }
    Ok(())
}

/// Pure half of [`ensure_docker_data_disk`]: register the
/// `<sandbox_dir>/docker-data.img` disk-image mount at `/var/lib/docker`
/// unless one already exists.
pub fn add_docker_data_mount(
    config: &mut runtime_config::SandboxConfig,
    sandbox_dir: &std::path::Path,
) -> anyhow::Result<()> {
    if docker_data_size(config)?.is_none() {
        return Ok(());
    }
    let already_mounted = config
        .mounts
        .iter()
        .any(|m| m.container_path == "/var/lib/docker" && m.disk_image.is_some());
    if !already_mounted {
        config.mounts.push(runtime_config::Mount {
            host_path: sandbox_dir.join("docker-data.img"),
            container_path: "/var/lib/docker".to_string(),
            readonly: false,
            mount_type: runtime_config::MountType::Bind,
            file: false,
            disk_image: Some("raw".to_string()),
            fstype: Some("ext4".to_string()),
            options: Vec::new(),
            uid: None,
            gid: None,
        });
    }
    Ok(())
}

/// A supervisor that was just spawned. `state.json` is the last run's until
/// this one has written its first state, and stays that when it never does (a
/// start that is refused); a wait for the start reads it through here
/// ([`StartWatch::poll`]), so it never takes the one for the other.
#[derive(Debug)]
pub struct Spawned {
    pub pid: u32,
    /// The run whose state was there before the spawn, by its `started_at`.
    last_run: Option<String>,
    /// Held from the spawn on, so its pid can't come to mean another process.
    process: std::io::Result<nanosb_platform::process::ProcessHandle>,
}

impl Spawned {
    /// `last_run`: the `started_at` read right before process `pid` was spawned.
    pub fn new(pid: u32, last_run: Option<String>) -> Self {
        let process = i32::try_from(pid)
            .map_err(std::io::Error::other)
            .and_then(nanosb_platform::process::ProcessHandle::open);
        Self {
            pid,
            last_run,
            process,
        }
    }

    fn ended(&self) -> bool {
        match &self.process {
            Ok(p) => p.wait_exit(Duration::ZERO).unwrap_or(false),
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        }
    }

    /// The state this run wrote, `None` while it has written none. `Err` when
    /// its supervisor ended without one, with the last line of its log.
    pub fn state(
        &self,
        client: &crate::supervisor::client::SupervisorClient,
    ) -> anyhow::Result<Option<crate::supervisor::SupervisorState>> {
        // Asked before the state is read: what it wrote last counts.
        let ended = self.ended();
        let state = client
            .read_state()
            .filter(|s| self.last_run.as_ref() != Some(&s.started_at))
            // Of two starts at once one is refused: the other's is not its own.
            .filter(|s| {
                s.supervisor_pid
                    .is_none_or(|p| i64::from(p) == i64::from(self.pid))
            });
        if state.is_none() && ended {
            let log = client.sandbox_dir().join("logs").join("supervisor.log");
            let log = std::fs::read(log).unwrap_or_default();
            let log = String::from_utf8_lossy(&log);
            let last = log.lines().rev().map(str::trim).find(|l| !l.is_empty());
            anyhow::bail!(
                "sandbox failed to start: its supervisor exited at once: {} (see supervisor.log)",
                last.unwrap_or("it gave no reason")
            );
        }
        Ok(state)
    }

    /// Wait until `state.json` is this run's, for a caller who gives the start's
    /// claim up then and hands the sandbox on to others who read it: from there
    /// on the state says that it runs. `Err` also when the start has failed by
    /// then (its supervisor ended, or was denied the capacity).
    pub fn wait_for_state(
        &self,
        client: &crate::supervisor::client::SupervisorClient,
    ) -> anyhow::Result<()> {
        let quiet = Duration::from_secs(SUPERVISOR_START_TIMEOUT_SECS);
        let since = std::time::Instant::now();
        loop {
            if let Some(state) = self.state(client)? {
                if state.state == crate::supervisor::SandboxState::Error {
                    anyhow::bail!("{}", state.start_failure_message());
                }
                return Ok(());
            }
            if since.elapsed() >= quiet {
                anyhow::bail!(
                    "the supervisor (pid {}) reported nothing for {} s",
                    self.pid,
                    quiet.as_secs()
                );
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

/// Follows a start by the state its supervisor writes: every wait for one uses
/// it, so all of them end alike.
#[derive(Debug)]
pub struct StartWatch {
    /// Whether a state of this run was read ([`StartWatch::poll`]).
    seen: bool,
    last: Option<crate::supervisor::BootProgress>,
    /// The most bytes seen in this phase.
    bytes: u64,
    /// When it last got further.
    moved: std::time::Instant,
    quiet: std::time::Duration,
}

impl StartWatch {
    /// `quiet`: how long the start may go without getting any further.
    pub fn new(quiet: std::time::Duration) -> Self {
        Self {
            seen: false,
            last: None,
            bytes: 0,
            moved: std::time::Instant::now(),
            quiet,
        }
    }

    /// [`StartWatch::look`] at the state the `spawned` supervisor of the
    /// sandbox `client` reads has written. `Err` also when it ended without
    /// one, or the sandbox was removed meanwhile.
    pub fn poll(
        &mut self,
        client: &crate::supervisor::client::SupervisorClient,
        spawned: &Spawned,
        on_boot: &mut dyn FnMut(&crate::supervisor::BootProgress),
    ) -> anyhow::Result<bool> {
        // Asked before the state is read, as in [`Spawned::state`].
        let ended = spawned.ended();
        let state = spawned.state(client);
        if self.seen && !matches!(state, Ok(Some(_))) && !client.sandbox_dir().exists() {
            anyhow::bail!("the sandbox was removed while it started");
        }
        let mut state = state?;
        self.seen |= state.is_some();
        if let Some(starting) = state
            .as_mut()
            .filter(|s| s.state == crate::supervisor::SandboxState::Starting)
        {
            if ended {
                anyhow::bail!(SUPERVISOR_GONE);
            }
            // One that ends just now is asked again: it may have written why.
            starting.supervisor_pid = None;
        }
        self.look(state.as_ref(), on_boot)
    }

    /// Look at `state` (`None`: none is written yet), calling `on_boot` when
    /// the recorded phase or detail is another one. `Ok(true)` once the sandbox
    /// runs, or ran to its end. `Err` when the start ended ([`start_ended`]),
    /// with its reason, or got no further for too long, with where it is: a new
    /// phase, more bytes, or in a phase without bytes another detail is
    /// further.
    pub fn look(
        &mut self,
        state: Option<&crate::supervisor::SupervisorState>,
        on_boot: &mut dyn FnMut(&crate::supervisor::BootProgress),
    ) -> anyhow::Result<bool> {
        let now = std::time::Instant::now();
        if let Some(state) = state {
            let boot = state.boot.as_ref();
            if let Some(boot) = boot.filter(|b| self.last.as_ref() != Some(*b)) {
                let same = self.last.as_ref().filter(|l| l.phase == boot.phase);
                if same.is_none() {
                    self.bytes = 0;
                }
                let done = boot.bytes_done.unwrap_or(0);
                let further = match same {
                    None => true,
                    Some(_) if boot.bytes_done.is_some() => done > self.bytes,
                    Some(last) => last.detail != boot.detail,
                };
                self.bytes = self.bytes.max(done);
                if further {
                    self.moved = now;
                }
                on_boot(boot);
                self.last = Some(boot.clone());
            }
            if state.state == crate::supervisor::SandboxState::Running || state.workload_ended {
                return Ok(true);
            }
            if let Some(why) = start_ended(state) {
                anyhow::bail!("{why}");
            }
        }
        if now.duration_since(self.moved) >= self.quiet {
            let at = match &self.last {
                None => "its supervisor reported nothing".to_string(),
                Some(b) => {
                    let label = crate::supervisor::boot::phase_label(&b.phase).unwrap_or(&b.phase);
                    match &b.detail {
                        Some(detail) => format!("it stayed at \"{label}\" ({detail})"),
                        None => format!("it stayed at \"{label}\""),
                    }
                }
            };
            anyhow::bail!(
                "the sandbox did not get any further with its start for {} s: {at}",
                self.quiet.as_secs()
            );
        }
        Ok(false)
    }
}

/// Block until the sandbox `name`, whose supervisor was `spawned`, reports
/// `Running`; fail on `Stopped`/`Error`, or when the start gets no further for
/// `timeout_secs` ([`StartWatch`]).
pub fn wait_for_running(name: &str, spawned: &Spawned, timeout_secs: u64) -> anyhow::Result<()> {
    wait_for_running_progress(name, spawned, timeout_secs, &mut |_| {})
}

/// [`wait_for_running`], calling `on_boot` with each new boot phase / detail
/// the supervisor records in `state.json` while `Starting` (polled every
/// 100 ms; an unchanged phase is not reported again). Fails at once when the
/// start ends ([`start_ended`]), with the recorded reason. A sandbox whose
/// workload has already run to its end has started.
pub fn wait_for_running_progress(
    name: &str,
    spawned: &Spawned,
    timeout_secs: u64,
    on_boot: &mut dyn FnMut(&crate::supervisor::BootProgress),
) -> anyhow::Result<()> {
    let client = crate::supervisor::client::SupervisorClient::new(name);
    wait_for_running_at(
        &client,
        spawned,
        std::time::Duration::from_secs(timeout_secs),
        on_boot,
    )
}

/// [`wait_for_running_progress`] for the sandbox `client` reads.
pub fn wait_for_running_at(
    client: &crate::supervisor::client::SupervisorClient,
    spawned: &Spawned,
    quiet: std::time::Duration,
    on_boot: &mut dyn FnMut(&crate::supervisor::BootProgress),
) -> anyhow::Result<()> {
    let mut watch = StartWatch::new(quiet);
    while !watch.poll(client, spawned, on_boot)? {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(())
}

/// Why a start that is still waited for has ended: a terminal state (its
/// recorded failure, see [`crate::supervisor::SupervisorState::start_failure_message`]),
/// or a live state whose supervisor process is gone (it crashed before it
/// could write one). `None` while the sandbox may still come up.
pub fn start_ended(state: &crate::supervisor::SupervisorState) -> Option<String> {
    if !state.state.is_active() {
        return Some(state.start_failure_message());
    }
    let gone = state
        .supervisor_pid
        .is_some_and(|pid| pid > 0 && !pid_alive(pid));
    gone.then(|| SUPERVISOR_GONE.to_string())
}

const SUPERVISOR_GONE: &str = "sandbox failed to start: its supervisor exited (see supervisor.log)";

/// Whether `pid` runs. Not one that ended and that nobody has reaped: a killed
/// supervisor is a child of the TUI, the helper or the app.
fn pid_alive(pid: i32) -> bool {
    match nanosb_platform::process::ProcessHandle::open(pid) {
        Ok(p) => !p.wait_exit(Duration::ZERO).unwrap_or(false),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// Block until the guest exec channel (`exec.sock`) appears, or fail on
/// timeout, or at once when the sandbox stops meanwhile ([`start_ended`]). For
/// a sandbox that was seen running: `state.json` is this run's by then.
pub fn wait_for_exec_channel(name: &str, timeout_secs: u64) -> anyhow::Result<()> {
    let client = crate::supervisor::client::SupervisorClient::new(name);
    wait_for_exec_channel_at(&client, std::time::Duration::from_secs(timeout_secs))
}

/// [`wait_for_exec_channel`] for the sandbox `client` reads.
pub fn wait_for_exec_channel_at(
    client: &crate::supervisor::client::SupervisorClient,
    timeout: std::time::Duration,
) -> anyhow::Result<()> {
    let exec_sock = client.sandbox_dir().join("exec.sock");
    let deadline = std::time::Instant::now() + timeout;
    let mut polls = 0u32;
    while !exec_sock.exists() {
        // The state is read every 200 ms (the socket every 50 ms).
        if polls.is_multiple_of(4) {
            let state = client.read_state();
            if state.as_ref().is_some_and(|s| s.workload_ended) {
                // Nothing left to talk to, and nothing wrong.
                return Ok(());
            }
            if state.is_none() && !client.sandbox_dir().exists() {
                anyhow::bail!("the sandbox was removed while it started");
            }
            if let Some(why) = state.as_ref().and_then(start_ended) {
                anyhow::bail!("{why}");
            }
        }
        polls = polls.wrapping_add(1);
        if std::time::Instant::now() >= deadline {
            anyhow::bail!("timed out waiting for the guest exec channel to come up");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    /// Make `path` a repository with one commit, as a save left it; returns that.
    pub(crate) fn saved_project(path: &std::path::Path) -> String {
        std::fs::create_dir_all(path).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t", "-C"])
                .arg(path)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {out:?}");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "one"]);
        // The refs that the tests record.
        for name in ["refs/nanosb/a1", "refs/nanosb/a1b2c3d4"] {
            git(&["update-ref", name, "HEAD"]);
        }
        git(&["rev-parse", "HEAD"])
    }

    use crate::starting::claim;

    /// With a claim, as every front door has one.
    fn prepare_supervisor_spawn(
        spec: &nanosb_protocol::SandboxSpec,
    ) -> anyhow::Result<super::SupervisorSpawn> {
        let name = spec.name.as_deref().unwrap_or("unnamed");
        let starting = claim(&crate::supervisor::sandbox_dir(name))?;
        super::prepare_supervisor_spawn(spec, &starting)
    }

    /// The clone is in the text where the command can't have its path.
    #[test]
    fn a_clone_without_files_of_its_own_is_named() {
        for clone in ["/h/clones/a1", "-odd", r"\\srv\share\clones\a1"] {
            let said = super::not_its_own(clone, &"too large", true);
            assert!(
                said.contains(&format!("its project clone {clone} shares")),
                "{said}"
            );
            assert!(said.contains(" --no-limits`"), "{said}");
            let said = super::not_its_own(clone, &"no room", false);
            assert!(
                said.contains(clone) && !said.contains("nanosb cleanup"),
                "{said}"
            );
        }
    }

    /// A start only to save is asked for where work is on the sandbox's disk
    /// alone, and used once.
    #[test]
    fn a_save_only_start_is_asked_for_once() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("config.json"), r#"{"project":{"path":"/p"}}"#).unwrap();
        assert_eq!(super::ask_save_only(dir).unwrap(), cfg!(windows));
        let now = std::time::SystemTime::now();
        let origin = super::Origin::given(r#"{"KEY":"v"}"#);
        std::fs::write(dir.join("origin.json"), origin.to_json()).unwrap();
        let whole = || {
            crate::boot_env::find(dir, None, crate::boot_env::Host::of_user(&|_| None))
                .lacks()
                .is_none()
        };
        assert_eq!(whole(), cfg!(windows));
        assert_eq!(super::take_save_only(dir, now), cfg!(windows));
        assert!(!whole());
        assert!(!super::take_save_only(dir, now));
        // One left from a start that never came counts not, and goes.
        std::fs::write(dir.join("save-only"), "").unwrap();
        let later = now + std::time::Duration::from_secs(600);
        assert!(!super::take_save_only(dir, later));
        assert!(!dir.join("save-only").exists());
    }

    /// No start deletes or hides what a sandbox's disk has of its project
    /// (Windows): not with another disk size, nor `fresh_rootfs`, nor as another
    /// sandbox of that name.
    #[test]
    fn a_start_never_takes_a_disk_with_work_on_it() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, app) = (tmp.path().join("sb"), tmp.path().join("app"));
        std::fs::create_dir_all(&dir).unwrap();
        let head = saved_project(&app);
        let mut same = runtime_config::SandboxConfig {
            disk_quota_mb: 100,
            ..Default::default()
        };
        same.project = Some(runtime_config::ProjectConfig {
            path: app,
            branch: None,
            mount_point: "/work".into(),
            auto_sync: false,
        });
        std::fs::write(
            dir.join("config.json"),
            serde_json::to_string(&same).unwrap(),
        )
        .unwrap();
        std::fs::write(dir.join("deploy.json"), r#"{"extra_mounts_json":"[]"}"#).unwrap();
        let disk = std::fs::File::create(dir.join("rw.ext4")).unwrap();
        disk.set_len(100 << 20).unwrap();
        let state = r#"{"sandbox_name":"sb","state":"stopped","pid":null,"exit_code":0,"started_at":"t","config_hash":"h","exec_ready":true}"#;
        std::fs::write(dir.join("state.json"), state).unwrap();
        let saved = Ok((head, "refs/nanosb/a1".to_string()));
        super::record_work(&dir, "t", saved).unwrap();
        let start = |c: &runtime_config::SandboxConfig| super::refuse_disk_loss_on(&dir, c, true);
        assert_eq!(start(&same), Ok(()));
        let refused = |change: &dyn Fn(&mut runtime_config::SandboxConfig), what: &str| {
            let mut c = same.clone();
            change(&mut c);
            let why = start(&c).unwrap_err();
            assert!(why.contains(what), "{why}");
            assert!(why.contains("refs/nanosb/a1"), "{why}");
            assert!(why.contains("nanosb rm --discard-unsaved sb"), "{why}");
            assert_eq!(super::refuse_disk_loss_on(&dir, &c, false), Ok(()));
        };
        refused(&|c| c.disk_quota_mb = 200, "another `disk` size");
        refused(&|c| c.disk_quota_mb = 0, "another `disk` size");
        refused(&|c| c.fresh_rootfs = true, "`fresh_rootfs`");
        refused(&|c| c.project = None, "no longer work on");
        // The first start, and one after the disk is gone, take nothing.
        std::fs::remove_file(dir.join("rw.ext4")).unwrap();
        assert_eq!(start(&same), Ok(()));
        let mut fresh = same.clone();
        fresh.fresh_rootfs = true;
        assert_eq!(start(&fresh), Ok(()));
    }

    #[test]
    fn what_a_disk_has_is_said_in_a_sentence() {
        let say = super::kept_work_sentence;
        assert_eq!(
            say("its last save was x. Copy out what you need, or remove it anyway"),
            "Its last save was x. Copy out what you need."
        );
        assert_eq!(
            say("its work is not all in the project (full). Start it, then stop it, to save its work, or remove it anyway"),
            "Its work is not all in the project (full)."
        );
        assert_eq!(
            say("it runs, and so on. Stop it to save its work, or remove it anyway"),
            "It runs, and so on. Stop it to save its work."
        );
    }

    /// The branch of an isolated workspace on Windows is the same at every start
    /// of a sandbox, and another one for another sandbox.
    #[test]
    fn a_workspace_keeps_its_branch() {
        let tmp = tempfile::tempdir().unwrap();
        let config = |branch: Option<&str>, mode| {
            let mut c = runtime_config::SandboxConfig {
                workspace_mode: mode,
                ..Default::default()
            };
            c.project = Some(runtime_config::ProjectConfig {
                path: "/p".into(),
                branch: branch.map(str::to_string),
                mount_point: "/work".into(),
                auto_sync: false,
            });
            c
        };
        let isolated = runtime_config::WorkspaceMode::Isolated;
        let start = |sandbox: &str, mut c: runtime_config::SandboxConfig, windows| {
            let dir = tmp.path().join(sandbox);
            std::fs::create_dir_all(&dir).unwrap();
            super::keep_workspace_branch_on(&dir, &mut c, windows).unwrap();
            c.project.unwrap().branch
        };
        let first = start("a", config(None, isolated), true).unwrap();
        assert!(first.starts_with("nanosb/") && first.len() == 15, "{first}");
        assert_eq!(
            start("a", config(None, isolated), true),
            Some(first.clone())
        );
        assert_ne!(
            start("b", config(None, isolated), true),
            Some(first.clone())
        );
        // The user's own name, and back to none.
        let own = start("a", config(Some("sb/x"), isolated), true);
        assert_eq!(own.as_deref(), Some("sb/x"));
        assert_eq!(start("a", config(None, isolated), true), Some(first));
        // A damaged file is no name.
        std::fs::write(tmp.path().join("b/workspace-branch"), "--upload-pack").unwrap();
        let anew = start("b", config(None, isolated), true).unwrap();
        assert!(anew.starts_with("nanosb/"), "{anew}");
        // Where the host has the work there is none to keep.
        let shared = runtime_config::WorkspaceMode::Shared;
        assert_eq!(start("c", config(None, shared), true), None);
        assert_eq!(start("c", config(None, isolated), false), None);
        assert!(!tmp.path().join("c/workspace-branch").exists());
    }

    /// What a stop's save came to is recorded for its run; a later run, a
    /// missing record or a failed save counts as unsaved, where work only the
    /// guest holds.
    #[test]
    fn work_counts_as_saved_only_with_a_record_of_its_last_run() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let state = |run: &str, ready: bool| {
            let s = format!(
                r#"{{"sandbox_name":"a","state":"stopped","pid":null,"exit_code":0,"started_at":"{run}","config_hash":"h","exec_ready":{ready}}}"#
            );
            std::fs::write(dir.join("state.json"), s).unwrap();
        };
        let why = |windows| super::unsaved_work_on(dir, windows).unwrap_or_default();
        state("t1", true);
        // No project: nothing to keep.
        std::fs::write(dir.join("config.json"), r#"{"project":null}"#).unwrap();
        assert!(super::unsaved_work_on(dir, true).is_none());
        let project = serde_json::json!({"path": dir, "mount_point": "/work"});
        let config = serde_json::json!({ "project": project });
        let head = saved_project(dir);
        std::fs::write(dir.join("config.json"), config.to_string()).unwrap();
        std::fs::write(dir.join("deploy.json"), r#"{"extra_mounts_json":"[]"}"#).unwrap();
        // Elsewhere the host holds the work.
        assert!(super::unsaved_work_on(dir, false).is_none());
        // From before saves were recorded.
        assert!(
            why(true).contains("made before the app recorded saves"),
            "{}",
            why(true)
        );
        let record = |run: &str| {
            let text = format!(r#"{{"run":"{run}","state":"running"}}"#);
            std::fs::write(dir.join("work.json"), text).unwrap();
        };
        record("t1");
        assert!(why(true).contains("no complete save"));
        super::record_work(dir, "t1", Ok((head.clone(), "refs/nanosb/a1".into()))).unwrap();
        assert!(super::unsaved_work_on(dir, true).is_none());
        // Saved is not "safe to delete": it says what came and what never does.
        let kept = super::kept_work_on(dir, true).unwrap();
        for part in [
            &format!("refs/nanosb/a1 (commit {})", &head[..12]),
            "git ignores",
            "after the save",
        ] {
            assert!(kept.contains(part), "{kept}");
        }
        let refused = super::refuse_removal_on(dir, true).unwrap_err();
        assert!(refused.contains("nanosb rm --discard-unsaved"), "{refused}");
        // A save that ended every program first says what git ignored, if anything.
        let to = "refs/nanosb/a1";
        super::record_saved(dir, "t1", &head, to, ".env, node_modules/ and 7 more", &[]).unwrap();
        let kept = super::kept_work_on(dir, true).unwrap();
        assert!(kept.contains(".env, node_modules/ and 7 more"), "{kept}");
        assert!(!kept.contains("after the save"), "{kept}");
        let said = super::kept_work_sentence(&kept);
        assert!(
            said.contains("7 more") && said.ends_with("what you need."),
            "{said}"
        );
        super::record_saved(dir, "t1", &head, to, "", &[]).unwrap();
        let kept = super::kept_work_on(dir, true).unwrap();
        assert!(kept.contains("git ignores no file there"), "{kept}");
        // Its other work too, each on some ref.
        let side = |id: &str| vec![("refs/nanosb-more/a1/stash-0".to_string(), id.to_string())];
        super::record_saved(dir, "t1", &head, to, "", &side(&head)).unwrap();
        assert_eq!(super::unsaved_work_on(dir, true), None);
        let gone = side(&"0123abcd".repeat(5));
        super::record_saved(dir, "t1", &head, to, "", &gone).unwrap();
        assert!(
            why(true).contains("the commit 0123abcd0123 any more"),
            "{}",
            why(true)
        );
        // Another sandbox's work is on that ref by now: the one that has this work is
        // named.
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t", "-C"])
                .arg(dir)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {out:?}");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        super::record_saved(dir, "t1", &head, to, "", &[]).unwrap();
        git(&["update-ref", "-d", "refs/nanosb/a1b2c3d4"]);
        git(&["update-ref", "refs/nanosb/a1-moved-1", &head]);
        let tree = git(&["write-tree"]);
        let other = git(&["commit-tree", "-m", "other", &tree]);
        git(&["update-ref", to, &other]);
        let said = super::saved_work_on(dir, true).unwrap();
        assert!(
            said.starts_with("refs/nanosb/a1-moved-1 (commit "),
            "{said}"
        );
        // A stop says the same, and what to merge.
        let stop = super::saved_at_stop_on(dir, true).unwrap();
        assert!(stop.contains(&said), "{stop}");
        assert!(
            stop.contains("`git merge refs/nanosb/a1-moved-1`"),
            "{stop}"
        );
        // A ref in a command is always a plain name. (Recorded by an earlier version.)
        let odd = "refs/nanosb/x;curl${IFS}y|sh";
        super::record_saved(dir, "t1", &head, odd, "", &[]).unwrap();
        git(&["update-ref", "-d", "refs/nanosb/a1-moved-1"]);
        let packed = std::fs::read_to_string(dir.join(".git/packed-refs")).unwrap_or_default();
        std::fs::write(
            dir.join(".git/packed-refs"),
            format!("{packed}{head} {odd}\n"),
        )
        .unwrap();
        let stop = super::saved_at_stop_on(dir, true).unwrap();
        assert!(!stop.contains("git merge"), "{stop}");
        assert!(stop.contains("refs/nanosb/x?curl??IFS?y?sh"), "{stop}");
        std::fs::write(dir.join(".git/packed-refs"), packed).unwrap();
        super::record_saved(dir, "t1", &head, to, "", &[]).unwrap();
        // One that went on from it has it.
        let on = git(&["commit-tree", "-m", "on", "-p", &head, &tree]);
        git(&["update-ref", to, &on]);
        assert!(super::saved_work_on(dir, true)
            .unwrap()
            .starts_with("refs/nanosb/a1 ("));
        // The project has to have that commit still, on a ref.
        super::record_saved(dir, "t1", &"0123abcd".repeat(5), to, "", &[]).unwrap();
        assert!(
            why(true).contains("no branch, tag or other ref"),
            "{}",
            why(true)
        );
        // A record of a save that names no commit is none.
        std::fs::write(dir.join("work.json"), r#"{"run":"t1","state":"saved"}"#).unwrap();
        assert!(why(true).contains("names no commit"), "{}", why(true));
        assert!(super::kept_work_on(dir, true).is_some());
        // The sandbox was made again with another config, without a project: the
        // record of what is on its disk still counts.
        super::record_work(dir, "t1", Ok((head.clone(), "refs/nanosb/a1".into()))).unwrap();
        let ours = std::fs::read(dir.join("config.json")).unwrap();
        std::fs::write(dir.join("config.json"), r#"{"project":null}"#).unwrap();
        assert!(super::kept_work_on(dir, true).is_some());
        assert_eq!(super::kept_work_on(dir, false), None);
        std::fs::write(dir.join("config.json"), ours).unwrap();
        assert_eq!(super::kept_work_on(dir, false), None);
        assert_eq!(super::refuse_removal_on(dir, false), Ok(()));
        // A later run whose guest never came up: still saved.
        state("t2", false);
        assert!(super::unsaved_work_on(dir, true).is_none());
        // A later run whose guest never came up, but whose workload ran.
        super::record_work_ran_on(dir, "t2b", true).unwrap();
        state("t2b", false);
        assert!(super::unsaved_work_on(dir, true).is_some());
        super::record_work(dir, "t2b", Ok((head.clone(), "refs/nanosb/a1".into()))).unwrap();
        super::record_work_ran_on(dir, "t2b", true).unwrap();
        assert!(super::unsaved_work_on(dir, true).is_none());
        // One that came up and left no record of a save.
        state("t3", true);
        assert!(super::unsaved_work_on(dir, true).is_some());
        super::record_work(
            dir,
            "t3",
            Err(("no progress for 20 s\u{1b}[2J\u{202e}".into(), false)),
        )
        .unwrap();
        // Its reason, plain, also after a later run that did nothing.
        state("t4", false);
        assert!(
            why(false).contains("(no progress for 20 s[2J)"),
            "{}",
            why(false)
        );
        super::record_work(dir, "t4", Ok((head, "refs/nanosb/a1".into()))).unwrap();
        assert!(super::unsaved_work_on(dir, true).is_none());
        // `nanosb apply` of an earlier version, on a folder that is no
        // repository: nothing keeps what was "saved" there.
        std::fs::remove_dir_all(dir.join(".git")).unwrap();
        assert!(
            why(true).contains("copy out what you need"),
            "{}",
            why(true)
        );
        assert_eq!(super::saved_work_on(dir, true), None);
        assert!(super::no_save_reaches_on(dir, true) && super::work_stuck_on(dir, true));
        let notice = super::older_workspace_notice_on(dir, true).unwrap();
        assert!(notice.contains("works on a copy"), "{notice}");
        assert!(super::unsaved_work_on(dir, false).is_none());
        // Shared: the project folder itself.
        std::fs::write(
            dir.join("config.json"),
            r#"{"project":{"path":"/p"},"workspace_mode":"shared"}"#,
        )
        .unwrap();
        std::fs::remove_file(dir.join("work.json")).unwrap();
        assert!(super::unsaved_work_on(dir, true).is_none());
        assert_eq!(super::kept_work_on(dir, true), None);
    }

    /// A sandbox made before the host's clone was the workspace on Windows: its
    /// start says where it works, and a complete save where its work is.
    #[test]
    fn an_older_windows_sandbox_says_where_its_work_is() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        // (A backslash in it, as in every path on Windows.)
        let app = dir.join("my\\Users");
        let project = app.display().to_string();
        let head = saved_project(&app);
        let write = |mode: &str, host: &str| {
            let config = serde_json::json!({
                "project": {"path": project, "mount_point": "/home/developer/app"},
                "workspace_mode": mode,
            })
            .to_string();
            let mounts = serde_json::json!([{
                "tag": "nanosb-0", "host_path": host,
                "target": "/home/developer/app", "readonly": false,
            }])
            .to_string();
            let deploy = serde_json::json!({ "config_json": config, "extra_mounts_json": mounts });
            std::fs::write(dir.join("config.json"), config).unwrap();
            std::fs::write(dir.join("deploy.json"), deploy.to_string()).unwrap();
        };
        write("isolated", "/clones/1");
        let notice = super::older_workspace_notice_on(dir, true).unwrap();
        assert!(notice.contains("refs/nanosb/"), "{notice}");
        assert_eq!(super::older_workspace_notice_on(dir, false), None);
        // `nanosb apply`'s own isolated workspace, and a sandbox made now.
        write("isolated", &project);
        assert_eq!(super::older_workspace_notice_on(dir, true), None);
        write("shared", "/clones/1");
        assert_eq!(super::older_workspace_notice_on(dir, true), None);

        write("isolated", "/clones/1");
        let state = r#"{"sandbox_name":"a","state":"stopped","pid":null,"exit_code":0,"started_at":"t1","config_hash":"h","exec_ready":true}"#;
        std::fs::write(dir.join("state.json"), state).unwrap();
        assert_eq!(super::saved_work_on(dir, true), None);
        super::record_work(dir, "t1", Err(("full".into(), false))).unwrap();
        assert_eq!(super::saved_work_on(dir, true), None);
        let short = &head[..12];
        let saved = (head.clone(), "refs/nanosb/a1b2c3d4".to_string());
        super::record_work(dir, "t1", Ok(saved)).unwrap();
        assert_eq!(
            super::saved_work_on(dir, true).as_deref(),
            Some(format!("refs/nanosb/a1b2c3d4 (commit {short})").as_str())
        );
        assert_eq!(super::saved_work_on(dir, false), None);
        // As an earlier version recorded it.
        let old = format!(r#"{{"run":"t1","state":"saved","head":"{head}"}}"#);
        std::fs::write(dir.join("work.json"), &old).unwrap();
        let said = super::saved_work_on(dir, true).unwrap();
        assert!(said.starts_with(&format!("commit {short} ")), "{said}");
        // What can't be read is no proof that the work was saved: the project's
        // folder is not there, `deploy.json` or `config.json` is damaged or
        // can't be read.
        let unsaved = || super::unsaved_work_on(dir, true);
        let work = std::fs::read_to_string(dir.join("work.json")).unwrap();
        assert_eq!(unsaved(), None, "{work}");
        std::fs::rename(&app, dir.join("away")).unwrap();
        assert!(unsaved().unwrap().contains("folder is not there"));
        std::fs::rename(dir.join("away"), &app).unwrap();
        for file in ["deploy.json", "config.json"] {
            let text = std::fs::read(dir.join(file)).unwrap();
            std::fs::write(dir.join(file), "{").unwrap();
            assert!(unsaved().is_some(), "{file} damaged");
            std::fs::remove_file(dir.join(file)).unwrap();
            // A folder in its place: there, and not to be read.
            std::fs::create_dir(dir.join(file)).unwrap();
            assert!(unsaved().is_some(), "{file} unreadable");
            assert_eq!(super::saved_work_on(dir, true), None);
            std::fs::remove_dir(dir.join(file)).unwrap();
            std::fs::write(dir.join(file), text).unwrap();
        }
        assert_eq!(unsaved(), None);
        // A folder of several repositories: what is recorded as saved is not.
        std::fs::rename(app.join(".git"), app.join("git-away")).unwrap();
        assert_eq!(super::saved_work_on(dir, true), None);
        let why = super::unsaved_work_on(dir, true).unwrap();
        assert!(why.contains("copy out what you need"), "{why}");
        // The user gives it up: nothing asks any more, and its disk stays.
        let config = std::fs::read(dir.join("config.json")).unwrap();
        std::fs::write(dir.join("rw.ext4"), "disk").unwrap();
        super::give_up_disk_work_on(dir, true).unwrap();
        assert_eq!(super::asked_work_on(dir, true), None);
        // Until the new one runs: a remove, gc and prune still ask.
        let why = super::kept_work_on(dir, true).unwrap();
        assert!(why.contains("has not run since"), "{why}");
        super::refuse_removal_on(dir, true).unwrap_err();
        let shared = runtime_config::SandboxConfig {
            workspace_mode: runtime_config::WorkspaceMode::Shared,
            disk_quota_mb: 64,
            ..Default::default()
        };
        super::refuse_disk_loss_on(dir, &shared, true).unwrap();
        // The word counts in the process it was given to: another one asks, where it
        // would delete the disk.
        let file = dir.join("given-up.json");
        let mine = std::fs::read_to_string(&file).unwrap();
        let mut theirs: serde_json::Value = serde_json::from_str(&mine).unwrap();
        assert!(theirs["work.json"].as_str().unwrap().contains("saved"));
        theirs["by"] = serde_json::json!([1, 2]);
        std::fs::write(&file, theirs.to_string()).unwrap();
        let why = super::refuse_disk_loss_on(dir, &shared, true).unwrap_err();
        assert!(why.contains("would delete its disk"), "{why}");
        assert!(
            why.contains("rm --discard-unsaved") && !why.contains("saves it"),
            "{why}"
        );
        super::refuse_disk_loss_at_boot(dir, &shared).unwrap();
        assert!(super::asked_work_on(dir, true).is_some());
        super::give_up_disk_work_on(dir, true).unwrap();
        assert_eq!(super::asked_work_on(dir, true), None);
        assert!(std::fs::read_to_string(&file).unwrap().contains("saved"));
        // The create that failed made the disk anew: the work is gone, and nothing says
        // that it is there.
        std::fs::remove_file(dir.join("rw.ext4")).unwrap();
        std::fs::write(dir.join("rw.ext4"), "new").unwrap();
        assert_eq!(super::kept_work_on(dir, true), None);
        std::fs::write(dir.join("rw.ext4"), "disk").unwrap();
        super::forget_given_up(dir);
        assert_eq!(super::kept_work_on(dir, true), None);
        assert!(dir.join("rw.ext4").exists() && !dir.join("work.json").exists());
        super::give_up_disk_work(dir).unwrap();
        std::fs::remove_file(dir.join("rw.ext4")).unwrap();
        std::fs::write(dir.join("config.json"), config).unwrap();
        std::fs::write(dir.join("work.json"), &old).unwrap();
        // While it runs nobody knows yet what its stop saves.
        assert_eq!(super::stop_before_giving_up_on(dir, true), None);
        let me = std::process::id();
        let stamp = nanosb_platform::process::ProcessHandle::open(me as i32)
            .and_then(|h| h.creation_stamp())
            .unwrap();
        let mut runs: serde_json::Value = serde_json::from_str(state).unwrap();
        runs["state"] = "running".into();
        runs["supervisor_pid"] = me.into();
        runs["supervisor_created"] = stamp.into();
        std::fs::write(dir.join("state.json"), runs.to_string()).unwrap();
        let why = super::stop_before_giving_up_on(dir, true).unwrap();
        assert!(why.contains("Stop it first"), "{why}");
        assert_eq!(super::stop_before_giving_up_on(dir, false), None);
        std::fs::write(dir.join("state.json"), state).unwrap();
        // Nor is a start and a stop named as the way, which can't work there.
        assert!(super::no_save_reaches_on(dir, true) && super::work_stuck_on(dir, true));
        assert_eq!(super::save_by_cli_on(dir, "a", true), "");
        std::fs::rename(app.join("git-away"), app.join(".git")).unwrap();
        assert!(!super::no_save_reaches_on(dir, true) && !super::work_stuck_on(dir, true));
        // It is saved; an unsaved one is told how to save.
        assert!(super::save_by_cli_on(dir, "a", true).contains("rm --discard-unsaved a"));
        super::record_work(dir, "t1", Err(("full".into(), false))).unwrap();
        assert!(super::save_by_cli_on(dir, "a", true).contains("`nanosb stop a`"));
        // Who goes on with that work starts it as it is.
        std::fs::write(dir.join("deploy.json"), "{}").unwrap();
        let project = super::workspace_on_its_disk(dir, true)
            .unwrap()
            .unwrap()
            .path;
        assert_eq!(super::project_on_its_disk(dir, true), Some(project));
        assert_eq!(super::project_on_its_disk(dir, false), None);
        // One that runs has to be stopped only.
        std::fs::write(dir.join("state.json"), runs.to_string()).unwrap();
        let how = super::save_by_cli_on(dir, "a", true);
        assert_eq!(how, " (`nanosb stop a` saves it)");
        std::fs::write(dir.join("state.json"), state).unwrap();
        std::fs::write(dir.join("work.json"), &old).unwrap();
        std::fs::rename(app.join(".git"), app.join("git-away")).unwrap();
        assert_eq!(super::unsaved_work_on(dir, false), None);
    }

    use super::*;

    #[test]
    fn guest_bin_follows_the_runtime_dir_unless_set_explicitly() {
        use std::ffi::OsStr;
        let rt = Path::new("/app/runtime/0.4.0");
        assert_eq!(
            guest_bin_dir_in(
                None,
                Some(rt),
                Some(OsStr::new("/n")),
                Some(OsStr::new("/h"))
            ),
            rt.join("guest-bin")
        );
        // NANOSB_GUEST_BIN_DIR still wins.
        assert_eq!(
            guest_bin_dir_in(Some(OsStr::new("/g")), Some(rt), None, None),
            PathBuf::from("/g")
        );
        // Without a runtime dir: unchanged.
        assert_eq!(
            guest_bin_dir_in(None, None, None, Some(OsStr::new("/h"))),
            guest_bin_dir_for(None, None, Some(OsStr::new("/h")))
        );
    }

    use crate::supervisor::client::SupervisorClient;
    use crate::supervisor::{SandboxState, StartFailure, SupervisorState};

    fn state_dir(tag: &str, state: &SupervisorState) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nanosb-wait-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("state.json"),
            serde_json::to_string(state).unwrap(),
        )
        .unwrap();
        dir
    }

    fn st(
        state: SandboxState,
        supervisor_pid: Option<i32>,
        failure: Option<StartFailure>,
    ) -> SupervisorState {
        SupervisorState {
            sandbox_name: "w".into(),
            state,
            pid: None,
            exit_code: None,
            started_at: "t".into(),
            config_hash: "h".into(),
            exited_at_ms: None,
            supervisor_pid,
            supervisor_created: None,
            boot: None,
            failure,
            workload_ended: false,
            notices: Vec::new(),
            exec_ready: false,
            ending: false,
            ended_unseen: false,
            stop_asked: false,
        }
    }

    fn dead_pid() -> i32 {
        #[cfg(unix)]
        let mut cmd = std::process::Command::new("true");
        #[cfg(windows)]
        let mut cmd = {
            let mut c = std::process::Command::new("cmd");
            c.args(["/C", "exit", "0"]);
            c
        };
        let mut child = cmd.spawn().unwrap();
        let pid = child.id() as i32;
        child.wait().unwrap();
        pid
    }

    const WAIT: Duration = Duration::from_secs(30);

    /// A supervisor that lives as long as this test, spawned after `last_run`.
    fn here(last_run: Option<&str>) -> Spawned {
        Spawned::new(std::process::id(), last_run.map(str::to_string))
    }

    fn write(dir: &Path, state: &SupervisorState) {
        let tmp = dir.join("state.json.tmp");
        std::fs::write(&tmp, serde_json::to_string(state).unwrap()).unwrap();
        std::fs::rename(&tmp, dir.join("state.json")).unwrap();
    }

    /// The last run's state is no answer to this start, however that run ended,
    /// nor when it is recorded as stopped only now (its supervisor was killed).
    #[test]
    fn a_restart_does_not_read_the_last_runs_state() {
        let mut ended = st(SandboxState::Stopped, None, None);
        ended.workload_ended = true;
        let failure = StartFailure {
            phase: "guest".into(),
            reason: "the last run's".into(),
            disk_damaged: None,
        };
        for last in [
            st(SandboxState::Stopped, None, None),
            st(SandboxState::Error, None, Some(failure)),
            ended,
            st(SandboxState::Running, Some(dead_pid()), None),
        ] {
            let dir = state_dir("last-run", &last);
            let client = SupervisorClient::at(dir.clone());
            let spawned = here(Some(&last.started_at));
            assert!(spawned.state(&client).unwrap().is_none(), "{last:?}");
            let supervisor = std::thread::spawn({
                let (dir, last) = (dir.clone(), last.clone());
                move || {
                    let nap = || std::thread::sleep(Duration::from_millis(250));
                    nap();
                    write(&dir, &st(SandboxState::Stopped, None, None));
                    nap();
                    for state in [SandboxState::Starting, SandboxState::Running] {
                        let me = Some(std::process::id() as i32);
                        let mut new = st(state, me, None);
                        new.started_at = format!("after {}", last.started_at);
                        write(&dir, &new);
                        nap();
                    }
                }
            });
            wait_for_running_at(&client, &spawned, WAIT, &mut |_| {})
                .unwrap_or_else(|e| panic!("{last:?}: {e}"));
            let now = client.read_state().unwrap();
            assert_eq!(now.state, SandboxState::Running, "{last:?}");
            supervisor.join().unwrap();
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// One that ends before it wrote a state (a sandbox that already runs, a
    /// library that is missing) failed its start: told at once with what it
    /// said last, and the last run's state stays.
    #[test]
    fn a_supervisor_that_ends_without_a_state_is_a_failed_start() {
        let last = st(SandboxState::Running, Some(std::process::id() as i32), None);
        let dir = state_dir("no-state", &last);
        std::fs::create_dir(dir.join("logs")).unwrap();
        let log = "INFO x\nError: sandbox 'w' is already supervised\n\n";
        std::fs::write(dir.join("logs/supervisor.log"), log).unwrap();
        let client = SupervisorClient::at(dir.clone());
        let before = std::fs::read(dir.join("state.json")).unwrap();
        let gone = Spawned::new(dead_pid() as u32, Some(last.started_at));
        let t0 = std::time::Instant::now();
        for err in [
            wait_for_running_at(&client, &gone, WAIT, &mut |_| {}),
            gone.wait_for_state(&client),
        ] {
            let err = err.unwrap_err().to_string();
            assert!(err.contains("already supervised"), "{err}");
        }
        assert!(t0.elapsed() < Duration::from_secs(5));
        assert_eq!(std::fs::read(dir.join("state.json")).unwrap(), before);
        // Another start of it won: its state is not this one's.
        let mut other = st(SandboxState::Running, Some(std::process::id() as i32), None);
        other.started_at = "new".into();
        write(&dir, &other);
        assert!(wait_for_running_at(&client, &gone, WAIT, &mut |_| {}).is_err());
        // Its supervisor wrote why it did not start.
        let ours = here(Some("t"));
        ours.wait_for_state(&client).unwrap();
        other.state = SandboxState::Error;
        write(&dir, &other);
        ours.wait_for_state(&client).unwrap_err();
        // The same under a new name.
        std::fs::remove_file(dir.join("state.json")).unwrap();
        let gone = Spawned::new(dead_pid() as u32, None);
        gone.wait_for_state(&client).unwrap_err();
        other.state = SandboxState::Starting;
        write(&dir, &other);
        here(None).wait_for_state(&client).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failed_start_ends_the_wait_at_once_with_its_reason() {
        let failed = st(
            SandboxState::Error,
            None,
            Some(StartFailure {
                phase: "guest".into(),
                reason: "the VM exited before its guest agent answered: Couldn't find or load libkrunfw.5.dylib".into(), disk_damaged: None }),
        );
        let dir = state_dir("failed", &failed);
        let client = SupervisorClient::at(dir.clone());
        let t0 = std::time::Instant::now();
        let err = wait_for_running_at(&client, &here(None), WAIT, &mut |_| {})
            .unwrap_err()
            .to_string();
        assert!(t0.elapsed() < std::time::Duration::from_secs(1));
        assert!(err.contains("libkrunfw.5.dylib"), "{err}");
        let err = wait_for_exec_channel_at(&client, std::time::Duration::from_secs(30))
            .unwrap_err()
            .to_string();
        assert!(t0.elapsed() < std::time::Duration::from_secs(1));
        assert!(err.contains("libkrunfw.5.dylib"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A start that gets further has all the time it needs; one that does not
    /// ends with where it is. Bytes that only go back and forth are no progress.
    #[test]
    fn a_start_is_given_up_only_when_it_gets_no_further() {
        use crate::supervisor::BootProgress;
        let quiet = std::time::Duration::from_millis(200);
        let nap = || std::thread::sleep(quiet * 3 / 5);
        let at = |phase: &str, detail: Option<&str>, bytes: Option<u64>| {
            let me = Some(std::process::id() as i32);
            let mut state = st(SandboxState::Starting, me, None);
            state.boot = Some(BootProgress {
                phase: phase.into(),
                detail: detail.map(str::to_string),
                phase_started_at: "t".into(),
                bytes_done: bytes,
                bytes_total: bytes.map(|_| 100),
            });
            state
        };
        let mut watch = StartWatch::new(quiet);
        let mut told = 0;
        let mut look = |s: &SupervisorState| watch.look(Some(s), &mut |_| told += 1);
        // Five times as long as it may be quiet.
        for state in [
            at("image", None, None),
            at("image", Some("pulling x 10/100 MB"), Some(10)),
            at("image", Some("pulling x 20/100 MB"), Some(20)),
            at("rootfs", None, None),
            at("rootfs", Some("copying 1"), None),
            at("rootfs", Some("copying 2"), None),
            at("image", Some("pulling x 45/100 MB"), Some(45)),
        ] {
            assert!(!look(&state).unwrap());
            nap();
        }
        let less = at("image", Some("pulling x 30/100 MB"), Some(30));
        assert!(!look(&less).unwrap());
        nap();
        let back = at("image", Some("pulling x 45/100 MB"), Some(45));
        let why = look(&back).unwrap_err().to_string();
        assert!(
            why.ends_with("it stayed at \"Image\" (pulling x 45/100 MB)"),
            "{why}"
        );
        assert_eq!(told, 9);

        let mut watch = StartWatch::new(quiet);
        assert!(!watch.look(None, &mut |_| {}).unwrap());
        std::thread::sleep(quiet);
        let why = watch.look(None, &mut |_| {}).unwrap_err().to_string();
        assert!(why.ends_with("its supervisor reported nothing"), "{why}");
    }

    /// A workload that is over before anyone looked has started. A sandbox that
    /// is removed while it starts has not.
    #[test]
    fn a_workload_that_ran_to_its_end_is_not_a_failed_start() {
        let mut ended = st(SandboxState::Stopped, None, None);
        ended.workload_ended = true;
        let dir = state_dir("ended", &ended);
        let client = SupervisorClient::at(dir.clone());
        let wait = std::time::Duration::from_secs(5);
        wait_for_running_at(&client, &here(None), wait, &mut |_| {}).unwrap();
        wait_for_exec_channel_at(&client, wait).unwrap();

        let starting = st(
            SandboxState::Starting,
            Some(std::process::id() as i32),
            None,
        );
        std::fs::write(
            dir.join("state.json"),
            serde_json::to_string(&starting).unwrap(),
        )
        .unwrap();
        let gone = dir.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            std::fs::remove_dir_all(gone).unwrap();
        });
        let t0 = std::time::Instant::now();
        let e = wait_for_running_at(&client, &here(None), wait, &mut |_| {}).unwrap_err();
        assert!(e.to_string().contains("was removed"), "{e}");
        assert!(t0.elapsed() < wait);
        t.join().unwrap();
        assert!(wait_for_exec_channel_at(&client, wait).is_err());
    }

    #[test]
    fn a_supervisor_that_died_while_starting_ends_the_wait() {
        let pid = dead_pid();
        let spawned = Spawned::new(pid as u32, None);
        let dir = state_dir("died", &st(SandboxState::Starting, Some(pid), None));
        let client = SupervisorClient::at(dir.clone());
        let t0 = std::time::Instant::now();
        let err = wait_for_running_at(&client, &spawned, WAIT, &mut |_| {})
            .unwrap_err()
            .to_string();
        assert!(t0.elapsed() < std::time::Duration::from_secs(1));
        assert!(err.contains("supervisor exited"), "{err}");
        // A stopped sandbox ends the exec wait too (no reason recorded).
        std::fs::write(
            dir.join("state.json"),
            serde_json::to_string(&st(SandboxState::Stopped, None, None)).unwrap(),
        )
        .unwrap();
        let err = wait_for_exec_channel_at(&client, std::time::Duration::from_secs(30))
            .unwrap_err()
            .to_string();
        assert!(err.contains("supervisor.log"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Killed while it booted, with nobody but the waiter to reap it: over at
    /// once, for the one who spawned it and for one who only reads the state.
    #[test]
    fn a_killed_supervisor_that_is_not_reaped_ends_the_wait() {
        #[cfg(unix)]
        let mut cmd = std::process::Command::new("sleep");
        #[cfg(windows)]
        let mut cmd = std::process::Command::new("ping");
        #[cfg(unix)]
        cmd.arg("60");
        #[cfg(windows)]
        cmd.args(["-n", "60", "127.0.0.1"]);
        let mut child = cmd.stdout(std::process::Stdio::null()).spawn().unwrap();
        let starting = st(SandboxState::Starting, Some(child.id() as i32), None);
        let dir = state_dir("unreaped", &starting);
        let client = SupervisorClient::at(dir.clone());
        let spawned = Spawned::new(child.id(), None);
        assert_eq!(start_ended(&starting), None);
        let mut watch = StartWatch::new(WAIT);
        assert!(!watch.poll(&client, &spawned, &mut |_| {}).unwrap());
        child.kill().unwrap();
        let t0 = std::time::Instant::now();
        let waited = wait_for_running_at(&client, &spawned, Duration::from_secs(3), &mut |_| {});
        let took = t0.elapsed();
        let seen_by_others = start_ended(&starting);
        child.wait().unwrap();
        assert!(took < Duration::from_secs(2), "{took:?}");
        let why = waited.unwrap_err().to_string();
        assert!(why.contains("supervisor exited"), "{why}");
        assert!(seen_by_others.is_some());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_live_start_keeps_waiting() {
        let me = std::process::id() as i32;
        assert_eq!(
            start_ended(&st(SandboxState::Starting, Some(me), None)),
            None
        );
        assert_eq!(
            start_ended(&st(SandboxState::Running, Some(me), None)),
            None
        );
        assert_eq!(start_ended(&st(SandboxState::Starting, None, None)), None);
    }

    #[test]
    fn docker_without_command_runs_the_agent_resident_as_root() {
        let dir = Path::new("/tmp/nanosb-plan-exec-agent");
        let mut cfg = runtime_config::SandboxConfig {
            docker: Some(runtime_config::DockerConfig {
                enabled: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        plan_exec_agent(&mut cfg, dir);
        assert_eq!(cfg.exec_agent.as_deref(), Some(EXEC_AGENT_GUEST_PATH));
        assert_eq!(cfg.command.as_deref(), Some(EXEC_AGENT_GUEST_PATH));
        assert_eq!(cfg.command_args, vec![EXEC_AGENT_IDLE_ARG.to_string()]);

        // Without Docker the agent itself is the workload, as before.
        let mut cfg = runtime_config::SandboxConfig::default();
        plan_exec_agent(&mut cfg, dir);
        assert_eq!(cfg.exec_agent, None);
        assert_eq!(cfg.command_args, vec![EXEC_VSOCK_PORT.to_string()]);
    }

    /// `prepare_supervisor_spawn` reads process-global env vars, so the tests
    /// that exercise it must not run concurrently.
    /// The exec agent comes from the same root as `libkrunfw`: the shared
    /// `runtime_config` cases, `install_root` column.
    #[test]
    fn guest_bin_follows_the_install_root_rule() {
        use std::ffi::OsStr;
        let cases: serde_json::Value = serde_json::from_str(include_str!(
            "../../../runtime/crates/runtime-config/tests/firmware-dir-cases.json"
        ))
        .unwrap();
        for case in cases.as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            for dir in case["dirs"].as_array().unwrap() {
                std::fs::create_dir_all(root.join(dir.as_str().unwrap())).unwrap();
            }
            for who in case["libs"].as_array().unwrap() {
                let dir = match who.as_str().unwrap() {
                    "nsb" => root.join("nsb/libs"),
                    _ => root.join("home/.nanosandbox/libs"),
                };
                std::fs::create_dir_all(dir).unwrap();
            }
            let nanosb_home: Option<std::ffi::OsString> = match case["nanosb_home"].as_str() {
                None => None,
                Some("relative") => Some("nsb".into()),
                Some("empty") => Some("".into()),
                Some(rel) => Some(root.join(rel).into_os_string()),
            };
            let home = case["home"]
                .as_str()
                .map(|_| root.join("home").into_os_string());
            let want = if case["install_root"].as_bool().unwrap() {
                root.join("nsb/guest-bin")
            } else if let Some(home) = &home {
                Path::new(home).join(".nanosandbox/guest-bin")
            } else {
                PathBuf::from("/tmp/.nanosandbox/guest-bin")
            };
            let got = guest_bin_dir_for(None, nanosb_home.as_deref(), home.as_deref());
            assert_eq!(got, want, "{name}");
            // NANOSB_GUEST_BIN_DIR always wins.
            let explicit = guest_bin_dir_for(
                Some(OsStr::new("/x")),
                nanosb_home.as_deref(),
                home.as_deref(),
            );
            assert_eq!(explicit, PathBuf::from("/x"), "{name}");
        }
    }

    /// Shared with the other test modules that set `NANOSB_GUEST_BIN_DIR`.
    use crate::GUEST_BIN_ENV_LOCK as ENV_LOCK;

    /// A `NANOSB_HOME` that is not an install root (here: relative) is
    /// ignored on every OS; the user's home decides.
    #[test]
    fn guest_bin_dir_ignores_a_non_install_root_nanosb_home() {
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::set_var("NANOSB_HOME", "relative-home");
        let got = guest_bin_dir();
        std::env::remove_var("NANOSB_HOME");
        #[cfg(unix)]
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| "/tmp".into()));
        #[cfg(windows)]
        let home = nanosb_platform::sys::user_home();
        assert_eq!(got, home.join(".nanosandbox").join("guest-bin"));
    }

    #[test]
    fn exec_agent_is_looked_for_in_guest_bin_first() {
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::set_var("NANOSB_GUEST_BIN_DIR", "gb");
        let c = exec_agent_candidates();
        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        assert_eq!(c[0], Path::new("gb").join("exec-agent"));
        #[cfg(unix)]
        assert_eq!(c.len(), 1);
        // Windows: then next to the executable (the release zip's bin\),
        // then the runtime the desktop app installs into %NANOSB_HOME%\bin.
        #[cfg(windows)]
        {
            let exe = std::env::current_exe().unwrap();
            let next_to_exe = exe.parent().unwrap().join("exec-agent");
            let installed = nanosb_platform::sys::nanosb_home()
                .join("bin")
                .join("exec-agent");
            let at = |p: &Path| c.iter().position(|x| x == p);
            assert!(at(&next_to_exe).is_some(), "{c:?}");
            assert!(at(&installed) > at(&next_to_exe), "{c:?}");
        }
    }

    #[test]
    fn prepare_spawn_stages_exec_agent_and_wires_vsock() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!("nanosb-host-deploy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();

        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        std::env::set_var("NANOSB_HOME", tmp.join("home"));

        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("host-deploy-test".to_string());
        let sp = prepare_supervisor_spawn(&spec).unwrap();

        let cfg: runtime_config::SandboxConfig = serde_json::from_str(&sp.config_json).unwrap();
        assert_eq!(cfg.vsock_port, Some(EXEC_VSOCK_PORT));
        assert!(cfg
            .vsock_socket
            .as_deref()
            .is_some_and(|s| s.ends_with("exec.sock")));
        assert_eq!(cfg.command.as_deref(), Some("/.nanosb-bin/exec-agent"));

        let mounts: Vec<runtime_config::ExtraMount> =
            serde_json::from_str(&sp.extra_mounts_json).unwrap();
        assert_eq!(mounts.len(), 2);
        assert_eq!(mounts[0].tag, "agent");
        assert_eq!(mounts[0].target, "/agent");
        // The binary init runs as root is on its own read-only share.
        assert_eq!(mounts[1].tag, "agent-bin");
        assert_eq!(mounts[1].target, "/.nanosb-bin");
        assert!(mounts[1].readonly);
        assert!(sp.sandbox_dir.join("agent-bin/exec-agent").exists());
        assert!(!sp.sandbox_dir.join("agent/exec-agent").exists());

        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::remove_var("NANOSB_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn prepare_spawn_keeps_workload_and_runs_agent_resident() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "nanosb-host-deploy-resident-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();

        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        std::env::set_var("NANOSB_HOME", tmp.join("home"));

        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("host-deploy-resident-test".to_string());
        spec.command = Some("/bin/sleep".to_string());
        spec.command_args = vec!["60".to_string()];
        let sp = prepare_supervisor_spawn(&spec).unwrap();

        let cfg: runtime_config::SandboxConfig = serde_json::from_str(&sp.config_json).unwrap();
        assert_eq!(cfg.command.as_deref(), Some("/bin/sleep"));
        assert_eq!(cfg.command_args, vec!["60".to_string()]);
        assert_eq!(cfg.exec_agent.as_deref(), Some("/.nanosb-bin/exec-agent"));

        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::remove_var("NANOSB_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Only the sandbox's own `state/` is given away: not the project, nor a
    /// folder that merely looks like it, nor one a link leads to.
    #[test]
    fn only_state_shares_are_marked() {
        let tmp = std::env::temp_dir().join(format!("nanosb-host-mark-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let sandbox = tmp.join("box");
        for d in ["box/state/.claude", "box/state-old", "project"] {
            std::fs::create_dir_all(tmp.join(d)).unwrap();
        }
        let link = sandbox.join("state/link");
        let dirs = [
            (sandbox.join("state/.claude"), true),
            (sandbox.join("state-old"), false),
            (tmp.join("project"), false),
            (sandbox.join("state/gone"), false),
            // Made on Unix only; missing elsewhere, with the same result.
            (link.clone(), false),
        ];
        #[cfg(unix)]
        std::os::unix::fs::symlink(tmp.join("project"), &link).unwrap();
        let mut mounts: Vec<_> = dirs
            .iter()
            .map(|(d, _)| runtime_config::ExtraMount {
                tag: "t".into(),
                host_path: d.to_string_lossy().into_owned(),
                target: "/t".into(),
                readonly: false,
                // A stored mark is never trusted.
                give: true,
            })
            .collect();
        mark_state_shares(&sandbox, &mut mounts);
        for (m, (d, give)) in mounts.iter().zip(&dirs) {
            assert_eq!(m.give, *give, "{}", d.display());
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Every boot gets this runtime's agent: an older copy is replaced, an
    /// identical one left, and a running VM's copy never touched.
    #[test]
    fn refresh_gives_the_sandbox_this_runtimes_agent() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!("nanosb-host-refresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        let sandbox = tmp.join("sandboxes").join("box");
        let staged = sandbox.join("agent").join("exec-agent");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::create_dir_all(sandbox.join("agent")).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"new").unwrap();
        std::fs::write(&staged, b"old").unwrap();
        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        let mount = |tag: &str, host: &Path| runtime_config::ExtraMount {
            tag: tag.into(),
            host_path: host.to_string_lossy().into_owned(),
            target: format!("/{tag}"),
            readonly: false,
            give: false,
        };

        let new = RuntimeAgent::load();

        // Running: refused, the copy stays.
        let mut mounts = vec![mount("agent", &sandbox.join("agent"))];
        assert!(refresh_exec_agent(&sandbox, &mut mounts, true, &new).is_err());
        assert_eq!(std::fs::read(&staged).unwrap(), b"old");

        // Older: replaced. A fork whose spec still names its source's folder
        // gets its own, and the source's copy stays.
        let source = tmp.join("sandboxes").join("source").join("agent");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("exec-agent"), b"old").unwrap();
        let mut mounts = vec![mount("state", &source), mount("agent", &source)];
        assert_eq!(
            refresh_exec_agent(&sandbox, &mut mounts, false, &new).unwrap(),
            AgentRefresh::Current
        );
        assert_eq!(std::fs::read(&staged).unwrap(), b"new");
        assert_eq!(std::fs::read(source.join("exec-agent")).unwrap(), b"old");
        assert_eq!(mounts[0].host_path, source.to_string_lossy());
        assert_eq!(mounts[1].host_path, sandbox.join("agent").to_string_lossy());

        // Identical: left as it is.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let ino = std::fs::metadata(&staged).unwrap().ino();
            refresh_exec_agent(&sandbox, &mut mounts, false, &new).unwrap();
            assert_eq!(std::fs::metadata(&staged).unwrap().ino(), ino);
        }

        // An update of the installed file meanwhile: a restart in place keeps
        // the agent the supervisor started with.
        std::fs::write(guest_bin.join("exec-agent"), b"newer").unwrap();
        refresh_exec_agent(&sandbox, &mut mounts, false, &new).unwrap();
        assert_eq!(std::fs::read(&staged).unwrap(), b"new");

        // Something else in its place, or a huge file, is replaced.
        std::fs::remove_file(&staged).unwrap();
        std::fs::create_dir_all(staged.join("sub")).unwrap();
        refresh_exec_agent(&sandbox, &mut mounts, false, &new).unwrap();
        assert_eq!(std::fs::read(&staged).unwrap(), b"new");

        // Unreadable (a folder here) or missing: the copy is kept, but never a
        // link; without one it is an error.
        std::fs::remove_file(guest_bin.join("exec-agent")).unwrap();
        std::fs::create_dir(guest_bin.join("exec-agent")).unwrap();
        let unreadable = RuntimeAgent::load();
        let kept = refresh_exec_agent(&sandbox, &mut mounts, false, &unreadable).unwrap();
        assert!(matches!(kept, AgentRefresh::Kept(_)), "{kept:?}");
        assert_eq!(std::fs::read(&staged).unwrap(), b"new");
        std::fs::remove_dir(guest_bin.join("exec-agent")).unwrap();
        #[cfg(unix)]
        {
            let missing = RuntimeAgent::load();
            let kept = refresh_exec_agent(&sandbox, &mut mounts, false, &missing).unwrap();
            assert!(matches!(kept, AgentRefresh::Kept(_)), "{kept:?}");
            std::fs::remove_file(&staged).unwrap();
            assert!(refresh_exec_agent(&sandbox, &mut mounts, false, &missing).is_err());
            std::os::unix::fs::symlink(source.join("exec-agent"), &staged).unwrap();
            assert!(refresh_exec_agent(&sandbox, &mut mounts, false, &missing).is_err());
        }
        std::env::remove_var("NANOSB_GUEST_BIN_DIR");

        // A sandbox without the share is not touched.
        assert_eq!(
            refresh_exec_agent(&sandbox, &mut [], false, &new).unwrap(),
            AgentRefresh::NotUsed
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A sandbox recorded by an earlier version, whose agent is in the writable
    /// `agent` share, gets the share of its own when it is started.
    #[test]
    fn a_sandbox_of_an_earlier_version_gets_the_agents_own_share() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("box");
        let share = runtime_config::ExtraMount {
            tag: "agent".into(),
            host_path: dir.join("agent").to_string_lossy().into_owned(),
            target: "/agent".into(),
            readonly: false,
            give: false,
        };
        let recorded = |command: &str, exec_agent: Option<&str>| runtime_config::SandboxConfig {
            command: Some(command.into()),
            exec_agent: exec_agent.map(str::to_string),
            ..Default::default()
        };
        let mut mounts = vec![share.clone()];
        let mut config = recorded(EARLIER_EXEC_AGENT_PATH, None);
        for _ in 0..2 {
            use_agent_share(&mut config, &mut mounts, &dir);
            assert_eq!(config.command.as_deref(), Some(EXEC_AGENT_GUEST_PATH));
            let tags: Vec<&str> = mounts.iter().map(|m| m.tag.as_str()).collect();
            assert_eq!(tags, ["agent", "agent-bin"]);
        }
        let mut mounts = vec![share.clone()];
        let mut config = recorded("claude", Some(EARLIER_EXEC_AGENT_PATH));
        use_agent_share(&mut config, &mut mounts, &dir);
        assert_eq!(config.command.as_deref(), Some("claude"));
        assert_eq!(config.exec_agent.as_deref(), Some(EXEC_AGENT_GUEST_PATH));

        // The program goes there; without one in this runtime, the earlier copy.
        std::fs::create_dir_all(dir.join("agent")).unwrap();
        std::fs::write(dir.join("agent/exec-agent"), b"earlier").unwrap();
        let staged = dir.join("agent-bin/exec-agent");
        let none = RuntimeAgent(Err("none".into()));
        let kept = refresh_exec_agent(&dir, &mut mounts, false, &none).unwrap();
        assert_eq!(kept, AgentRefresh::Kept("none".into()));
        assert_eq!(std::fs::read(&staged).unwrap(), b"earlier");
        let new = RuntimeAgent(Ok(b"new".to_vec()));
        refresh_exec_agent(&dir, &mut mounts, false, &new).unwrap();
        assert_eq!(std::fs::read(&staged).unwrap(), b"new");
        assert_eq!(
            std::fs::read(dir.join("agent/exec-agent")).unwrap(),
            b"earlier"
        );

        // Nothing to do for another command, or without the share.
        let mut config = recorded("sh", None);
        let mut mounts = vec![share];
        use_agent_share(&mut config, &mut mounts, &dir);
        assert_eq!(mounts.len(), 1);
        let mut config = recorded(EARLIER_EXEC_AGENT_PATH, None);
        use_agent_share(&mut config, &mut Vec::new(), &dir);
        assert_eq!(config.command.as_deref(), Some(EARLIER_EXEC_AGENT_PATH));
        assert!(is_exec_agent(EARLIER_EXEC_AGENT_PATH) && is_exec_agent(EXEC_AGENT_GUEST_PATH));
        assert!(!is_exec_agent("/bin/exec-agent"));
    }

    /// Restaging never truncates the file a running guest executes: new
    /// content is renamed over it (new inode), identical content is skipped
    /// (same inode).
    #[cfg(unix)]
    #[test]
    fn stage_exec_agent_replaces_by_rename_and_skips_identical() {
        use std::os::unix::fs::MetadataExt;
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!("nanosb-host-stage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"v1").unwrap();
        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);

        let dest = tmp.join("agent");
        let staged = dest.join("exec-agent");
        assert_eq!(stage_exec_agent(&dest).unwrap(), EXEC_AGENT_GUEST_PATH);
        // A "running guest" holds the old file open.
        let held = std::fs::File::open(&staged).unwrap();
        let ino1 = std::fs::metadata(&staged).unwrap().ino();

        stage_exec_agent(&dest).unwrap();
        assert_eq!(
            std::fs::metadata(&staged).unwrap().ino(),
            ino1,
            "identical: skipped"
        );

        std::fs::write(guest_bin.join("exec-agent"), b"v2-longer").unwrap();
        stage_exec_agent(&dest).unwrap();
        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        assert_ne!(
            std::fs::metadata(&staged).unwrap().ino(),
            ino1,
            "renamed over"
        );
        assert_eq!(std::fs::read(&staged).unwrap(), b"v2-longer");
        // The held inode still has the old content (not truncated).
        let mut old = Vec::new();
        std::io::Read::read_to_end(&mut &held, &mut old).unwrap();
        assert_eq!(old, b"v1");
        // The guest can write to the share: a link it left at the target or
        // the temp name is replaced, never written through.
        let outside = tmp.join("outside");
        std::fs::write(&outside, b"keep").unwrap();
        std::fs::remove_file(&staged).unwrap();
        std::os::unix::fs::symlink(&outside, &staged).unwrap();
        let tmp_name = format!(".exec-agent.tmp.{}", std::process::id());
        std::os::unix::fs::symlink(&outside, dest.join(&tmp_name)).unwrap();
        install_file_atomically(&guest_bin.join("exec-agent"), &staged).unwrap();
        assert_eq!(std::fs::read(&outside).unwrap(), b"keep");
        assert!(std::fs::symlink_metadata(&staged).unwrap().is_file());
        assert_eq!(std::fs::read(&staged).unwrap(), b"v2-longer");
        let leftovers: Vec<_> = std::fs::read_dir(&dest)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// `plan_docker` is pure: it never stages, creates the disk, or unlinks a
    /// live `exec.sock`.
    #[test]
    fn plan_docker_has_no_side_effects() {
        let tmp = std::env::temp_dir().join(format!("nanosb-host-plan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("exec.sock"), b"live").unwrap();
        let mut cfg = runtime_config::SandboxConfig {
            command: Some("claude".to_string()),
            docker: Some(runtime_config::DockerConfig {
                enabled: true,
                data_size_bytes: runtime_config::DOCKER_MIN_DATA_SIZE_BYTES,
                ..Default::default()
            }),
            ..Default::default()
        };
        let wiring = plan_docker(&mut cfg, &tmp).unwrap();
        assert!(wiring.agent_mount.is_some());
        assert_eq!(cfg.exec_agent.as_deref(), Some(EXEC_AGENT_GUEST_PATH));
        assert!(tmp.join("exec.sock").exists());
        assert!(!tmp.join("agent").exists());
        assert!(!tmp.join("docker-data.img").exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// The local front doors (`nanosb apply`, the TUI) build a config from
    /// sandbox.yml and call `wire_docker`: it must add the data disk mount and
    /// stage the exec-agent resident next to the agent workload.
    #[test]
    fn wire_docker_for_local_config_adds_disk_and_resident_exec_agent() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp =
            std::env::temp_dir().join(format!("nanosb-host-wire-docker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();
        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);

        let sandbox_dir = tmp.join("sb");
        let mut cfg = runtime_config::SandboxConfig {
            command: Some("claude".to_string()),
            docker: Some(runtime_config::DockerConfig {
                enabled: true,
                data_size_bytes: runtime_config::DOCKER_MIN_DATA_SIZE_BYTES,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mount = wire_docker(&mut cfg, &claim(&sandbox_dir).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(mount.tag, "agent");
        assert_eq!(mount.target, "/agent");
        assert_eq!(cfg.command.as_deref(), Some("claude"));
        assert_eq!(cfg.exec_agent.as_deref(), Some("/.nanosb-bin/exec-agent"));
        assert_eq!(cfg.vsock_port, Some(EXEC_VSOCK_PORT));
        assert!(sandbox_dir.join("agent-bin/exec-agent").exists());
        let image = sandbox_dir.join("docker-data.img");
        let meta = std::fs::metadata(&image).unwrap();
        assert_eq!(meta.len(), runtime_config::DOCKER_MIN_DATA_SIZE_BYTES);
        // Sparse: only what the guest writes takes host space.
        assert!(nanosb_platform::sys::file_usage_bytes(&image, &meta) < meta.len() / 4);
        let disks: Vec<_> = cfg
            .mounts
            .iter()
            .filter(|m| m.container_path == "/var/lib/docker" && m.disk_image.is_some())
            .collect();
        assert_eq!(disks.len(), 1);

        // Exec channel already wired (interactive TUI: agent is PID 1): only
        // the disk is added, no second agent mount.
        let mut cfg2 = cfg.clone();
        cfg2.mounts.clear();
        assert!(wire_docker(&mut cfg2, &claim(&sandbox_dir).unwrap())
            .unwrap()
            .is_none());
        assert_eq!(
            cfg2.mounts
                .iter()
                .filter(|m| m.container_path == "/var/lib/docker")
                .count(),
            1
        );

        // Docker disabled: strict no-op.
        let mut cfg3 = runtime_config::SandboxConfig::default();
        assert!(wire_docker(&mut cfg3, &claim(&tmp.join("sb3")).unwrap())
            .unwrap()
            .is_none());
        assert!(cfg3.vsock_socket.is_none() && cfg3.mounts.is_empty());
        assert!(!tmp.join("sb3").exists());

        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn monitor_spec_from_config_round_trips_through_spec_to_config() {
        assert_eq!(
            monitor_spec_from_config(&runtime_config::SandboxConfig::default()),
            None
        );
        let cfg = runtime_config::SandboxConfig {
            monitor: Some(runtime_config::MonitorConfig {
                enabled: false,
                layers: runtime_config::MonitorLayers {
                    pty: Some(false),
                    exec: Some(false),
                    ..Default::default()
                },
                require: vec![runtime_config::MonitorSource::Fs],
                keep: true,
                max_size_bytes: Some(33_554_432),
                redact_extra_patterns: vec!["ACME-[0-9]+".into()],
            }),
            ..Default::default()
        };
        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.monitor = monitor_spec_from_config(&cfg);
        let m = spec.monitor.clone().unwrap();
        assert_eq!(m.layers.pty, Some(false));
        assert_eq!(m.layers.exec, Some(false));
        assert!(!m.enabled && m.keep);
        let back = crate::spec::spec_to_config(&spec).unwrap();
        assert_eq!(back.monitor, cfg.monitor);
        // The helper's output is what prepare_supervisor_spawn forwards.
        let json = serde_json::to_string(&spec).unwrap();
        assert!(json.contains("\"monitor\""));
    }

    #[test]
    fn prepare_spawn_with_docker_creates_data_disk_and_mount() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp =
            std::env::temp_dir().join(format!("nanosb-host-deploy-docker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();

        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        std::env::set_var("NANOSB_HOME", tmp.join("home"));

        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("host-deploy-docker-test".to_string());
        spec.docker = Some(nanosb_protocol::DockerConfig {
            enabled: true,
            data_size_bytes: runtime_config::DOCKER_MIN_DATA_SIZE_BYTES,
            ..Default::default()
        });
        let sp = prepare_supervisor_spawn(&spec).unwrap();

        let cfg: runtime_config::SandboxConfig = serde_json::from_str(&sp.config_json).unwrap();
        let docker_mounts: Vec<_> = cfg
            .mounts
            .iter()
            .filter(|m| m.container_path == "/var/lib/docker")
            .collect();
        assert_eq!(docker_mounts.len(), 1);
        assert_eq!(docker_mounts[0].disk_image.as_deref(), Some("raw"));
        assert_eq!(docker_mounts[0].fstype.as_deref(), Some("ext4"));

        let img = sp.sandbox_dir.join("docker-data.img");
        assert!(img.exists());
        assert_eq!(
            std::fs::metadata(&img).unwrap().len(),
            runtime_config::DOCKER_MIN_DATA_SIZE_BYTES
        );

        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::remove_var("NANOSB_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn docker_registry_password_never_in_config_json() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "nanosb-host-deploy-docker-auth-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();

        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        std::env::set_var("NANOSB_HOME", tmp.join("home"));

        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("host-deploy-docker-auth-test".to_string());
        spec.docker = Some(nanosb_protocol::DockerConfig {
            enabled: true,
            data_size_bytes: runtime_config::DOCKER_MIN_DATA_SIZE_BYTES,
            ..Default::default()
        });
        spec.registry.push(nanosb_protocol::RegistrySpec {
            host: "ghcr.io".to_string(),
            insecure: false,
            skip_tls_verify: false,
            username: Some("u".to_string()),
            password: Some("s3cr3t".to_string()),
        });
        let sp = prepare_supervisor_spawn(&spec).unwrap();

        assert!(!sp.config_json.contains("s3cr3t"), "{}", sp.config_json);
        assert!(!sp.config_json.contains("registry_auths"));
        let env: std::collections::HashMap<String, String> =
            serde_json::from_str(&sp.boot_env_json).unwrap();
        let auths: Vec<runtime_config::DockerRegistryAuth> =
            serde_json::from_str(env.get(runtime_config::DOCKER_AUTH_ENV).unwrap()).unwrap();
        assert_eq!(auths.len(), 1);
        assert_eq!(auths[0].host, "ghcr.io");
        assert_eq!(auths[0].username, "u");
        assert_eq!(auths[0].password, "s3cr3t");
        assert_eq!(
            env.get("DOCKER_CONFIG").map(String::as_str),
            Some(runtime_config::DOCKER_CONFIG_DIR)
        );
        // Nothing under the sandbox dir (data disk image included) holds it.
        for entry in std::fs::read_dir(&sp.sandbox_dir).unwrap().flatten() {
            if entry.path().is_file() {
                let body = std::fs::read(entry.path()).unwrap();
                assert!(!body.windows(6).any(|w| w == b"s3cr3t"));
            }
        }

        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::remove_var("NANOSB_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn registry_creds_ignored_when_docker_disabled() {
        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.registry.push(nanosb_protocol::RegistrySpec {
            host: "ghcr.io".to_string(),
            insecure: false,
            skip_tls_verify: false,
            username: Some("u".to_string()),
            password: Some("s3cr3t".to_string()),
        });
        let cfg = crate::spec::spec_to_config(&spec).unwrap();
        let (cfg_json, env_json) = extract_boot_env(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert!(!cfg_json.contains("s3cr3t"));
        assert!(!env_json.contains("s3cr3t"));
        assert!(!env_json.contains("DOCKER_CONFIG"));
    }

    #[test]
    fn prepare_spawn_with_docker_grows_existing_image() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "nanosb-host-deploy-docker-grow-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();

        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        std::env::set_var("NANOSB_HOME", tmp.join("home"));

        let gib = 1u64 << 30;
        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("host-deploy-docker-grow-test".to_string());
        let mut spawn_with = |size: u64| {
            spec.docker = Some(nanosb_protocol::DockerConfig {
                enabled: true,
                data_size_bytes: size,
                ..Default::default()
            });
            prepare_supervisor_spawn(&spec).unwrap()
        };
        let sp = spawn_with(gib);
        let img = sp.sandbox_dir.join("docker-data.img");
        assert_eq!(std::fs::metadata(&img).unwrap().len(), gib);
        spawn_with(2 * gib);
        assert_eq!(std::fs::metadata(&img).unwrap().len(), 2 * gib);
        spawn_with(gib);
        assert_eq!(std::fs::metadata(&img).unwrap().len(), 2 * gib);

        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::remove_var("NANOSB_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn prepare_spawn_with_docker_is_idempotent() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "nanosb-host-deploy-docker-idem-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();

        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        std::env::set_var("NANOSB_HOME", tmp.join("home"));

        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("host-deploy-docker-idem-test".to_string());
        spec.docker = Some(nanosb_protocol::DockerConfig {
            enabled: true,
            data_size_bytes: runtime_config::DOCKER_MIN_DATA_SIZE_BYTES,
            ..Default::default()
        });
        let sp1 = prepare_supervisor_spawn(&spec).unwrap();
        let sp2 = prepare_supervisor_spawn(&spec).unwrap();

        let cfg1: runtime_config::SandboxConfig = serde_json::from_str(&sp1.config_json).unwrap();
        let cfg2: runtime_config::SandboxConfig = serde_json::from_str(&sp2.config_json).unwrap();
        let n1 = cfg1
            .mounts
            .iter()
            .filter(|m| m.container_path == "/var/lib/docker" && m.disk_image.is_some())
            .count();
        let n2 = cfg2
            .mounts
            .iter()
            .filter(|m| m.container_path == "/var/lib/docker" && m.disk_image.is_some())
            .count();
        assert_eq!(n1, 1);
        assert_eq!(n2, 1);

        let img = sp2.sandbox_dir.join("docker-data.img");
        assert_eq!(
            std::fs::metadata(&img).unwrap().len(),
            runtime_config::DOCKER_MIN_DATA_SIZE_BYTES
        );

        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::remove_var("NANOSB_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn prepare_spawn_docker_disabled_adds_no_disk() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "nanosb-host-deploy-docker-disabled-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();

        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        std::env::set_var("NANOSB_HOME", tmp.join("home"));

        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("host-deploy-docker-disabled-test".to_string());
        spec.docker = Some(nanosb_protocol::DockerConfig {
            enabled: false,
            data_size_bytes: runtime_config::DOCKER_MIN_DATA_SIZE_BYTES,
            ..Default::default()
        });
        let sp = prepare_supervisor_spawn(&spec).unwrap();

        let cfg: runtime_config::SandboxConfig = serde_json::from_str(&sp.config_json).unwrap();
        assert!(cfg
            .mounts
            .iter()
            .all(|m| m.container_path != "/var/lib/docker"));
        assert!(!sp.sandbox_dir.join("docker-data.img").exists());

        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::remove_var("NANOSB_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn prepare_spawn_without_docker_adds_no_disk() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "nanosb-host-deploy-docker-none-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();

        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        std::env::set_var("NANOSB_HOME", tmp.join("home"));

        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("host-deploy-docker-none-test".to_string());
        let sp = prepare_supervisor_spawn(&spec).unwrap();

        let cfg: runtime_config::SandboxConfig = serde_json::from_str(&sp.config_json).unwrap();
        assert!(cfg
            .mounts
            .iter()
            .all(|m| m.container_path != "/var/lib/docker"));
        assert!(!sp.sandbox_dir.join("docker-data.img").exists());

        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::remove_var("NANOSB_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn prepare_spawn_docker_zero_size_errors() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "nanosb-host-deploy-docker-zero-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();

        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        std::env::set_var("NANOSB_HOME", tmp.join("home"));

        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("host-deploy-docker-zero-test".to_string());
        spec.docker = Some(nanosb_protocol::DockerConfig {
            enabled: true,
            data_size_bytes: 0,
            ..Default::default()
        });
        let err = prepare_supervisor_spawn(&spec).unwrap_err();
        assert!(err.to_string().contains("data_size_bytes"));

        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::remove_var("NANOSB_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn setup_env(tmp: &Path) {
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();
        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        std::env::set_var("NANOSB_HOME", tmp.join("home"));
    }

    fn teardown_env(tmp: &Path) {
        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::remove_var("NANOSB_HOME");
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn prepare_spawn_materializes_agent_config_and_appends_file_mount() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp =
            std::env::temp_dir().join(format!("nanosb-host-agent-config-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        setup_env(&tmp);

        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("agent-config-test".to_string());
        spec.home = Some("/home/developer".to_string());
        spec.agent_config
            .insert(".omo/omo.jsonc".into(), "{\"categories\":{}}".into());
        let sp = prepare_supervisor_spawn(&spec).unwrap();

        let cfg: runtime_config::SandboxConfig = serde_json::from_str(&sp.config_json).unwrap();
        // The file mount is appended after the spec's mounts (none here).
        assert_eq!(cfg.mounts.len(), 1);
        let m = &cfg.mounts[0];
        assert!(m.file);
        assert!(!m.readonly);
        assert_eq!(m.container_path, "/home/developer/.omo/omo.jsonc");
        assert!(m.host_path.ends_with("agent-config/.omo/omo.jsonc"));
        // File written byte-identical.
        let written = std::fs::read_to_string(&m.host_path).unwrap();
        assert_eq!(written, "{\"categories\":{}}");

        teardown_env(&tmp);
    }

    #[test]
    fn prepare_spawn_rejects_agent_config_traversal() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "nanosb-host-agent-config-traversal-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        setup_env(&tmp);

        for bad in [
            "../escape",
            "/abs/path",
            "a/../b",
            "a/./b",
            "a//b",
            "a/",
            "./a",
            "",
        ] {
            let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
            spec.name = Some("agent-config-traversal-test".to_string());
            spec.agent_config.insert(bad.to_string(), "x".into());
            assert!(
                prepare_supervisor_spawn(&spec).is_err(),
                "expected rejection for key {bad:?}"
            );
        }

        teardown_env(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn reject_symlink_parents_rejects_symlinked_target() {
        let dir =
            std::env::temp_dir().join(format!("nanosb-host-symlink-target-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sandbox_dir = dir.join("sandbox");
        std::fs::create_dir_all(sandbox_dir.join("agent-config").join(".omo")).unwrap();
        let outside = dir.join("outside.jsonc");
        std::fs::write(&outside, "{}").unwrap();
        let target = sandbox_dir
            .join("agent-config")
            .join(".omo")
            .join("omo.jsonc");
        std::os::unix::fs::symlink(&outside, &target).unwrap();

        let err = reject_symlink_parents(&sandbox_dir, &target).unwrap_err();
        assert!(err.to_string().contains("symlink"), "got: {err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepare_spawn_enforces_agent_config_limits() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "nanosb-host-agent-config-limits-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        setup_env(&tmp);

        // Per-file limit: 256 KiB + 1.
        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("agent-config-limit-test".to_string());
        spec.agent_config
            .insert("big".into(), "x".repeat(256 * 1024 + 1));
        assert!(prepare_supervisor_spawn(&spec).is_err());

        // File-count limit: 33 files.
        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("agent-config-limit-test".to_string());
        for i in 0..33 {
            spec.agent_config.insert(format!("f{i}"), "x".into());
        }
        assert!(prepare_supervisor_spawn(&spec).is_err());

        // Total limit: 1 MiB + 1 across two files.
        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("agent-config-limit-test".to_string());
        spec.agent_config.insert("a".into(), "x".repeat(512 * 1024));
        spec.agent_config
            .insert("b".into(), "x".repeat(512 * 1024 + 1));
        assert!(prepare_supervisor_spawn(&spec).is_err());

        teardown_env(&tmp);
    }
}
