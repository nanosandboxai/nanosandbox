//! Deploy planning and supervisor spawning, shared by the CLI and TUI.
//!
//! The FFI-free pieces (exec-agent staging, origin tracking, boot-env splitting,
//! and the agent create path: plan, materialize, spawn) live in `nanosb-host`
//! and are re-exported here for compatibility. The `spawn_supervisor*` wrappers
//! keep their signatures and spawn [`supervisor_exe_default`].

use crate::supervisor::client::{Life, SupervisorClient};
use nanosb_host::starting::StartClaim;

pub use nanosb_host::deploy::{
    ensure_docker_data_disk, exec_agent_path, extract_boot_env, guest_bin_dir, materialize_docker,
    plan_docker, prepare_supervisor_spawn, stage_exec_agent, wait_for_exec_channel,
    wait_for_running, wait_for_running_at, wire_docker, wire_exec_agent, DockerWiring, Origin,
    Spawned, StartWatch, SupervisorSpawn, EXEC_AGENT_IDLE_ARG, EXEC_VSOCK_PORT,
    SUPERVISOR_START_TIMEOUT_SECS,
};

pub use nanosb_host::agent::{
    deploy_plan_for, extra_mounts_from_plan, materialize_plan, supervisor_exe_default,
};

/// Spawn a detached supervisor process for `sandbox_name`. The child is
/// re-parented to init; use [`spawn_supervisor_foreground`] when the caller
/// must own and reap it.
pub fn spawn_supervisor(
    sandbox_name: &str,
    config_json: &str,
    extra_mounts_json: &str,
    boot_env_json: &str,
    origin_json: &str,
    timeout_secs: u32,
    starting: &StartClaim,
) -> anyhow::Result<Spawned> {
    let sp = SupervisorSpawn {
        name: sandbox_name.to_string(),
        sandbox_dir: SupervisorClient::new(sandbox_name)
            .sandbox_dir()
            .to_path_buf(),
        config_json: config_json.to_string(),
        extra_mounts_json: extra_mounts_json.to_string(),
        boot_env_json: boot_env_json.to_string(),
        origin_json: origin_json.to_string(),
        timeout_secs,
    };
    nanosb_host::agent::spawn_supervisor_with_pid(&supervisor_exe_default()?, &sp, starting)
}

/// Spawn the supervisor as a live child of the caller (no `setsid`, no `drop`),
/// so an external parent (the shim) owns and reaps it. Used by
/// `nanosb supervise --foreground`. Keep the returned guard for as long as the
/// child lives: it ties the child's lifetime to the caller where the OS needs it.
pub fn spawn_supervisor_foreground(
    sp: &SupervisorSpawn,
    starting: &StartClaim,
) -> anyhow::Result<(
    std::process::Child,
    Spawned,
    nanosb_platform::process::OwnedChildGuard,
)> {
    let (mut child, spawned) =
        nanosb_host::agent::spawn_supervisor_foreground(&supervisor_exe_default()?, sp, starting)?;
    match nanosb_platform::process::own_child(&child) {
        Ok(guard) => Ok((child, spawned, guard)),
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            nanosb_host::capacity::release_reservation(&sp.name);
            Err(anyhow::anyhow!(
                "failed to take ownership of supervisor: {e}"
            ))
        }
    }
}

/// Name the foreground supervisor `child` in `<sandbox_dir>/supervisor.pid`,
/// for an external parent (the shim). Not when it has already ended: nobody
/// would remove the file, and the pid may soon be another process's.
pub fn write_foreground_pid(
    child: &mut std::process::Child,
    sandbox_dir: &std::path::Path,
) -> std::io::Result<()> {
    if child.try_wait()?.is_some() {
        return Ok(());
    }
    let pid = child.id();
    match std::fs::write(sandbox_dir.join(PID_FILE), format!("{pid}\n")) {
        // An ephemeral sandbox that is over: its supervisor removed the folder.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !sandbox_dir.exists() => Ok(()),
        done => done,
    }
}

