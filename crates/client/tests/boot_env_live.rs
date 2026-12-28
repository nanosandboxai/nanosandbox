//! Live-VM assertion for the boot env file hardening.
//!
//! Boots a real microVM with a sandbox secret, a Docker registry credential
//! (so the boot env carries `NANOSB_DOCKER_AUTH`) and a workload `command`, and
//! proves:
//! - the boot env file is gone after boot, in the guest (`/agent/env`) and on
//!   the host (`<sandbox_dir>/agent/env`);
//! - the workload `command` env keeps the sandbox secret but carries neither
//!   `NANOSB_DOCKER_AUTH` nor `NANOSB_ENV_FILE`;
//! - exec sessions keep the sandbox secret and do not see `NANOSB_DOCKER_AUTH`;
//! - the exec-agent still received the credentials (it wrote
//!   `/run/nanosb/docker/config.json`).
//!
//! The image needs no dockerd: the exec-agent writes the Docker client config
//! before it looks for the daemon. Opt-in (needs the helper, libkrun/gvproxy):
//!
//!   cargo test -p nanosb-client --test boot_env_live -- --ignored --nocapture

#[path = "live_common/images.rs"]
mod images;

use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use nanosb_client::SandboxClient;
use nanosb_protocol::{DockerConfig, RegistrySpec, SandboxSpec, SandboxState, SecretEntry};

const SECRET: &str = "boot-env-live-secret";
const PASSWORD: &str = "boot-env-live-password";
const REGISTRY: &str = "registry.example.test";

struct Daemon {
    child: Child,
    socket: PathBuf,
    dir: PathBuf,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn runtime_bin() -> PathBuf {
    if let Ok(p) = std::env::var("NANOSB_RUNTIME_BIN") {
        return PathBuf::from(p);
    }
    // The helper sits above the test binary in either cargo layout
    // (`target/debug/deps/<test>` and `target/<triple>/debug/deps/<test>`).
    let exe = std::env::current_exe().unwrap();
    let name = format!("nanosb-runtime{}", std::env::consts::EXE_SUFFIX);
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join(&name))
        .find(|p| p.exists())
        .unwrap_or_else(|| panic!("helper not found above {}", exe.display()))
}

