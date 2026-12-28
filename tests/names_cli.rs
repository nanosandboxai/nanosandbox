//! Text that is no sandbox name (nothing at all, `..`, a path) is refused by
//! `nanosb` and by `nanosb-runtime`, which every SDK goes through, before
//! anything is read, written or removed.
//!
//! Everything such text could name lies in the test's own temporary folder,
//! with the home two levels deep in it, so the test does no harm where the
//! check is missing either.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use nanosb_client::connection::Connection;
use nanosb_protocol::{ErrorCode, Request};

struct Home {
    tmp: tempfile::TempDir,
    helper: Option<Child>,
}

impl Drop for Home {
    fn drop(&mut self) {
        if let Some(mut helper) = self.helper.take() {
            let _ = helper.kill();
            let _ = helper.wait();
        }
    }
}

/// `<tmp>/o/h` with two stopped sandboxes, a snapshot and a volume, and folders
/// where `../x`, `one/state` and an absolute path lead.
fn home() -> Home {
    let tmp = tempfile::tempdir().unwrap();
    let write = |file: &str, text: &str| {
        let path = tmp.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let state = r#"{"sandbox_name":"s","state":"stopped","pid":null,"exit_code":0,"started_at":"t","config_hash":"h"}"#;
    for sandbox in ["one", "two", "one/state"] {
        write(&format!("o/h/sandboxes/{sandbox}/state.json"), state);
        write(&format!("o/h/sandboxes/{sandbox}/rw.ext4"), "disk");
    }
    write("o/h/x/file", "kept");
    write("o/h/volumes/v/data/file", "kept");
    write("o/h/volumes/v/volume.json", r#"{"dir":"data"}"#);
    write("o/h/snapshots/s/manifest.json", r#"{"sandbox":"one"}"#);
    write("o/h/snapshots/s/state/rw.ext4", "disk");
    write("o/elsewhere/file", "kept");
    write("spec.json", r#"{"image":"alpine"}"#);
    Home { tmp, helper: None }
}

impl Home {
    fn dir(&self) -> PathBuf {
        self.tmp.path().join("o").join("h")
    }

    fn no_names(&self) -> Vec<String> {
        let elsewhere = self.tmp.path().join("o").join("elsewhere");
        let names = [
            "",
            " ",
            ".",
            "..",
            "../x",
            "one/state",
            "one/..",
            r"one\state",
            r"..\x",
            "c:x",
            "o\nne",
        ];
        let mut names: Vec<String> = names.map(String::from).to_vec();
        names.push(elsewhere.to_str().unwrap().to_string());
        // Other names of `one` there, whose files are found by none of them.
        if cfg!(windows) {
            names.extend(["one ", "one.", "one. ", "..."].map(String::from));
        }
        names
    }

    fn command(&self, program: &str) -> Command {
        let mut c = Command::new(program);
        c.env("NANOSB_HOME", self.dir())
            .env("HOME", self.tmp.path())
            .env("USERPROFILE", self.tmp.path())
            .current_dir(self.tmp.path())
            .stdin(Stdio::null());
        c
    }

    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut out = files(&self.tmp.path().join("o"));
        // The helper's socket, and nanosb's own log.
        let own = ["helper.sock", "logs"].map(|n| self.dir().join(n));
        out.retain(|path, _| !own.iter().any(|o| path.starts_with(o)));
        out
    }

    /// A connection to this home's own `nanosb-runtime`.
    fn helper(&mut self) -> Connection {
        let socket = self.dir().join("helper.sock");
        if self.helper.is_none() {
            let helper = self
                .command(env!("CARGO_BIN_EXE_nanosb-runtime"))
                .arg("serve")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            self.helper = Some(helper.unwrap());
        }
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            match Connection::dial(&socket) {
                Ok(c) => return c,
                Err(e) if std::time::Instant::now() > until => panic!("no helper: {e}"),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
            }
        }
    }
}

fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let path = e.path();
        if path.is_dir() {
            out.extend(files(&path));
            out.insert(path, Vec::new());
        } else {
            let text = std::fs::read(&path).unwrap_or_default();
            out.insert(path, text);
        }
    }
    out
}

