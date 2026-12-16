//! Docker in a sandbox: boot a Docker-enabled sandbox and run hello-world.
//!
//! ```text
//! cargo run -p nanosandbox-sdk --example docker -- [socket]
//! ```
//!
//! With a socket argument (or `NANOSB_SOCKET`) the example connects to a
//! running helper; otherwise it starts one with [`ManagedRuntime`] and stops it
//! at the end. The image is `NANOSB_DOCKER_IMAGE` (default
//! `ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a`). Exits 2 when the
//! helper does not advertise the `docker` capability.

use std::env;
use std::error::Error as StdError;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use nanosandbox_sdk::connection::Connection;
use nanosandbox_sdk::protocol::{Capability, DockerConfig};
use nanosandbox_sdk::{ManagedRuntime, Sandbox, SandboxBuilder, SandboxClient};

type BoxResult<T> = std::result::Result<T, Box<dyn StdError>>;

const LANG: &str = "rust";
const DEFAULT_IMAGE: &str = "ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a";
const DOCKERD_TIMEOUT: Duration = Duration::from_secs(180);
const DOCKERD_POLL: Duration = Duration::from_secs(3);

/// How the example ended.
enum Outcome {
    Done,
    NoDockerCapability,
}

/// Connects to the first argument / `NANOSB_SOCKET`, or starts a
/// [`ManagedRuntime`]. The runtime (if any) must outlive the client.
fn open_client() -> BoxResult<(SandboxClient, PathBuf, Option<ManagedRuntime>)> {
    let explicit = env::args()
        .nth(1)
        .or_else(|| env::var("NANOSB_SOCKET").ok())
        .filter(|s| !s.is_empty());
    if let Some(socket) = explicit {
        let client = SandboxClient::connect(&socket)
            .map_err(|e| format!("cannot connect to helper at {socket}: {e}"))?;
        println!("mode: connect {socket}");
        return Ok((client, PathBuf::from(socket), None));
    }
    let runtime = ManagedRuntime::start()?;
    let socket = runtime.socket().to_path_buf();
    let client = SandboxClient::connect(&socket)?;
    println!("mode: managed {}", socket.display());
    Ok((client, socket, Some(runtime)))
}

fn print_lines(text: &str) {
    for line in text.lines() {
        println!("  | {line}");
    }
}

fn wait_for_dockerd(sandbox: &Sandbox) -> BoxResult<()> {
    let start = Instant::now();
    loop {
        let last = match sandbox.exec("docker", &["info"]) {
            Ok(out) if out.exit_code == 0 => {
                println!("dockerd ready after {} s", start.elapsed().as_secs());
                return Ok(());
            }
            Ok(out) => out.stderr.trim().to_string(),
            // The guest may still be coming up.
            Err(e) => e.to_string(),
        };
        if start.elapsed() + DOCKERD_POLL > DOCKERD_TIMEOUT {
            return Err(format!(
                "dockerd not ready after {} s: {last}",
                DOCKERD_TIMEOUT.as_secs()
            )
            .into());
        }
        thread::sleep(DOCKERD_POLL);
    }
}

fn run() -> BoxResult<Outcome> {
    let (client, socket, runtime) = open_client()?;
    let name = format!("example-docker-{LANG}-{}", std::process::id());
    let result = steps(&client, &socket, &name);

    // Cleanup: remove the sandbox if it still exists, then stop the helper.
    match client.get(&name) {
        Ok(_) => {
            if let Err(e) = client.sandbox(name.as_str()).remove(true) {
                eprintln!("cleanup: {e}");
            }
        }
        Err(e) if e.is_not_found() => {}
        Err(e) => eprintln!("cleanup: {e}"),
    }
    drop(runtime);

    let outcome = result?;
    if let Outcome::Done = outcome {
        println!("OK");
    }
    Ok(outcome)
}

fn steps(client: &SandboxClient, socket: &Path, name: &str) -> BoxResult<Outcome> {
    // `SandboxClient` does not expose the negotiated version; read it from
    // a fresh handshake on the same endpoint.
    let hello = Connection::dial(socket)?;
    println!("protocol: {}", hello.capabilities().protocol);
    drop(hello);
    let caps: Vec<&str> = client.capabilities().iter().map(|c| c.as_str()).collect();
    println!("capabilities: {}", caps.join(","));
    if !client.supports(Capability::Docker) {
        return Ok(Outcome::NoDockerCapability);
    }

    let image = env::var("NANOSB_DOCKER_IMAGE").unwrap_or_else(|_| DEFAULT_IMAGE.to_string());
    let mut spec = SandboxBuilder::new(image)
        .name(name)
        .cpus(2)
        .memory_mb(3072)
        .user("developer")
        .home("/home/developer")
        .detached(true)
        .build();
    spec.docker = Some(DockerConfig {
        enabled: true,
        data_size_bytes: 4_294_967_296,
        ..DockerConfig::default()
    });
    let sandbox = client.create(spec)?;
    let state = format!("{:?}", sandbox.state()?).to_lowercase();
    println!("created {} ({state})", sandbox.name());

    wait_for_dockerd(&sandbox)?;

    let out = sandbox.exec(
        "docker",
        &["run", "--rm", "--network", "host", "hello-world"],
    )?;
    println!("docker run exit={}", out.exit_code);
    print_lines(&out.stdout);
    if out.exit_code != 0 {
        return Err(format!("docker run failed: {}", out.stderr.trim()).into());
    }
    if !out.stdout.contains("Hello from Docker!") {
        return Err("docker run output lacks 'Hello from Docker!'".into());
    }

    sandbox.stop(false)?;
    println!("stopped");
    sandbox.remove(true)?;
    println!("removed");
    Ok(Outcome::Done)
}

fn main() -> ExitCode {
    match run() {
        Ok(Outcome::Done) => ExitCode::SUCCESS,
        Ok(Outcome::NoDockerCapability) => {
            println!("docker capability not advertised by this helper");
            ExitCode::from(2)
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
