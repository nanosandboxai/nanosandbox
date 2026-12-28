//! `nanosb apply` against a sandbox whose supervisor recorded the config hash:
//! env values (boot env) and front-end labels are not part of the hash, so a
//! running sandbox with the same config is `unchanged`, not recreated.

#[cfg(unix)]
#[allow(dead_code)]
#[path = "../crates/client/tests/upgrade/pty.rs"]
mod pty;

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

/// `nanosb <args>` in the folder `cwd`: whether it went well, and all it said.
fn nanosb_in(home: &Path, cwd: &Path, args: &[&str]) -> (bool, String) {
    let stub = home.join("supervisor.sh");
    let out = Command::new(env!("CARGO_BIN_EXE_nanosb"))
        .args(args)
        .current_dir(cwd)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("NANOSB_HOME", home.join(".nanosandbox"))
        .env("NANOSB_REGISTRY_PATH", home.join("no-registry"))
        .env("NANOSB_BINARY_PATH", stub)
        .output()
        .unwrap();
    let said = [out.stdout, out.stderr].concat();
    (
        out.status.success(),
        String::from_utf8_lossy(&said).into_owned(),
    )
}

/// A sandbox.yml with the project path `project` (none: the file's folder) and a
/// mount of `host`.
fn relative_file(project: Option<&str>, host: &str) -> String {
    let project = project.map_or("{}".into(), |p| format!("{{ path: {p} }}"));
    format!(
        "sandboxes:\n  web:\n    image: alpine\n    project: {project}\n    mounts:\n      - {{ host: {host}, container: /data }}\n"
    )
}

/// `work/sandbox.yml` ([`relative_file`]) with its folders, the folder of its
/// sandbox, and the config an apply of it saves.
fn relative(home: &Path, project: Option<&str>, host: &str) -> (PathBuf, PathBuf, String) {
    let work = home.join("work");
    for dir in ["app", "data", "other/app"] {
        std::fs::create_dir_all(work.join(dir)).unwrap();
    }
    let file = work.join("sandbox.yml");
    std::fs::write(&file, relative_file(project, host)).unwrap();
    let configs = sandbox::load_sandbox_files(std::slice::from_ref(&file)).unwrap();
    let dir = web(home);
    let plan = nanosb_host::apply::plan_apply(&configs[0].1, &dir, false).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    (work, dir, plan.config_json)
}

fn record(dir: &Path, config: &str, manifest: &str) {
    let deploy = serde_json::json!({ "config_json": config, "extra_mounts_json": "[]" });
    std::fs::write(dir.join("deploy.json"), deploy.to_string()).unwrap();
    std::fs::write(dir.join("config.json"), config).unwrap();
    let origin = serde_json::json!({ "source": "manifest", "manifest_path": manifest });
    std::fs::write(dir.join("origin.json"), origin.to_string()).unwrap();
}

/// `config` ([`relative`]) as versions before saved it when the file was named
/// `manifest`: the paths as they are in the file, after the folder as named.
fn before(config: &str, manifest: &str, project: Option<&str>, host: &str) -> String {
    let named = Path::new(manifest).parent().unwrap();
    let now: serde_json::Value = serde_json::from_str(config).unwrap();
    let project = project.map_or(named.to_path_buf(), |p| named.join(p));
    let mut old = config.to_string();
    for (key, now, then) in [
        ("path", &now["project"]["path"], project),
        (
            "host_path",
            &now["mounts"][0]["host_path"],
            named.join(host),
        ),
    ] {
        let now = format!("\"{key}\":{now}");
        assert_eq!(old.matches(&now).count(), 1, "{now} in {old}");
        old = old.replace(&now, &format!("\"{key}\":{}", serde_json::json!(then)));
    }
    old
}

