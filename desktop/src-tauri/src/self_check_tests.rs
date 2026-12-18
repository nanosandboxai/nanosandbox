//! Tests for `self_check` (temp dirs and fake helpers only).

use super::*;
use std::sync::{Arc, Mutex};

use nanosb_client::testserver::FakeHelper;
use nanosb_protocol::PROTOCOL_VERSION;

use crate::error::ApiError;

const PID: i32 = 4242;

fn args(list: &[&str]) -> Vec<OsString> {
    list.iter().map(OsString::from).collect()
}

#[test]
fn the_flag_selects_the_self_check() {
    assert!(
        parse(args(&["nanosb-desktop"])).is_none(),
        "a normal launch"
    );
    assert!(parse(args(&["nanosb-desktop", "--other"])).is_none());
    assert_eq!(
        parse(args(&["nanosb-desktop", FLAG])),
        Some(Ok(None)),
        "report to stdout only"
    );
    assert_eq!(
        parse(args(&["nanosb-desktop", FLAG, "C:\\dev\\out é.json"])),
        Some(Ok(Some(PathBuf::from("C:\\dev\\out é.json"))))
    );
    assert!(matches!(
        parse(args(&["nanosb-desktop", FLAG, "a", "b"])),
        Some(Err(_))
    ));
    assert_eq!(
        parse(args(&["nanosb-desktop", "out.json", FLAG])),
        Some(Ok(Some(PathBuf::from("out.json")))),
        "the flag anywhere"
    );
    for bad in [
        vec!["nanosb-desktop", "--self-check=out.json"],
        vec!["nanosb-desktop", FLAG, FLAG],
        vec!["nanosb-desktop", FLAG, "--verbose"],
    ] {
        assert!(matches!(parse(args(&bad)), Some(Err(_))), "{bad:?}");
    }
    assert_eq!(
        from_args(args(&["nanosb-desktop", FLAG, "a", "b"])),
        Some(2),
        "bad arguments"
    );
    assert_eq!(from_args(args(&["nanosb-desktop"])), None);
}

#[test]
fn resources_are_found_where_tauri_puts_them() {
    let exe = Path::new("/apps/Nanosandbox.app/Contents/MacOS/nanosb-desktop");
    let dir = resource_dir_of(exe).unwrap();
    if cfg!(windows) {
        assert_eq!(dir, exe.parent().unwrap(), "beside the exe");
    } else if cfg!(target_os = "macos") {
        assert_eq!(dir, exe.parent().unwrap().join("../Resources"));
    } else {
        assert!(dir.ends_with("lib/Nanosandbox") || dir.ends_with("usr/lib/Nanosandbox"));
    }
}

