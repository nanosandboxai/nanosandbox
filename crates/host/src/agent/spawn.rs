//! Supervisor spawning with an explicit supervisor executable, plus the
//! agent-specific spawn payload (interactive exec agent, boot env, mounts).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::deploy::{
    extract_boot_env, stage_exec_agent, wire_docker, Origin, RelativePaths, Spawned,
    SupervisorSpawn, EXEC_AGENT_IDLE_ARG, EXEC_VSOCK_PORT,
};
use crate::starting::StartClaim;

/// The supervisor executable used when the caller does not supply one:
/// `NANOSB_BINARY_PATH` when set and non-empty, else the current executable.
///
/// Tests run under the cargo test harness binary, which does not know the
/// `__supervise` subcommand; honoring `NANOSB_BINARY_PATH` (as the runtime
/// does) lets them spawn the real `nanosb` binary.
pub fn supervisor_exe_default() -> anyhow::Result<PathBuf> {
    match std::env::var("NANOSB_BINARY_PATH") {
        Ok(path) if !path.is_empty() => Ok(PathBuf::from(path)),
        _ => Ok(std::env::current_exe()?),
    }
}

/// Spawn a detached supervisor process via `exe`. The child is re-parented to
/// init; use [`spawn_supervisor_foreground`] when the caller must own and reap
/// it.
pub fn spawn_supervisor_with_pid(
    exe: &Path,
    sp: &SupervisorSpawn,
    starting: &StartClaim,
) -> anyhow::Result<Spawned> {
    let (_child, spawned) = spawn_supervisor_child(exe, sp, starting, false)?;
    Ok(spawned)
}

/// Spawn the supervisor via `exe` as a live child of the caller (no `setsid`,
/// no `drop`), so an external parent (the shim) owns and reaps it. Used by
/// `nanosb supervise --foreground`.
pub fn spawn_supervisor_foreground(
    exe: &Path,
    sp: &SupervisorSpawn,
    starting: &StartClaim,
) -> anyhow::Result<(std::process::Child, Spawned)> {
    spawn_supervisor_child(exe, sp, starting, true)
}

fn spawn_supervisor_child(
    exe: &Path,
    sp: &SupervisorSpawn,
    starting: &StartClaim,
    foreground: bool,
) -> anyhow::Result<(std::process::Child, Spawned)> {
    starting.check(&sp.sandbox_dir)?;
    // While the last start's files still say what is on the disk.
    match serde_json::from_str::<runtime_config::SandboxConfig>(&sp.config_json) {
        Ok(config) => crate::deploy::refuse_disk_loss(&sp.sandbox_dir, &config),
        // The supervisor says what is wrong with it.
        Err(_) => crate::deploy::refuse_removal(&sp.sandbox_dir),
    }
    .map_err(anyhow::Error::msg)?;
    // The last run's state stays until this one writes its own: a start that is
    // refused or fails before that changes nothing about it.
    let last_run = last_run(&sp.sandbox_dir)?;
    let supervisor_log = admit_then_write(sp, || {
        let (need_mb, need_cpus) = sandbox_resources(&sp.config_json);
        crate::capacity::reserve(&sp.name, need_mb, need_cpus).map_err(|e| anyhow::anyhow!("{e}"))
    })?;
    // Whoever removes the clone asks who works in it once nobody finds it any more.
    // This start can be seen by now, so it looks only now.
    if let Err(why) = clone_is_there(&sp.sandbox_dir, sandbox::project::IN_USE * 2) {
        crate::capacity::release_reservation(&sp.name);
        anyhow::bail!(why);
    }
    let supervisor_log_err = match supervisor_log.try_clone() {
        Ok(f) => f,
        Err(e) => {
            crate::capacity::release_reservation(&sp.name);
            return Err(e.into());
        }
    };

    let mut cmd = std::process::Command::new(exe);
    cmd.arg("__supervise")
        .arg(&sp.name)
        .arg(&sp.config_json)
        .arg("--extra-mounts-json")
        .arg(&sp.extra_mounts_json)
        .arg("--timeout-secs")
        .arg(sp.timeout_secs.to_string())
        .env("NANOSB_BOOT_ENV", &sp.boot_env_json)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(supervisor_log))
        .stderr(std::process::Stdio::from(supervisor_log_err));
    if foreground {
        cmd.arg("--foreground");
    } else {
        nanosb_platform::process::configure_detached(&mut cmd);
    }
    // The supervisor outlives its caller: it must hold none of the
    // caller's descriptors (macOS: a socket being made on another thread).
    nanosb_platform::process::no_inherited_fds(&mut cmd);
    match cmd.spawn() {
        Ok(child) => {
            let spawned = Spawned::new(child.id(), last_run);
            Ok((child, spawned))
        }
        Err(e) => {
            crate::capacity::release_reservation(&sp.name);
            Err(anyhow::anyhow!("failed to spawn supervisor: {}", e))
        }
    }
}

