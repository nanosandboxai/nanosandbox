//! Supervisor spawning with an explicit supervisor executable, plus the
//! agent-specific spawn payload (interactive exec agent, boot env, mounts).

use std::path::{Path, PathBuf};

use crate::deploy::{
    extract_boot_env, stage_exec_agent, wire_docker, Origin, Spawned, SupervisorSpawn,
    EXEC_AGENT_IDLE_ARG, EXEC_VSOCK_PORT,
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

/// Why the sandbox in `sandbox_dir` can't be restarted now, asked before anything of
/// it is stopped: [`check_restart_mounts`]; and of one that runs, whether its own
/// supervisor, which does it, can start the VM again.
pub fn check_restart(sandbox_dir: &Path) -> Result<(), String> {
    check_restart_mounts(sandbox_dir)?;
    let client = crate::supervisor::client::SupervisorClient::at(sandbox_dir.to_path_buf());
    if client.life() != crate::supervisor::client::Life::Up {
        return Ok(());
    }
    let name = sandbox_dir
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let how = format!("Nothing was stopped. {}", start_anew(sandbox_dir));
    if let Some(source) = crate::forks::runs_as(sandbox_dir) {
        return Err(format!(
            "'{name}' was forked and started by an older nanosb, with the exec channel of '{source}', and would get that again. {how}"
        ));
    }
    let supervisor = client.read_state().and_then(|s| s.supervisor_pid);
    let gone = |pid| program_is_gone(&Path::new("/proc").join(format!("{pid}")));
    if cfg!(target_os = "linux") && supervisor.is_some_and(gone) {
        return Err(format!(
            "'{name}' can't be restarted in place: the nanosb that runs it was replaced since, and it does not find its program any more. {how}"
        ));
    }
    Ok(())
}

/// How the sandbox in `sandbox_dir`, which runs, is started with this version, with
/// all of its variables.
fn start_anew(sandbox_dir: &Path) -> String {
    use crate::boot_env::{find, origin, process_env, Host};
    let name = sandbox_dir
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let found = find(sandbox_dir, None, Host::of_other(&process_env));
    let restart = found.restart_command(&name, &origin(sandbox_dir));
    if found.lacks().is_none() && !found.unnamed {
        return format!(
            "`nanosb stop {name}`, then `{restart}` starts it with this version and its variables."
        );
    }
    let shown = shows_env(sandbox_dir, &name)
        .map(|command| format!(" (`{command}` shows them)"))
        .unwrap_or_default();
    // Which it had is not on record either.
    let (restart, each) = match found.unnamed {
        true => (
            format!("nanosb restart -e NAME=VALUE {name}"),
            " (`-e` for each variable, or none if it had none)",
        ),
        false => (restart, ""),
    };
    format!(
        "Values of variables that were given when it was made are not saved, and end with the run: note them first{shown}. Then `nanosb stop {name}`, and `{restart}`{each} starts it with this version."
    )
}

/// What shows the user the variables of the sandbox in `sandbox_dir`, which runs: its
/// guest, or on Linux what its supervisor was started with.
fn shows_env(sandbox_dir: &Path, name: &str) -> Option<String> {
    let config = std::fs::read(sandbox_dir.join("config.json")).unwrap_or_default();
    let config: serde_json::Value = serde_json::from_slice(&config).unwrap_or_default();
    if !config["vsock_socket"].is_null() {
        return Some(format!("nanosb exec {name} -- env"));
    }
    let client = crate::supervisor::client::SupervisorClient::at(sandbox_dir.to_path_buf());
    let environ = format!("/proc/{}/environ", client.read_state()?.supervisor_pid?);
    let env = std::fs::read(&environ).ok()?;
    env.split(|b| *b == 0)
        .any(|v| v.starts_with(b"NANOSB_BOOT_ENV="))
        .then(|| format!("tr '\\0' '\\n' < {environ} | grep ^NANOSB_BOOT_ENV="))
}

/// What the sandbox in `sandbox_dir` goes without after a restart in place, as an
/// older nanosb runs it: reasons for [`older_run_note`].
pub fn older_run_lacks(sandbox_dir: &Path) -> Vec<&'static str> {
    let client = crate::supervisor::client::SupervisorClient::at(sandbox_dir.to_path_buf());
    // (v0.3.0 did not record when its supervisor was created.)
    let old = client
        .read_state()
        .is_some_and(|s| s.supervisor_created.is_none());
    let config = std::fs::read(sandbox_dir.join("config.json")).unwrap_or_default();
    let config: serde_json::Value = serde_json::from_slice(&config).unwrap_or_default();
    let mounts = config["mounts"].as_array().is_some_and(|m| !m.is_empty());
    let mut lacks = Vec::new();
    if cfg!(unix) && old && mounts && config["vsock_socket"].is_null() {
        lacks.push("its `mounts:` are not in it");
    }
    lacks
}