#[test]
fn the_cli_refuses_what_is_no_name() {
    let home = home();
    let before = home.files();
    let spec = home.tmp.path().join("spec.json");
    let spec = spec.to_str().unwrap();
    for name in &home.no_names() {
        let n = name.as_str();
        for args in [
            &["rm", n][..],
            &["rm", "-f", n],
            &["delete", "-f", "--discard-unsaved", n],
            &["stop", n],
            &["restart", n],
            &["restart", "--allow-no-env", "--new-disk", n],
            &["pause", n],
            &["resume", n],
            &["exec", n, "true"],
            &["exec", "-t", n, "true"],
            &["logs", n],
            &["attach", n],
            &["describe", n],
            &["run", "--name", n, "-d", "alpine", "true"],
            &["supervise", "--name", n, "--spec", spec],
            &["supervise", "--foreground", "--name", n, "--spec", spec],
            &["__supervise", n, r#"{"name":"x","image":"alpine"}"#],
        ] {
            let out = home
                .command(env!("CARGO_BIN_EXE_nanosb"))
                .args(args)
                .output()
                .unwrap();
            assert_eq!(home.files(), before, "{args:?} changed something: {out:?}");
            let said = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{args:?}: {out:?}");
            let rule = match name.trim() {
                "" => "a sandbox name cannot be empty",
                _ => "is not a sandbox name: it must be a single name, not a path",
            };
            assert!(said.contains(rule), "{args:?}: {said}");
        }
    }
}

#[test]
fn the_helper_refuses_what_is_no_name() {
    let mut home = home();
    drop(home.helper());
    let before = home.files();
    for name in home.no_names() {
        for req in [
            r#"{"type":"remove","name":N}"#,
            r#"{"type":"remove","name":N,"force":true}"#,
            r#"{"type":"create","spec":{"image":"alpine","name":N}}"#,
            r#"{"type":"create","spec":{"image":"alpine","name":N,"replace":true}}"#,
            r#"{"type":"snapshot_restore","snapshot":"s","name":N}"#,
            r#"{"type":"snapshot_fork","snapshot":"s","name":N}"#,
            r#"{"type":"snapshot_create","name":N}"#,
            r#"{"type":"stop","name":N}"#,
            r#"{"type":"kill","name":N}"#,
            r#"{"type":"start","name":N}"#,
            r#"{"type":"restart","name":N}"#,
            r#"{"type":"get","name":N}"#,
            r#"{"type":"status","name":N}"#,
            r#"{"type":"wait","name":N}"#,
            r#"{"type":"exec","name":N,"command":"true"}"#,
            r#"{"type":"logs","name":N}"#,
            r#"{"type":"fs_write_stream","name":N,"path":"/x"}"#,
            r#"{"type":"volume_list","name":N}"#,
            // Text that is no snapshot or volume either.
            r#"{"type":"snapshot_remove","snapshot":N}"#,
            r#"{"type":"snapshot_restore","snapshot":N,"name":"new"}"#,
            r#"{"type":"snapshot_create","name":"one","dest":N}"#,
            r#"{"type":"volume_remove","volume":N}"#,
            r#"{"type":"volume_create","volume":{"name":N}}"#,
        ] {
            let req = req.replace('N', &serde_json::to_string(&name).unwrap());
            let parsed: Request = serde_json::from_str(&req).unwrap();
            let answer = home.helper().call(&parsed);
            // The claim on the start of `new` is given up after the answer.
            for _ in 0..100 {
                if !home.dir().join("sandboxes/new").exists() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            assert_eq!(home.files(), before, "{req} changed something: {answer:?}");
            match answer {
                Err(nanosb_client::Error::Protocol(e)) => {
                    // A machine that can't run a VM says so first.
                    let no_vm = cfg!(windows) && e.code == ErrorCode::Unsupported;
                    assert!(e.code == ErrorCode::BadRequest || no_vm, "{req}: {e}");
                }
                other => panic!("{req}: {other:?}"),
            }
        }
    }
}

/// A volume or a snapshot is only found by its own name, not by one with spaces
/// around it (which is no name on Windows if they are at the end).
#[test]
fn spaces_around_a_name_are_part_of_it() {
    let mut home = home();
    drop(home.helper());
    let before = home.files();
    for (verb, field, name) in [
        ("volume_remove", "volume", "v"),
        ("snapshot_remove", "snapshot", "s"),
    ] {
        for name in [format!(" {name}"), format!("{name} "), format!("{name}\t")] {
            let req = serde_json::json!({ "type": verb, field: name });
            let parsed: Request = serde_json::from_value(req.clone()).unwrap();
            let answer = home.helper().call(&parsed);
            assert_eq!(home.files(), before, "{req} changed something: {answer:?}");
            let Err(nanosb_client::Error::Protocol(e)) = answer else {
                panic!("{req}: {answer:?}");
            };
            let odd = name.ends_with('\t') || (cfg!(windows) && name.ends_with(' '));
            assert_eq!(e.code == ErrorCode::BadRequest, odd, "{req}: {e}");
        }
    }
}

/// An unusual name that is one is as good as any.
#[test]
fn a_sandbox_with_an_unusual_name_can_be_removed() {
    let mut home = home();
    let sandbox = |name: &str| home.dir().join("sandboxes").join(name);
    let state = std::fs::read(sandbox("one").join("state.json")).unwrap();
    let names = ["My Box", "Kästchen", ".hidden", "a..b"].map(|n| (n, sandbox(n)));
    for by_helper in [false, true] {
        for (name, dir) in &names {
            std::fs::create_dir(dir).unwrap();
            std::fs::write(dir.join("state.json"), &state).unwrap();
            if by_helper {
                let remove = Request::Remove {
                    name: Some(name.to_string()),
                    force: false,
                    discard_unsaved: false,
                };
                home.helper().call(&remove).unwrap();
            } else {
                let mut rm = home.command(env!("CARGO_BIN_EXE_nanosb"));
                let out = rm.args(["rm", name]).output().unwrap();
                assert!(out.status.success(), "{name}: {out:?}");
            }
            assert!(!dir.exists(), "{name}");
        }
    }
    assert!(home.dir().join("sandboxes/one/rw.ext4").exists());
}

/// A sandbox whose disk may have what its project lacks is deleted by nobody
/// without the user's word: not by `force`, nor by a create that replaces it.
#[test]
fn a_sandbox_with_work_on_its_disk_goes_only_when_told_to() {
    let mut home = home();
    let sandboxes = home.dir().join("sandboxes");
    let state = std::fs::read(sandboxes.join("one/state.json")).unwrap();
    let dir = sandboxes.join("held");
    let make = || {
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("state.json"), &state).unwrap();
        let record = r#"{"run":"t","state":"unsaved","why":"the disk was full"}"#;
        std::fs::write(dir.join("work.json"), record).unwrap();
    };
    make();
    let remove = |force: bool, discard_unsaved: bool| Request::Remove {
        name: Some("held".into()),
        force,
        discard_unsaved,
    };
    let replace = serde_json::json!({
        "type": "create", "spec": {"name": "held", "image": "alpine", "replace": true},
    });
    let replace: Request = serde_json::from_value(replace).unwrap();
    let restore = r#"{"type":"snapshot_restore","snapshot":"s","name":"held"}"#;
    let restore: Request = serde_json::from_str(restore).unwrap();
    let mut stateless = None;
    for (n, req) in [
        remove(false, false),
        remove(true, false),
        replace.clone(),
        restore,
        // A restored sandbox has no state yet.
        replace,
    ]
    .into_iter()
    .enumerate()
    {
        if n == 4 {
            stateless = Some(std::fs::remove_file(dir.join("state.json")));
        }
        let answer = home.helper().call(&req);
        let Err(nanosb_client::Error::Protocol(e)) = answer else {
            panic!("{req:?}: {answer:?}");
        };
        // A machine that can't run a VM says so first, when asked for one.
        let no_vm = cfg!(windows) && n >= 2 && e.code == ErrorCode::Unsupported;
        if !no_vm {
            assert_eq!(e.code, ErrorCode::InvalidState, "{e}");
            assert!(e.message.contains("the disk was full"), "{e}");
            assert!(
                e.message.contains("nanosb rm --discard-unsaved held"),
                "{e}"
            );
        }
        assert!(dir.join("work.json").exists() && !dir.join("rw.ext4").exists());
    }
    stateless.unwrap().unwrap();
    home.helper().call(&remove(false, true)).unwrap();
    assert!(!dir.exists());

    make();
    let nanosb = |args: &[&str]| {
        let mut c = home.command(env!("CARGO_BIN_EXE_nanosb"));
        c.args(args).output().unwrap()
    };
    let out = nanosb(&["rm", "-f", "held"]);
    assert!(!out.status.success());
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(said.contains("--discard-unsaved held"), "{said}");
    // Nor is a new sandbox made in its place.
    let out = nanosb(&["run", "-d", "--name", "held", "alpine"]);
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        !out.status.success() && said.contains("--discard-unsaved held")
            || said.contains("nanosb stop held"),
        "{said}"
    );
    assert!(!dir.join("config.json").exists());
    // A damaged disk is replaced only on the user's word too.
    let mut damaged: serde_json::Value = serde_json::from_slice(&state).unwrap();
    damaged["state"] = "error".into();
    damaged["failure"] = serde_json::json!({
        "phase": "guest", "reason": nanosb_host::supervisor::DISK_DAMAGED,
    });
    std::fs::write(dir.join("state.json"), damaged.to_string()).unwrap();
    std::fs::write(dir.join("rw.ext4"), "disk").unwrap();
    let out = nanosb(&["restart", "--new-disk", "held"]);
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        !out.status.success() && said.contains("--new-disk --discard-unsaved held"),
        "{said}"
    );
    assert_eq!(std::fs::read(dir.join("rw.ext4")).unwrap(), b"disk");
    assert!(nanosb(&["rm", "--discard-unsaved", "held"])
        .status
        .success());
    assert!(!dir.exists());
}