fn put(path: &Path, body: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

const ELF: &[u8] = b"\x7fELF-fake";

/// A bundle in this platform's layout whose files pass the pre-flight
/// checks (ELF / PE magic), helper version 0.4.0.
fn host_bundle(root: &Path) -> Bundle {
    let app = root.join("App é");
    let res = app.join(bundled::RESOURCE_SUBDIR);
    let helper = app.join(runtime_mgr::RUNTIME_EXE);
    put(&helper, b"helper\nv=0.4.0\n");
    if cfg!(windows) {
        put(&app.join("gvproxy.exe"), b"MZ-gvproxy");
        put(&res.join("bin/krun.dll"), b"MZ-krun");
        put(&res.join("bin/libkrunfw.dll"), b"MZ-fw");
        put(&res.join("bin/krun-init"), ELF);
        put(&res.join("bin/exec-agent"), ELF);
    } else {
        put(&app.join("gvproxy"), b"gvproxy");
        put(&res.join("libs").join(crate::preflight::LIBKRUNFW), ELF);
        put(&res.join("guest-bin/exec-agent"), ELF);
        put(&res.join("entitlements.plist"), b"plist");
    }
    Bundle {
        helper,
        sidecar_dir: app,
        resources: res,
        layout: bundled::Layout::HOST,
    }
}

/// `version_of` reading `v=<version>` from the file itself, so a copy
/// reports the version it was copied with.
fn version_in_body(exe: &Path) -> Option<String> {
    std::fs::read_to_string(exe)
        .ok()?
        .lines()
        .find_map(|l| l.strip_prefix("v=").map(str::to_string))
}

/// The app's version folder in [`cfg`].
fn own_dir(root: &Path) -> PathBuf {
    root.join("home")
        .join("desktop")
        .join("runtime")
        .join("0.4.0")
}

/// As `RuntimeCfg::from_env` with the app's own version folder.
fn cfg(root: &Path) -> runtime_mgr::RuntimeCfg {
    runtime_mgr::RuntimeCfg {
        helper_socket: root.join("home/desktop/helper.sock"),
        nanosb_home: root.join("home"),
        runtime_bin_env: None,
        path_env: Some(OsString::new()),
        runtime_dir: Some(own_dir(root)),
        probe_timeout: Duration::from_millis(300),
        spawn_wait: Duration::from_millis(500),
        version_of: version_in_body,
        preflight: |_, _| crate::preflight::Report::default(),
        running_sandboxes: |_| 0,
        versions_in_use: |_| Some(Vec::new()),
        free_bytes: |_| None,
        machine_problems: Vec::new,
        host_checks: || ("macOS 15.2 · arm64".into(), Vec::new()),
        file_checks: |_| Vec::new(),
    }
}

/// Starts a fake helper (pid [`PID`]) on the socket, or fails.
#[derive(Default)]
struct Spawn {
    fail: bool,
    spawned: Mutex<Vec<PathBuf>>,
    running: Arc<Mutex<Vec<FakeHelper>>>,
}

impl Spawner for Spawn {
    fn spawn(&self, exe: &Path, socket: &Path, _log: &Path) -> std::io::Result<SpawnedHelper> {
        self.spawned.lock().unwrap().push(exe.to_path_buf());
        if self.fail {
            return Err(std::io::Error::other("cannot start"));
        }
        let h = FakeHelper::bind(socket.to_path_buf(), PROTOCOL_VERSION, "0.4.0");
        self.running.lock().unwrap().push(h);
        Ok(SpawnedHelper::with_pid(PID))
    }
}

/// Stops the spawner's helpers; `.1` is what `other_clients` answers.
struct Stop(Arc<Mutex<Vec<FakeHelper>>>, Option<usize>);

impl Stopper for Stop {
    fn stop(&self, _socket: &Path) -> Result<(), ApiError> {
        self.0.lock().unwrap().clear();
        Ok(())
    }
    fn serving_pid(&self, socket: &Path) -> Option<i32> {
        runtime_mgr::is_listening(socket, Duration::from_millis(200)).then_some(PID)
    }
    fn other_clients(&self, _socket: &Path, _helper_pid: i32) -> Option<usize> {
        self.1
    }
}

#[test]
fn a_bundled_runtime_is_installed_started_from_its_version_folder_and_stopped_again() {
    let tmp = tempfile::tempdir().unwrap();
    let bundle = host_bundle(tmp.path());
    let c = cfg(tmp.path());
    let home = c.nanosb_home.clone();
    let socket = c.helper_socket.clone();
    let mon = monitor_for(c, Some(bundle));
    let sp = Spawn::default();
    let st = Stop(Arc::clone(&sp.running), Some(0));
    let report = check(&mon, &sp, &st);
    assert!(report.ok, "{report:#?}");
    let installed = own_dir(tmp.path())
        .join("bin")
        .join(runtime_mgr::RUNTIME_EXE);
    assert_eq!(report.runtime_dir.as_ref(), Some(&own_dir(tmp.path())));
    assert!(
        !home.join("bin").exists(),
        "nothing in the CLI's $NANOSB_HOME/bin"
    );
    assert_eq!(
        sp.spawned.lock().unwrap().as_slice(),
        std::slice::from_ref(&installed)
    );
    let status = report.status.as_ref().unwrap();
    assert_eq!(status.runtime_exe.as_ref(), Some(&installed));
    assert_eq!(status.runtime_version, "0.4.0");
    assert!(report.answered);
    assert!(report.differing.is_empty());
    assert!(report.bin.contains(&runtime_mgr::RUNTIME_EXE.to_string()));
    if cfg!(windows) {
        for f in [
            "gvproxy.exe",
            "krun.dll",
            "libkrunfw.dll",
            "krun-init",
            "exec-agent",
        ] {
            assert!(report.bin.contains(&f.to_string()), "{f}: {:?}", report.bin);
        }
    }
    assert_eq!(
        report.bundle.as_ref().unwrap().version.as_deref(),
        Some("0.4.0")
    );
    assert!(report.helper_stopped, "the helper it started");
    assert!(!runtime_mgr::is_listening(
        &socket,
        Duration::from_millis(200)
    ));
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["ok"], true);
}