/// Every way to name `work/sandbox.yml`: from which folder, and how.
fn ways(home: &Path, work: &Path) -> Vec<(PathBuf, String)> {
    let mut ways: Vec<(PathBuf, String)> = Vec::new();
    for named in ["sandbox.yml", "./sandbox.yml", "../work/sandbox.yml", "."] {
        ways.push((work.to_path_buf(), named.into()));
    }
    for named in ["work/sandbox.yml", "work", "./work/app/../sandbox.yml"] {
        ways.push((home.to_path_buf(), named.into()));
    }
    let whole = work.join("sandbox.yml").to_str().unwrap().to_string();
    ways.push((home.to_path_buf(), whole));
    ways
}

const PATHS: [(Option<&str>, &str); 5] = [
    (Some("./app"), "./data"),
    (Some("."), "data"),
    (Some("./"), "."),
    (Some("app/.."), "./"),
    (None, "../work/data"),
];

/// The same file with relative paths in it is the same however it is named.
#[test]
fn apply_keeps_a_running_sandbox_however_its_file_is_named() {
    for (project, host) in PATHS {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let (work, dir, config) = relative(home, project, host);
        record(&dir, &config, work.join("sandbox.yml").to_str().unwrap());
        write_state(&dir, &nanosb_host::apply::config_hash(&config));
        serve(&dir.join("control.sock"));
        for (cwd, file) in ways(home, &work) {
            let (ok, out) = nanosb_in(home, &cwd, &["apply", "--dry-run", "-f", &file]);
            assert!(ok && out.contains("unchanged"), "{project:?} {file}: {out}");
        }
    }
}

/// Earlier versions saved a relative path with the folder as the file was named.
/// That is the same config: an update makes no sandbox again.
#[test]
fn apply_after_upgrade_keeps_a_sandbox_with_relative_paths() {
    use nanosb_host::apply::{config_hash, sha256_hex};
    let mut manifests = vec![
        "sandbox.yml",
        "./sandbox.yml",
        "work/sandbox.yml",
        "../work/sandbox.yml",
    ];
    if cfg!(unix) {
        manifests.push("link/sandbox.yml");
    }
    for (project, host) in PATHS {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let (work, dir, config) = relative(home, project, host);
        #[cfg(unix)]
        std::os::unix::fs::symlink("work", home.join("link")).unwrap();
        serve(&dir.join("control.sock"));
        for manifest in &manifests {
            let old = before(&config, manifest, project, host);
            assert_ne!(old, config);
            record(&dir, &old, manifest);
            for hash in [config_hash(&old), sha256_hex(&old)] {
                write_state(&dir, &hash);
                let mut ways = ways(home, &work);
                if cfg!(unix) {
                    ways.push((home.to_path_buf(), "link/sandbox.yml".into()));
                }
                for (cwd, file) in ways {
                    let (ok, out) = nanosb_in(home, &cwd, &["apply", "--dry-run", "-f", &file]);
                    assert!(
                        ok && out.contains("unchanged"),
                        "{project:?} {manifest}, {file}: {out}"
                    );
                }
            }
            // Another folder is a change, also one that ends the same.
            let file = work.join("sandbox.yml");
            std::fs::write(&file, relative_file(Some("./other/app"), host)).unwrap();
            let (_, out) = nanosb_in(home, &work, &["apply", "--dry-run"]);
            assert!(out.contains("recreated"), "{project:?} {manifest}: {out}");
            std::fs::write(&file, relative_file(project, host)).unwrap();
        }
    }
}

/// Nor is it the file of the same name in another folder.
#[test]
fn a_file_in_another_folder_is_another_one() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let (project, host, manifest) = (Some("./app"), "./data", "work/sandbox.yml");
    let (work, dir, config) = relative(home, project, host);
    let old = before(&config, manifest, project, host);
    record(&dir, &old, manifest);
    write_state(&dir, &nanosb_host::apply::config_hash(&old));
    std::fs::rename(&work, home.join("elsewhere")).unwrap();
    let args = ["apply", "--dry-run", "-f", "elsewhere/sandbox.yml"];
    let (_, out) = nanosb_in(home, home, &args);
    assert!(out.contains("recreated"), "{out}");
}