/// Earlier versions took names that are refused now, and Unix has folders for them:
/// such a sandbox is listed, and can be stopped and removed by its exact name.
/// (No folder of Windows can have one.)
#[cfg(unix)]
#[test]
fn a_sandbox_whose_name_is_refused_now_can_still_go() {
    let mut home = home();
    let sandboxes = home.dir().join("sandboxes");
    let state = std::fs::read(sandboxes.join("one/state.json")).unwrap();
    for name in [r"a\b", "c:x", "o\nne"] {
        let dir = sandboxes.join(name);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("state.json"), &state).unwrap();
        std::fs::write(dir.join("config.json"), r#"{"image":"alpine"}"#).unwrap();
        // One that runs: this process stands for its supervisor.
        let socket =
            nanosb_platform::local::LocalListener::bind(&dir.join("control.sock")).unwrap();
        let runs = serde_json::json!({
            "sandbox_name": name, "state": "running", "pid": null, "exit_code": null,
            "started_at": "t", "config_hash": "h", "supervisor_pid": std::process::id(),
        });
        std::fs::write(dir.join("state.json"), runs.to_string()).unwrap();

        let nanosb = |args: &[&str]| {
            let mut c = home.command(env!("CARGO_BIN_EXE_nanosb"));
            c.args(args).output().unwrap()
        };
        let listed: serde_json::Value =
            serde_json::from_slice(&nanosb(&["ps", "--format", "json"]).stdout).unwrap();
        assert_eq!(listed[0]["name"], name);
        let out = nanosb(&["rm", name]);
        assert!(String::from_utf8_lossy(&out.stderr).contains("is running"));
        assert!(dir.exists());
        // No other command takes it, nor a part of it.
        for args in [
            &["restart", name][..],
            &["rm", &name[..2]],
            &["rm", "a/../one"],
        ] {
            assert!(!nanosb(args).status.success(), "{args:?}");
        }

        drop(socket);
        std::fs::write(dir.join("state.json"), &state).unwrap();
        let list = Request::List {
            all: true,
            limit: None,
            cursor: None,
            label: None,
        };
        let nanosb_protocol::Response::List(list) = home.helper().call(&list).unwrap() else {
            panic!("no list");
        };
        assert!(list.sandboxes.iter().any(|s| s.name == name), "{list:?}");
        let mut nanosb = home.command(env!("CARGO_BIN_EXE_nanosb"));
        let out = nanosb.args(["stop", name]).output().unwrap();
        assert!(!String::from_utf8_lossy(&out.stderr).contains("not a sandbox name"));
        let mut nanosb = home.command(env!("CARGO_BIN_EXE_nanosb"));
        let out = nanosb.args(["rm", name]).output().unwrap();
        assert!(out.status.success() && !dir.exists(), "{out:?}");
    }
    assert!(sandboxes.join("one/rw.ext4").exists());
}

