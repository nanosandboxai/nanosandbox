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
    nanosb_platform::sys::create_private_dir(&sp.sandbox_dir)?;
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
    let Some(pid) = supervisor.filter(|_| cfg!(target_os = "linux")) else {
        return Ok(());
    };
    match program_is_gone(&Path::new("/proc").join(pid.to_string())) {
        Ok(false) => Ok(()),
        Ok(true) => Err(format!(
            "'{name}' can't be restarted in place: the nanosb that runs it was replaced since, and it does not find its program any more. {how}"
        )),
        Err(e) => Err(format!(
            "'{name}' was not restarted in place: it can't be told whether the nanosb that runs it still finds its program ({e}), and without that the sandbox would stay stopped. {how}"
        )),
    }
}

/// What the user has to know before the run of the sandbox in `sandbox_dir` is ended,
/// by whatever stops it: v0.3.0 has the sandbox's root only as long as that. `None`:
/// nothing ends that way, or it does not run.
pub fn ends_with_run(sandbox_dir: &Path) -> Option<String> {
    let client = crate::supervisor::client::SupervisorClient::at(sandbox_dir.to_path_buf());
    let config = config_of(sandbox_dir);
    if !own_root_ends(sandbox_dir, &config) || !client.is_running() {
        return None;
    }
    let supervisor = client.read_state().and_then(|s| s.supervisor_pid);
    let all = nanosb_platform::process::list_processes().unwrap_or_default();
    let commands = all
        .iter()
        .filter_map(|p| Some((p.ppid, p.cmdline.as_deref()?)));
    let id = supervisor.and_then(|pid| run_id(pid, commands));
    // (There also with a `NANOSB_HOME`.)
    let bundles = nanosb_platform::sys::user_home().join(".nanosandbox/bundles");
    let name = sandbox_dir
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    Some(ends_with_run_of(&name, &roots_of(&bundles, id.as_deref())))
}

/// [`ends_with_run`] of the sandbox `name`; `roots`: the folders one of which is its
/// root.
fn ends_with_run_of(name: &str, roots: &[PathBuf]) -> String {
    use nanosb_platform::shell::word_or;
    let to = word_or(&format!("{name}-files"), "folder");
    let copy = match roots {
        [] => String::new(),
        [one] => format!(
            " While it runs, `cp -Rp {} {to}` copies its whole disk into the current folder.",
            word_or(&one.to_string_lossy(), "its root")
        ),
        several => {
            let several = several.iter().map(|p| p.display().to_string());
            let several: Vec<_> = several.collect();
            format!(
                " While it runs, its whole disk can be copied from one of {}.",
                several.join(", ")
            )
        }
    };
    format!(
        "An older nanosb runs '{name}', and all its files outside mounted folders (/root, installed packages) end with that run.{copy} To bring files back, put them into a folder that is mounted into the sandbox (its project, a volume)."
    )
}

/// [`ends_with_run`] for who does not ask: the run of the sandbox `name` is ended.
pub fn ended_with_run(name: &str) -> String {
    format!(
        "An older nanosb runs '{name}': all its files outside mounted folders (/root, installed packages) are deleted now, with that run."
    )
}

/// How the sandbox in `sandbox_dir`, which runs, is started with this version: what
/// ends with its run and how that is kept, before the stop.
fn start_anew(sandbox_dir: &Path) -> String {
    start_anew_with(
        sandbox_dir,
        &config_of(sandbox_dir),
        ends_with_run(sandbox_dir),
    )
}

/// [`start_anew`]; `ends`: [`ends_with_run`].
fn start_anew_with(sandbox_dir: &Path, config: &serde_json::Value, ends: Option<String>) -> String {
    use crate::boot_env::{find, origin, process_env, Host};
    let name = sandbox_dir
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    // As a word of a command.
    let word = nanosb_platform::shell::word_or(&name, "name");
    let mut said: Vec<_> = ends.into_iter().collect();
    if config["ephemeral"] == true {
        said.push(format!(
            "It is ephemeral: `nanosb stop {word}` removes it with everything in it, and it is made anew as it was the first time."
        ));
        return said.join(" ");
    }
    let found = find(sandbox_dir, None, Host::of_other(&process_env));
    let restart = found.restart_command(&name, &origin(sandbox_dir));
    let (from, folder) = from_folder(sandbox_dir);
    let from = |command: &str| {
        let command = command.strip_prefix("nanosb restart").unwrap_or(command);
        format!("nanosb restart{from}{command}")
    };
    let restart = from(&restart);
    if found.lacks().is_none() && !found.unnamed {
        said.push(format!(
            "`nanosb stop {word}`, then `{restart}`{folder} starts it with this version and its variables."
        ));
        return said.join(" ");
    }
    let shown = shows_env(sandbox_dir, config, &word)
        .map(|command| format!(" (`{command}` shows them)"))
        .unwrap_or_default();
    // Which it had is not on record either.
    let (restart, each) = match found.unnamed {
        true => (
            from(&format!("nanosb restart -e NAME=VALUE {word}")),
            " (`-e` for each variable, or none if it had none)",
        ),
        false => (restart, ""),
    };
    said.push(format!(
        "Values of variables that were given when it was made are not saved, and end with the run: note them first{shown}. Then `nanosb stop {word}`, and `{restart}`{folder}{each} starts it with this version. `--env-file FILE` takes them from a file instead, which keeps secrets out of the shell's history."
    ));
    said.join(" ")
}

