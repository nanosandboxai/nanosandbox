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
    Capability, CreateRequest, ErrorCode, ExecRequest, Request, Response, SandboxSpec,
    VolumeCreateSpec, VolumeRef, VolumeSpec, PROTOCOL_VERSION,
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

fn list_volumes(conn: &mut Connection) -> Vec<String> {
    match conn
        .call(&Request::VolumeList { name: None })
        .expect("volume list")
    {
        Response::Volumes { volumes } => volumes.into_iter().map(|v| v.name).collect(),
        other => panic!("unexpected volume list response: {other:?}"),
    }
}

#[test]
fn helper_answers_hello_on_a_named_pipe() {
    let (_helper, mut conn) = start_helper("hello");

    let hello = conn.capabilities();
    assert_eq!(hello.protocol, PROTOCOL_VERSION);
    assert_eq!(hello.protocol, "1.0.0");
    for present in [
        Capability::Lifecycle,
        Capability::Handles,
        Capability::Volumes,
        Capability::Wait,
    ] {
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
fn helper_serves_volumes_without_a_driver() {
    let (helper, mut conn) = start_helper("volumes");
    assert!(list_volumes(&mut conn).is_empty());

    // An owned volume: created under the private NANOSB_HOME.
    let owned = VolumeSpec {
        name: "win-vol".into(),
        dir: None,
        disk_image: None,
        fstype: None,
        quota_bytes: None,
    };
    match conn
        .call(&Request::VolumeCreate(VolumeCreateSpec {
            name: None,
            volume: owned,
        }))
        .expect("volume create")
    {
        Response::Volume(v) => {
            assert_eq!(v.name, "win-vol");
            let dir = PathBuf::from(v.dir.expect("dir-backed"));
            assert!(
                dir.starts_with(helper.dir.join("home")),
                "{}",
                dir.display()
            );
            assert!(dir.is_dir(), "{}", dir.display());
        }
        other => panic!("unexpected volume create response: {other:?}"),
    }

    // A volume pinned to an external dir: remove must leave that dir alone.
    let external = helper.dir.join("external");
    let pinned = VolumeSpec {
        name: "win-pinned".into(),
        dir: Some(external.to_string_lossy().into_owned()),
        disk_image: None,
        fstype: None,
        quota_bytes: None,
    };
    conn.call(&Request::VolumeCreate(VolumeCreateSpec {
        name: None,
        volume: pinned,
    }))
    .expect("pinned volume create");
    assert_eq!(list_volumes(&mut conn), ["win-pinned", "win-vol"]);

    match conn
        .call(&Request::VolumeGet(VolumeRef {
            name: None,
            volume: "win-vol".into(),
        }))
        .expect("volume get")
    {
        Response::Volume(v) => assert_eq!(v.name, "win-vol"),
        other => panic!("unexpected volume get response: {other:?}"),
    }

    for name in ["win-vol", "win-pinned"] {
        conn.call(&Request::VolumeRemove(VolumeRef {
            name: None,
            volume: name.into(),
        }))
        .expect("volume remove");
    }
    assert!(list_volumes(&mut conn).is_empty());
    assert!(external.is_dir(), "pinned dir was deleted");

    let (code, message) = error_code(conn.call(&Request::VolumeGet(VolumeRef {
        name: None,
        volume: "win-vol".into(),
    })));
    assert_eq!(code, ErrorCode::NotFound, "{message}");
}