/// Only the exact name: not one that a name begins with, and nothing that a list
/// of the first versions, which no program of ours writes, says there is.
#[test]
fn rm_and_stop_take_the_exact_name_only() {
    let home = home();
    let elsewhere = home.tmp.path().join("o").join("elsewhere");
    let old = runtime::SandboxInfo {
        id: "abcdef0123456789".into(),
        name: "other".into(),
        image: "alpine".into(),
        status: runtime::SandboxStatus::Stopped,
        bundle_path: elsewhere,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        config: runtime::config::SandboxConfig::default(),
    };
    runtime::SandboxRegistry::with_state_dir(home.dir().join("sandboxes"))
        .and_then(|r| r.register(&old))
        .unwrap();
    let before = home.files();
    for command in [&["rm"][..], &["rm", "-f"], &["stop"]] {
        for name in ["on", "oth", "other", "abcdef", "abcdef0123456789"] {
            let mut nanosb = home.command(env!("CARGO_BIN_EXE_nanosb"));
            let out = nanosb.args(command).arg(name).output().unwrap();
            assert_eq!(home.files(), before, "{command:?} {name}: {out:?}");
            assert_eq!(out.status.code(), Some(1), "{command:?} {name}: {out:?}");
            let said = String::from_utf8_lossy(&out.stderr);
            assert!(said.contains(&format!("not found: {name}")), "{said}");
        }
    }
    let mut ps = home.command(env!("CARGO_BIN_EXE_nanosb"));
    let listed = ps.args(["ps", "-a"]).output().unwrap().stdout;
    assert!(!String::from_utf8_lossy(&listed).contains("other"));
}