/// The supervisor `pid` is gone. It removes the file itself, but perhaps just
/// before [`write_foreground_pid`] wrote it. One that names another is left.
pub fn remove_foreground_pid(pid: u32, sandbox_dir: &std::path::Path) {
    let file = sandbox_dir.join(PID_FILE);
    if std::fs::read_to_string(&file).is_ok_and(|s| s.trim() == pid.to_string()) {
        let _ = std::fs::remove_file(file);
    }
}

const PID_FILE: &str = "supervisor.pid";

/// Map a `wait()` status to the task exit code: the exit code, or `128 + signal`
/// when the process was killed by a signal (the #164 contract).
pub fn exit_code_from_status(status: std::process::ExitStatus) -> i32 {
    nanosb_platform::process::contract_exit_code(status)
}

/// Poll until the supervisor reports `Running`; fail when the start ends or
/// gets no further for `timeout_secs` ([`StartWatch`]).
pub async fn wait_supervisor_running(
    client: &SupervisorClient,
    spawned: &Spawned,
    timeout_secs: u64,
) -> anyhow::Result<()> {
    wait_supervisor_running_progress(client, spawned, timeout_secs, |_| {}).await
}

/// [`wait_supervisor_running`], calling `on_boot` with each new boot phase
/// the supervisor records in `state.json` while `Starting`.
pub async fn wait_supervisor_running_progress(
    client: &SupervisorClient,
    spawned: &Spawned,
    timeout_secs: u64,
    mut on_boot: impl FnMut(&crate::supervisor::BootProgress),
) -> anyhow::Result<()> {
    let mut watch = StartWatch::new(std::time::Duration::from_secs(timeout_secs));
    while !watch.poll(client, spawned, &mut on_boot)? {
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    Ok(())
}

/// SHA-256 hex digest of a string (used for deploy config hashing).
pub use nanosb_host::apply::sha256_hex;

/// Parse `KEY=VALUE` flags and `.env`-style files (later files override earlier).
pub fn parse_env_vars(
    env_args: &[String],
    env_files: &[String],
) -> anyhow::Result<Vec<(String, String)>> {
    let mut vars = Vec::new();
    for path in env_files {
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
        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((key, value)) = line.split_once('=') {
                vars.push((key.trim().to_string(), value.trim().to_string()));
            }
        }
    }
    for entry in env_args {
        if let Some((key, value)) = entry.split_once('=') {
            vars.push((key.to_string(), value.to_string()));
        } else if let Ok(value) = std::env::var(entry) {
            vars.push((entry.to_string(), value));
        } else {
            anyhow::bail!(
                "Environment variable '{}' not found. Use KEY=VALUE format.",
                entry
            );
        }
    }
    Ok(vars)
}

/// Re-resolve a sandbox's boot env from its recorded origin.
pub fn resolve_boot_env(origin: &Origin) -> anyhow::Result<Option<String>> {
    if origin.source.is_empty() {
        return Ok(None);
    }
    let mut env: Vec<(String, String)> = Vec::new();
    if origin.source == "cli" {
        for path in &origin.env_files {
            env.extend(parse_env_vars(&[], std::slice::from_ref(path))?);
        }
        let mut missing: Vec<String> = Vec::new();
        for key in &origin.env_keys {
            match std::env::var(key) {
                Ok(val) => {
                    if !env.iter().any(|(k, _)| k == key) {
                        env.push((key.clone(), val));
                    }
                }
                Err(_) => {
                    if !env.iter().any(|(k, _)| k == key) {
                        missing.push(key.clone());
                    }
                }
            }
        }
        if !missing.is_empty() {
            anyhow::bail!(
                "cannot re-resolve env for restart; not set on host: {}",
                missing.join(", ")
            );
        }
    }
    let map: std::collections::HashMap<String, String> = env.into_iter().collect();
    Ok(Some(
        serde_json::to_string(&map).unwrap_or_else(|_| "{}".to_string()),
    ))
}