fn config_of(sandbox_dir: &Path) -> serde_json::Value {
    let config = std::fs::read(sandbox_dir.join("config.json")).unwrap_or_default();
    serde_json::from_slice(&config).unwrap_or_default()
}

/// Where the sandbox in `sandbox_dir` has its project. Older versions put it at the
/// guest home, and a sandbox keeps its place.
pub fn project_place(sandbox_dir: &Path) -> String {
    let config = config_of(sandbox_dir);
    let place = config["project"]["mount_point"].as_str();
    place.unwrap_or(runtime_config::GUEST_HOME).to_string()
}

/// A sandbox that exists keeps its project where it is, when `config` only has the place
/// that new ones get: the agent's conversations belong to that folder. It is the guest
/// home for those that older versions made, and else a folder in it, whose name can come
/// from another way to write the project's path (a link to it, say). Returns what to
/// tell the user.
pub(crate) fn keep_place(
    sandbox_dir: &Path,
    config: &mut runtime_config::SandboxConfig,
) -> Option<String> {
    use runtime_config::GUEST_HOME;
    let project = config.project.as_mut()?;
    let new = runtime_config::project_mount_point(&project.path);
    let made = config_of(sandbox_dir);
    let place = project_place(sandbox_dir);
    let place = place.trim_end_matches('/');
    let at_home = place == GUEST_HOME;
    let in_home = place.rsplit_once('/').is_some_and(|(p, _)| p == GUEST_HOME);
    if !made["project"].is_object()
        || !(at_home || in_home)
        || project.mount_point != new
        || place == new
    {
        return None;
    }
    project.mount_point = place.into();
    if config.workdir == new {
        config.workdir = made["workdir"].as_str().unwrap_or(place).into();
    }
    at_home.then(|| {
        format!(
            "an earlier version made this sandbox with its project at {GUEST_HOME}, and it stays there. A new one has it at {new}: to change over, remove the sandbox and apply again, or write `mount_point: {GUEST_HOME}` to keep it without this notice."
        )
    })
}

/// Whether the root of the sandbox in `sandbox_dir`, which runs, is one that only this
/// run has: v0.3.0 made a folder of the image for each run and deleted it with it. Its
/// restart in place went on in that folder. (A root of the user's stays, and one that
/// is new at each boot is lost anyway.)
fn own_root_ends(sandbox_dir: &Path, config: &serde_json::Value) -> bool {
    let client = crate::supervisor::client::SupervisorClient::at(sandbox_dir.to_path_buf());
    let state = client.read_state();
    let old = state.is_some_and(|s| s.supervisor_created.is_none());
    let source = config["rootfs"]["source"].as_str().unwrap_or("oci");
    let of_image = source == "oci" && config["fresh_rootfs"] != true;
    cfg!(unix) && old && of_image && !sandbox_dir.join("rw.ext4").exists()
}

/// ` --from <folder>` for the command that starts the sandbox in `sandbox_dir`, which
/// runs, once it is stopped, if its records need that ([`refuse_relative_paths`]); and
/// what to say of a folder that is not known here.
fn from_folder(sandbox_dir: &Path) -> (String, &'static str) {
    let Some(mut applied) = Applied::read(sandbox_dir) else {
        return Default::default();
    };
    if applied.still_relative().is_empty() {
        return Default::default();
    }
    let manifest = applied.origin.manifest_path.unwrap_or_default();
    match folder_of_run(sandbox_dir, &manifest, Path::new("/proc")) {
        Some(folder) => {
            let folder = nanosb_platform::shell::word_or(&folder.to_string_lossy(), "<folder>");
            (format!(" --from {folder}"), "")
        }
        None => (
            " --from <folder>".to_string(),
            " (<folder>: the folder `nanosb apply` was run in)",
        ),
    }
}