/// The run whose state is in `dir`, by its `started_at`. `Err` when there is a
/// state that can't be read, tried again for a second (on Windows a file that
/// is being replaced can't be opened): its run would be taken for the new one.
fn last_run(dir: &Path) -> anyhow::Result<Option<String>> {
    let path = dir.join("state.json");
    let until = std::time::Instant::now() + std::time::Duration::from_secs(1);
    let text = loop {
        match std::fs::read(&path) {
            Ok(text) => break text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) if std::time::Instant::now() >= until => {
                anyhow::bail!("{} could not be read: {e}", path.display())
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    };
    // One no reader understands is taken for nobody's.
    Ok(
        serde_json::from_slice::<crate::supervisor::SupervisorState>(&text)
            .ok()
            .map(|s| s.started_at),
    )
}

/// Admit the sandbox (`reserve`) **before** writing its `config.json`,
/// `deploy.json`, `origin.json` and supervisor log, so an admission
/// rejection leaves none of them behind (a config-only dir would look like a
/// sandbox to reconcile and `nanosb gc`). A write failure after admission
/// releases the reservation. Returns the open supervisor log.
fn admit_then_write(
    sp: &SupervisorSpawn,
    reserve: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<std::fs::File> {
    reserve()?;
    write_spawn_files(sp).inspect_err(|_| crate::capacity::release_reservation(&sp.name))
}

/// Write the files a supervisor reads at start; returns its log file.
fn write_spawn_files(sp: &SupervisorSpawn) -> anyhow::Result<std::fs::File> {
    // (The supervisor clears the last run's logs out of it, once it goes on.)
    std::fs::create_dir_all(sp.sandbox_dir.join("logs"))?;
    // Every front door gets an env salt, so the supervisor records an env
    // digest `nanosb apply` can compare.
    crate::apply::ensure_env_salt(&sp.sandbox_dir)?;
    let config_path = sp.sandbox_dir.join("config.json");
    std::fs::write(&config_path, &sp.config_json)?;
    let deploy = serde_json::json!({
        "config_json": sp.config_json,
        "extra_mounts_json": sp.extra_mounts_json,
    });
    let deploy_path = sp.sandbox_dir.join("deploy.json");
    std::fs::write(&deploy_path, deploy.to_string())?;
    let origin_path = sp.sandbox_dir.join("origin.json");
    std::fs::write(&origin_path, &sp.origin_json)?;
    let supervisor_log_path = sp.sandbox_dir.join("logs").join("supervisor.log");
    let supervisor_log = std::fs::File::create(&supervisor_log_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for path in [
            &config_path,
            &deploy_path,
            &origin_path,
            &supervisor_log_path,
        ] {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644));
        }
    }
    Ok(supervisor_log)
}

/// What `nanosb apply` saved of a sandbox: its `deploy.json`, with the two JSON
/// texts in it, and its origin.
struct Applied {
    deploy: serde_json::Value,
    config: serde_json::Value,
    mounts: serde_json::Value,
    origin: Origin,
}

impl Applied {
    /// `None` when it was not made by `nanosb apply`, or has no such records.
    fn read(sandbox_dir: &Path) -> Option<Self> {
        let read = |file: &str| std::fs::read(sandbox_dir.join(file)).ok();
        let origin: Origin = serde_json::from_slice(&read("origin.json")?).ok()?;
        if origin.source != "manifest" {
            return None;
        }
        let deploy: serde_json::Value = serde_json::from_slice(&read("deploy.json")?).ok()?;
        let inner = |field: &str| serde_json::from_str(deploy.get(field)?.as_str()?).ok();
        let (config, mounts) = (inner("config_json"), inner("extra_mounts_json"));
        Some(Self {
            config: config.unwrap_or_default(),
            mounts: mounts.unwrap_or_default(),
            deploy,
            origin,
        })
    }

    /// The saved paths of the host, by their places in the records.
    fn paths(&mut self) -> Vec<(String, &mut serde_json::Value)> {
        let mut all = Vec::new();
        let mut mounts = vec![("extra", &mut self.mounts)];
        for (key, value) in self.config.as_object_mut().into_iter().flatten() {
            match key.as_str() {
                "mounts" => mounts.push(("mounts", value)),
                "project" => {
                    all.extend(value.get_mut("path").map(|p| ("project".to_string(), p)));
                }
                _ => {}
            }
        }
        for (list, mounts) in mounts {
            for (n, mount) in mounts.as_array_mut().into_iter().flatten().enumerate() {
                let host = mount.get_mut("host_path");
                all.extend(host.map(|p| (format!("{list}/{n}"), p)));
            }
        }
        all
    }

    /// The paths that were saved relative to a folder which is not saved: also those
    /// that [`WholePaths::save`] made whole since.
    fn relative(&mut self) -> RelativePaths {
        let manifest_path = self.origin.manifest_path.clone().unwrap_or_default();
        self.origin.relative.clone().unwrap_or(RelativePaths {
            paths: self.still_relative(),
            manifest_path,
        })
    }

    /// Those of them that are not whole yet, by their places.
    fn still_relative(&mut self) -> BTreeMap<String, String> {
        let paths = self.paths().into_iter().filter_map(|(at, path)| {
            let path = path.as_str()?;
            // (`~name/x` was never a path from the file's folder.)
            let relative = Path::new(path).is_relative() && !path.starts_with('~');
            relative.then(|| (at, path.to_string()))
        });
        paths.collect()
    }
}

/// How a saved path is shown to the user.
fn shown(path: &str) -> &str {
    if path.is_empty() {
        "."
    } else {
        path
    }
}