/// What the user has to know after a restart in place of the sandbox in
/// `sandbox_dir` that an older nanosb runs, for all `reasons` together; `None`
/// without any.
pub fn older_run_note(sandbox_dir: &Path, reasons: &[&str]) -> Option<String> {
    let name = sandbox_dir
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    (!reasons.is_empty()).then(|| {
        format!(
            "'{name}' still runs with the older nanosb that started it: {}. {}",
            reasons.join("; "),
            start_anew(sandbox_dir)
        )
    })
}

/// Whether the program with which the supervisor of the `/proc` folder `proc` starts
/// a VM is not where it was: `NANOSB_BINARY_PATH`, else its own. Linux says
/// `<path> (deleted)` for one that was replaced, and that is what it would start.
fn program_is_gone(proc: &Path) -> bool {
    let env = std::fs::read(proc.join("environ")).unwrap_or_default();
    let given = env
        .split(|b| *b == 0)
        .find_map(|v| v.strip_prefix(b"NANOSB_BINARY_PATH="))
        .map(|path| PathBuf::from(String::from_utf8_lossy(path).into_owned()));
    match given {
        Some(path) => !path.exists(),
        None => std::fs::read_link(proc.join("exe")).is_ok_and(|exe| !exe.exists()),
    }
}

/// Why a stopped sandbox's restart would fail on its saved mounts: the
/// `deploy.json` extra mounts a restart re-uses point at host paths that are
/// gone. A missing project clone (under `.nanosandbox/clones`) gets
/// [`CLONE_REMOVED`]. `Ok` when every path exists, or there is no readable
/// `deploy.json` (nothing to check; the runtime reports its own error). The
/// place of an isolated workspace on Windows is not checked: the sandbox works
/// on its own disk there, and its work must stay reachable.
pub fn check_restart_mounts(sandbox_dir: &Path) -> Result<(), String> {
    check_restart_mounts_on(sandbox_dir, cfg!(windows))
}

