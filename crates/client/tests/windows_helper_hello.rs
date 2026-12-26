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

use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use nanosb_client::connection::Connection;
use nanosb_protocol::{
    Capability, CreateRequest, ErrorCode, ExecRequest, Request, Response, SandboxSpec,
    VolumeCreateSpec, VolumeSpec, PROTOCOL_VERSION_MAX,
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
    // The test binary sits under `<target>/<profile>/` (in `deps/`, or deeper
    // in cargo's newer build-dir layout); the helper is in `<target>/<profile>/`.
    let exe = std::env::current_exe().expect("current_exe");
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join("nanosb-runtime.exe"))
        .find(|bin| bin.exists())
        .unwrap_or_else(|| {
            panic!(
                "nanosb-runtime.exe not found above {}; build it first with `cargo build -p \
                 nanosb-cli --no-default-features --features runtime-host --bin nanosb-runtime` \
                 or set NANOSB_RUNTIME_BIN",
                exe.display()
            )
        })
}

/// Start `nanosb-runtime serve --socket <temp>\helper.sock` with a private
/// NANOSB_HOME and dial it once the pipe accepts connections.
fn start_helper(tag: &str) -> (Helper, Connection) {
    let dir = std::env::temp_dir().join(format!("nsb-win-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("helper.sock");
    let child = Command::new(helper_bin())
        .arg("serve")
        .arg("--socket")
        .arg(&socket)
        .env("NANOSB_HOME", dir.join("home"))
        // No WHP support files: the helper has no VM driver to offer.
        .env("NANOSB_DEPS_DIR", dir.join("no-deps"))
        .spawn()
        .expect("spawn nanosb-runtime");
    let mut helper = Helper { child, dir };

    // A named pipe has no file to wait for, so retry the dial instead.
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match Connection::dial(&socket) {
            Ok(conn) => return (helper, conn),
            Err(e) => {
                if let Ok(Some(status)) = helper.child.try_wait() {
                    panic!("helper exited before answering ({status}): {e}");
                }
                assert!(Instant::now() < deadline, "helper never answered: {e}");
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

/// `call` turns a `Response::Error` into `Err(Error::Protocol)`; return its code.
fn error_code(result: nanosb_client::Result<Response>) -> (ErrorCode, String) {
    match result {
        Err(nanosb_client::Error::Protocol(e)) => (e.code, e.message),
        other => panic!("expected a protocol error, got {other:?}"),
    }
}

#[test]
fn helper_answers_hello_on_a_named_pipe() {
    let (_helper, mut conn) = start_helper("hello");

    let hello = conn.capabilities();
    // The client offers PROTOCOL_VERSION..=PROTOCOL_VERSION_MAX and the
    // helper picks the newest it speaks.
    assert_eq!(hello.protocol, PROTOCOL_VERSION_MAX);
    for present in [Capability::Lifecycle, Capability::Handles, Capability::Wait] {
        assert!(hello.supports(present), "{present:?} missing: {hello:?}");
    }
    for absent in [
        Capability::Exec,
        Capability::Fs,
        Capability::Logs,
        Capability::Metrics,
        Capability::Networking,
        Capability::Ephemeral,
        Capability::Secrets,
        Capability::Pause,
        Capability::Restart,
        Capability::Snapshots,
        Capability::Volumes,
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
    let (code, message) = error_code(conn.call(&Request::Create(Box::new(CreateRequest { spec }))));
    assert_eq!(code, ErrorCode::Unsupported, "{message}");
    assert!(message.contains("WHP support files missing"), "{message}");

    // So does a proxied verb that acts on a running guest.
    let mut exec = ExecRequest::new("true");
    exec.name = Some("win-hello".into());
    let (code, message) = error_code(conn.call(&Request::Exec(Box::new(exec))));
    assert_eq!(code, ErrorCode::Unsupported, "{message}");
    assert!(message.contains("WHP support files missing"), "{message}");
}

#[test]
fn volume_verbs_go_to_a_sandbox_supervisor() {
    // Volume verbs are served by a sandbox's supervisor, as on Unix (WIN-41);
    // with no driver no supervisor runs, so the helper reports that instead
    // of keeping a Windows-only registry of its own.
    let (_helper, mut conn) = start_helper("volumes");
    let (code, message) = error_code(conn.call(&Request::VolumeList {
        name: Some("win-none".into()),
    }));
    assert_eq!(code, ErrorCode::InvalidState, "{message}");
    assert!(message.contains("not running"), "{message}");
    let spec = VolumeSpec {
        name: "win-vol".into(),
        dir: None,
        disk_image: None,
        fstype: None,
        quota_bytes: None,
        managed: false,
    };
    let (code, message) = error_code(conn.call(&Request::VolumeCreate(VolumeCreateSpec {
        name: Some("win-none".into()),
        volume: spec,
    })));
    assert_eq!(code, ErrorCode::InvalidState, "{message}");
}