fn start_daemon() -> Daemon {
    let dir = std::env::temp_dir().join(format!("nsb-bootenv-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("helper.sock");
    let child = Command::new(runtime_bin())
        .arg("serve")
        .arg("--socket")
        .arg(&socket)
        .spawn()
        .expect("spawn nanosb-runtime");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !socket.exists() {
        assert!(Instant::now() < deadline, "helper socket never appeared");
        std::thread::sleep(Duration::from_millis(50));
    }
    Daemon { child, socket, dir }
}

/// Force-stops and removes the sandbox (and its state dir) on drop, including
/// on panic. Declared after the `Daemon` so it drops first.
struct SandboxGuard {
    client: SandboxClient,
    name: String,
}

impl Drop for SandboxGuard {
    fn drop(&mut self) {
        let sb = self.client.sandbox(self.name.clone());
        let _ = sb.stop(true);
        // NANOSB_TEST_KEEP=1 keeps the sandbox dir (supervisor/VM logs).
        if std::env::var_os("NANOSB_TEST_KEEP").is_none() {
            let _ = sb.remove(true);
            let _ = std::fs::remove_dir_all(nanosb_client::sandbox_dir(&self.name));
        }
    }
}

/// `cat` a guest file through the exec channel, retrying until it exists.
fn read_guest_file(sandbox: &nanosb_client::Sandbox, path: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Ok(out) = sandbox.exec("cat", &[path]) {
            if out.exit_code == 0 {
                return out.stdout;
            }
        }
        assert!(
            Instant::now() < deadline,
            "{path} never appeared in the guest"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[test]
#[ignore = "requires nanosb-runtime + libkrun + gvproxy + network (pulls alpine)"]
fn boot_env_file_is_removed_and_docker_auth_scrubbed() {
    let daemon = start_daemon();
    let client = SandboxClient::connect(&daemon.socket).expect("connect");
    let image =
        std::env::var("NANOSB_TEST_IMAGE").unwrap_or_else(|_| "library/alpine:latest".into());
    images::pull_once(&image, |i| client.image_pull(i, |_| ()));
    let name = format!("bootenv-{}", std::process::id());
    let _guard = SandboxGuard {
        client: client.clone(),
        name: name.clone(),
    };

    let mut spec = SandboxSpec::new(&image);
    spec.name = Some(name.clone());
    spec.secrets = vec![SecretEntry {
        key: "live-secret".into(),
        value: Some(SECRET.into()),
    }];
    spec.secret_env = [("LIVE_SECRET".to_string(), "live-secret".to_string())].into();
    spec.registry = vec![RegistrySpec {
        host: REGISTRY.into(),
        insecure: false,
        skip_tls_verify: false,
        username: Some("live-user".into()),
        password: Some(PASSWORD.into()),
    }];
    spec.docker = Some(DockerConfig {
        enabled: true,
        data_size_bytes: 1024 * 1024 * 1024,
        ..Default::default()
    });
    // The workload records what it sees at start, then stays up.
    spec.command = Some("/bin/sh".into());
    spec.command_args = vec![
        "-c".into(),
        "tr '\\0' '\\n' < /proc/self/environ > /tmp/workload-env; \
         if [ -e /agent/env ]; then echo present; else echo absent; fi > /tmp/envfile; \
         exec sleep 3600"
            .into(),
    ];

    let sandbox = client.create(spec).expect("create");
    assert_eq!(sandbox.state().unwrap(), SandboxState::Running);

    // Host copy of the boot env file: unlinked by the guest init via the share.
    let host_env = nanosb_client::sandbox_dir(&name).join("agent").join("env");
    assert!(
        !host_env.exists(),
        "host boot env file still present: {}",
        host_env.display()
    );

    // Guest copy, as the workload saw it and as it is now.
    assert_eq!(read_guest_file(&sandbox, "/tmp/envfile").trim(), "absent");
    let now = sandbox.exec("ls", &["-a", "/agent"]).expect("ls /agent");
    assert!(
        !now.stdout.lines().any(|l| l.trim() == "env"),
        "/agent/env still present:\n{}",
        now.stdout
    );

    // Workload env: secret kept, docker auth and the env-file pointer scrubbed.
    let workload_env = read_guest_file(&sandbox, "/tmp/workload-env");
    assert!(
        workload_env
            .lines()
            .any(|l| l == format!("LIVE_SECRET={SECRET}")),
        "workload lost the sandbox secret:\n{workload_env}"
    );
    for leaked in ["NANOSB_DOCKER_AUTH=", "NANOSB_ENV_FILE=", "KRUN_SCRUB_ENV="] {
        assert!(
            !workload_env.lines().any(|l| l.starts_with(leaked)),
            "workload env carries {leaked}"
        );
    }
    assert!(
        !workload_env.contains(PASSWORD),
        "workload env carries the registry password"
    );

    // Exec session env: secret kept, docker auth not inherited.
    let exec_env = sandbox.exec("env", &[]).expect("exec env");
    assert!(
        exec_env
            .stdout
            .lines()
            .any(|l| l == format!("LIVE_SECRET={SECRET}")),
        "exec session lost the sandbox secret:\n{}",
        exec_env.stdout
    );
    assert!(
        !exec_env.stdout.contains(PASSWORD),
        "exec session env carries the registry password"
    );

    // The exec-agent still got the credentials.
    let docker_cfg = read_guest_file(&sandbox, "/run/nanosb/docker/config.json");
    assert!(
        docker_cfg.contains(REGISTRY),
        "docker config.json lacks the registry auth:\n{docker_cfg}"
    );
}
