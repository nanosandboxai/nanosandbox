//! `nanosb apply` against a sandbox whose supervisor recorded the config hash:
//! env values (boot env) and front-end labels are not part of the hash, so a
//! running sandbox with the same config is `unchanged`, not recreated.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

fn write_state(dir: &Path, hash: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let state = serde_json::json!({
        "sandbox_name": "web", "state": "running", "pid": null, "exit_code": null,
        "started_at": "t", "config_hash": hash, "supervisor_pid": null
    });
    std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
}

/// A live supervisor's control endpoint: every connect is accepted, as its
/// loop does (a Windows pipe instance takes one client per accept; a Unix
/// socket would queue them). Served until the test process exits.
fn serve(path: &Path) {
    let listener = nanosb_platform::local::LocalListener::bind(path).unwrap();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            if conn.is_err() {
                break;
            }
        }
    });
}

/// The folder of the sandbox `web`, spelled as the program does: its config names
/// files in it (the exec channel, Docker's disk), so the hash depends on that.
fn web(home: &Path) -> PathBuf {
    let folders = [".nanosandbox", "sandboxes", "web"];
    folders
        .iter()
        .fold(home.to_path_buf(), |dir, f| dir.join(f))
}

fn dry_run(home: &Path, file: &Path) -> String {
    dry_run_in(home, home.join(".nanosandbox").as_os_str(), file)
}

/// [`dry_run`] with `NANOSB_HOME` as `nanosb_home`.
fn dry_run_in(home: &Path, nanosb_home: &OsStr, file: &Path) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_nanosb"))
        .args(["apply", "--dry-run", "-f"])
        .arg(file)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("NANOSB_HOME", nanosb_home)
        .env("NANOSB_REGISTRY_PATH", home.join("no-registry"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn apply_keeps_a_running_sandbox_with_env_unchanged() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("sandbox.yml");
    std::fs::write(
        &file,
        "sandboxes:\n  web:\n    image: alpine\n    env:\n      API_KEY: sekret\n",
    )
    .unwrap();
    let configs = sandbox::load_sandbox_files(std::slice::from_ref(&file)).unwrap();
    let dir = web(home.path());
    let plan = nanosb_host::apply::plan_apply(&configs[0].1, &dir, false).unwrap();
    assert!(plan.boot_env_json.contains("sekret"));

    // The hash the supervisor records for the config_json apply hands it.
    write_state(&dir, &nanosb_host::apply::config_hash(&plan.config_json));
    serve(&dir.join("control.sock"));
    let out = dry_run(home.path(), &file);
    assert!(out.contains("unchanged") && out.contains("web"), "{out}");

    // A real config change is still a recreate.
    std::fs::write(
        &file,
        "sandboxes:\n  web:\n    image: alpine\n    cpus: 3\n    env:\n      API_KEY: sekret\n",
    )
    .unwrap();
    let out = dry_run(home.path(), &file);
    assert!(out.contains("recreated"), "{out}");
}

#[test]
fn apply_after_upgrade_keeps_a_running_sandbox_with_a_legacy_hash() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("sandbox.yml");
    std::fs::write(&file, "sandboxes:\n  web:\n    image: alpine\n").unwrap();
    let configs = sandbox::load_sandbox_files(std::slice::from_ref(&file)).unwrap();
    let dir = web(home.path());
    let plan = nanosb_host::apply::plan_apply(&configs[0].1, &dir, false).unwrap();
    // A supervisor from before the upgrade hashed the raw config_json.
    write_state(&dir, &nanosb_host::apply::sha256_hex(&plan.config_json));
    serve(&dir.join("control.sock"));
    let out = dry_run(home.path(), &file);
    assert!(out.contains("unchanged"), "{out}");
}