/// `text` without its test modules, wherever in the file they are: each ends at
/// the brace in the first column.
fn without_tests(text: &str) -> String {
    let mut code = String::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let next = lines.peek().copied().unwrap_or_default();
        let module = next.starts_with("mod ") || next.starts_with("pub(crate) mod ");
        if line == "#[cfg(test)]" && module && next.ends_with('{') {
            lines.by_ref().find(|l| *l == "}");
        } else {
            code.push_str(line);
            code.push('\n');
        }
    }
    code
}

#[test]
fn code_after_a_test_module_is_seen() {
    let text = "a\n#[cfg(test)]\nmod tests {\n    b\n}\n\nc\n#[cfg(test)]\nmod more;\nd\n";
    let code = without_tests(text);
    assert_eq!(code, "a\n\nc\n#[cfg(test)]\nmod more;\nd\n");
}

/// The folder of a sandbox is only made by `sandbox_dir` / `dir_of`, which never
/// lead anywhere but to a folder of its own: no other code joins a name to the
/// folder of all sandboxes.
#[test]
fn only_dir_of_makes_a_sandboxes_folder_from_a_name() {
    const JOINS: &[&str] = &[
        "sandboxes_root().join(",
        "sandboxes_dir().join(",
        "sandboxes_root.join(",
        "sandboxes.join(",
        "join(\"sandboxes\").join(",
    ];
    fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let (path, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
            if path.is_dir() {
                if name != "target" && name != "tests" {
                    walk(&path, found);
                }
            } else if name.ends_with(".rs")
                && !name.ends_with("tests.rs")
                && !name.ends_with("_test.rs")
            {
                let text = std::fs::read_to_string(&path).unwrap();
                let code: String = without_tests(&text).split_whitespace().collect();
                if JOINS.iter().any(|j| code.contains(j)) {
                    found.push(path);
                }
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    for dir in ["src", "crates", "desktop/src-tauri/src"] {
        walk(&root.join(dir), &mut found);
    }
    assert_eq!(found, Vec::<PathBuf>::new(), "use `sandbox_dir(name)`");
}