#[test]
fn a_helper_that_does_not_start_fails_the_check() {
    let tmp = tempfile::tempdir().unwrap();
    let bundle = host_bundle(tmp.path());
    let mon = monitor_for(cfg(tmp.path()), Some(bundle));
    let sp = Spawn {
        fail: true,
        ..Spawn::default()
    };
    let st = Stop(Arc::clone(&sp.running), Some(0));
    let report = check(&mon, &sp, &st);
    assert!(!report.ok);
    assert!(!report.answered);
    assert!(!report.helper_stopped);
    assert!(
        report
            .failures
            .iter()
            .any(|f| f.starts_with("the runtime is not running")),
        "{:?}",
        report.failures
    );
    // The install itself went through.
    assert!(report.differing.is_empty(), "{:?}", report.differing);
}

#[test]
fn a_missing_runtime_file_fails_the_check() {
    let tmp = tempfile::tempdir().unwrap();
    let bundle = host_bundle(tmp.path());
    // The bundle lacks the exec agent: nothing installs it.
    let agent = if cfg!(windows) {
        bundle.resources.join("bin/exec-agent")
    } else {
        bundle.resources.join("guest-bin/exec-agent")
    };
    std::fs::remove_file(agent).unwrap();
    let mon = monitor_for(cfg(tmp.path()), Some(bundle));
    let sp = Spawn::default();
    let st = Stop(Arc::clone(&sp.running), Some(0));
    let report = check(&mon, &sp, &st);
    assert!(!report.ok);
    assert!(report.answered, "the helper itself runs");
    assert!(
        report.failures.iter().any(|f| f.contains("exec-agent")),
        "{:?}",
        report.failures
    );
}

#[test]
fn a_helper_found_running_is_left_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let bundle = host_bundle(tmp.path());
    let c = cfg(tmp.path());
    std::fs::create_dir_all(c.helper_socket.parent().unwrap()).unwrap();
    let other = FakeHelper::bind(c.helper_socket.clone(), PROTOCOL_VERSION, "0.4.0");
    let socket = c.helper_socket.clone();
    let mon = monitor_for(c, Some(bundle));
    let sp = Spawn::default();
    let st = Stop(Arc::new(Mutex::new(Vec::new())), Some(0));
    let report = check(&mon, &sp, &st);
    assert!(report.answered);
    assert!(!report.helper_stopped, "not the check's own");
    assert_eq!(sp.spawned.lock().unwrap().len(), 0);
    assert!(runtime_mgr::is_listening(
        &socket,
        Duration::from_millis(200)
    ));
    drop(other);
}

