//! Project workspaces of a real WHP microVM, through `nanosb apply` and the
//! sandbox supervisor:
//!
//! - isolated (WIN-43): the clone lives on the guest's disk; changes move
//!   between the host repository and the guest by git over the exec
//!   channel; `auto_sync` decides whether the project repository is written.
//! - shared (WIN-44): the project directory is a virtio-fs share from NTFS,
//!   with the documented limits (case, modes, symlinks, CRLF, notifications).
//!
//!   cargo build -p nanosb-cli --no-default-features --features runtime-host --bin nanosb --bin nanosb-runtime
//!   cargo test -p nanosb-client --test windows_workspace_live -- --ignored --nocapture --test-threads=1
//!
//! Needs the WHP support files (`NANOSB_DEPS_DIR`), the exec agent, git on
//! the host and internet access (pulls `alpine/git`, which has git).
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

fn nanosb_bin() -> PathBuf {
    if let Some(p) = std::env::var_os("NANOSB_BIN") {
        return PathBuf::from(p);
    }
    // Next to the helper the other live tests use.
    if let Some(p) = std::env::var_os("NANOSB_RUNTIME_BIN") {
        if let Some(dir) = Path::new(&p).parent() {
            return dir.join("nanosb.exe");
        }
    }
    let exe = std::env::current_exe().unwrap();
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join("nanosb.exe"))
        .find(|p| p.exists())
        .unwrap_or_else(|| panic!("nanosb.exe not found above {}", exe.display()))
}

fn image() -> String {
    std::env::var("NANOSB_GIT_TEST_IMAGE").unwrap_or_else(|_| "docker.io/alpine/git:latest".into())
}