/// Whether `nanosb restart` should fall back to [`restart_sandbox`] (force-stop
/// and respawn the supervisor) after the protocol `restart` failed with `err`.
///
/// Only when the request could not have been acted on: the endpoint could not
/// be dialed, the connection broke, or the build does not support `restart`.
/// A delivered request whose ack failed (protocol error, unexpected frame, or a
/// read timeout) may still be restarting in place, so respawning would race a
/// second, concurrent restart; the error is reported instead.
pub fn restart_should_respawn(err: &nanosb_client::Error) -> bool {
    use nanosb_client::Error;
    match err {
        Error::Connect(_) | Error::Unsupported(_) => true,
        Error::Protocol(p) => p.code == nanosb_protocol::ErrorCode::Unsupported,
        Error::Io(e) => !matches!(
            e.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ),
        Error::Unexpected(_) | Error::Timeout(_) => false,
    }
}

/// Start (or restart) a stopped sandbox from its persisted `deploy.json`.
///
/// The supervisor is one-shot: once a sandbox stops, its supervisor has exited
/// and removed the control socket. This spawns a fresh supervisor from the
/// persisted spec and waits until it is running.
pub fn restart_sandbox(
    sandbox_id: &str,
    allow_no_env: bool,
    timeout_secs: u64,
) -> anyhow::Result<()> {
    let stays = &|| false;
    start_for(sandbox_id, allow_no_env, timeout_secs, None, stays)
}

/// [`restart_sandbox`] for somebody who may be `gone` before it is this start's
/// turn: then nothing is started. One that it stopped is started in any case.
pub fn restart_unless(
    sandbox_id: &str,
    allow_no_env: bool,
    timeout_secs: u64,
    gone: &dyn Fn() -> bool,
) -> anyhow::Result<()> {
    start_for(sandbox_id, allow_no_env, timeout_secs, None, gone)
}

/// [`restart_sandbox`]; with `claim`, of a stopped sandbox whose start the
/// caller has claimed.
pub fn restart_claimed(
    sandbox_id: &str,
    allow_no_env: bool,
    timeout_secs: u64,
    claim: Option<&StartClaim>,
) -> anyhow::Result<()> {
    let stays = &|| false;
    start_for(sandbox_id, allow_no_env, timeout_secs, claim, stays)
}

