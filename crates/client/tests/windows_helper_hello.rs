//! The slim helper builds on Windows and answers `hello` on a named pipe.
//!
//! Needs the helper binary built first:
//!
//!   cargo build -p nanosb-cli --no-default-features --features runtime-host --bin nanosb-runtime
//!   cargo test -p nanosb-client --test windows_helper_hello
//!
//! The binary is looked up next to this test's own build output
//! (`<target>/<profile>/nanosb-runtime.exe`); override it with
//! `NANOSB_RUNTIME_BIN`.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use nanosb_client::connection::Connection;
use nanosb_protocol::{
    Capability, CreateRequest, ErrorCode, Request, Response, SandboxSpec, PROTOCOL_VERSION,
};

struct Helper {
    child: Child,
    dir: PathBuf,
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn helper_bin() -> PathBuf {
    if let Some(p) = std::env::var_os("NANOSB_RUNTIME_BIN") {
        return PathBuf::from(p);
    }
    // This test runs from `<target>/<profile>/deps/`; binaries sit one up.
    let exe = std::env::current_exe().expect("current_exe");
    let profile_dir = exe
        .parent()
        .and_then(Path::parent)
        .expect("test binary lives in <target>/<profile>/deps");
    let bin = profile_dir.join("nanosb-runtime.exe");
    assert!(
        bin.exists(),
        "{} not found; build it first with `cargo build -p nanosb-cli --no-default-features \
         --features runtime-host --bin nanosb-runtime` or set NANOSB_RUNTIME_BIN",
        bin.display()
    );
    bin
}

/// Start `nanosb-runtime serve --socket <temp>\helper.sock` with a private
/// NANOSB_HOME and dial it once the pipe accepts connections.
fn start_helper() -> (Helper, Connection) {
    let dir = std::env::temp_dir().join(format!("nsb-win-hello-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("helper.sock");
    let child = Command::new(helper_bin())
        .arg("serve")
        .arg("--socket")
        .arg(&socket)
        .env("NANOSB_HOME", dir.join("home"))
        .spawn()
        .expect("spawn nanosb-runtime");
    let helper = Helper { child, dir };

    // A named pipe has no file to wait for, so retry the dial instead.
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match Connection::dial(&socket) {
            Ok(conn) => return (helper, conn),
            Err(e) => {
                assert!(Instant::now() < deadline, "helper never answered: {e}");
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

#[test]
fn helper_answers_hello_on_a_named_pipe() {
    let (_helper, mut conn) = start_helper();

    let hello = conn.capabilities();
    assert_eq!(hello.protocol, PROTOCOL_VERSION);
    assert_eq!(hello.protocol, "1.0.0");
    assert!(hello.supports(Capability::Lifecycle), "{hello:?}");
    for absent in [
        Capability::Exec,
        Capability::Pause,
        Capability::Restart,
        Capability::Snapshots,
    ] {
        assert!(!hello.supports(absent), "{absent:?} advertised: {hello:?}");
    }

    // `list` needs no VM driver.
    match conn
        .call(&Request::List {
            all: true,
            limit: None,
            cursor: None,
            label: None,
        })
        .expect("list")
    {
        Response::List(list) => assert!(list.sandboxes.is_empty(), "{list:?}"),
        other => panic!("unexpected list response: {other:?}"),
    }

    // Booting a VM does: the helper answers the typed `unsupported` error.
    let mut spec = SandboxSpec::new("alpine");
    spec.name = Some("win-hello".into());
    match conn.call(&Request::Create(Box::new(CreateRequest { spec }))) {
        Err(nanosb_client::Error::Protocol(e)) => {
            assert_eq!(e.code, ErrorCode::Unsupported, "{e:?}");
            assert!(
                e.message.contains("no VM driver for Windows yet"),
                "{}",
                e.message
            );
        }
        other => panic!("create should be unsupported, got {other:?}"),
    }
}