/// A home that is spelled with other separators (Git Bash gives a program `C:/x`,
/// PowerShell `C:\x`) is the same one: its running sandboxes stay as they are, also
/// one whose config names more files of its folder.
#[test]
fn apply_keeps_a_running_sandbox_however_its_home_is_spelled() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("sandbox.yml");
    let text = "sandboxes:\n  web:\n    image: alpine\n    docker:\n      enabled: true\n";
    std::fs::write(&file, text).unwrap();
    let configs = sandbox::load_sandbox_files(std::slice::from_ref(&file)).unwrap();
    let dir = web(home.path());
    let plan = nanosb_host::apply::plan_apply(&configs[0].1, &dir, false).unwrap();
    assert!(plan.config_json.contains("exec.sock") && plan.config_json.contains("docker-data.img"));
    write_state(&dir, &plan.desired_hash);
    serve(&dir.join("control.sock"));
    let nanosb_home = home.path().join(".nanosandbox");
    let mut spelled = vec![nanosb_home.clone().into_os_string()];
    if cfg!(windows) {
        spelled.push(nanosb_home.to_str().unwrap().replace('\\', "/").into());
    }
    for nanosb_home in spelled {
        let out = dry_run_in(home.path(), &nanosb_home, &file);
        assert!(out.contains("unchanged"), "{nanosb_home:?}: {out}");
    }
}

/// Where the file system ignores case, `Web` is the sandbox that a file calls
/// `web`, and `--prune` keeps it; where it doesn't, it is another one.
#[test]
fn prune_keeps_a_sandbox_whose_name_has_other_letter_case() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("sandbox.yml");
    std::fs::write(&file, "sandboxes:\n  web:\n    image: alpine\n").unwrap();
    let sandboxes = home.path().join(".nanosandbox/sandboxes");
    for name in ["Web", "gone"] {
        let dir = sandboxes.join(name);
        write_state(&dir, "h");
        std::fs::write(dir.join("config.json"), "{}").unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_nanosb"))
        .args(["apply", "--dry-run", "--prune", "-f"])
        .arg(&file)
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("NANOSB_HOME", home.path().join(".nanosandbox"))
        .env("NANOSB_REGISTRY_PATH", home.path().join("no-registry"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let out = String::from_utf8(out.stdout).unwrap();
    let pruned = |name: &str| {
        let line = out.lines().find(|l| l.contains(name));
        line.is_some_and(|l| l.starts_with("deleted"))
    };
    assert!(pruned("gone"), "{out}");
    let same = sandboxes.join("web").exists();
    assert_eq!(pruned("Web"), !same, "{out}");
}

/// `--prune` never deletes a sandbox whose work its project lacks: it says so
/// and fails, as `nanosb rm` does.
#[test]
fn prune_keeps_a_sandbox_with_unsaved_work() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("sandbox.yml");
    std::fs::write(&file, "sandboxes: {}\n").unwrap();
    let sandboxes = home.path().join(".nanosandbox/sandboxes");
    for name in ["held", "gone"] {
        let dir = sandboxes.join(name);
        write_state(&dir, "h");
        std::fs::write(dir.join("config.json"), "{}").unwrap();
    }
    let record = r#"{"run":"t","state":"unsaved","why":"the disk was full"}"#;
    std::fs::write(sandboxes.join("held/work.json"), record).unwrap();
    let apply = |more: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_nanosb"))
            .args(["apply", "--prune", "-f"])
            .arg(&file)
            .args(more)
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .env("NANOSB_HOME", home.path().join(".nanosandbox"))
            .env("NANOSB_REGISTRY_PATH", home.path().join("no-registry"))
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        (out.status.success(), text)
    };
    let row = |out: &str, name: &str| {
        let line = out.lines().find(|l| l.contains(name)).unwrap_or_default();
        line.to_string()
    };
    let (ok, out) = apply(&["--dry-run"]);
    assert!(ok, "{out}");
    assert!(row(&out, "held").starts_with("kept"), "{out}");
    assert!(row(&out, "gone").starts_with("deleted"), "{out}");
    let (ok, out) = apply(&[]);
    assert!(!ok, "{out}");
    let held = row(&out, "held");
    assert!(
        held.starts_with("error") && held.contains("the disk was full"),
        "{out}"
    );
    assert!(held.contains("nanosb rm --discard-unsaved held"), "{out}");
    assert!(sandboxes.join("held/work.json").exists());
    assert!(!sandboxes.join("gone").exists(), "{out}");
}