fn start_for(
    sandbox_id: &str,
    allow_no_env: bool,
    timeout_secs: u64,
    claim: Option<&StartClaim>,
    gone: &dyn Fn() -> bool,
) -> anyhow::Result<()> {
    let client = SupervisorClient::new(sandbox_id);
    let dir = client.sandbox_dir().to_path_buf();
    if !dir.exists() {
        anyhow::bail!("sandbox not found: {}", sandbox_id);
    }
    let deploy_raw = std::fs::read_to_string(dir.join("deploy.json")).map_err(|_| {
        anyhow::anyhow!(
            "sandbox '{}' has no persisted spec (deploy.json); cannot start",
            sandbox_id
        )
    })?;
    let deploy: serde_json::Value = serde_json::from_str(&deploy_raw)?;
    let config_json = deploy["config_json"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let extra_mounts_json = deploy["extra_mounts_json"]
        .as_str()
        .unwrap_or("[]")
        .to_string();
    let boot_timeout = serde_json::from_str::<runtime::config::SandboxConfig>(&config_json)
        .map(|c| c.timeout_secs)
        .unwrap_or(600);
    let origin = std::fs::read_to_string(dir.join("origin.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<Origin>(&raw).ok())
        .unwrap_or_default();

    nanosb_host::agent::refuse_relative_paths(&dir).map_err(anyhow::Error::msg)?;

    let boot_env_json = if allow_no_env {
        resolve_boot_env(&origin)
            .ok()
            .flatten()
            .unwrap_or_else(|| "{}".into())
    } else {
        match resolve_boot_env(&origin)? {
            Some(env) => env,
            None => anyhow::bail!(
                "cannot start '{}': its env/secrets cannot be re-resolved (source: {}). \
                 Restart it with the CLI and --allow-no-env to boot without them.",
                sandbox_id,
                if origin.source.is_empty() {
                    "unknown (pre-dates origin tracking)"
                } else {
                    origin.source.as_str()
                }
            ),
        }
    };

    // Held until it runs.
    use nanosb_host::starting::{claim_for, claim_within, claim_within_for, Waiter};
    let waiter = Waiter {
        say: &|what| eprintln!("{what}"),
        gone,
    };
    let own;
    let starting = match (claim, client.life()) {
        (Some(claim), _) => claim,
        (None, Life::Down) => {
            own = claim_for(&dir, &waiter)?;
            &own
        }
        (None, life) => {
            // One that is ending is left to it: a kill would cut its stop short.
            if life == Life::Up {
                let _ = client.stop(true);
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
                while client.is_running() && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
            }
            // It may have been starting.
            let within = nanosb_host::starting::STOPPED_WAIT;
            own = match life {
                Life::Up => claim_within(&dir, within)?,
                _ => claim_within_for(&dir, within, &waiter)?,
            };
            &own
        }
    };
    // The VM a killed supervisor left.
    nanosb_host::supervisor::vm::end_orphan(&dir).map_err(anyhow::Error::msg)?;
    let _ = std::fs::remove_dir_all(dir.join("logs"));

    let spawned = spawn_supervisor(
        sandbox_id,
        &config_json,
        &extra_mounts_json,
        &boot_env_json,
        &origin.to_json(),
        boot_timeout,
        starting,
    )?;

    wait_for_running_at(
        &client,
        &spawned,
        std::time::Duration::from_secs(timeout_secs),
        &mut |_| {},
    )
}

/// Held by a test that sets `NANOSB_BINARY_PATH`, or needs `NANOSB_HOME` and the
/// sandboxes in it for itself: tests of the TUI, and Unix-only ones here.
#[cfg(all(test, any(unix, feature = "tui")))]
pub(crate) static SPAWN_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_foreground_supervisor_is_named_while_it_lives() {
        let sh = |script: &str| {
            std::process::Command::new("sh")
                .args(["-c", script])
                .stdin(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        };
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sandbox");
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("supervisor.pid");

        // It runs until its stdin is closed.
        let mut child = sh("read -r _");
        let pid = child.id();
        write_foreground_pid(&mut child, &dir).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("{pid}\n"));
        // The next supervisor of the sandbox has written its own.
        remove_foreground_pid(pid + 1, &dir);
        assert!(file.exists());
        remove_foreground_pid(pid, &dir);
        assert!(!file.exists());

        // Its folder is gone (an ephemeral sandbox); any other error is one.
        write_foreground_pid(&mut child, &tmp.path().join("gone")).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(write_foreground_pid(&mut child, &dir).is_err());
        std::fs::remove_dir(&file).unwrap();
        drop(child.stdin.take());
        child.wait().unwrap();

        // One that has already ended.
        write_foreground_pid(&mut child, &dir).unwrap();
        assert!(!file.exists());
    }

    #[test]
    fn restart_respawns_only_when_the_request_was_not_delivered() {
        use nanosb_client::Error;
        use nanosb_protocol::{ErrorCode, ProtocolError};
        use std::io::{Error as IoError, ErrorKind};

        // Not delivered / not supported: respawn.
        assert!(restart_should_respawn(&Error::connect("no socket")));
        assert!(restart_should_respawn(&Error::Unsupported(
            "restart".into()
        )));
        assert!(restart_should_respawn(&Error::Protocol(
            ProtocolError::new(ErrorCode::Unsupported, "restart")
        )));
        assert!(restart_should_respawn(&Error::Io(IoError::from(
            ErrorKind::BrokenPipe
        ))));

        // Delivered: the in-place restart may still be running.
        for kind in [ErrorKind::TimedOut, ErrorKind::WouldBlock] {
            assert!(!restart_should_respawn(&Error::Io(IoError::from(kind))));
        }
        for code in [
            ErrorCode::InvalidState,
            ErrorCode::Internal,
            ErrorCode::Timeout,
        ] {
            assert!(!restart_should_respawn(&Error::Protocol(
                ProtocolError::new(code, "x")
            )));
        }
        assert!(!restart_should_respawn(&Error::unexpected("frame")));
        assert!(!restart_should_respawn(&Error::Timeout("ack".into())));
    }

    fn cfg_with_env(env: &[(&str, &str)]) -> String {
        let mut c = runtime::config::SandboxConfig::builder()
            .name("t")
            .image("alpine")
            .build();
        for (k, v) in env {
            c.env.insert((*k).to_string(), (*v).to_string());
        }
        serde_json::to_string(&c).unwrap()
    }

    #[test]
    fn extract_boot_env_removes_env_from_config() {
        let json = cfg_with_env(&[("SECRET", "s3cr3t"), ("PLAIN", "x")]);
        let (cfg_json, env_json) = extract_boot_env(&json).unwrap();
        let cfg: runtime::config::SandboxConfig = serde_json::from_str(&cfg_json).unwrap();
        assert!(cfg.env.is_empty(), "config must carry no env");
        let env: std::collections::HashMap<String, String> =
            serde_json::from_str(&env_json).unwrap();
        assert_eq!(env.get("SECRET").map(String::as_str), Some("s3cr3t"));
        assert_eq!(env.get("PLAIN").map(String::as_str), Some("x"));
    }

    #[test]
    fn extract_boot_env_without_env_yields_empty_map() {
        let json = cfg_with_env(&[]);
        let (cfg_json, env_json) = extract_boot_env(&json).unwrap();
        let cfg: runtime::config::SandboxConfig = serde_json::from_str(&cfg_json).unwrap();
        assert!(cfg.env.is_empty());
        let env: std::collections::HashMap<String, String> =
            serde_json::from_str(&env_json).unwrap();
        assert!(env.is_empty());
    }

    #[test]
    fn extract_boot_env_roundtrip_preserves_non_env_fields() {
        let json = cfg_with_env(&[("K", "v")]);
        let (cfg_json, _) = extract_boot_env(&json).unwrap();
        let cfg: runtime::config::SandboxConfig = serde_json::from_str(&cfg_json).unwrap();
        assert_eq!(cfg.name, "t");
        assert_eq!(cfg.image, "alpine");
    }

    #[test]
    fn origin_cli_json_shape() {
        let o = Origin::cli(vec!["A".into(), "B".into()], vec!["/tmp/e".into()]);
        let v: serde_json::Value = serde_json::from_str(&o.to_json()).unwrap();
        assert_eq!(v["source"], "cli");
        assert_eq!(v["env_keys"][0], "A");
        assert_eq!(v["env_files"][0], "/tmp/e");
        assert!(v["manifest_path"].is_null());
    }

    #[test]
    fn origin_manifest_json_shape() {
        let o = Origin::manifest(Some("/p/sandbox.yml".into()), vec!["A".into()]);
        let v: serde_json::Value = serde_json::from_str(&o.to_json()).unwrap();
        assert_eq!(v["source"], "manifest");
        assert_eq!(v["manifest_path"], "/p/sandbox.yml");
    }

    #[test]
    fn origin_default_has_empty_source() {
        let o = Origin::default();
        assert!(o.source.is_empty());
    }

    /// A restart that stops a sandbox which was still starting gives the one
    /// who started it time to notice.
    #[cfg(unix)]
    #[test]
    fn a_restart_waits_for_the_start_it_stopped() {
        use std::os::unix::fs::PermissionsExt;
        let _env = SPAWN_ENV.blocking_lock();
        let tmp = tempfile::tempdir().unwrap();
        // The home all these tests share, set before it is used here.
        crate::tui::tests::ensure_fake_running_supervisor();
        let name = format!("stopped-start-{}", std::process::id());
        let dir = SupervisorClient::new(&name).sandbox_dir().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        let state = |state: &str, at: &str, pid: String| {
            format!(
                r#"{{"sandbox_name":"s","state":"{state}","pid":null,"exit_code":null,"started_at":"{at}","config_hash":"h","supervisor_pid":{pid}}}"#
            )
        };
        let stub = tmp.path().join("stub.sh");
        let script = format!(
            "#!/bin/sh\ncd '{}' || exit 1\nprintf '%s' '{}' > s.tmp && mv s.tmp state.json\n",
            dir.display(),
            state("running", "new", "null".into())
        );
        std::fs::write(&stub, script).unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("NANOSB_BINARY_PATH", &stub);
        let deploy = r#"{"config_json":"{}","extra_mounts_json":"[]"}"#;
        std::fs::write(dir.join("deploy.json"), deploy).unwrap();

        let claim = nanosb_host::starting::claim(&dir).unwrap();
        let mut old = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let starting = state("starting", "old", old.id().to_string());
        std::fs::write(dir.join("state.json"), starting).unwrap();
        // Its supervisor ends; the starter gives up a moment later.
        let starter = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            old.kill().unwrap();
            old.wait().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(1500));
            drop(claim);
        });
        let restarted = restart_sandbox(&name, true, 10);
        std::env::remove_var("NANOSB_BINARY_PATH");
        starter.join().unwrap();
        restarted.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn foreground_spawn_is_reapable_and_maps_exit_code() {
        use std::os::unix::fs::PermissionsExt;
        let _env = SPAWN_ENV.blocking_lock();
        let tmp = std::env::temp_dir().join(format!("nanosb-fg-spawn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let fake = tmp.join("fake-supervisor.sh");
        std::fs::write(&fake, "#!/bin/sh\nexit 7\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

        // Spawning reserves capacity under `$NANOSB_HOME` (admission.lock,
        // sandboxes/<name>/.reserving); keep that out of the real home. The TUI
        // tests set NANOSB_HOME process-wide to a temp dir (never restored), so
        // only set it when nothing has, and leave it set for the same reason.
        if std::env::var_os("NANOSB_HOME").is_none() {
            std::env::set_var("NANOSB_HOME", tmp.join("nanosb-home"));
        }
        std::env::set_var("NANOSB_BINARY_PATH", &fake);
        let sp = SupervisorSpawn {
            name: "fg-spawn-test".to_string(),
            sandbox_dir: tmp.join("sandbox"),
            config_json: "{}".to_string(),
            extra_mounts_json: "[]".to_string(),
            boot_env_json: "{}".to_string(),
            origin_json: "{}".to_string(),
            timeout_secs: 1,
        };
        let (mut child, _, _owned) = spawn_supervisor_foreground(
            &sp,
            &nanosb_host::starting::claim(&sp.sandbox_dir).unwrap(),
        )
        .unwrap();
        let status = child.wait().unwrap();
        assert_eq!(exit_code_from_status(status), 7);
        assert!(sp.sandbox_dir.join("logs/supervisor.log").exists());

        std::env::remove_var("NANOSB_BINARY_PATH");
        // `tmp` (and a NANOSB_HOME inside it) is left for the OS to reclaim:
        // removing it could pull the home out from under a concurrent test.
    }
}

/// Render a guest Docker daemon status for `nanosb describe` / `list`.
pub fn format_docker_status(docker: &nanosb_protocol::DockerStatus) -> String {
    use nanosb_protocol::DockerState;
    let state = match docker.state {
        DockerState::Starting => "starting",
        DockerState::Ready => "ready",
        DockerState::Restarting => "restarting",
        DockerState::Failed => "failed",
        DockerState::Stopped => "stopped",
    };
    match &docker.error {
        Some(err) => format!("{state} ({err})"),
        None => state.to_string(),
    }
}

#[cfg(test)]
mod docker_status_tests {
    use super::format_docker_status;
    use nanosb_protocol::{DockerState, DockerStatus};

    fn status(state: DockerState, error: Option<&str>) -> DockerStatus {
        DockerStatus {
            state,
            error: error.map(String::from),
            restarts: 0,
            updated_ms: 0,
        }
    }

    #[test]
    fn formats_every_state_without_error() {
        for (state, want) in [
            (DockerState::Starting, "starting"),
            (DockerState::Ready, "ready"),
            (DockerState::Restarting, "restarting"),
            (DockerState::Failed, "failed"),
            (DockerState::Stopped, "stopped"),
        ] {
            assert_eq!(format_docker_status(&status(state, None)), want);
        }
    }

    #[test]
    fn formats_every_state_with_error() {
        for (state, want) in [
            (DockerState::Starting, "starting (x)"),
            (DockerState::Ready, "ready (x)"),
            (DockerState::Restarting, "restarting (x)"),
            (DockerState::Failed, "failed (x)"),
            (DockerState::Stopped, "stopped (x)"),
        ] {
            assert_eq!(format_docker_status(&status(state, Some("x"))), want);
        }
    }
}
