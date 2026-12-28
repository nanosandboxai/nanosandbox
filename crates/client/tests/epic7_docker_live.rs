//! Live-VM assertion for Epic 7 (Docker inside the microVM, Tier 1).
//!
//! Boots a real microVM with a Docker-enabled agent image, waits for the guest
//! `dockerd` bootstrap, and proves:
//! - the daemon runs on the dedicated ext4 data disk (`overlay2`);
//! - `docker run --network host hello-world` succeeds inside the sandbox.
//!
//! Opt-in (needs the helper, libkrun/gvproxy, and a cached Docker-enabled image):
//!
//!   NANOSB_TEST_DOCKER_IMAGE=localhost:5050/claude-docker:latest \
//!   cargo test -p nanosb-client --test epic7_docker_live -- --ignored --nocapture
#[path = "live_common/hub.rs"]
mod hub;
use hub::hub;

use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use nanosb_client::SandboxClient;
use nanosb_protocol::{DockerConfig, DockerState, PullPolicy, SandboxSpec, SandboxState};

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

fn start_daemon(tag: &str) -> Daemon {
    let dir = std::env::temp_dir().join(format!("nsb-e7-{}-{tag}", std::process::id()));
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

fn cleanup(name: &str) {
    let _ = std::fs::remove_dir_all(nanosb_client::sandbox_dir(name));
}

fn wait_for_docker(sandbox: &nanosb_client::Sandbox) -> String {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        if let Ok(out) = sandbox.exec("docker", &["info"]) {
            if out.exit_code == 0 {
                return out.stdout;
            }
        }
        assert!(
            Instant::now() < deadline,
            "dockerd did not become ready within 90s"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[test]
#[ignore = "requires nanosb-runtime + libkrun + a cached Docker-enabled image"]
fn epic7_docker_live() {
    let daemon = start_daemon("base");
    let client = SandboxClient::connect(&daemon.socket).expect("connect");
    let image = std::env::var("NANOSB_TEST_DOCKER_IMAGE")
        .unwrap_or_else(|_| "ghcr.io/nanosandboxai/nanosandbox/claude-docker:latest".into());
    let name = format!("e7-{}", std::process::id());
    // Stops and removes the sandbox even when an assertion below panics.
    let _guard = SandboxGuard {
        client: client.clone(),
        name: name.clone(),
    };

    let mut spec = SandboxSpec::new(&image);
    spec.name = Some(name.clone());
    spec.cpus = Some(2);
    spec.memory_mb = Some(3072);
    spec.pull_policy = PullPolicy::Never;
    // Pure agent images ship no `developer` user; the runtime creates it only
    // when the workload user is `developer` (the `sandbox.yml` agent default).
    // The socket-group and `su developer` checks below depend on it.
    spec.user = Some("developer".into());
    spec.home = Some("/home/developer".into());
    spec.docker = Some(DockerConfig {
        enabled: true,
        data_size_bytes: 4 * 1024 * 1024 * 1024,
        ..Default::default()
    });

    let sandbox = client.create(spec).expect("create");
    assert_eq!(sandbox.state().unwrap(), SandboxState::Running);

    let info = wait_for_docker(&sandbox);
    assert!(
        info.contains("Storage Driver: overlay2"),
        "expected overlay2, got:\n{info}"
    );
    assert!(
        info.contains("Docker Root Dir: /var/lib/docker"),
        "expected /var/lib/docker, got:\n{info}"
    );

    let mount = sandbox
        .exec("findmnt", &["-no", "FSTYPE", "/var/lib/docker"])
        .expect("findmnt");
    assert_eq!(
        mount.stdout.trim(),
        "ext4",
        "docker data disk is not ext4: {:?}",
        mount.stdout
    );

    let run = sandbox
        .exec(
            "docker",
            &["run", "--rm", "--network", "host", &hub("hello-world")],
        )
        .expect("docker run");
    assert_eq!(run.exit_code, 0, "docker run failed: {}", run.stderr);
    assert!(
        run.stdout.contains("Hello from Docker!"),
        "unexpected output:\n{}",
        run.stdout
    );

    // The code agent runs as the non-root `developer` user; it must be able to
    // use the root-owned daemon through the socket group.
    // Compare gids, not names: the runtime creates `developer` with the host's
    // gid, which an image may already name differently (e.g. `dialout`).
    let socket_gid = sandbox
        .exec("stat", &["-c", "%g", "/var/run/docker.sock"])
        .expect("stat socket");
    let developer_gid = sandbox
        .exec("id", &["-g", "developer"])
        .expect("id developer");
    assert_eq!(socket_gid.stdout.trim(), developer_gid.stdout.trim());

    let agent_info = sandbox
        .exec("su", &["-s", "/bin/sh", "developer", "-c", "docker info"])
        .expect("agent docker info");
    assert_eq!(
        agent_info.exit_code, 0,
        "agent user cannot reach dockerd: {}",
        agent_info.stderr
    );

    let agent_run = sandbox
        .exec(
            "su",
            &[
                "-s",
                "/bin/sh",
                "developer",
                "-c",
                &format!("docker run --rm --network host {}", hub("hello-world")),
            ],
        )
        .expect("agent docker run");
    assert_eq!(agent_run.exit_code, 0, "agent docker run failed");
    assert!(agent_run.stdout.contains("Hello from Docker!"));

    let claude = sandbox
        .exec(
            "su",
            &["-s", "/bin/sh", "developer", "-c", "claude --version"],
        )
        .expect("claude version");
    assert_eq!(claude.exit_code, 0, "claude not runnable as developer");

    sandbox.stop(true).expect("stop");
    let _ = sandbox.remove(true);
    cleanup(&name);
}

// ── Status / restart / resize live tests ────────────────────────────────
//
// Each test uses its own helper daemon and sandbox name (so they do not depend
// on each other), and a `SandboxGuard` that force-stops and removes the
// sandbox even when an assertion fails. Run them one VM at a time:
//
//   cargo test -p nanosb-client --test epic7_docker_live -- --ignored --nocapture --test-threads=1

const GIB: u64 = 1024 * 1024 * 1024;

fn docker_image() -> String {
    std::env::var("NANOSB_TEST_DOCKER_IMAGE")
        .unwrap_or_else(|_| "ghcr.io/nanosandboxai/nanosandbox/claude-docker:latest".into())
}

/// Force-stops and removes a sandbox (and its state dir) on drop, including on
/// panic. Declare it after the `Daemon` so it drops first.
struct SandboxGuard {
    client: SandboxClient,
    name: String,
}

impl Drop for SandboxGuard {
    fn drop(&mut self) {
        let sb = self.client.sandbox(self.name.clone());
        let _ = sb.stop(true);
        let _ = sb.remove(true);
        cleanup(&self.name);
    }
}

fn docker_spec(image: &str, name: &str, data_size_bytes: u64) -> SandboxSpec {
    let mut spec = SandboxSpec::new(image);
    spec.name = Some(name.to_string());
    spec.cpus = Some(2);
    spec.memory_mb = Some(3072);
    spec.pull_policy = PullPolicy::Never;
    spec.docker = Some(DockerConfig {
        enabled: true,
        data_size_bytes,
        ..Default::default()
    });
    spec
}

/// Poll `status().docker` until it reaches `want` (bounded). Panics with the
/// last observed status on timeout.
fn wait_for_docker_state(
    sandbox: &nanosb_client::Sandbox,
    want: DockerState,
    timeout: Duration,
) -> nanosb_protocol::DockerStatus {
    let deadline = Instant::now() + timeout;
    let mut last = None;
    loop {
        if let Ok(Some(st)) = sandbox.docker_status() {
            if st.state == want {
                return st;
            }
            last = Some(st);
        }
        assert!(
            Instant::now() < deadline,
            "docker status never reached {want:?} within {timeout:?}; last: {last:?}"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Gracefully stop the sandbox and wait (bounded) for its supervisor control
/// socket to disappear, then clear `state.json` so the same name can be
/// created again over the existing directory (the helper refuses a name that
/// has one). Keeps `docker-data.img`, which is what the persistence/resize tests need.
fn stop_gracefully_and_reset(sandbox: &nanosb_client::Sandbox, name: &str) {
    sandbox.stop(false).expect("graceful stop");
    let socket = nanosb_client::sandbox_control_socket(name);
    let deadline = Instant::now() + Duration::from_secs(90);
    while socket.exists() {
        assert!(
            Instant::now() < deadline,
            "supervisor did not exit within 90s of graceful stop"
        );
        std::thread::sleep(Duration::from_millis(250));
    }
    let dir = nanosb_client::sandbox_dir(name);
    assert!(
        dir.join("docker-data.img").exists(),
        "docker-data.img must survive a graceful stop"
    );
    let _ = std::fs::remove_file(dir.join(nanosb_protocol::STATE_FILE));
}

#[test]
#[ignore = "requires nanosb-runtime + libkrun + a cached Docker-enabled image"]
fn docker_reaches_ready_status() {
    let daemon = start_daemon("ready");
    let client = SandboxClient::connect(&daemon.socket).expect("connect");
    let name = format!("e7-ready-{}", std::process::id());
    let _guard = SandboxGuard {
        client: client.clone(),
        name: name.clone(),
    };

    let sandbox = client
        .create(docker_spec(&docker_image(), &name, 4 * GIB))
        .expect("create");
    let st = wait_for_docker_state(&sandbox, DockerState::Ready, Duration::from_secs(90));
    assert!(st.error.is_none(), "ready status carries an error: {st:?}");

    let run = sandbox
        .exec(
            "docker",
            &["run", "--rm", "--network", "host", &hub("hello-world")],
        )
        .expect("docker run");
    assert_eq!(run.exit_code, 0, "docker run failed: {}", run.stderr);
}

#[test]
#[ignore = "requires nanosb-runtime + libkrun + a cached Docker-enabled image"]
fn stale_socket_is_not_running() {
    let daemon = start_daemon("stale");
    let client = SandboxClient::connect(&daemon.socket).expect("connect");
    let name = format!("e7-stale-{}", std::process::id());
    let _guard = SandboxGuard {
        client: client.clone(),
        name: name.clone(),
    };
    let image = docker_image();

    let sandbox = client
        .create(docker_spec(&image, &name, 4 * GIB))
        .expect("create");
    wait_for_docker_state(&sandbox, DockerState::Ready, Duration::from_secs(90));
    // Ensure hello-world is pulled onto the data disk.
    let run = sandbox
        .exec(
            "docker",
            &["run", "--rm", "--network", "host", &hub("hello-world")],
        )
        .expect("docker run");
    assert_eq!(run.exit_code, 0, "docker run failed: {}", run.stderr);

    // Graceful stop drains dockerd; a restart must not mistake a leftover
    // socket for a running daemon, and the pulled image must persist.
    stop_gracefully_and_reset(&sandbox, &name);
    let sandbox = client
        .create(docker_spec(&image, &name, 4 * GIB))
        .expect("re-create over existing sandbox dir");
    wait_for_docker_state(&sandbox, DockerState::Ready, Duration::from_secs(90));

    let images = sandbox
        .exec("docker", &["image", "ls", "-q", &hub("hello-world")])
        .expect("docker image ls");
    assert_eq!(images.exit_code, 0, "image ls failed: {}", images.stderr);
    assert!(
        !images.stdout.trim().is_empty(),
        "hello-world image did not persist across restart"
    );
}

#[test]
#[ignore = "requires nanosb-runtime + libkrun + a cached plain (non-docker) agent image"]
fn status_failed_when_dockerd_missing() {
    let daemon = start_daemon("missing");
    let client = SandboxClient::connect(&daemon.socket).expect("connect");
    let name = format!("e7-missing-{}", std::process::id());
    let _guard = SandboxGuard {
        client: client.clone(),
        name: name.clone(),
    };
    // The plain `claude` image has no dockerd.
    let image = std::env::var("NANOSB_TEST_PLAIN_IMAGE")
        .unwrap_or_else(|_| "ghcr.io/nanosandboxai/nanosandbox/claude:latest".into());

    let sandbox = client
        .create(docker_spec(&image, &name, 4 * GIB))
        .expect("create");
    let st = wait_for_docker_state(&sandbox, DockerState::Failed, Duration::from_secs(90));
    let err = st.error.unwrap_or_default();
    assert!(
        err.contains("dockerd not found"),
        "unexpected failure reason: {err:?}"
    );
}

#[test]
#[ignore = "requires nanosb-runtime + libkrun + a cached Docker-enabled image"]
fn grown_disk_is_resized() {
    let daemon = start_daemon("resize");
    let client = SandboxClient::connect(&daemon.socket).expect("connect");
    let name = format!("e7-resize-{}", std::process::id());
    let _guard = SandboxGuard {
        client: client.clone(),
        name: name.clone(),
    };
    let image = docker_image();

    let sandbox = client
        .create(docker_spec(&image, &name, 2 * GIB))
        .expect("create");
    wait_for_docker_state(&sandbox, DockerState::Ready, Duration::from_secs(90));

    stop_gracefully_and_reset(&sandbox, &name);
    // Same name, larger `data_size_bytes`: the host grows the image and the
    // guest runs resize2fs on boot.
    let sandbox = client
        .create(docker_spec(&image, &name, 4 * GIB))
        .expect("re-create with a larger data disk");
    wait_for_docker_state(&sandbox, DockerState::Ready, Duration::from_secs(90));

    let df = sandbox
        .exec("df", &["-B1", "--output=size", "/var/lib/docker"])
        .expect("df");
    assert_eq!(df.exit_code, 0, "df failed: {}", df.stderr);
    let size: u64 = df
        .stdout
        .lines()
        .nth(1)
        .and_then(|l| l.trim().parse().ok())
        .unwrap_or_else(|| panic!("unparseable df output: {:?}", df.stdout));
    let min = 7 * GIB / 2; // 3.5 GiB
    assert!(
        size >= min,
        "/var/lib/docker is {size} bytes after growing to 4 GiB; expected >= {min}"
    );
}
