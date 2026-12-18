//! Quickstart: create a sandbox, exec, write/read a file, read logs, clean up.
//!
//! ```text
//! cargo run -p nanosandbox-sdk --example quickstart -- [socket]
//! ```
//!
//! With a socket argument (or `NANOSB_SOCKET`) the example connects to a
//! running helper; otherwise it starts one with [`ManagedRuntime`] and stops it
//! at the end. The image is `NANOSB_EXAMPLE_IMAGE` (default
//! `docker.io/library/alpine:latest`). Runs unchanged on macOS, Linux and
//! Windows.

use std::env;
use std::error::Error as StdError;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use nanosandbox_sdk::connection::Connection;
use nanosandbox_sdk::{ManagedRuntime, SandboxBuilder, SandboxClient};

type BoxResult<T> = std::result::Result<T, Box<dyn StdError>>;

const LANG: &str = "rust";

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

fn run() -> BoxResult<()> {
    let (client, socket, runtime) = open_client()?;
    let name = format!("example-{LANG}-{}", std::process::id());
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

    result?;
    println!("OK");
    Ok(())
}

fn steps(client: &SandboxClient, socket: &Path, name: &str) -> BoxResult<()> {
    // `SandboxClient` does not expose the negotiated version; read it from
    // a fresh handshake on the same endpoint.
    let hello = Connection::dial(socket)?;
    println!("protocol: {}", hello.capabilities().protocol);
    drop(hello);
    let caps: Vec<&str> = client.capabilities().iter().map(|c| c.as_str()).collect();
    println!("capabilities: {}", caps.join(","));

    let image = env::var("NANOSB_EXAMPLE_IMAGE")
        .unwrap_or_else(|_| "docker.io/library/alpine:latest".to_string());
    let sandbox = client.create_with(
        SandboxBuilder::new(image)
            .name(name)
            .cpus(1)
            .memory_mb(512)
            .detached(true),
    )?;
    let state = format!("{:?}", sandbox.state()?).to_lowercase();
    println!("created {} ({state})", sandbox.name());

    let script = format!("echo hello from {LANG} SDK; uname -sm");
    let out = sandbox.exec("sh", &["-c", &script])?;
    println!("exec exit={}", out.exit_code);
    print_lines(&out.stdout);

    let content = format!("written by the {LANG} SDK\n");
    sandbox.fs_write("/tmp/example.txt", content.as_bytes())?;
    let read_back = sandbox.fs_read_to_string("/tmp/example.txt")?;
    println!("fs read: {}", read_back.trim());
    if read_back != content {
        return Err(format!("fs read mismatch: expected {content:?}, got {read_back:?}").into());
    }

    let lines = sandbox.logs(Some(5))?;
    println!("logs: {} lines", lines.len());
    for line in &lines {
        println!("  | {}", line.data.trim_end_matches(['\r', '\n']));
    }

    sandbox.stop(false)?;
    println!("stopped");
    sandbox.remove(true)?;
    println!("removed");
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