/// Why the sandbox in `sandbox_dir` can't be started from its records: `nanosb
/// apply` of an earlier version saved paths of its sandbox.yml that are relative
/// to a folder they don't name. Taken from the current one, that could be another
/// folder with the same name. [`whole_paths`] is the way out.
pub fn refuse_relative_paths(sandbox_dir: &Path) -> Result<(), String> {
    let Some(mut applied) = Applied::read(sandbox_dir) else {
        return Ok(());
    };
    let mut paths: Vec<String> = Vec::new();
    for path in applied.still_relative().values() {
        let shown = format!("`{}`", shown(path));
        if !paths.contains(&shown) {
            paths.push(shown);
        }
    }
    if paths.is_empty() {
        return Ok(());
    }
    let name = sandbox_dir.file_name().unwrap_or_default();
    let name = name.to_string_lossy();
    Err(format!(
        "An earlier version saved {} of the sandbox '{name}' without the folder that starts at. Say which one it is, the folder `nanosb apply` was run in: `nanosb restart --from <folder> {}`. That saves the whole paths and starts the sandbox as it is.",
        paths.join(", "),
        nanosb_platform::shell::word_or(&name, "name")
    ))
}

/// The relative paths in a sandbox's records as whole ones ([`whole_paths`]).
pub struct WholePaths {
    applied: Applied,
    relative: RelativePaths,
    /// The `sandbox.yml` they come from, in the folder the user named.
    pub manifest: PathBuf,
    /// Each path as it was saved, and the whole one.
    pub paths: Vec<(String, PathBuf)>,
}

/// The relative paths in the records of the sandbox in `sandbox_dir`
/// ([`refuse_relative_paths`]) from `folder`, as `nanosb apply` saves them now;
/// also when they were made whole from another folder before. `None`: it has none.
/// `Err`: one of them leads to nothing there. Nothing is changed yet.
pub fn whole_paths(sandbox_dir: &Path, folder: &Path) -> Result<Option<WholePaths>, String> {
    let Some(mut applied) = Applied::read(sandbox_dir) else {
        return Ok(None);
    };
    let relative = applied.relative();
    if relative.paths.is_empty() {
        return Ok(None);
    }
    let folder = sandbox::whole_config_file(&folder.join("sandbox.yml"))?;
    let folder = folder.parent().unwrap_or(&folder);
    // The folder of the file, as the file was named from `folder`.
    let named = Path::new(&relative.manifest_path);
    let manifest = sandbox::whole_config_file(&folder.join(named))?;
    let of_file = manifest.parent().unwrap_or(&manifest);
    let named = named.parent().unwrap_or(Path::new(""));
    let before = named.join("");
    let mut paths: Vec<(String, PathBuf)> = Vec::new();
    for (at, value) in applied.paths() {
        let Some(saved) = relative.paths.get(&at) else {
            continue;
        };
        // As text, so it is what an apply of that file saves: `./app` keeps its `./`.
        let new = match saved.strip_prefix(before.to_str().unwrap_or_default()) {
            _ if named.as_os_str() == saved.as_str() => of_file.to_path_buf(),
            Some(rest) => of_file.join(rest),
            None => folder.join(saved),
        };
        if !new.exists() {
            return Err(format!(
                "there is no `{}` in {}, so nothing was changed",
                shown(saved),
                folder.display()
            ));
        }
        *value = serde_json::to_value(&new).map_err(|e| e.to_string())?;
        let both = (shown(saved).to_string(), new);
        if !paths.contains(&both) {
            paths.push(both);
        }
    }
    Ok(Some(WholePaths {
        applied,
        relative,
        manifest,
        paths,
    }))
}

impl WholePaths {
    /// Save them, for the sandbox whose start is `claimed`.
    pub fn save(mut self, claimed: &StartClaim) -> Result<(), String> {
        let origin = &mut self.applied.origin;
        origin.manifest_path = Some(self.manifest.to_string_lossy().into_owned());
        origin.relative = Some(self.relative);
        let config = self.applied.config.to_string();
        let deploy = &mut self.applied.deploy;
        deploy["config_json"] = config.clone().into();
        deploy["extra_mounts_json"] = self.applied.mounts.to_string().into();
        // `deploy.json`, which a start reads, last: until then it can be done again.
        for (file, text) in [
            ("origin.json", self.applied.origin.to_json()),
            ("config.json", config),
            ("deploy.json", self.applied.deploy.to_string()),
        ] {
            let tmp = claimed
                .dir()
                .join(format!("{file}.{}.tmp", std::process::id()));
            std::fs::write(&tmp, text)
                .and_then(|()| std::fs::rename(&tmp, claimed.dir().join(file)))
                .map_err(|e| format!("{file} of the sandbox could not be written: {e}"))?;
        }
        Ok(())
    }
}

/// The config of the sandbox in `sandbox_dir` as it is saved, and as it was before
/// [`WholePaths::save`]: until a start of it wrote a state, that names the latter.
pub(crate) fn config_before_whole(sandbox_dir: &Path) -> Option<(String, String)> {
    let mut applied = Applied::read(sandbox_dir)?;
    let relative = applied.origin.relative.clone()?;
    let whole = applied.config.to_string();
    for (at, path) in applied.paths() {
        if let Some(saved) = relative.paths.get(&at) {
            *path = saved.clone().into();
        }
    }
    Some((whole, applied.config.to_string()))
}