/// A record with a relative path does not say which folder that is: a restart in
/// another folder never takes what has the same name there. The user says which
/// one it is, and what is saved then is what an apply saves.
#[test]
fn a_restart_takes_a_relative_path_only_from_the_folder_it_is_told() {
    let home = tempfile::tempdir().unwrap();
    // (As a current folder is named: a link above it is followed.)
    let home = &nanosb_platform::path::simplify(&home.path().canonicalize().unwrap());
    let started = home.join("started");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let stub = home.join("supervisor.sh");
        let script = format!("#!/bin/sh\nprintf '%s' \"$3\" > '{}'\n", started.display());
        std::fs::write(&stub, script).unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let another = home.join("another");
    std::fs::create_dir_all(another.join("app")).unwrap();
    let stopped = r#"{"sandbox_name":"web","state":"stopped","pid":null,"exit_code":0,"started_at":"t","config_hash":"h"}"#;
    for (project, host) in PATHS {
        let (work, dir, config) = relative(home, project, host);
        let work_name = work.to_str().unwrap().to_string();
        for (manifest, folder) in [
            ("sandbox.yml", "work"),
            ("./sandbox.yml", work_name.as_str()),
            ("work/sandbox.yml", "."),
            ("../work/sandbox.yml", "another"),
        ] {
            let old = before(&config, manifest, project, host);
            let old_value: serde_json::Value = serde_json::from_str(&old).unwrap();
            let mounts = serde_json::json!([{
                "tag": "p", "host_path": old_value["project"]["path"],
                "target": "/home/developer", "readonly": false,
            }]);
            record(&dir, &old, manifest);
            let deploy =
                serde_json::json!({ "config_json": old, "extra_mounts_json": mounts.to_string() });
            std::fs::write(dir.join("deploy.json"), deploy.to_string()).unwrap();
            std::fs::write(dir.join("state.json"), stopped).unwrap();
            for cwd in [&another, &work, &home.to_path_buf()] {
                let (ok, out) = nanosb_in(home, cwd, &["restart", "web"]);
                let took = std::fs::read_to_string(&started);
                assert!(took.is_err(), "it was started with {took:?}: {out}");
                assert!(
                    !ok && out.contains("`nanosb restart --from <folder> web`"),
                    "{out}"
                );
            }
            // A folder without them: nothing is changed.
            let empty = home.join("empty");
            std::fs::create_dir_all(&empty).unwrap();
            if project.is_some() && manifest == "sandbox.yml" && host.contains("data") {
                let (ok, out) = nanosb_in(home, &empty, &["restart", "--from", ".", "web"]);
                assert!(!ok && out.contains("nothing was changed"), "{out}");
                let kept = std::fs::read_to_string(dir.join("deploy.json")).unwrap();
                assert_eq!(kept, deploy.to_string());
            }
            let (_, out) = nanosb_in(home, home, &["restart", "--from", folder, "web"]);
            let saved: serde_json::Value =
                serde_json::from_slice(&std::fs::read(dir.join("deploy.json")).unwrap()).unwrap();
            let saved_config = saved["config_json"].as_str().unwrap();
            let what = format!("{project:?} {manifest}: {out}");
            assert_eq!(
                nanosb_host::apply::config_hash(saved_config),
                nanosb_host::apply::config_hash(&config),
                "{what}\n{saved_config}\n{config}"
            );
            let now: serde_json::Value = serde_json::from_str(&config).unwrap();
            let mounts: serde_json::Value =
                serde_json::from_str(saved["extra_mounts_json"].as_str().unwrap()).unwrap();
            assert_eq!(mounts[0]["host_path"], now["project"]["path"], "{what}");
            if cfg!(unix) {
                let took = std::fs::read_to_string(&started).expect(&what);
                assert_eq!(took, saved_config, "{what}");
                std::fs::remove_file(&started).unwrap();
            }
            // The start wrote no state: that is no reason to make it again.
            let old_hash = nanosb_host::apply::config_hash(&old);
            for hash in [&old_hash, &nanosb_host::apply::config_hash(saved_config)] {
                let state = stopped.replace(r#""h""#, &format!("\"{hash}\""));
                std::fs::write(dir.join("state.json"), state).unwrap();
                let (_, out) = nanosb_in(home, &work, &["apply", "--dry-run"]);
                assert!(out.contains("started"), "{what} {out}");
            }
        }
    }
}

/// `.` is in every folder: which one was taken is said, one without the file it was
/// applied from only on the user's word, and another `--from` corrects the first.
#[test]
fn a_wrong_folder_for_the_relative_paths_is_noticed_and_corrected() {
    let home = tempfile::tempdir().unwrap();
    let home = &nanosb_platform::path::simplify(&home.path().canonicalize().unwrap());
    let (work, dir, config) = relative(home, Some("."), ".");
    let wrong = home.join("wrong");
    std::fs::create_dir_all(&wrong).unwrap();
    record(
        &dir,
        &before(&config, "sandbox.yml", Some("."), "."),
        "sandbox.yml",
    );
    let stopped = r#"{"sandbox_name":"web","state":"stopped","pid":null,"exit_code":0,"started_at":"t","config_hash":"h"}"#;
    std::fs::write(dir.join("state.json"), stopped).unwrap();
    let project = || {
        let deploy = std::fs::read(dir.join("deploy.json")).unwrap();
        let deploy: serde_json::Value = serde_json::from_slice(&deploy).unwrap();
        let config: serde_json::Value =
            serde_json::from_str(deploy["config_json"].as_str().unwrap()).unwrap();
        PathBuf::from(config["project"]["path"].as_str().unwrap())
    };
    let from = |more: &[&str]| {
        let args = [&["restart", "web", "--from"], more].concat();
        nanosb_in(home, home, &args).1
    };
    let out = from(&["wrong"]);
    assert!(
        out.contains("may be the wrong folder") && out.contains("--yes"),
        "{out}"
    );
    assert_eq!(project(), Path::new("."), "{out}");
    let out = from(&["wrong", "--yes"]);
    assert!(
        out.contains(&format!(". is {}", wrong.join(".").display())),
        "{out}"
    );
    assert_eq!(project(), wrong);
    let out = from(&["work"]);
    assert_eq!(project(), work, "{out}");
    let saved = std::fs::read_to_string(dir.join("config.json")).unwrap();
    let hash = nanosb_host::apply::config_hash;
    assert_eq!(hash(&saved), hash(&config));
}

/// An apply that recreates a sandbox which v0.3.0 has running deletes its root with it:
/// the dry run says so, while the files can still be copied, and in a terminal the apply
/// asks first.
#[cfg(unix)]
#[test]
fn an_apply_asks_before_a_recreate_deletes_a_root() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("sandbox.yml");
    std::fs::write(&file, "sandboxes:\n  web:\n    image: alpine\n").unwrap();
    let dir = web(home.path());
    write_state(&dir, "another");
    std::fs::write(dir.join("config.json"), "{}").unwrap();
    serve(&dir.join("control.sock"));
    let env = [
        ("HOME", home.path().to_path_buf()),
        ("NANOSB_HOME", home.path().join(".nanosandbox")),
        ("NANOSB_REGISTRY_PATH", home.path().join("no-registry")),
    ];
    let dry_run = || {
        let out = Command::new(env!("CARGO_BIN_EXE_nanosb"))
            .args(["apply", "--dry-run", "-f"])
            .arg(&file)
            .envs(env.clone())
            .output()
            .unwrap();
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        assert!(text(&out.stdout).contains("recreated"), "{out:?}");
        text(&out.stderr)
    };
    let ends = "(/root, installed packages) end with that run";
    let said = dry_run();
    assert!(said.contains(ends), "{said}");

    let its_state = || std::fs::read(dir.join("state.json")).unwrap();
    let before = its_state();
    let env = env.each_ref().map(|(name, path)| (*name, path.as_os_str()));
    let args = ["apply", "-f", file.to_str().unwrap()];
    let nanosb = Path::new(env!("CARGO_BIN_EXE_nanosb"));
    let tty = pty::Pty::spawn(nanosb, &args, home.path(), &env, 200, 40);
    let line = || {
        tty.screen()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let wait = |done: &dyn Fn() -> bool| {
        while !done() {
            assert!(std::time::Instant::now() < until, "{}", tty.screen());
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    wait(&|| line().contains("Make it again now? (--yes: without this question) [y/N]"));
    assert!(line().contains(ends), "{}", line());
    tty.type_line("n");
    wait(&|| tty.exit_code().is_some() && line().contains("kept web"));
    assert_eq!(tty.exit_code(), Some(0));
    assert_eq!(its_state(), before);

    // A prune deletes it with everything: its dry run names the files too.
    let other = home.path().join("other.yml");
    std::fs::write(&other, "sandboxes:\n  other:\n    image: alpine\n").unwrap();
    let prune = || {
        let out = Command::new(env!("CARGO_BIN_EXE_nanosb"))
            .args(["apply", "--prune", "--dry-run", "-f"])
            .arg(&other)
            .envs(env)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let said = prune();
    assert!(said.contains(ends) && said.contains("'web'"), "{said}");

    std::fs::write(dir.join("rw.ext4"), "").unwrap();
    for said in [dry_run(), prune()] {
        assert!(!said.contains(ends), "{said}");
    }
}

/// A script applies the same file from a fresh checkout. The sandbox that v0.3.0 has
/// running works in the first one, and its files would go: it is left as it is, unless
/// the script says `--yes`.
#[cfg(target_os = "linux")]
#[test]
fn a_script_with_a_fresh_checkout_deletes_no_root() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().canonicalize().unwrap();
    let [first, copy] = ["first", "copy"].map(|name| {
        let folder = home.join(name);
        std::fs::create_dir_all(folder.join("app")).unwrap();
        let text = "sandboxes:\n  web:\n    image: alpine\n    project:\n      path: ./app\n";
        std::fs::write(folder.join("sandbox.yml"), text).unwrap();
        folder
    });
    let dir = web(&home);
    // As v0.3.0 saved it: the paths as they are in the file.
    let file = first.join("sandbox.yml");
    let configs = sandbox::load_sandbox_files(std::slice::from_ref(&file)).unwrap();
    let mut old = nanosb_host::apply::plan_apply(&configs[0].1, &dir, false)
        .unwrap()
        .rc;
    old.project.as_mut().unwrap().path = PathBuf::from("./app");
    let old = serde_json::to_string(&old).unwrap();
    write_state(&dir, &nanosb_host::apply::config_hash(&old));
    std::fs::write(dir.join("config.json"), &old).unwrap();
    let origin =
        r#"{"source":"manifest","env_keys":[],"env_files":[],"manifest_path":"sandbox.yml"}"#;
    std::fs::write(dir.join("origin.json"), origin).unwrap();
    // Its supervisor is still in the folder of its apply.
    struct Ends(std::process::Child);
    impl Drop for Ends {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut supervisor = Command::new("sleep");
    let supervisor = Ends(supervisor.arg("600").current_dir(&first).spawn().unwrap());
    let state = dir.join("state.json");
    let mut its: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    its["supervisor_pid"] = supervisor.0.id().into();
    std::fs::write(&state, its.to_string()).unwrap();
    serve(&dir.join("control.sock"));
    let before = std::fs::read(&state).unwrap();
    let apply = |more: &[&str]| {
        let args = [&["apply", "-f", "sandbox.yml"], more].concat();
        nanosb_in(&home, &copy, &args)
    };
    for more in [&[][..], &["--dry-run"]] {
        let (ok, out) = apply(more);
        assert!(ok && out.contains("kept "), "{more:?}: {out}");
        assert!(out.contains("left as it is"), "{more:?}: {out}");
    }
    assert_eq!(std::fs::read(&state).unwrap(), before);
    let (_, out) = apply(&["--dry-run", "--yes"]);
    assert!(out.contains("recreated "), "{out}");
}