fn check_restart_mounts_on(sandbox_dir: &Path, windows: bool) -> Result<(), String> {
    not_in_other_home(sandbox_dir)?;
    for (host, in_clones) in missing_mounts(sandbox_dir, windows) {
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

/// `Err` when the sandbox in `sandbox_dir` works in a project clone of the home that
/// is only read: a session that v0.3.0 resumed with a `NANOSB_HOME`.
fn not_in_other_home(sandbox_dir: &Path) -> Result<(), String> {
    if sandbox::project::other_home().is_none() {
        return Ok(());
    }
    let theirs = |(host, _): (PathBuf, bool)| sandbox::project::in_other_home(&host).map(|_| host);
    let mut mounts = missing_mounts_but(sandbox_dir, false, &|_| false).into_iter();
    match mounts.find_map(theirs) {
        None => Ok(()),
        Some(clone) => Err(format!(
            "This sandbox's project clone {} is in another nanosandbox home, which this NANOSB_HOME only reads. `nanosb -r`, run in the project's folder, goes on in a copy of it.",
            clone.display()
        )),
    }
}

/// Whether the clone that the saved mounts in `sandbox_dir` name is there. The
/// caller's start can be seen (its claim, its records): from then on nobody removes
/// the clone. One that is being asked about gets its name back when that finds
/// this start: that is waited for, up to `within`.
fn clone_is_there(sandbox_dir: &Path, within: std::time::Duration) -> Result<(), String> {
    not_in_other_home(sandbox_dir)?;
    let until = std::time::Instant::now() + within;
    loop {
        let missing = missing_mounts(sandbox_dir, cfg!(windows));
        let Some((host, _)) = missing.into_iter().find(|(_, in_clones)| *in_clones) else {
            return Ok(());
        };
        match sandbox::project::moved_aside(&host) {
            Some(_) if std::time::Instant::now() < until => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Some((clone, _)) => sandbox::project::restore_clone(&clone)
                .map_err(|why| format!("This sandbox's project clone is not there: {why}"))?,
            // It may have got its name back since the first look.
            None if host.exists() => {}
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
    let Some(mounts) = serde_json::from_str::<serde_json::Value>(&raw)
        .ok()
        .and_then(|v| v.get("extra_mounts_json")?.as_str().map(str::to_string))
        .and_then(|m| serde_json::from_str::<Vec<runtime_config::ExtraMount>>(&m).ok())
    else {
        return Vec::new();
    };
    let own_disk = crate::deploy::workspace_on_its_disk(sandbox_dir, windows)
        .ok()
        .flatten();
    let mut missing = Vec::new();
    for m in mounts {
        let host = Path::new(&m.host_path);
        let unused = own_disk
            .as_ref()
            .is_some_and(|p| p.mount_point.trim_end_matches('/') == m.target.trim_end_matches('/'));
        // Each start puts its guest agent there ([`crate::deploy::refresh_exec_agent`]):
        // a fork and a restored sandbox have none before their first.
        if unused || m.tag == "agent" || there(host) {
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
        missing.push((host.to_path_buf(), in_clones));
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

    /// Linux says so of a program that an installer replaced.
    #[cfg(unix)]
    #[test]
    fn a_supervisor_whose_program_was_replaced_is_known() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let (nanosb, proc) = (tmp.path().join("nanosb"), tmp.path().join("proc"));
        std::fs::write(&nanosb, "").unwrap();
        std::fs::create_dir(&proc).unwrap();
        assert!(!program_is_gone(&proc), "nothing is known of it");
        symlink(&nanosb, proc.join("exe")).unwrap();
        assert!(!program_is_gone(&proc));
        let _ = std::fs::remove_file(proc.join("exe"));
        let deleted = format!("{} (deleted)", nanosb.display());
        symlink(deleted, proc.join("exe")).unwrap();
        assert!(program_is_gone(&proc));
        // It starts another one.
        let env = |of: &Path| format!("A=1\0NANOSB_BINARY_PATH={}\0B=2\0", of.display());
        std::fs::write(proc.join("environ"), env(&nanosb)).unwrap();
        assert!(!program_is_gone(&proc));
        std::fs::write(proc.join("environ"), env(&tmp.path().join("no"))).unwrap();
        assert!(program_is_gone(&proc));
    }

    #[cfg(unix)]
    #[test]
    fn what_an_older_run_lacks_is_said_with_the_way_out() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("web");
        std::fs::create_dir(&dir).unwrap();
        let config = |channel: Option<&str>| {
            let config = serde_json::json!({ "mounts": [{}], "vsock_socket": channel });
            std::fs::write(dir.join("config.json"), config.to_string()).unwrap();
        };
        config(None);
        assert!(older_run_lacks(&dir).is_empty(), "it never ran");
        let state = r#"{"sandbox_name":"web","state":"running","pid":1,"exit_code":null,"started_at":"t","config_hash":"h"}"#;
        std::fs::write(dir.join("state.json"), state).unwrap();
        let origin =
            r#"{"source":"cli","env_keys":["NANOSB_T_WORD"],"env_files":[],"manifest_path":null}"#;
        std::fs::write(dir.join("origin.json"), origin).unwrap();
        config(Some("/s"));
        assert!(older_run_lacks(&dir).is_empty(), "v0.3.0 mounted them then");
        config(None);
        let lacks = older_run_lacks(&dir);
        let note = older_run_note(&dir, &[&lacks[..], &["another reason"]].concat()).unwrap();
        for part in [
            "`mounts:` are not in it; another reason.",
            "are not saved",
            "`nanosb stop web`",
            "`nanosb restart -e NANOSB_T_WORD=VALUE web`",
        ] {
            assert!(note.contains(part), "{part}: {note}");
        }
        assert_eq!(older_run_note(&dir, &[]), None);

        // An SDK of v0.3.0 recorded no names.
        let made = |origin: &str| {
            std::fs::write(dir.join("origin.json"), origin).unwrap();
            older_run_note(&dir, &["a reason"]).unwrap()
        };
        config(Some("/s"));
        let note = made(r#"{"source":"cli","env_keys":[],"env_files":[],"manifest_path":null}"#);
        for part in [
            "`nanosb exec web -- env` shows them",
            "`nanosb restart -e NAME=VALUE web`",
        ] {
            assert!(note.contains(part), "{part}: {note}");
        }
        // It had none: there is nothing to note.
        let note = made(
            r#"{"source":"cli","env_keys":[],"env_files":[],"manifest_path":null,"names_env":true}"#,
        );
        assert!(!note.contains("are not saved"), "{note}");
        assert!(note.contains("`nanosb restart web`"), "{note}");
    }

    /// A fork of v0.3.0 has no `agent` folder until it is started.
    #[test]
    fn a_restart_does_not_ask_for_the_guest_agent_that_it_brings() {
        let tmp = tempfile::tempdir().unwrap();
        let share = |tag: &str| {
            let mounts = serde_json::json!([{ "tag": tag, "host_path": tmp.path().join("agent"), "target": "/agent" }]);
            let deploy = serde_json::json!({ "extra_mounts_json": mounts.to_string() });
            std::fs::write(tmp.path().join("deploy.json"), deploy.to_string()).unwrap();
            check_restart_mounts(tmp.path())
        };
        assert_eq!(share("agent"), Ok(()));
        assert!(share("nanosb-0").unwrap_err().contains("no longer exists"));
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
