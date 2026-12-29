//! Deploy planning and supervisor spawning, shared by the CLI and TUI.
//!
//! The FFI-free pieces (exec-agent staging, origin tracking, boot-env splitting,
//! and the agent create path: plan, materialize, spawn) live in `nanosb-host`
//! and are re-exported here for compatibility. The `spawn_supervisor*` wrappers
//! keep their signatures and spawn [`supervisor_exe_default`].

use std::collections::HashMap;
use std::path::Path;

use crate::supervisor::client::{Life, SupervisorClient};
use nanosb_host::boot_env::Found;
use nanosb_host::starting::StartClaim;

pub use nanosb_host::deploy::{
    check_shared_volumes, ensure_docker_data_disk, exec_agent_path, extract_boot_env,
    guest_bin_dir, materialize_docker, plan_docker, prepare_shared_volumes,
    prepare_supervisor_spawn, stage_exec_agent, wait_for_exec_channel, wait_for_running,
    wait_for_running_at, wire_docker, wire_exec_agent, DockerWiring, Origin, Spawned, StartWatch,
    SupervisorSpawn, EXEC_AGENT_IDLE_ARG, EXEC_VSOCK_PORT, SUPERVISOR_START_TIMEOUT_SECS,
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
        vars.extend(nanosb_host::deploy::read_env_file(path)?);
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

/// The environment of a sandbox that is started again
/// ([`nanosb_host::boot_env`]).
#[derive(Clone, Copy, Default)]
pub struct StartEnv<'a> {
    /// What whoever starts it gives. For a sandbox whose names no record has this is
    /// all of it.
    pub given: Option<&'a HashMap<String, String>>,
    /// Start without what can't be found (`--allow-no-env`).
    pub allow_missing: bool,
    /// This process is the user's: its variables are those of the shell in which the
    /// sandbox is started. (Not the helper's.)
    pub users_shell: bool,
    /// Where `given` came from: the `-e` flags as typed, and the env files.
    pub flags: Option<(&'a [String], &'a [String])>,
}

/// Whether the sandbox in `dir` can be started with `env`: refused as its start
/// would be, before anything of it is touched.
pub fn check_env(dir: &Path, name: &str, env: StartEnv<'_>) -> anyhow::Result<()> {
    match env.allow_missing {
        true => Ok(()),
        false => boot_env(dir, name, env).map(drop),
    }
}

/// Look up the environment of the sandbox in `dir`. Refused when not all of it can
/// be found, unless `env` allows that: then what it lacks is said.
fn boot_env(dir: &Path, name: &str, env: StartEnv<'_>) -> anyhow::Result<Found> {
    use nanosb_host::boot_env::{find, process_env, Host};
    let host = match env.users_shell {
        true => Host::of_user(&process_env),
        false => Host::of_other(&process_env),
    };
    let found = find(dir, env.given, host);
    match found.lacks() {
        None => {}
        Some(lacks) if env.allow_missing => {
            eprintln!("'{name}' starts without its whole environment: {lacks}");
        }
        Some(lacks) => return Err(EnvMissing(name.to_string(), lacks).into()),
    }
    Ok(found)
}

/// A stopped sandbox was not started: `.1` of its environment can't be found.
#[derive(Debug)]
pub struct EnvMissing(pub String, pub String);

impl std::fmt::Display for EnvMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self(name, lacks) = self;
        write!(
            f,
            "'{name}' was not started, as its environment can't be found: {lacks}. No values are saved: they have to be given again"
        )
    }
}

impl std::error::Error for EnvMissing {}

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
        // (One that stops did not take it.)
        Error::Protocol(p) => {
            p.code == nanosb_protocol::ErrorCode::Unsupported
                || p.message
                    .starts_with(&format!("{};", crate::supervisor::STOPPING))
        }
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
    env: StartEnv<'_>,
    timeout_secs: u64,
) -> anyhow::Result<()> {
    let stays = &|| false;
    start_for(sandbox_id, env, timeout_secs, None, stays)
}

/// [`restart_sandbox`] for somebody who may be `gone` before it is this start's
/// turn: then nothing is started. One that it stopped is started in any case.
pub fn restart_unless(
    sandbox_id: &str,
    env: StartEnv<'_>,
    timeout_secs: u64,
    gone: &dyn Fn() -> bool,
) -> anyhow::Result<()> {
    start_for(sandbox_id, env, timeout_secs, None, gone)
}

/// [`restart_sandbox`]; with `claim`, of a stopped sandbox whose start the
/// caller has claimed.
pub fn restart_claimed(
    sandbox_id: &str,
    env: StartEnv<'_>,
    timeout_secs: u64,
    claim: Option<&StartClaim>,
) -> anyhow::Result<()> {
    let stays = &|| false;
    start_for(sandbox_id, env, timeout_secs, claim, stays)
}

fn start_for(
    sandbox_id: &str,
    env: StartEnv<'_>,
    timeout_secs: u64,
    claim: Option<&StartClaim>,
    gone: &dyn Fn() -> bool,
) -> anyhow::Result<()> {
    let client = SupervisorClient::new(sandbox_id);
    let dir = client.sandbox_dir().to_path_buf();
    if !dir.exists() {
        anyhow::bail!("sandbox not found: {}", sandbox_id);
    }
    // A fork of v0.3.0 has its source's exec channel until it is made its own.
    nanosb_host::forks::settle_for(&dir, claim).map_err(anyhow::Error::msg)?;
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
    nanosb_host::agent::refuse_relative_paths(&dir).map_err(anyhow::Error::msg)?;

    let mut origin = nanosb_host::boot_env::origin(&dir);
    let found = boot_env(&dir, sandbox_id, env)?;
    // Of one that an earlier version made nobody knows, until its user says so here.
    let known = env.given.is_some() || env.allow_missing;
    origin.env_unknown = (found.unnamed || origin.env_unknown) && !known;
    if origin.env_keys.is_empty() && known {
        origin.names_env = true;
    }
    // The next start looks where this one got it.
    if let Some(given) = env.given {
        origin.now_from(given, env.flags);
    }
    origin.record_files();
    let boot_env_json = serde_json::to_string(&found.env)?;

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
    // One that ran until now, or was forked by an older helper meanwhile: what was
    // read above is its source's.
    if nanosb_host::forks::settle_claimed(starting).map_err(anyhow::Error::msg)? {
        return start_for(sandbox_id, env, timeout_secs, Some(starting), gone);
    }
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
        let stopping = "the sandbox is stopping; `restart` works once it runs again";
        assert!(restart_should_respawn(&Error::Protocol(
            ProtocolError::invalid_state(stopping)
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
        let without_env = StartEnv {
            allow_missing: true,
            ..StartEnv::default()
        };
        let restarted = restart_sandbox(&name, without_env, 10);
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