/// With other clients unknown (Windows, Linux), the quit rule leaves the
/// helper the check started running; its pid is in the report.
#[test]
fn the_check_leaves_its_helper_running_when_other_clients_are_unknown() {
    let tmp = tempfile::tempdir().unwrap();
    let bundle = host_bundle(tmp.path());
    let c = cfg(tmp.path());
    let socket = c.helper_socket.clone();
    let mon = monitor_for(c, Some(bundle));
    let sp = Spawn::default();
    let st = Stop(Arc::clone(&sp.running), None);
    let report = check(&mon, &sp, &st);
    assert!(report.ok, "{report:#?}");
    assert!(!report.helper_stopped);
    assert_eq!(report.helper_pid, Some(PID));
    assert!(report
        .helper_left
        .as_deref()
        .unwrap()
        .contains("cannot tell"));
    assert!(runtime_mgr::is_listening(
        &socket,
        Duration::from_millis(200)
    ));
    assert_eq!(exit_status(&report), 0);
}

#[test]
fn a_build_without_a_bundle_fails_the_check() {
    let tmp = tempfile::tempdir().unwrap();
    let c = cfg(tmp.path());
    // A helper from an earlier install answers.
    let home_bin = c.nanosb_home.join("bin");
    put(&home_bin.join(runtime_mgr::RUNTIME_EXE), b"old");
    let mon = monitor_for(c, None);
    let sp = Spawn::default();
    let st = Stop(Arc::clone(&sp.running), Some(0));
    let report = check(&mon, &sp, &st);
    assert!(!report.ok);
    assert!(
        report
            .failures
            .iter()
            .any(|f| f.contains("carries no bundled runtime")),
        "{:?}",
        report.failures
    );
}

/// A bundle missing a required file fails even when the version folder
/// already holds an older copy of it.
#[test]
fn an_incomplete_bundle_fails_the_check() {
    let tmp = tempfile::tempdir().unwrap();
    let bundle = host_bundle(tmp.path());
    let c = cfg(tmp.path());
    // Install the complete set first.
    {
        let mon = monitor_for(c.clone(), Some(bundle.clone()));
        let sp = Spawn::default();
        let st = Stop(Arc::clone(&sp.running), Some(0));
        assert!(check(&mon, &sp, &st).ok);
    }
    // Joined per component, as the bundle names it (no `/` on Windows).
    let gone = if cfg!(windows) {
        bundle.resources.join("bin").join("krun.dll")
    } else {
        bundle.resources.join("guest-bin").join("exec-agent")
    };
    std::fs::remove_file(&gone).unwrap();
    let mon = monitor_for(c, Some(bundle));
    let sp = Spawn::default();
    let st = Stop(Arc::clone(&sp.running), Some(0));
    let report = check(&mon, &sp, &st);
    assert!(!report.ok);
    assert!(
        report
            .failures
            .iter()
            .any(|f| f.contains("incomplete") && f.contains(&gone.display().to_string())),
        "{:?}",
        report.failures
    );
}

/// The app's runtime installed beside an older version whose helper (an
/// earlier app's, still serving) runs: that helper keeps serving (never
/// stopped), its version folder stays, and the check exits 4.
#[test]
fn an_update_under_a_running_helper_waits_for_its_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let bundle = host_bundle(tmp.path());
    let c = cfg(tmp.path());
    let home = c.nanosb_home.clone();
    // The previous version's folder, whose helper (0.3.0) runs.
    let previous = home.join("desktop").join("runtime").join("0.3.0");
    put(
        &previous.join("bin").join(runtime_mgr::RUNTIME_EXE),
        b"helper-old\nv=0.3.0\n",
    );
    let other = FakeHelper::bind(c.helper_socket.clone(), PROTOCOL_VERSION, "0.3.0");
    let mon = monitor_for(c, Some(bundle));
    let sp = Spawn::default();
    let st = Stop(Arc::new(Mutex::new(Vec::new())), Some(0));
    let report = check(&mon, &sp, &st);
    assert!(report.update_pending, "{report:#?}");
    assert!(report.answered);
    assert_eq!(sp.spawned.lock().unwrap().len(), 0, "nothing started");
    assert!(report.differing.is_empty(), "installed beside it");
    assert!(previous.is_dir(), "kept until a restart");
    assert_eq!(exit_status(&report), 4);
    drop(other);
}