/// [`apply_folder`] of the sandbox in `sandbox_dir`, while it runs; `proc`: `/proc`.
pub(crate) fn folder_of_run(sandbox_dir: &Path, manifest: &str, proc: &Path) -> Option<PathBuf> {
    use crate::supervisor::client::{Life, SupervisorClient};
    let client = SupervisorClient::at(sandbox_dir.to_path_buf());
    // (The pid of one that ended may be another program's.)
    let state = (client.life() == Life::Up).then(|| client.read_state());
    apply_folder(&proc.join(state??.supervisor_pid?.to_string()), manifest)
}

/// The folder in which `nanosb apply` was run with its `manifest`, when the supervisor
/// it started, with the `/proc` folder `proc`, is still there.
fn apply_folder(proc: &Path, manifest: &str) -> Option<PathBuf> {
    let folder = std::fs::read_link(proc.join("cwd")).ok()?;
    folder.join(manifest).is_file().then_some(folder)
}

/// The id of the run that the supervisor `pid` of v0.3.0 has, which its bundle is named
/// after: the gvproxy that it started has it in its sockets. `commands`: the parent and
/// the command of every process.
fn run_id<'a>(pid: i32, commands: impl Iterator<Item = (u32, &'a str)>) -> Option<String> {
    let mut its = commands.filter(|(parent, _)| i64::from(*parent) == i64::from(pid));
    its.find_map(|(_, command)| {
        let (_, rest) = command.split_once(" unixgram:///tmp/nanosb-")?;
        let (id, _) = rest.split_once("-vfkit.sock")?;
        let plain = |c: char| c.is_ascii_hexdigit() || c == '-';
        id.chars().all(plain).then(|| id.to_string())
    })
}

/// The root in the bundle `id` in `bundles`. Without an id (a sandbox without a network
/// has no gvproxy): those that can be it. A later version keeps a lock beside its own.
fn roots_of(bundles: &Path, id: Option<&str>) -> Vec<PathBuf> {
    let found = std::fs::read_dir(bundles).into_iter().flatten().flatten();
    let its = |bundle: &PathBuf| match id {
        Some(id) => bundle.file_name().is_some_and(|name| name == id),
        None => !bundle.join("in-use.lock").exists(),
    };
    let mut roots: Vec<_> = found.map(|e| e.path()).filter(its).collect();
    roots.iter_mut().for_each(|bundle| bundle.push("rootfs"));
    roots.retain(|root| root.is_dir());
    roots.sort();
    roots
}

/// What shows the user the variables of the sandbox in `sandbox_dir`, which runs, `name`
/// as a word of a command: its guest, or on Linux what its supervisor was started with.
fn shows_env(sandbox_dir: &Path, config: &serde_json::Value, name: &str) -> Option<String> {
    // (A fork that v0.3.0 runs has its source's, where `nanosb exec` finds none.)
    if !config["vsock_socket"].is_null() && sandbox_dir.join("exec.sock").exists() {
        // (The guest agent of v0.3.0 says now and then that a command has ended before it
        // has sent all of its output.)
        return Some(format!("nanosb exec {name} -- sh -c 'env; sleep 1'"));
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
    let config = config_of(sandbox_dir);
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
/// a VM is not where it was: `NANOSB_BINARY_PATH`, looked up as a command is, in that
/// process's folder; else its own. Linux says `<path> (deleted)` for one that was
/// replaced, and that is what it would start. `Err`: that can't be read.
fn program_is_gone(proc: &Path) -> std::io::Result<bool> {
    use std::io::ErrorKind::NotFound;
    let env = match std::fs::read(proc.join("environ")) {
        Ok(env) => env,
        // It ended just now.
        Err(e) if e.kind() == NotFound && !proc.exists() => return Ok(false),
        Err(e) => return Err(e),
    };
    let var = |name: &str| {
        let mut vars = env.split(|b| *b == 0);
        let value = vars.find_map(|v| v.strip_prefix(name.as_bytes())?.strip_prefix(b"="));
        value.map(|v| String::from_utf8_lossy(v).into_owned())
    };
    let Some(given) = var("NANOSB_BINARY_PATH").filter(|given| !given.is_empty()) else {
        return Ok(!std::fs::read_link(proc.join("exe"))?.exists());
    };
    let there = |path: &Path| match path.is_absolute() {
        true => path.exists(),
        false => proc.join("cwd").join(path).exists(),
    };
    Ok(match given.contains('/') {
        true => !there(Path::new(&given)),
        false => {
            let path = var("PATH").unwrap_or_default();
            !std::env::split_paths(&path).any(|dir| there(&dir.join(&given)))
        }
    })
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
    not_in_other_home(sandbox_dir)?;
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
            "This sandbox's project clone {} is in another nanosandbox home, which this NANOSB_HOME only reads. {}",
            clone.display(),
            instead_of(&clone)
        )),
    }
}