/// Why a stopped sandbox's restart would fail on its saved mounts: the
/// `deploy.json` extra mounts a restart re-uses point at host paths that are
/// gone. A missing project clone (under `.nanosandbox/clones`) gets
/// [`CLONE_REMOVED`]. `Ok` when every path exists, or there is no readable
/// `deploy.json` (nothing to check; the runtime reports its own error). The
/// place of an isolated workspace on Windows is not checked: the sandbox works
/// on its own disk there, and its work must stay reachable. A relative path is
/// refused ([`refuse_relative_paths`]), but for a sandbox that runs: its own
/// supervisor, which restarts it, is in the right folder.
pub fn check_restart_mounts(sandbox_dir: &Path) -> Result<(), String> {
    check_restart_mounts_on(sandbox_dir, cfg!(windows))
}

fn check_restart_mounts_on(sandbox_dir: &Path, windows: bool) -> Result<(), String> {
    use crate::supervisor::client::{Life, SupervisorClient};
    let relative = refuse_relative_paths(sandbox_dir);
    if relative.is_err() && SupervisorClient::at(sandbox_dir.to_path_buf()).life() != Life::Up {
        return relative;
    }
    for (host, in_clones) in missing_mounts(sandbox_dir, windows) {
        if relative.is_err() && host.is_relative() {
            continue;
        }
        // One that is only aside is back in a moment, or refused by the start.
        if in_clones && sandbox::project::moved_aside(&host).is_some() {
            continue;
        }
        return Err(if in_clones {
            CLONE_REMOVED.to_string()
        } else {
            format!(
                "This sandbox's mount {} no longer exists; recreate the sandbox.",
                host.display()
            )
        });
    }
    Ok(())
}

/// Whether the clone that the saved mounts in `sandbox_dir` name is there, and stays
/// there: a removal of it that is under way is waited for. The
/// caller's start can be seen (its claim, its records): from then on nobody removes
/// the clone. One that is being asked about gets its name back when that finds
/// this start: that is waited for, up to `within`. So is the end of a `/discard`, which
/// did not see this start: as long as that goes on, the start is refused.
pub(super) fn clone_is_there(
    sandbox_dir: &Path,
    within: std::time::Duration,
) -> Result<(), String> {
    let until = std::time::Instant::now() + within;
    loop {
        let waits = std::time::Instant::now() < until;
        let stays = |host: &Path| {
            host.exists()
                && !(waits && sandbox::project::removal_under_way(host))
                && !sandbox::project::reset_under_way(host)
        };
        let missing = missing_mounts_but(sandbox_dir, cfg!(windows), &stays);
        let Some((host, _)) = missing.into_iter().find(|(_, in_clones)| *in_clones) else {
            return Ok(());
        };
        match sandbox::project::moved_aside(&host) {
            Some(_) if std::time::Instant::now() < until => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Some((clone, _)) => sandbox::project::restore_clone(&clone)
                .map_err(|why| format!("This sandbox's project clone is not there: {why}"))?,
            None if !waits && sandbox::project::reset_under_way(&host) => {
                return Err(
                    "This sandbox's project clone is just being reset (/discard). Try again in a moment."
                        .to_string(),
                )
            }
            // It may have got its name back since the first look.
            None if host.exists() => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            None => return Err(CLONE_REMOVED.to_string()),
        }
    }
}

/// Whether the sandbox in `sandbox_dir` can't be started any more once `clone` is
/// gone. (One that works on its own disk can.)
pub fn needs_clone(sandbox_dir: &Path, clone: &Path) -> bool {
    needs_clone_on(sandbox_dir, clone, cfg!(windows))
}

fn needs_clone_on(sandbox_dir: &Path, clone: &Path, windows: bool) -> bool {
    let without = |host: &Path| host.exists() && !host.starts_with(clone);
    let missing = missing_mounts_but(sandbox_dir, windows, &without);
    missing.iter().any(|(host, _)| host.starts_with(clone))
}

/// The host paths of the saved mounts in `sandbox_dir` that are not there, and
/// whether each is a project clone's.
fn missing_mounts(sandbox_dir: &Path, windows: bool) -> Vec<(PathBuf, bool)> {
    missing_mounts_but(sandbox_dir, windows, &|host| host.exists())
}

fn missing_mounts_but(
    sandbox_dir: &Path,
    windows: bool,
    there: &dyn Fn(&Path) -> bool,
) -> Vec<(PathBuf, bool)> {
    let Ok(raw) = std::fs::read_to_string(sandbox_dir.join("deploy.json")) else {
        return Vec::new();
    };
    let deploy: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
    let inner = |field: &str| -> serde_json::Value {
        let text = deploy.get(field).and_then(|v| v.as_str());
        text.and_then(|t| serde_json::from_str(t).ok())
            .unwrap_or_default()
    };
    // The project of `nanosb -r` is one of the config's own mounts. (Of those only a
    // clone is looked for: Docker's disk is made by the start.)
    let extra = inner("extra_mounts_json");
    let config = inner("config_json");
    let saved =
        |mounts: &serde_json::Value, target: &str, all: bool| -> Vec<(String, String, bool)> {
            let list = mounts.as_array().cloned().unwrap_or_default();
            let text = |m: &serde_json::Value, k: &str| m[k].as_str().map(str::to_string);
            let mounts = list.iter();
            mounts
                .filter_map(|m| Some((text(m, "host_path")?, text(m, target)?, all)))
                .collect()
        };
    let mounts = [
        saved(&extra, "target", true),
        saved(&config["mounts"], "container_path", false),
    ]
    .concat();
    let own_disk = crate::deploy::workspace_on_its_disk(sandbox_dir, windows)
        .ok()
        .flatten();
    let mut missing = Vec::new();
    for (host, target, all) in &mounts {
        let host = Path::new(host);
        let unused = own_disk
            .as_ref()
            .is_some_and(|p| p.mount_point.trim_end_matches('/') == target.trim_end_matches('/'));
        if unused || there(host) {
            continue;
        }
        let in_clones = sandbox::project::clones_roots()
            .iter()
            .any(|r| host.starts_with(r))
            || host
                .components()
                .collect::<Vec<_>>()
                .windows(2)
                .any(|w| w[0].as_os_str() == ".nanosandbox" && w[1].as_os_str() == "clones");
        if *all || in_clones {
            missing.push((host.to_path_buf(), in_clones));
        }
    }
    missing
}