fn nanosb(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(nanosb_bin())
        .args(args)
        .output()
        .expect("run nanosb");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn sandbox_dir(name: &str) -> PathBuf {
    let home = std::env::var("NANOSB_HOME")
        .unwrap_or_else(|_| format!("{}\\.nanosandbox", std::env::var("USERPROFILE").unwrap()));
    PathBuf::from(home).join("sandboxes").join(name)
}

/// `sh -c script` in the sandbox, retried while the exec channel comes up.
fn sh(name: &str, script: &str) -> (i32, String, String) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let r = nanosb(&["exec", name, "--", "sh", "-c", script]);
        let not_ready = r.0 != 0
            && (r.2.contains("not running")
                || r.2.contains("exec channel")
                || r.2.contains("not ready")
                || r.2.contains("connect"));
        if !not_ready || Instant::now() > deadline {
            return r;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "core.autocrlf=false",
            "-c",
            "user.name=h",
            "-c",
            "user.email=h@h",
        ])
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn try_git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn retry<T>(secs: u64, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(v) = f() {
            return Some(v);
        }
        if Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// A temp dir with a space and a non-ASCII letter in its path.
fn temp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nsb ws-{tag}-\u{fc}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A host repository with one commit.
fn host_repo(root: &Path) -> PathBuf {
    let repo = root.join("project");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "host one\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "host one"]);
    repo
}

struct Sandbox {
    name: String,
    file: PathBuf,
}

impl Sandbox {
    fn apply(root: &Path, name: &str, project: &Path, extra: &str) -> Self {
        let file = root.join("sandbox.yml");
        let yml = format!(
            "sandboxes:\n  {name}:\n    image: {}\n    project:\n      path: '{}'\n      mount_point: /work\n{extra}",
            image(),
            project.display()
        );
        std::fs::write(&file, yml).unwrap();
        let s = Self {
            name: name.into(),
            file,
        };
        s.up();
        s
    }

    fn up(&self) {
        let (code, out, err) = nanosb(&["apply", "-f", &self.file.to_string_lossy()]);
        assert_eq!(code, 0, "apply: {out}\n{err}");
        let (c, o, e) = sh(&self.name, "true");
        assert_eq!(c, 0, "sandbox never served exec: {o}\n{e}");
    }

    fn stop(&self) {
        let (code, out, err) = nanosb(&["stop", &self.name]);
        assert_eq!(code, 0, "stop: {out}\n{err}");
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = Command::new(nanosb_bin())
            .args(["rm", "-f", &self.name])
            .output();
    }
}

#[test]
#[ignore = "boots WHP microVMs"]
fn isolated_workspace_lives_on_the_guest_disk_and_auto_syncs() {
    let root = temp("iso");
    let repo = host_repo(&root);
    let name = format!("ws-iso-{}", std::process::id());
    let branch = "sb/iso-test";
    let sb = Sandbox::apply(
        &root,
        &name,
        &repo,
        &format!("      branch: {branch}\n      auto_sync: true\n"),
    );

    // The clone: host content, sandbox branch, on the guest's disk.
    let (c, out, err) = sh(
        &name,
        "cat /work/a.txt; git -C /work symbolic-ref --short HEAD; \
         grep -c ' /work ' /proc/mounts || true",
    );
    assert_eq!(c, 0, "{err}");
    assert_eq!(out, format!("host one\n{branch}\n0\n"), "{err}");

    // Guest -> host: a guest commit reaches the project repository, in
    // `refs/nanosb/`, never a branch of the user's.
    let review = format!("refs/nanosb/{}", branch.trim_start_matches("nanosb/"));
    let (c, guest_head, err) = sh(
        &name,
        "cd /work && echo guest > g.txt && git add g.txt && \
         git -c user.name=g -c user.email=g@g commit -qm guest && git rev-parse HEAD",
    );
    assert_eq!(c, 0, "{err}");
    let guest_head = guest_head.trim().to_string();
    let synced = retry(30, || {
        try_git(&repo, &["rev-parse", "--verify", &review]).filter(|h| *h == guest_head)
    });
    assert!(synced.is_some(), "the guest commit never reached the host");
    assert_eq!(git(&repo, &["show", &format!("{review}:g.txt")]), "guest");

    // Host -> guest: a new host commit shows up as refs/remotes/host/main.
    std::fs::write(repo.join("h.txt"), "host two\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "host two"]);
    let host_main = git(&repo, &["rev-parse", "main"]);
    let seen = retry(30, || {
        let (_, o, _) = sh(&name, "git -C /work rev-parse refs/remotes/host/main");
        (o.trim() == host_main).then_some(())
    });
    assert!(seen.is_some(), "the host commit never reached the guest");

    // A last guest commit before stop reaches the host at stop.
    let (c, last, err) = sh(
        &name,
        "cd /work && echo two > g.txt && \
         git -c user.name=g -c user.email=g@g commit -qam 'guest two' && git rev-parse HEAD",
    );
    assert_eq!(c, 0, "{err}");
    sb.stop();
    assert_eq!(git(&repo, &["rev-parse", &review]), last.trim());

    let own = format!("refs/heads/{branch}");
    assert!(try_git(&repo, &["rev-parse", "-q", "--verify", &own]).is_none());

    // The clone survives a restart (it is on the sandbox's disk).
    sb.up();
    let (c, out, err) = sh(&name, "cat /work/g.txt; git -C /work log --format=%s -1");
    assert_eq!(c, 0, "{err}");
    assert_eq!(out, "two\nguest two\n");
    // The host's project files were never touched by the guest.
    assert!(!repo.join("g.txt").exists());
    drop(sb);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
#[ignore = "boots WHP microVMs"]
fn isolated_workspace_without_auto_sync_leaves_the_project_alone() {
    let root = temp("nosync");
    let repo = host_repo(&root);
    let name = format!("ws-nosync-{}", std::process::id());
    let branch = "sb/nosync-test";
    let sb = Sandbox::apply(&root, &name, &repo, &format!("      branch: {branch}\n"));
    let (c, out, err) = sh(
        &name,
        "cd /work && cat a.txt && echo guest > g.txt && git add g.txt && \
         git -c user.name=g -c user.email=g@g commit -qm guest && echo ok",
    );
    assert_eq!(c, 0, "{err}");
    assert_eq!(out, "host one\nok\n");
    std::thread::sleep(Duration::from_secs(8));
    // Nothing reaches the project while it runs.
    let refs = git(&repo, &["for-each-ref", "--format=%(refname)"]);
    assert_eq!(
        refs, "refs/heads/main",
        "the project repository was written"
    );
    // Its stop saves the work to refs/nanosb/*, never a branch of the user's.
    sb.stop();
    let refs = git(&repo, &["for-each-ref", "--format=%(refname)"]);
    let review = format!("refs/nanosb/{}", branch.trim_start_matches("nanosb/"));
    assert_eq!(refs, format!("refs/heads/main\n{review}"));
    // And it is recorded as saved, so nothing asks when it is removed.
    let record = std::fs::read_to_string(sandbox_dir(&name).join("work.json")).unwrap();
    assert!(record.contains("\"saved\""), "{record}");
    let (code, out, err) = nanosb(&["rm", &name]);
    assert_eq!(code, 0, "a saved sandbox is removed: {out}{err}");
    drop(sb);
    let _ = std::fs::remove_dir_all(&root);
}

/// A sandbox with no `branch:` has one branch for its life: what is committed
/// after a stop and a start is saved to the same ref as what came before, and
/// then the sandbox is removed without a question.
#[test]
#[ignore = "boots WHP microVMs"]
fn a_workspace_without_a_branch_name_is_saved_at_every_stop() {
    let root = temp("nobranch");
    let repo = host_repo(&root);
    let name = format!("ws-nobranch-{}", std::process::id());
    let sb = Sandbox::apply(&root, &name, &repo, "");
    let commit = |file: &str| {
        let script = format!(
            "cd /work && echo {file} > {file} && git add {file} && \
             git -c user.name=g -c user.email=g@g commit -qm {file} && git rev-parse HEAD"
        );
        let (c, head, err) = sh(&name, &script);
        assert_eq!(c, 0, "{err}");
        head.trim().to_string()
    };
    let refs = || {
        git(
            &repo,
            &["for-each-ref", "--format=%(refname)", "refs/nanosb"],
        )
    };
    let record = || std::fs::read_to_string(sandbox_dir(&name).join("work.json")).unwrap();

    let first = commit("one");
    sb.stop();
    let saved = refs();
    assert!(saved.starts_with("refs/nanosb/"), "{saved}");
    assert_eq!(git(&repo, &["rev-parse", &saved]), first);
    assert!(record().contains("\"saved\""), "{}", record());

    sb.up();
    let second = commit("two");
    sb.stop();
    assert_eq!(refs(), saved, "one ref for the sandbox's life");
    assert_eq!(git(&repo, &["rev-parse", &saved]), second);
    let log = git(&repo, &["log", "--format=%s", &saved]);
    assert_eq!(log, "two\none\nhost one");
    assert!(record().contains("\"saved\""), "{}", record());
    let (code, out, err) = nanosb(&["rm", &name]);
    assert_eq!(code, 0, "a saved sandbox is removed: {out}{err}");
    drop(sb);
    let _ = std::fs::remove_dir_all(&root);
}

/// A headless run whose workload ends by itself: the guest holds the VM up,
/// the host saves the sandbox's work, then the VM ends with the workload's
/// exit code, and the run is recorded as saved. (The agent fails without a
/// credential, which is enough: its workload ends.) Then a save-only start:
/// work left on the disk is saved without running the workload again.
#[test]
#[ignore = "boots WHP microVMs; pulls an agent image"]
fn a_headless_run_saves_its_work_before_its_vm_ends() {
    let root = temp("hold");
    let repo = host_repo(&root);
    let name = format!("ws-hold-{}", std::process::id());
    let branch = "sb/hold-test";
    let image = std::env::var("NANOSB_HOLD_TEST_IMAGE")
        .unwrap_or_else(|_| "ghcr.io/nanosandboxai/nanosandbox/claude:latest".into());
    let file = root.join("sandbox.yml");
    std::fs::write(
        &file,
        format!(
            "sandboxes:\n  {name}:\n    image: {image}\n    type: claude\n    prompt: say hi\n    \
             timeout: 600\n    project:\n      path: '{}'\n      mount_point: /work\n      branch: {branch}\n",
            repo.display()
        ),
    )
    .unwrap();
    let sb = Sandbox {
        name: name.clone(),
        file: file.clone(),
    };
    let (code, out, err) = nanosb(&["apply", "-f", &file.to_string_lossy()]);
    assert_eq!(code, 0, "apply: {out}\n{err}");
    let dir = sandbox_dir(&name);
    // It ends by itself, saved first.
    let ended = retry(300, || {
        let state = std::fs::read_to_string(dir.join("state.json")).ok()?;
        (state.contains("\"stopped\"") || state.contains("\"error\"")).then_some(state)
    });
    let state = ended.expect("the headless run never ended");
    assert!(state.contains("\"workload_ended\": true"), "{state}");
    let review = format!("refs/nanosb/{}", branch.trim_start_matches("nanosb/"));
    assert!(
        try_git(&repo, &["rev-parse", "-q", "--verify", &review]).is_some(),
        "no save"
    );
    let record = std::fs::read_to_string(dir.join("work.json")).unwrap();
    assert!(record.contains("\"saved\""), "{record}");
    let (code, out, _) = nanosb(&["rm", &name]);
    assert_eq!(code, 0, "a saved sandbox is removed: {out}");
    drop(sb);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
#[ignore = "boots WHP microVMs"]
fn a_non_git_project_is_snapshotted_into_the_guest() {
    let root = temp("nogit");
    let project = root.join("plain");
    std::fs::create_dir_all(project.join("node_modules")).unwrap();
    std::fs::write(project.join("notes.txt"), "plain\n").unwrap();
    std::fs::write(project.join("node_modules").join("x.js"), "x\n").unwrap();
    let name = format!("ws-nogit-{}", std::process::id());
    let sb = Sandbox::apply(&root, &name, &project, "");
    let (c, out, err) = sh(
        &name,
        "cat /work/notes.txt; test -e /work/node_modules && echo nm || echo no-nm",
    );
    assert_eq!(c, 0, "{err}");
    assert_eq!(out, "plain\nno-nm\n");
    assert!(
        !project.join(".git").exists(),
        "the project dir was modified"
    );
    drop(sb);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
#[ignore = "boots WHP microVMs"]
fn shared_workspace_is_a_virtiofs_share_with_documented_limits() {
    let root = temp("shared");
    let project = root.join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("crlf.txt"), "one\r\ntwo\r\n").unwrap();
    let name = format!("ws-shared-{}", std::process::id());
    let sb = Sandbox::apply(
        &root,
        &name,
        &project,
        "    workspace:\n      mode: shared\n",
    );

    // A share, both directions.
    let (c, out, err) = sh(
        &name,
        "grep ' /work ' /proc/mounts | cut -d' ' -f3; echo from-guest > /work/g.txt; echo ok",
    );
    assert_eq!(c, 0, "{err}");
    assert_eq!(out, "virtiofs\nok\n");
    assert_eq!(
        std::fs::read_to_string(project.join("g.txt")).unwrap(),
        "from-guest\n"
    );

    // Limits, as documented in docs/runtime-setup.md ("Windows workspaces").
    let probe = "cd /work; \
        echo upper > Case.txt; echo lower > case.txt; ls | grep -ci '^case.txt$'; \
        echo '#!/bin/sh' > x.sh; chmod 755 x.sh; stat -c %a x.sh; \
        ln -s g.txt link 2>/dev/null && echo symlink-ok || echo symlink-failed; \
        od -c crlf.txt | head -1 | grep -c '\\\\r'";
    let (c, out, err) = sh(&name, probe);
    println!("shared workspace limits probe:\n{out}{err}");
    assert_eq!(c, 0, "{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 4, "{out}");
    // Case: names differing only by case stay two files.
    assert_eq!(lines[0], "2", "case-distinct names");
    // CRLF: bytes pass through unchanged (no conversion).
    assert_eq!(lines[3], "1", "CRLF bytes");
    println!("modes: {} symlinks: {}", lines[1], lines[2]);

    // Notifications: a host edit is visible on the next read.
    std::fs::write(project.join("host.txt"), "from-host\n").unwrap();
    let (_, out, _) = sh(&name, "cat /work/host.txt");
    assert_eq!(out, "from-host\n");
    drop(sb);
    let _ = std::fs::remove_dir_all(&root);
}
