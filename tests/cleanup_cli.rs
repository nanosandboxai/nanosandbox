//! `nanosb cleanup --clone`: a clone over a limit is kept with the way out, and
//! that way works.

use std::path::{Path, PathBuf};
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

struct Case {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    project: PathBuf,
    clone: PathBuf,
}

/// A project and a leftover clone of it with a file of the agent's.
fn case(id: &str) -> Case {
    let tmp = tempfile::tempdir().unwrap();
    // (As a user has it: without the `\\?\` of Windows.)
    let root = nanosb_platform::path::simplify(&tmp.path().canonicalize().unwrap());
    let home = root.join("home");
    let project = root.join("app");
    std::fs::create_dir_all(&project).unwrap();
    git(&project, &["init", "-q", "-b", "main"]);
    git(&project, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let hash = sandbox::project::clones_dir(&project.canonicalize().unwrap());
    // (Joined one by one, so it is the text that the program says.)
    let clones = home
        .join(".nanosandbox")
        .join("clones")
        .join(hash.file_name().unwrap());
    std::fs::create_dir_all(&clones).unwrap();
    let mut mount = sandbox::ProjectMount::detect(&project).unwrap();
    let clone = mount
        .setup_in(&clones, id, &sandbox::BranchStrategy::Auto)
        .unwrap();
    std::fs::write(clone.join("work"), "w").unwrap();
    Case {
        _tmp: tmp,
        home,
        project,
        clone,
    }
}

impl Case {
    /// Run `program` with `args` as the user.
    fn run(&self, program: &str, args: &[&str]) -> String {
        let out = Command::new(program)
            .args(args)
            .current_dir(&self.project)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("NANOSB_HOME", self.home.join(".nanosandbox"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }
}

#[test]
fn a_clone_over_a_limit_is_saved_without_limits() {
    let c = case("large001");
    // More than a list of refs may have.
    let refs = c.clone.join(".git/packed-refs");
    let was = std::fs::read_to_string(&refs).unwrap_or_default();
    std::fs::write(&refs, format!("{was}# {}\n", "x".repeat(65 << 20))).unwrap();
    let nanosb = env!("CARGO_BIN_EXE_nanosb");
    let clone = c.clone.display().to_string();
    let said = c.run(nanosb, &["cleanup", "--clone", &clone]);
    let word = nanosb_platform::shell::word_or(&clone, "path");
    let way_out = format!("nanosb cleanup --clone {word} --no-limits");
    assert!(said.contains("over a limit"), "{said}");
    assert!(said.contains(&way_out), "{said}");
    assert!(c.clone.join("work").exists());
    let said = c.run(nanosb, &["cleanup", "--clone", &clone, "--no-limits"]);
    assert!(!c.clone.exists(), "{said}");
    let work = git(&c.project, &["show", "refs/nanosb/large001:work"]);
    assert_eq!(work, "w", "{said}");
}

/// A start that has not said yet what it works in keeps every clone, and is waited for
/// once, not for each of them.
#[test]
fn a_start_that_says_nothing_is_waited_for_once() {
    let c = case("starts01");
    let mut mount = sandbox::ProjectMount::detect(&c.project).unwrap();
    for id in ["starts02", "starts03", "starts04"] {
        let clones = c.clone.parent().unwrap();
        let auto = sandbox::BranchStrategy::Auto;
        mount.setup_in(clones, id, &auto).unwrap();
    }
    let web = c.home.join(".nanosandbox/sandboxes/web");
    let claim = nanosb_host::starting::claim(&web).unwrap();
    let began = std::time::Instant::now();
    let said = c.run(env!("CARGO_BIN_EXE_nanosb"), &["cleanup", "--dry-run"]);
    let took = began.elapsed();
    drop(claim);
    let why = "sandbox 'web' is being started and may work in it";
    assert_eq!(said.matches(why).count(), 4, "{said}");
    assert!(took < nanosb_host::clone_ops::RECORDS_WAIT * 3, "{took:?}");
}

/// A clone that a removal left aside a moment ago is not passed over without a
/// word, and can be asked for by its name.
#[test]
fn a_clone_that_was_left_aside_is_told_and_found_by_its_name() {
    let c = case("aside002");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let aside = format!(".aside-aside002-{}", now.unwrap().as_nanos());
    std::fs::rename(&c.clone, c.clone.with_file_name(aside)).unwrap();
    let nanosb = env!("CARGO_BIN_EXE_nanosb");
    let clone = c.clone.display().to_string();
    let said = c.run(nanosb, &["cleanup"]);
    let word = nanosb_platform::shell::word_or(&clone, "path");
    assert!(
        said.contains(&format!("nanosb cleanup --clone {word}")),
        "{said}"
    );
    let said = c.run(nanosb, &["cleanup", "--clone", &clone]);
    let work = git(&c.project, &["show", "refs/nanosb/aside002:work"]);
    assert_eq!(work, "w", "{said}");
    assert!(!c.clone.exists(), "{said}");
}

/// A clone that a fork works in too stays, also when both are stopped: the fork
/// could not start any more. With the killed sandbox alone, whose folder a Kill
/// leaves, it is saved and goes.
#[test]
fn a_clone_of_a_stopped_fork_stays() {
    let c = case("forked01");
    let sandbox = |name: &str| {
        let dir = c.home.join(".nanosandbox/sandboxes").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let mounts = serde_json::json!([{
            "tag": "p", "host_path": c.clone, "target": "/app", "readonly": false
        }])
        .to_string();
        let deploy = serde_json::json!({ "extra_mounts_json": mounts });
        std::fs::write(dir.join("deploy.json"), deploy.to_string()).unwrap();
        std::fs::write(dir.join("config.json"), "{}").unwrap();
        let state = r#"{"sandbox_name":"s","state":"stopped","pid":null,"exit_code":0,"started_at":"t","config_hash":"h"}"#;
        std::fs::write(dir.join("state.json"), state).unwrap();
        dir
    };
    let (_one, fork) = (sandbox("one"), sandbox("one-fork"));
    let nanosb = env!("CARGO_BIN_EXE_nanosb");
    let clone = c.clone.display().to_string();
    for args in [&["cleanup"][..], &["cleanup", "--clone", &clone]] {
        let said = c.run(nanosb, args);
        assert!(c.clone.join("work").exists(), "{args:?}: {said}");
        assert!(
            said.contains("works in it") && said.contains("nanosb rm one"),
            "{said}"
        );
    }
    // One is left: it can't be started without the clone, and that is said.
    std::fs::remove_dir_all(&fork).unwrap();
    let warns = "'one' can't be started";
    let said = c.run(nanosb, &["cleanup", "--dry-run"]);
    assert!(said.contains(warns) && c.clone.exists(), "{said}");
    let said = c.run(nanosb, &["cleanup"]);
    assert!(!c.clone.exists(), "{said}");
    assert!(said.contains(warns), "{said}");
    let work = git(&c.project, &["show", "refs/nanosb/forked01:work"]);
    assert_eq!(work, "w", "{said}");
}

/// A session of the project `of` with one panel for each of `panels`: its clone,
/// saved project and branches.
fn session(c: &Case, of: &Path, panels: &[(&Path, Option<&Path>, &Path)]) -> PathBuf {
    let panel = |(clone, project, repo): &(&Path, Option<&Path>, &Path)| {
        let mut config = sandbox::AgentSandboxConfig::builder().name("s");
        if let Some(project) = project {
            config = config.project(project, None);
        }
        serde_json::json!({
            "agent_name": "claude", "display_name": null, "sandbox_short_id": "s",
            "config": config.build(), "clone_path": clone,
            "branches": [[repo, "nanosb/s"]], "auto_mode": false, "env_keys": [],
            "visible": true,
        })
    };
    let session = serde_json::json!({
        "version": 1, "created_at": "2026-01-01T00:00:00Z",
        "updated_at": "2026-01-01T00:00:00Z", "project_path": of,
        "config_hash": "h", "panels": panels.iter().map(panel).collect::<Vec<_>>(),
    });
    let hash = sandbox::session::session_dir(of);
    let sessions = c.home.join(".nanosandbox").join("sessions");
    let dir = sessions.join(hash.file_name().unwrap());
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("session-one.json");
    std::fs::write(&file, session.to_string()).unwrap();
    file
}

/// A clone that a session goes on in is skipped, and it is said how. One that no
/// resume takes is saved when the user names it, and leaves the session.
#[test]
fn a_clone_of_a_session_is_saved_only_when_no_resume_takes_it() {
    let c = case("session1");
    let nanosb = env!("CARGO_BIN_EXE_nanosb");
    let clone = c.clone.display().to_string();
    let other = c.home.join("elsewhere");
    // Of the clone's project or of another: that makes no difference.
    for of in [&c.project, &other] {
        let file = session(&c, of, &[(&c.clone, Some(&c.project), &c.project)]);
        let said = c.run(nanosb, &["cleanup", "--clone", &clone]);
        assert!(c.clone.join("work").exists(), "{said}");
        assert!(said.contains("nanosb --session one"), "{said}");
        std::fs::remove_file(file).unwrap();
    }

    // Its recorded branch is of another project: a resume refuses it.
    std::fs::create_dir_all(&other).unwrap();
    let file = session(
        &c,
        &c.project,
        &[
            (&c.clone, Some(&c.project), &other),
            (&other, Some(&other), &other),
        ],
    );
    let said = c.run(nanosb, &["cleanup"]);
    assert!(c.clone.join("work").exists(), "not by itself: {said}");
    // As the TUI says it.
    let project = c.project.display().to_string();
    let way_out = ["cleanup", "--clone", &clone, "--project", &project];
    let said = c.run(nanosb, &way_out);
    assert!(!c.clone.exists(), "{said}");
    let work = git(&c.project, &["show", "refs/nanosb/session1:work"]);
    assert_eq!(work, "w", "{said}");
    let left = std::fs::read_to_string(&file).unwrap();
    assert!(!left.contains("session1"), "{left}");
    let left: serde_json::Value = serde_json::from_str(&left).unwrap();
    assert_eq!(left["panels"].as_array().unwrap().len(), 1);
}

/// The project was moved: a resume can't find it, and the way out can. A clone
/// whose work can't be saved stays, and so does its session.
#[test]
fn the_clone_of_a_moved_project_is_saved_where_it_is_now() {
    let c = case("moved001");
    let nanosb = env!("CARGO_BIN_EXE_nanosb");
    let clone = c.clone.display().to_string();
    let panel = (&*c.clone, Some(&*c.project), &*c.project);
    let file = session(&c, &c.project, &[panel]);
    let away = c.project.with_file_name("away");
    std::fs::rename(&c.project, &away).unwrap();
    // This one has none of the history.
    let wrong = c.home.join("wrong");
    std::fs::create_dir_all(&wrong).unwrap();
    git(&wrong, &["init", "-q"]);
    git(&wrong, &["commit", "-q", "--allow-empty", "-m", "other"]);
    let run = |project: &Path| {
        let project = project.display().to_string();
        let out = Command::new(nanosb)
            .args(["cleanup", "--clone", &clone, "--project", &project])
            .current_dir(&c.home)
            .env("HOME", &c.home)
            .env("USERPROFILE", &c.home)
            .env("NANOSB_HOME", c.home.join(".nanosandbox"))
            .output()
            .unwrap();
        format!("{out:?}")
    };
    let said = run(&wrong);
    assert!(c.clone.join("work").exists() && file.exists(), "{said}");
    let said = run(&away);
    assert!(!c.clone.exists(), "{said}");
    let work = git(&away, &["show", "refs/nanosb/moved001:work"]);
    assert_eq!(work, "w", "{said}");
    assert!(!file.exists(), "the session had no other panel: {said}");
}

/// An app that was started from the Finder may have 256 files open: more files
/// in Git LFS, and more packs in the project, are no obstacle.
#[cfg(unix)]
#[test]
fn many_files_are_saved_with_few_open_at_once() {
    use sha2::{Digest, Sha256};
    let c = case("many0001");
    for n in 0..1000 {
        let content = format!("content {n}");
        let hash = Sha256::digest(&content);
        let oid: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        let dir = c.clone.join(".git/lfs/objects").join(&oid[..2]);
        std::fs::create_dir_all(dir.join(&oid[2..4])).unwrap();
        std::fs::write(dir.join(&oid[2..4]).join(&oid), &content).unwrap();
        let size = content.len();
        let text =
            format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {size}\n");
        std::fs::write(c.clone.join(format!("{n}.bin")), text).unwrap();
    }
    // A pack for each of many commits that were synced.
    let mut import = String::new();
    for n in 0..300 {
        let text = n.to_string();
        let size = text.len();
        import.push_str(&format!(
            "commit refs/heads/many\ncommitter t <t@t> {n} +0000\ndata 1\nx\n\
             M 100644 inline f\ndata {size}\n{text}\ncheckpoint\n\n"
        ));
    }
    let mut git = Command::new("git")
        .args(["-c", "fastimport.unpackLimit=0", "fast-import", "--quiet"])
        .current_dir(&c.project)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut to = git.stdin.take().unwrap();
    std::io::Write::write_all(&mut to, import.as_bytes()).unwrap();
    drop(to);
    assert!(git.wait().unwrap().success());
    let packs = std::fs::read_dir(c.project.join(".git/objects/pack")).unwrap();
    assert!(packs.count() >= 600, "a pack each, and its list");
    let clone = c.clone.display().to_string();
    let few = "ulimit -n 256 && exec \"$0\" cleanup --clone \"$1\"";
    let said = c.run("sh", &["-c", few, env!("CARGO_BIN_EXE_nanosb"), &clone]);
    assert!(!c.clone.exists(), "{said}");
    let mut found = 0;
    let mut todo = vec![c.project.join(".git/lfs/objects")];
    while let Some(dir) = todo.pop() {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            match e.path().is_dir() {
                true => todo.push(e.path()),
                false => found += 1,
            }
        }
    }
    assert_eq!(found, 1000, "{said}");
}

/// With a `NANOSB_HOME`, the clones in `~/.nanosandbox` are another home's: whether
/// a sandbox works in one can't be told from here. They are named, and stay.
#[cfg(unix)]
#[test]
fn a_clone_of_another_home_is_named_and_stays() {
    use std::os::unix::fs::PermissionsExt;
    let c = case("theirs01");
    // No program of this computer is ended by the gc.
    let bin = c.home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("ps"), "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(bin.join("ps"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let nanosb = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_nanosb"))
            .args(args)
            .current_dir(&c.project)
            .env("HOME", &c.home)
            .env("NANOSB_HOME", c.home.join("custom"))
            .env("PATH", &path)
            .output()
            .unwrap();
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        (out.status.success(), text(&out.stdout) + &text(&out.stderr))
    };
    // What a deletion that was cut short left is not swept there either.
    let removed = c.clone.with_file_name(".removed-1-1");
    std::fs::create_dir(&removed).unwrap();
    let clone = c.clone.display().to_string();
    for (args, done, way) in [
        (&["gc"][..], true, "`env -u NANOSB_HOME nanosb gc`"),
        (&["cleanup"], true, "`env -u NANOSB_HOME nanosb cleanup`"),
        (
            &["cleanup", "--clone", &clone],
            false,
            "`env -u NANOSB_HOME nanosb cleanup --clone",
        ),
    ] {
        let (ok, said) = nanosb(args);
        assert_eq!(ok, done, "{args:?}: {said}");
        assert!(said.contains(way), "{args:?}: {said}");
        assert!(c.clone.join("work").exists(), "{args:?}: {said}");
        assert!(removed.exists(), "{args:?}: {said}");
        assert_eq!(git(&c.project, &["for-each-ref", "refs/nanosb"]), "");
    }
    // A sandbox of the custom home worked in it: it is not started again there.
    let dir = c.home.join("custom/sandboxes/web");
    std::fs::create_dir_all(&dir).unwrap();
    let mounts = serde_json::json!([{ "tag": "p", "host_path": c.clone, "target": "/app" }]);
    let deploy =
        serde_json::json!({ "config_json": "{}", "extra_mounts_json": mounts.to_string() });
    std::fs::write(dir.join("deploy.json"), deploy.to_string()).unwrap();
    std::fs::write(dir.join("config.json"), r#"{"name":"web"}"#).unwrap();
    let way = "`env -u NANOSB_HOME nanosb cleanup --clone";
    let (ok, said) = nanosb(&["restart", "--allow-no-env", "web"]);
    assert!(!ok && said.contains(way), "{said}");
    let (_, said) = nanosb(&["gc"]);
    assert!(said.contains(way) && said.contains("'web'"), "{said}");
    // While a session goes on in it, a gc there does nothing with it.
    let file = session(&c, &c.project, &[(&c.clone, Some(&c.project), &c.project)]);
    let (ok, said) = nanosb(&["restart", "--allow-no-env", "web"]);
    assert!(
        !ok && said.contains("`nanosb --session one`, run in"),
        "{said}"
    );
    for args in [&["gc"][..], &["cleanup"]] {
        let (_, said) = nanosb(args);
        let way = "`env -u NANOSB_HOME nanosb --session one`, run in";
        assert!(said.contains(way), "{args:?}: {said}");
    }
    std::fs::remove_file(file).unwrap();
    // That way is one.
    let said = c.run(
        env!("CARGO_BIN_EXE_nanosb"),
        &["cleanup", "--clone", &clone],
    );
    assert!(!c.clone.exists(), "{said}");
}