/// [`check_restart_mounts`]'s answer for a removed project clone.
pub const CLONE_REMOVED: &str = "This sandbox's project clone was removed; recreate the sandbox.";

/// Extract `(memory_mb, cpus)` from a serialized sandbox config JSON.
fn sandbox_resources(config_json: &str) -> (u64, u32) {
    let v: serde_json::Value = serde_json::from_str(config_json).unwrap_or_default();
    let memory_mb = v.get("memory_mb").and_then(|x| x.as_u64()).unwrap_or(0);
    let cpus = v.get("cpus").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
    (memory_mb, cpus)
}

/// The exec-PTY wiring of an interactive agent: the host exec socket, and the
/// program + args the panel runs over the PTY.
pub type ExecPty = (PathBuf, String, Vec<String>);

/// A ready-to-spawn agent sandbox: the supervisor payload plus, for an
/// interactive agent, how to launch it over the exec PTY.
#[derive(Debug, Clone)]
pub struct AgentSpawn {
    pub spawn: SupervisorSpawn,
    pub exec_pty: Option<ExecPty>,
}

/// Build the supervisor payload for a planned agent sandbox.
///
/// Interactive mode: the real TTY comes from the in-guest exec agent's PTY, not
/// the VM console (krun_add_console_port_tty is unusable here). Stage the agent,
/// bridge a host vsock socket, and make it PID 1 so the caller can run the
/// agent through `ExecClient` with a PTY. Env is split off into the boot env so
/// secrets never hit disk or the supervisor command line.
pub fn prepare_agent_spawn(
    config: &sandbox::AgentSandboxConfig,
    name: &str,
    starting: &StartClaim,
    plan: &sandbox::deploy::DeployPlan,
    mut rc: runtime_config::SandboxConfig,
) -> anyhow::Result<AgentSpawn> {
    let sandbox_dir = starting.dir();
    let mut interactive_exec: Option<(String, Vec<String>)> = None;
    let mut exec_agent_mount: Option<runtime_config::ExtraMount> = None;
    if config.interactive {
        // The program launched over the PTY. An explicit `sandbox.command`
        // (e.g. a shell for tests) overrides the agent command.
        let (program, args) = match &config.sandbox.command {
            Some(c) => (c.clone(), config.sandbox.command_args.clone()),
            None => (
                plan.agent_command.binary.clone(),
                plan.agent_command.args.clone(),
            ),
        };
        let agent_dir = sandbox_dir.join("agent");
        let guest_path = stage_exec_agent(&agent_dir)
            .map_err(|e| anyhow::anyhow!("Interactive mode needs the exec agent: {}", e))?;
        let exec_sock = sandbox_dir.join("exec.sock");
        let _ = std::fs::remove_file(&exec_sock);
        wire_interactive_exec(&mut rc, guest_path, &exec_sock);
        exec_agent_mount = Some(runtime_config::ExtraMount {
            tag: "agent".to_string(),
            host_path: agent_dir.to_string_lossy().to_string(),
            target: "/agent".to_string(),
            readonly: false,
            give: false,
        });
        interactive_exec = Some((program, args));
    }

    // Docker: same wiring as the spec path. Provisions the `/var/lib/docker`
    // data disk and, when the exec agent is not already PID 1 (interactive),
    // stages it resident so it can bootstrap dockerd.
    if let Some(mount) = wire_docker(&mut rc, starting)
        .map_err(|e| anyhow::anyhow!("Failed to set up Docker: {}", e))?
    {
        exec_agent_mount = Some(mount);
    }

    // A single file mounted into the project's clone needs an empty file there
    // to cover; the clone's automatic commit must not pick it up.
    let files: Vec<&str> = rc
        .mounts
        .iter()
        .filter(|m| m.file || m.host_path.is_file())
        .map(|m| m.container_path.as_str())
        .collect();
    let clones = sandbox::project::clones_roots();
    for m in &plan.mounts {
        if clones.iter().any(|c| m.host_path.starts_with(c)) {
            sandbox::project::exclude_file_mounts(&m.host_path, &m.guest_path, &files);
        }
    }

    let own_env = crate::boot_env::own_env(config, &rc.env);
    let config_json = serde_json::to_string(&rc)
        .map_err(|e| anyhow::anyhow!("Failed to serialize config: {}", e))?;
    let (config_json, boot_env_json) = extract_boot_env(&config_json)
        .map_err(|e| anyhow::anyhow!("Failed to prepare boot env: {}", e))?;
    let mut extra_mounts = super::extra_mounts_from_plan(plan);
    if let Some(mount) = exec_agent_mount {
        // Mount the exec agent FIRST: the guest init aborts the whole extra-mount
        // loop on the first failure, and agent-state mounts (e.g.
        // /home/developer/.claude) fail on images that lack that home dir. The
        // agent mount target (/agent) always resolves, so it must not be skipped.
        extra_mounts.insert(0, mount);
    }
    let extra_mounts_json = serde_json::to_string(&extra_mounts)
        .map_err(|e| anyhow::anyhow!("Failed to serialize mounts: {}", e))?;

    Ok(AgentSpawn {
        spawn: SupervisorSpawn {
            name: name.to_string(),
            sandbox_dir: sandbox_dir.to_path_buf(),
            config_json,
            extra_mounts_json,
            origin_json: {
                let mut origin = Origin::given(&boot_env_json);
                origin.own_env.extend(own_env);
                origin.to_json()
            },
            boot_env_json,
            timeout_secs: rc.timeout_secs,
        },
        exec_pty: interactive_exec
            .map(|(program, args)| (sandbox_dir.join("exec.sock"), program, args)),
    })
}