/// How the work in `clone`, of the home that is only read, goes on in this one.
fn instead_of(clone: &Path) -> String {
    let sessions = sandbox::session::NamedIn::elsewhere(clone);
    match sessions.iter().find(|session| session.resumes(clone)) {
        Some(session) => {
            let (command, folder) = session.resume_command();
            format!("`{command}`, run in {folder}, goes on in a copy of it.")
        }
        None => format!(
            "Once nothing runs in it, `{}` saves its work to the project, where a new sandbox can go on with it.",
            sandbox::project::cleanup_command(&clone.to_string_lossy())
        ),
    }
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
    not_in_other_home(sandbox_dir)?;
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
            // (Each start puts its guest agent there, [`crate::deploy::refresh_exec_agent`]:
            // a fork and a restored sandbox have none before their first.)
            mounts
                .filter(|m| m["tag"] != "agent")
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
            .any(|r| sandbox::project::is_within(host, r))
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

/// The program launched over the PTY. An explicit `sandbox.command` (e.g. a shell for
/// tests) overrides the agent command.
fn in_terminal(
    config: &sandbox::AgentSandboxConfig,
    plan: &sandbox::deploy::DeployPlan,
) -> (String, Vec<String>) {
    match &config.sandbox.command {
        Some(c) => (c.clone(), config.sandbox.command_args.clone()),
        None => (
            plan.agent_command.binary.clone(),
            plan.agent_command.args.clone(),
        ),
    }
}

/// What opens the agent's terminal in the sandbox in `sandbox_dir`, for one that is
/// started from its records and not made again ([`prepare_agent_spawn`]).
pub fn terminal_of(
    config: &sandbox::AgentSandboxConfig,
    sandbox_dir: &Path,
) -> anyhow::Result<Option<ExecPty>> {
    if !config.interactive {
        return Ok(None);
    }
    let (plan, _) = super::deploy_plan_with_clone(config, sandbox_dir, None)?;
    let (program, args) = in_terminal(config, &plan);
    Ok(Some((sandbox_dir.join("exec.sock"), program, args)))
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
        let (program, args) = in_terminal(config, plan);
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
        if clones
            .iter()
            .any(|c| sandbox::project::is_within(&m.host_path, c))
        {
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
        assert!(program_is_gone(&proc).is_err(), "it can't be read");
        let ended = program_is_gone(&tmp.path().join("ended"));
        assert!(!ended.unwrap(), "it is not there any more");
        let env = |text: &str| std::fs::write(proc.join("environ"), text).unwrap();
        env("A=1\0B=2\0");
        assert!(program_is_gone(&proc).is_err(), "it can't be read");
        symlink(&nanosb, proc.join("exe")).unwrap();
        assert!(!program_is_gone(&proc).unwrap());
        std::fs::remove_file(proc.join("exe")).unwrap();
        let deleted = format!("{} (deleted)", nanosb.display());
        symlink(deleted, proc.join("exe")).unwrap();
        assert!(program_is_gone(&proc).unwrap());
        // It starts another one: by its path, from the supervisor's folder, or as a
        // command.
        symlink(tmp.path(), proc.join("cwd")).unwrap();
        let path = format!("PATH=/no:{}", tmp.path().display());
        for (given, gone) in [
            (nanosb.to_str().unwrap(), false),
            (tmp.path().join("no").to_str().unwrap(), true),
            ("./nanosb", false),
            ("./no", true),
            ("nanosb", false),
            ("no", true),
        ] {
            env(&format!("{path}\0NANOSB_BINARY_PATH={given}\0B=2\0"));
            assert_eq!(program_is_gone(&proc).unwrap(), gone, "{given}");
        }
    }

    /// v0.3.0 deletes a sandbox's root with its run.
    #[cfg(unix)]
    #[test]
    fn the_files_that_end_with_the_run_are_named_before_the_stop() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sandboxes/web");
        std::fs::create_dir_all(&dir).unwrap();
        let state = r#"{"sandbox_name":"web","state":"running","pid":1,"exit_code":null,"started_at":"t","config_hash":"h"}"#;
        std::fs::write(dir.join("state.json"), state).unwrap();
        let bundles = tmp.path().join("my bundles");
        let bundle = |id: &str| {
            let root = bundles.join(id).join("rootfs");
            std::fs::create_dir_all(&root).unwrap();
            root
        };
        let (own, other) = (bundle("1a-2b"), bundle("3c-4d"));
        let gvproxy = |id: &str| {
            format!("/h/gvproxy --listen-vfkit unixgram:///tmp/nanosb-{id}-vfkit.sock -listen unix:///tmp/nanosb-{id}-control.sock")
        };
        let all = [
            (1, "/h/nanosb __supervise web {}".to_string()),
            (8, gvproxy("3c-4d")),
            (7, "/h/nanosb internal-boot-vm".to_string()),
            (7, gvproxy("1a-2b")),
        ];
        let id_of = |pid| run_id(pid, all.iter().map(|(parent, c)| (*parent, &**c)));
        assert_eq!((id_of(7).as_deref(), id_of(9)), (Some("1a-2b"), None));
        let config = serde_json::json!({ "name": "web" });
        let its = roots_of(&bundles, Some("1a-2b"));
        assert_eq!(its, std::slice::from_ref(&own));

        assert!(own_root_ends(&dir, &config));
        for kept in [
            serde_json::json!({ "rootfs": { "source": "local_dir" } }),
            serde_json::json!({ "fresh_rootfs": true }),
        ] {
            assert!(!own_root_ends(&dir, &kept), "{kept}");
        }
        let said = start_anew_with(&dir, &config, Some(ends_with_run_of("web", &its)));
        let copy = format!("`cp -Rp '{}' web-files`", own.display());
        let at = |part: &str| said.find(part).unwrap_or_else(|| panic!("{part}: {said}"));
        assert!(at("installed packages") < at(&copy) && at(&copy) < at("`nanosb stop web`"));
        assert!(said.contains("--env-file"), "{said}");

        // Which it is can't be told.
        let both = roots_of(&bundles, None);
        assert_eq!(both, [own.clone(), other.clone()]);
        let said = ends_with_run_of("web", &both);
        assert!(said.contains(&format!("one of {}, {}", own.display(), other.display())));
        // A later version's has a lock beside its root, or a disk of its own.
        std::fs::write(bundles.join("3c-4d/in-use.lock"), "").unwrap();
        assert_eq!(roots_of(&bundles, None), [own]);
        std::fs::write(dir.join("rw.ext4"), "").unwrap();
        assert!(!own_root_ends(&dir, &config));

        let config = serde_json::json!({ "ephemeral": true });
        let said = start_anew_with(&dir, &config, None);
        assert!(said.contains("removes it with everything in it"), "{said}");
        assert!(!said.contains("nanosb restart"), "{said}");

        // A name can have what a shell reads.
        let odd = dir.with_file_name("my box; ls");
        std::fs::rename(&dir, &odd).unwrap();
        let said = start_anew_with(
            &odd,
            &serde_json::json!({ "name": "my box; ls" }),
            Some(ends_with_run_of("my box; ls", &its)),
        );
        for part in [
            " 'my box; ls-files'` copies its whole disk into the current folder",
            "To bring files back",
            "`nanosb stop 'my box; ls'`",
            "`nanosb restart -e NAME=VALUE 'my box; ls'`",
        ] {
            assert!(said.contains(part), "{part}: {said}");
        }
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
        std::fs::write(dir.join("exec.sock"), "").unwrap();
        let note = made(r#"{"source":"cli","env_keys":[],"env_files":[],"manifest_path":null}"#);
        for part in [
            "`nanosb exec web -- sh -c 'env; sleep 1'` shows them",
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
        // Once it is stopped it needs that folder: the way out names it before.
        let way = start_anew(&dir);
        assert!(
            way.contains("`nanosb restart --from <folder> sb`")
                && way.contains("the folder `nanosb apply` was run in"),
            "{way}"
        );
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

    /// On Linux the supervisor of a run is still in the folder of its apply.
    #[cfg(unix)]
    #[test]
    fn the_folder_of_an_apply_is_where_its_file_is() {
        let tmp = tempfile::tempdir().unwrap();
        let (proc, folder) = (tmp.path().join("7"), tmp.path().join("my app"));
        std::fs::create_dir(&proc).unwrap();
        std::fs::create_dir(&folder).unwrap();
        assert_eq!(apply_folder(&proc, "sandbox.yml"), None);
        std::os::unix::fs::symlink(&folder, proc.join("cwd")).unwrap();
        assert_eq!(apply_folder(&proc, "sandbox.yml"), None, "not that one");
        std::fs::write(folder.join("sandbox.yml"), "").unwrap();
        assert_eq!(apply_folder(&proc, "sandbox.yml"), Some(folder));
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