/// Wire the runtime config for interactive mode: bridge the exec vsock socket
/// and launch the exec agent. With Docker the agent runs resident (root, started
/// by init before the drop to the sandbox user) with an idle workload; otherwise
/// it is PID 1 serving on the vsock port.
pub fn wire_interactive_exec(
    rc: &mut runtime_config::SandboxConfig,
    guest_path: String,
    exec_sock: &Path,
) {
    rc.vsock_socket = Some(exec_sock.to_string_lossy().to_string());
    rc.vsock_port = Some(EXEC_VSOCK_PORT);
    if rc.docker.as_ref().is_some_and(|d| d.enabled) {
        rc.exec_agent = Some(guest_path.clone());
        rc.command = Some(guest_path);
        rc.command_args = vec![EXEC_AGENT_IDLE_ARG.to_string()];
    } else {
        rc.command = Some(guest_path);
        rc.command_args = vec![EXEC_VSOCK_PORT.to_string()];
    }
}

#[cfg(test)]
mod admission_tests {
    use super::*;

    fn spawn_in(dir: &Path) -> SupervisorSpawn {
        SupervisorSpawn {
            name: "nanosb-test-admit".into(),
            sandbox_dir: dir.to_path_buf(),
            config_json: r#"{"memory_mb":512,"cpus":1}"#.into(),
            extra_mounts_json: "[]".into(),
            boot_env_json: "{}".into(),
            origin_json: "{}".into(),
            timeout_secs: 30,
        }
    }

    /// An admission rejection writes nothing: no config-only dir that
    /// reconcile or `nanosb gc` would have to reason about.
    #[test]
    fn admission_rejection_leaves_nothing_behind() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sandboxes/nanosb-test-admit");
        let err =
            admit_then_write(&spawn_in(&dir), || anyhow::bail!("VM cap reached")).unwrap_err();
        assert!(err.to_string().contains("VM cap"), "{err}");
        assert!(!dir.exists(), "nothing written on rejection");
    }

    #[test]
    fn a_state_that_cannot_be_read_is_not_no_state() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(last_run(tmp.path()).unwrap(), None);
        let state = tmp.path().join("state.json");
        // Read, but no text: nobody's, as other garbage.
        for garbage in [&b"\xff\xfe{"[..], b"{"] {
            std::fs::write(&state, garbage).unwrap();
            assert_eq!(last_run(tmp.path()).unwrap(), None);
        }
        std::fs::remove_file(&state).unwrap();
        std::fs::create_dir(&state).unwrap();
        let why = last_run(tmp.path()).unwrap_err().to_string();
        assert!(why.contains("could not be read"), "{why}");
        // Readable again within the second.
        let t = std::thread::spawn({
            let state = state.clone();
            move || {
                std::thread::sleep(std::time::Duration::from_millis(200));
                std::fs::remove_dir(&state).unwrap();
                let tmp = state.with_extension("tmp");
                let text = r#"{"sandbox_name":"s","state":"stopped","pid":null,"exit_code":0,"started_at":"old","config_hash":"h"}"#;
                std::fs::write(&tmp, text).unwrap();
                std::fs::rename(&tmp, &state).unwrap();
            }
        });
        let read = last_run(tmp.path()).unwrap();
        t.join().unwrap();
        // `None`: read between the two.
        assert!(read.is_none() || read.as_deref() == Some("old"));
        assert_eq!(last_run(tmp.path()).unwrap().as_deref(), Some("old"));
    }

    /// A sandbox that runs is restarted by its own supervisor, which knows the
    /// folder. One that a client gave a relative path is that client's affair.
    #[test]
    fn a_relative_path_is_refused_when_nobody_knows_its_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sb");
        std::fs::create_dir_all(&dir).unwrap();
        let config = |path: &str| {
            let config = serde_json::json!({"mounts": [], "project": {"path": path}});
            let deploy = serde_json::json!({
                "config_json": config.to_string(), "extra_mounts_json": "[]",
            });
            std::fs::write(dir.join("deploy.json"), deploy.to_string()).unwrap();
        };
        let origin = |origin: Origin| {
            std::fs::write(dir.join("origin.json"), origin.to_json()).unwrap();
        };
        origin(Origin::manifest(Some("sandbox.yml".into()), Vec::new()));
        config(tmp.path().to_str().unwrap());
        assert_eq!(check_restart_mounts(&dir), Ok(()));
        for (path, said) in [("./app", "`./app`"), ("", "`.`")] {
            config(path);
            let why = check_restart_mounts(&dir).unwrap_err();
            assert!(
                why.contains(said) && why.contains("nanosb restart --from <folder> sb"),
                "{why}"
            );
        }
        origin(Origin::cli(Vec::new(), Vec::new()));
        assert_eq!(check_restart_mounts(&dir), Ok(()));
        origin(Origin::manifest(Some("sandbox.yml".into()), Vec::new()));
        let state = r#"{"sandbox_name":"sb","state":"running","pid":null,"exit_code":null,"started_at":"t","config_hash":"h"}"#;
        std::fs::write(dir.join("state.json"), state).unwrap();
        let _sock = crate::test_endpoint::serve(&dir.join("control.sock"));
        assert_eq!(check_restart_mounts(&dir), Ok(()));
        refuse_relative_paths(&dir).unwrap_err();
        // Its name is one word of the command to copy.
        let odd = tmp.path().join("my box");
        std::fs::create_dir(&odd).unwrap();
        for file in ["origin.json", "deploy.json"] {
            std::fs::copy(dir.join(file), odd.join(file)).unwrap();
        }
        let why = refuse_relative_paths(&odd).unwrap_err();
        let command = match cfg!(windows) {
            true => r#"`nanosb restart --from <folder> "my box"`"#,
            false => "`nanosb restart --from <folder> 'my box'`",
        };
        assert!(why.contains(command), "{why}");
    }

    #[test]
    fn a_restart_with_a_removed_clone_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sandboxes/sb");
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(check_restart_mounts(&dir), Ok(()), "no deploy.json");
        let clone = tmp.path().join(".nanosandbox/clones/abcd/1234");
        std::fs::create_dir_all(&clone).unwrap();
        let write = |host: &Path| {
            let mounts = serde_json::json!([{
                "tag": "ws", "host_path": host.display().to_string(),
                "target": "/home/developer", "readonly": false
            }]);
            let deploy =
                serde_json::json!({"config_json": "{}", "extra_mounts_json": mounts.to_string()});
            std::fs::write(dir.join("deploy.json"), deploy.to_string()).unwrap();
        };
        write(&clone);
        assert_eq!(check_restart_mounts(&dir), Ok(()));
        std::fs::remove_dir_all(&clone).unwrap();
        assert_eq!(check_restart_mounts(&dir), Err(CLONE_REMOVED.to_string()));
        write(&tmp.path().join("gone"));
        assert!(check_restart_mounts(&dir)
            .unwrap_err()
            .contains("no longer exists"));

        // The project of `nanosb -r` is one of the config's own mounts. Of those
        // nothing else is looked for: Docker's disk is made by the start.
        let config = serde_json::json!({"mounts": [
            {"host_path": dir.join("docker-data.img"), "container_path": "/var/lib/docker"},
            {"host_path": clone, "container_path": "/home/developer"},
        ]});
        let deploy = serde_json::json!({
            "config_json": config.to_string(), "extra_mounts_json": "[]",
        });
        std::fs::write(dir.join("deploy.json"), deploy.to_string()).unwrap();
        let removed = Err(CLONE_REMOVED.to_string());
        assert_eq!(check_restart_mounts(&dir), removed);
        assert_eq!(clone_is_there(&dir, std::time::Duration::ZERO), removed);
        assert!(needs_clone(&dir, &clone) && !needs_clone(&dir, &clone.with_file_name("5")));
        std::fs::create_dir_all(&clone).unwrap();
        assert_eq!(check_restart_mounts(&dir), Ok(()));
    }

    /// A removal that has asked who works in a clone may move it aside later: a start
    /// looks once that is over.
    #[test]
    fn a_start_waits_for_a_removal_of_its_clone() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sb");
        std::fs::create_dir_all(&dir).unwrap();
        let clone = tmp.path().join(".nanosandbox/clones/abcd/1234");
        std::fs::create_dir_all(&clone).unwrap();
        let mounts = serde_json::json!([{"tag": "p", "host_path": clone, "target": "/p"}]);
        let deploy = serde_json::json!({"extra_mounts_json": mounts.to_string()});
        std::fs::write(dir.join("deploy.json"), deploy.to_string()).unwrap();
        let long = std::time::Duration::from_secs(600);
        for stays in [true, false] {
            let marker = clone.with_file_name(".removing-1234");
            let lock = nanosb_platform::sys::try_lock_exclusive(&marker)
                .unwrap()
                .unwrap();
            let ended = std::sync::atomic::AtomicBool::new(false);
            std::thread::scope(|s| {
                let start = s.spawn(|| {
                    let there = clone_is_there(&dir, long);
                    assert!(ended.load(std::sync::atomic::Ordering::SeqCst));
                    there
                });
                std::thread::sleep(std::time::Duration::from_millis(100));
                ended.store(true, std::sync::atomic::Ordering::SeqCst);
                if !stays {
                    std::fs::remove_dir(&clone).unwrap();
                }
                // As a removal ends: a process that another test forks has a copy of
                // the lock for a moment.
                std::fs::remove_file(&marker).unwrap();
                drop(lock);
                let there = start.join().unwrap();
                assert_eq!(there.is_ok(), stays, "{there:?}");
            });
        }
    }

    /// One that a `/discard` did not see waits for the end of the reset, and does not
    /// start in the middle of one that takes too long.
    #[test]
    fn a_start_waits_for_a_reset_of_its_clone() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sb");
        std::fs::create_dir_all(&dir).unwrap();
        let clone = tmp.path().join(".nanosandbox/clones/abcd/1234");
        std::fs::create_dir_all(&clone).unwrap();
        let mounts = serde_json::json!([{"tag": "p", "host_path": clone, "target": "/p"}]);
        let deploy = serde_json::json!({"extra_mounts_json": mounts.to_string()});
        std::fs::write(dir.join("deploy.json"), deploy.to_string()).unwrap();

        let reset = sandbox::project::Resetting::of(&clone).unwrap();
        let why = clone_is_there(&dir, std::time::Duration::ZERO).unwrap_err();
        assert!(why.contains("being reset"), "{why}");
        let ended = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            let start = s.spawn(|| {
                let there = clone_is_there(&dir, std::time::Duration::from_secs(600));
                assert!(ended.load(std::sync::atomic::Ordering::SeqCst));
                there
            });
            std::thread::sleep(std::time::Duration::from_millis(100));
            ended.store(true, std::sync::atomic::Ordering::SeqCst);
            drop(reset);
            assert_eq!(start.join().unwrap(), Ok(()));
        });
    }

    /// A sandbox the app made on Windows before its clone was the workspace
    /// there works on its own disk: the clone its record names is not used, and
    /// a start does not need it. Any other mount still has to be there.
    #[test]
    fn a_restart_needs_no_clone_the_sandbox_does_not_use() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sandboxes/sb");
        std::fs::create_dir_all(&dir).unwrap();
        let clone = tmp.path().join(".nanosandbox/clones/abcd/1234");
        let write = |mode: &str, other: &Path| {
            let config = serde_json::json!({
                "project": {"path": tmp.path(), "mount_point": "/home/developer/app"},
                "workspace_mode": mode,
            })
            .to_string();
            let mount = |host: &Path, target: &str| {
                serde_json::json!({
                    "tag": "t", "host_path": host, "target": target, "readonly": false
                })
            };
            let mounts = serde_json::json!([
                mount(&clone, "/home/developer/app/"),
                mount(other, "/home/developer/.claude"),
            ]);
            let deploy = serde_json::json!({
                "config_json": config, "extra_mounts_json": mounts.to_string()
            });
            std::fs::write(dir.join("config.json"), config).unwrap();
            std::fs::write(dir.join("deploy.json"), deploy.to_string()).unwrap();
        };
        let removed = Err(CLONE_REMOVED.to_string());
        write("isolated", tmp.path());
        assert_eq!(check_restart_mounts_on(&dir, true), Ok(()));
        assert_eq!(check_restart_mounts_on(&dir, false), removed);
        assert!(!needs_clone_on(&dir, &clone, true));
        assert!(needs_clone_on(&dir, &clone, false));
        write("isolated", &tmp.path().join("gone"));
        let why = check_restart_mounts_on(&dir, true).unwrap_err();
        assert!(why.contains("no longer exists"), "{why}");
        write("shared", tmp.path());
        assert_eq!(check_restart_mounts_on(&dir, true), removed);
    }

    /// A start whose clone is being asked about for the last time waits for the
    /// answer: the clone is back, as the start is seen, or it is gone.
    #[test]
    fn a_start_waits_for_a_clone_that_is_asked_about() {
        use std::time::Duration;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sandboxes/sb");
        std::fs::create_dir_all(&dir).unwrap();
        let clones = tmp.path().join(".nanosandbox/clones/abcd");
        let (clone, aside) = (clones.join("1234"), clones.join(".aside-1234-1"));
        let mounts = serde_json::json!([{
            "tag": "t", "host_path": clone, "target": "/app", "readonly": false
        }]);
        let deploy = serde_json::json!({ "extra_mounts_json": mounts.to_string() });
        std::fs::write(dir.join("deploy.json"), deploy.to_string()).unwrap();
        let long = Duration::from_secs(60);
        let removed = Err(CLONE_REMOVED.to_string());

        std::fs::create_dir_all(&aside).unwrap();
        assert_eq!(check_restart_mounts(&dir), Ok(()));
        for (to, is) in [(&clone, Ok(())), (&clones.join(".removed-1234-1"), removed)] {
            let answer = std::thread::scope(|s| {
                s.spawn(|| {
                    std::thread::sleep(Duration::from_millis(300));
                    std::fs::rename(&aside, to).unwrap();
                });
                clone_is_there(&dir, long)
            });
            assert_eq!(answer, is);
            std::fs::rename(to, &aside).unwrap();
        }
        // Left there by a removal that was cut short.
        assert_eq!(clone_is_there(&dir, Duration::ZERO), Ok(()));
        assert!(clone.exists() && !aside.exists());
    }

    #[test]
    fn admitted_spawn_writes_its_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sandboxes/nanosb-test-admit");
        admit_then_write(&spawn_in(&dir), || Ok(())).unwrap();
        for f in [
            "config.json",
            "deploy.json",
            "origin.json",
            "logs/supervisor.log",
        ] {
            assert!(dir.join(f).exists(), "{f}");
        }
    }
}
