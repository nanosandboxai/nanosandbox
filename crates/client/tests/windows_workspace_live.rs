//! Project workspaces of a real WHP microVM, through `nanosb apply` and the
//! sandbox supervisor:
//!
//! - the default: the project folder itself, shared, as on macOS and Linux.
//! - isolated (WIN-43, written in the file): the clone lives on the guest's disk; changes move
//!   between the host repository and the guest by git over the exec
//!   channel; `auto_sync` decides whether the project repository is written
//!   while it runs.
//! - shared (WIN-44): the project directory is a virtio-fs share from NTFS,
//!   with the documented limits (case, modes, symlinks, CRLF, notifications).
//!
//!   cargo build -p nanosb-cli --no-default-features --features runtime-host --bin nanosb --bin nanosb-runtime
//!   cargo test -p nanosb-client --test windows_workspace_live -- --ignored --nocapture --test-threads=1
//!
//! Needs the WHP support files (`NANOSB_DEPS_DIR`), the exec agent, git on
//! the host and internet access (pulls `alpine/git`, which has git).
#![cfg(windows)]
#[path = "live_common/hub.rs"]
mod hub;
#[path = "live_common/images.rs"]
mod images;
use hub::hub;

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
    let image = std::env::var("NANOSB_GIT_TEST_IMAGE")
        .unwrap_or_else(|_| hub("docker.io/alpine/git:latest"));
    images::pull_once(&image, |i| {
        let (code, out, err) = nanosb(&["pull", i]);
        (code == 0).then_some(()).ok_or(out + &err)
    });
    image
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

/// A stopped sandbox whose last save was complete, in `saved`: no command deletes
/// it on the word of that record, each says where the work is and what is never
/// saved, and `--discard-unsaved` removes it.
fn goes_only_when_told_to(name: &str, saved: &str) {
    let (code, out, err) = nanosb(&["rm", name]);
    assert_ne!(code, 0, "{out}");
    for part in [saved, "git ignores", "--discard-unsaved"] {
        assert!(err.contains(part), "{part}: {out}{err}");
    }
    // A save counts only once every program there was ended: nothing can be written
    // after it, and nothing says so.
    assert!(!err.contains("after the save"), "{out}{err}");
    // Nor does a new sandbox of that name take its disk.
    let (code, out, err) = nanosb(&["run", "-d", "--name", name, &image()]);
    assert_ne!(code, 0, "{out}");
    assert!(err.contains(saved), "{out}{err}");
    let (_, out, err) = nanosb(&["gc", "--dry-run"]);
    let kept = out.lines().find(|l| l.starts_with("Kept "));
    assert!(kept.is_some_and(|l| l.contains(name)), "{out}{err}");
    assert!(sandbox_dir(name).join("rw.ext4").exists());
    let (code, out, err) = nanosb(&["rm", "--discard-unsaved", name]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(!sandbox_dir(name).exists());
}

/// What makes `nanosb apply` keep the project on the sandbox's own disk.
const ISOLATED: &str = "    workspace:\n      mode: isolated\n";

struct Sandbox {
    name: String,
    file: PathBuf,
}

impl Sandbox {
    fn apply(root: &Path, name: &str, project: &Path, extra: &str) -> Self {
        Self::apply_saying(root, name, project, extra).0
    }

    /// [`Sandbox::apply`], and what `nanosb apply` said beside its table.
    fn apply_saying(root: &Path, name: &str, project: &Path, extra: &str) -> (Self, String) {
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
        let said = s.up();
        (s, said)
    }

    /// Returns what `nanosb apply` said beside its table.
    fn up(&self) -> String {
        let (code, out, err) = nanosb(&["apply", "-f", &self.file.to_string_lossy()]);
        assert_eq!(code, 0, "apply: {out}\n{err}");
        let (c, o, e) = sh(&self.name, "true");
        assert_eq!(c, 0, "sandbox never served exec: {o}\n{e}");
        err
    }

    /// Returns what it said.
    fn stop(&self) -> String {
        let (code, out, err) = nanosb(&["stop", &self.name]);
        assert_eq!(code, 0, "stop: {out}\n{err}");
        out
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = Command::new(nanosb_bin())
            .args(["rm", "-f", "--discard-unsaved", &self.name])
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
        &format!("      branch: {branch}\n      auto_sync: true\n{ISOLATED}"),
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
    let sb = Sandbox::apply(
        &root,
        &name,
        &repo,
        &format!("      branch: {branch}\n{ISOLATED}"),
    );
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
    // `fresh_rootfs` would start it on another disk: refused. Another size leaves it its disk.
    let yml = std::fs::read_to_string(&sb.file).unwrap();
    std::fs::write(&sb.file, format!("{yml}      fresh_rootfs: true\n")).unwrap();
    let (code, out, err) = nanosb(&["apply", "-f", &sb.file.to_string_lossy()]);
    assert_ne!(code, 0, "{out}{err}");
    assert!(
        format!("{out}{err}").contains("would start it on another disk"),
        "{out}{err}"
    );
    for more in ["    disk: 4096\n", ""] {
        std::fs::write(&sb.file, format!("{yml}{more}")).unwrap();
        sb.up();
        let (c, out, err) = sh(&name, "cat /work/g.txt");
        assert_eq!((c, out.as_str()), (0, "guest\n"), "{more}: {err}");
    }
    sb.stop();
    // And it is recorded as saved.
    let record = std::fs::read_to_string(sandbox_dir(&name).join("work.json")).unwrap();
    assert!(record.contains("\"saved\""), "{record}");
    goes_only_when_told_to(&name, &review);
    drop(sb);
    let _ = std::fs::remove_dir_all(&root);
}

/// A sandbox with no `branch:` has one branch for its life: what is committed
/// after a stop and a start is saved to the same ref as what came before.
#[test]
#[ignore = "boots WHP microVMs"]
fn a_workspace_without_a_branch_name_is_saved_at_every_stop() {
    let root = temp("nobranch");
    let repo = host_repo(&root);
    let name = format!("ws-nobranch-{}", std::process::id());
    let sb = Sandbox::apply(&root, &name, &repo, ISOLATED);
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
    let said = sb.stop();
    let saved = refs();
    assert!(saved.starts_with("refs/nanosb/"), "{saved}");
    assert!(said.contains(&format!("`git merge {saved}`")), "{said}");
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
    goes_only_when_told_to(&name, &saved);
    drop(sb);
    let _ = std::fs::remove_dir_all(&root);
}

/// Programs that go on writing while the sandbox stops, one of them deaf to SIGTERM and SIGHUP
/// and in a session of its own: they are ended before the last part of the save, so
/// what is on the disk afterwards is what the project got. What git ignores stays
/// and is named; a commit that only a tag holds comes.
#[test]
#[ignore = "boots WHP microVMs"]
fn nothing_is_written_after_the_save_of_a_stop() {
    let root = temp("quiet");
    let repo = host_repo(&root);
    let name = format!("ws-quiet-{}", std::process::id());
    let sb = Sandbox::apply(&root, &name, &repo, ISOLATED);
    let (c, out, err) = sh(
        &name,
        "cd /work && echo .env > .gitignore && echo KEY=1 > .env && \
         git checkout -q --detach && \
         git -c user.name=g -c user.email=g@g commit -q --allow-empty -m tagged && \
         git tag kept && git checkout -q - && \
         (setsid sh -c 'trap \"\" TERM HUP; while :; do date +%s%N >> late.txt; done' \
         </dev/null >/dev/null 2>&1 &) ; sleep 1; test -s late.txt",
    );
    assert_eq!(c, 0, "{out}{err}");
    sb.stop();
    let record = std::fs::read_to_string(sandbox_dir(&name).join("work.json")).unwrap();
    assert!(record.contains("\"saved\""), "{record}");
    assert!(record.contains("\"ignored\":\".env\""), "{record}");
    let saved = git(
        &repo,
        &["for-each-ref", "--format=%(refname)", "refs/nanosb"],
    );
    let head = git(&repo, &["rev-parse", &saved]);
    let more = git(
        &repo,
        &["for-each-ref", "--format=%(refname)", "refs/nanosb-more"],
    );
    assert!(more.ends_with("/tag/kept"), "{more}");
    sb.up();
    let (c, out, err) = sh(
        &name,
        "cd /work && git status --porcelain && git rev-parse HEAD",
    );
    assert_eq!((c, out.trim()), (0, head.as_str()), "{err}");
    sb.stop();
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
             timeout: 600\n    project:\n      path: '{}'\n      mount_point: /work\n      branch: {branch}\n{ISOLATED}",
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
    // Written while it runs or its guest waits for the save. (Refused once the last
    // part of the save has begun, and then it failed to start in time here.)
    let written = retry(60, || {
        (sh(&name, "echo held > /work/held.txt").0 == 0).then_some(())
    });
    assert!(written.is_some(), "nothing could be written before its end");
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
    // With its disks held since the save, the VM still ends at once, by itself and with
    // the workload's own exit code.
    let state: serde_json::Value = serde_json::from_str(&state).unwrap();
    let ended = state["exited_at_ms"].as_u64().unwrap();
    let written = repo.join(".git").join(&review);
    let saved = std::fs::metadata(written).unwrap().modified().unwrap();
    let saved = saved
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    assert!(ended.abs_diff(saved) < 30_000, "saved {saved}, {state}");
    assert_ne!(state["exit_code"], 255, "{state}");
    assert!(
        !state["notices"]
            .to_string()
            .contains("not all brought back"),
        "{state}"
    );
    // What was written there came, not only a ref.
    assert_eq!(git(&repo, &["show", &format!("{review}:held.txt")]), "held");
    let record = std::fs::read_to_string(dir.join("work.json")).unwrap();
    assert!(record.contains("\"saved\""), "{record}");
    goes_only_when_told_to(&name, &review);
    drop(sb);
    let _ = std::fs::remove_dir_all(&root);
}

/// A git project with nothing said of a mode: the sandbox works in the user's own
/// folder, as on macOS and Linux. The folder stays one that git and programs on
/// Windows can work with, also a checkout with CRLF line ends.
#[test]
#[ignore = "boots WHP microVMs"]
fn a_git_project_is_worked_on_in_its_own_folder() {
    let root = temp("default");
    let repo = host_repo(&root);
    // As Git for Windows checks out: CRLF in the folder, LF in git.
    std::fs::write(repo.join("many.txt"), "1\n2\n3\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "many"]);
    let host_git = |args: &[&str]| {
        // (The machine may have no identity of the user's.)
        let mut all = vec!["-c", "core.autocrlf=true"];
        all.extend(["-c", "user.name=h", "-c", "user.email=h@h"]);
        all.extend(args);
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(&all)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    // In the user's own settings, which the guest does not see.
    let settings = root.join("gitconfig");
    std::fs::write(&settings, "[core]\n\tautocrlf = true\n").unwrap();
    std::env::set_var("GIT_CONFIG_GLOBAL", &settings);
    for f in ["a.txt", "many.txt"] {
        std::fs::remove_file(repo.join(f)).unwrap();
    }
    host_git(&["checkout", "-q", "--", "."]);
    assert!(std::fs::read_to_string(repo.join("many.txt"))
        .unwrap()
        .contains("\r\n"));
    let config = std::fs::read(repo.join(".git").join("config")).unwrap();
    // An editor: nobody can move the file while it is open.
    let held = {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ_WRITE: u32 = 3;
        let mut open = std::fs::OpenOptions::new();
        open.read(true).share_mode(FILE_SHARE_READ_WRITE);
        open.open(repo.join("many.txt")).unwrap()
    };
    let name = format!("ws-default-{}", std::process::id());
    let (sb, said) = Sandbox::apply_saying(&root, &name, &repo, "      branch: sb/unused\n");
    assert!(!said.contains("notice:"), "{said}");

    let (c, out, err) = sh(
        &name,
        "cd /work && grep ' /work ' /proc/mounts | cut -d' ' -f3 && git symbolic-ref --short HEAD && \
         git status --porcelain && echo status-was-clean && echo guest >> a.txt && echo new > made.sh && \
         chmod +x made.sh && mkdir -p sub && echo x > sub/f && git add -A && \
         git -c user.name=g -c user.email=g@g commit -qm guest && git show --name-only --format= HEAD",
    );
    assert_eq!(c, 0, "{out}{err}");
    assert_eq!(
        out, "virtiofs\nmain\nstatus-was-clean\na.txt\nmade.sh\nsub/f\n",
        "{err}"
    );
    let after = std::fs::read(repo.join(".git").join("config")).unwrap();
    assert_eq!(after, config, "the repository's settings were changed");
    // The folder is as it was to programs on Windows: any spelling finds a file,
    // and one that has a file open stopped nothing.
    for file in ["A.TXT", "MADE.sh", "Sub/F"] {
        assert!(repo.join(file).exists(), "{file}: the folder was changed");
    }
    drop(held);
    // At once in the user's folder and repository, on the user's branch.
    assert_eq!(host_git(&["log", "-1", "--format=%s"]).trim(), "guest");
    assert_eq!(
        host_git(&["status", "--porcelain"]),
        "",
        "the folder is as committed"
    );
    assert_eq!(host_git(&["show", "HEAD:many.txt"]), "1\n2\n3\n");
    // Programs on Windows change, rename and delete what the sandbox made.
    std::fs::write(repo.join("made.sh"), "host\n").unwrap();
    std::fs::rename(repo.join("sub").join("f"), repo.join("sub").join("g")).unwrap();
    std::fs::remove_dir_all(repo.join("sub")).unwrap();
    host_git(&["checkout", "-q", "--", "."]);
    host_git(&["commit", "-q", "--allow-empty", "-m", "host again"]);
    let (c, out, err) = sh(
        &name,
        "cd /work && cat made.sh sub/f && git log -1 --format=%s",
    );
    assert_eq!(
        (c, out.replace('\r', "").as_str()),
        (0, "new\nx\nhost again\n"),
        "{err}"
    );
    sb.stop();
    let refs = git(&repo, &["for-each-ref", "--format=%(refname)"]);
    assert_eq!(refs, "refs/heads/main", "no ref of the sandbox's");
    let (code, out, err) = nanosb(&["rm", &name]);
    assert_eq!(code, 0, "nothing to ask about: {out}{err}");
    assert!(repo.join("made.sh").exists());
    std::env::remove_var("GIT_CONFIG_GLOBAL");
    drop(sb);
    let _ = std::fs::remove_dir_all(&root);
}

/// A sandbox from when its own disk was the default (here: made with the mode in
/// the file, which then goes): it keeps its disk, starts as before, and `apply`
/// names the way to change over. Nothing is switched under it.
#[test]
#[ignore = "boots WHP microVMs"]
fn a_sandbox_that_has_its_own_disk_keeps_it() {
    let root = temp("before");
    let repo = host_repo(&root);
    let name = format!("ws-before-{}", std::process::id());
    let sb = Sandbox::apply(&root, &name, &repo, ISOLATED);
    let (c, _, err) = sh(&name, "echo only-here > /work/g.txt");
    assert_eq!(c, 0, "{err}");
    let yml = std::fs::read_to_string(&sb.file).unwrap();
    std::fs::write(&sb.file, yml.replace(ISOLATED, "")).unwrap();
    // While it runs, and after a stop.
    for stopped in [false, true] {
        if stopped {
            sb.stop();
        }
        let said = sb.up();
        for part in ["keeps it", "rm --discard-unsaved"] {
            assert!(said.contains(part), "{part}: {said}");
        }
        let (c, out, err) = sh(&name, "cat /work/g.txt; grep -c ' /work ' /proc/mounts");
        assert_eq!(out, "only-here\n0\n", "{c} {err}");
        assert!(!repo.join("g.txt").exists());
    }
    sb.stop();
    // The way it names.
    let (code, out, err) = nanosb(&["rm", "--discard-unsaved", &name]);
    assert_eq!(code, 0, "{out}{err}");
    sb.up();
    let (c, out, err) = sh(&name, "grep ' /work ' /proc/mounts | cut -d' ' -f3");
    assert_eq!((c, out.as_str()), (0, "virtiofs\n"), "{err}");
    drop(sb);
    let _ = std::fs::remove_dir_all(&root);
}

/// A folder that is no git repository is shared into the sandbox, as on macOS
/// and Linux, the repositories in it included: what the sandbox changes is in
/// the folder at once, so nothing is asked when it is removed.
#[test]
#[ignore = "boots WHP microVMs"]
fn a_folder_that_is_no_repository_is_shared() {
    let root = temp("nogit");
    let folder = root.join("plain");
    std::fs::create_dir_all(folder.join("node_modules")).unwrap();
    std::fs::write(folder.join("notes.txt"), "plain\n").unwrap();
    std::fs::write(folder.join("node_modules").join("x.js"), "x\n").unwrap();
    std::fs::rename(host_repo(&root), folder.join("repo")).unwrap();
    let name = format!("ws-nogit-{}", std::process::id());
    // Also with `mode: isolated`: nothing could be saved back into it.
    let (sb, said) = Sandbox::apply_saying(&root, &name, &folder, ISOLATED);
    assert!(said.contains("works in the folder itself"), "{said}");
    let (c, out, err) = sh(
        &name,
        "cd /work && grep ' /work ' /proc/mounts | cut -d' ' -f3; cat notes.txt node_modules/x.js \
         repo/a.txt; git -c safe.directory='*' -C repo log --format=%s; \
         echo guest > g.txt; echo guest > repo/a.txt; echo ok",
    );
    assert_eq!(c, 0, "{err}");
    assert_eq!(out, "virtiofs\nplain\nx\nhost one\nhost one\nok\n", "{err}");
    let host = |file: &str| std::fs::read_to_string(folder.join(file)).unwrap();
    assert_eq!(
        (host("g.txt"), host("repo/a.txt")),
        ("guest\n".into(), "guest\n".into())
    );
    assert!(!folder.join(".git").exists());
    sb.stop();
    let (code, out, err) = nanosb(&["rm", &name]);
    assert_eq!(code, 0, "nothing to ask about: {out}{err}");
    assert_eq!(host("g.txt"), "guest\n");
    drop(sb);
    let _ = std::fs::remove_dir_all(&root);
}

/// A sandbox that has a copy of such a folder on its own disk, as 0.4.0-rc1 to
/// rc5 made them (here: the project's `.git` goes after the create). It keeps
/// working on the copy, is never said to be saved, and goes only when told to.
#[test]
#[ignore = "boots WHP microVMs"]
fn a_copy_of_a_plain_folder_stays_until_told_to_go() {
    let root = temp("copy");
    let repo = host_repo(&root);
    let name = format!("ws-copy-{}", std::process::id());
    let sb = Sandbox::apply(&root, &name, &repo, ISOLATED);
    sb.stop();
    std::fs::rename(repo.join(".git"), root.join("was.git")).unwrap();

    let said = sb.up();
    assert!(said.contains("works on a copy"), "{said}");
    let (c, _, err) = sh(&name, "echo only-here > /work/g.txt");
    assert_eq!(c, 0, "{err}");
    sb.stop();
    let record = std::fs::read_to_string(sandbox_dir(&name).join("work.json")).unwrap();
    assert!(record.contains("\"unsaved\""), "{record}");
    let (code, out, err) = nanosb(&["rm", &name]);
    assert_ne!(code, 0, "{out}");
    assert!(err.contains("copy out what you need"), "{out}{err}");

    // It is all there to be copied out.
    sb.up();
    let (c, out, err) = sh(&name, "cat /work/g.txt");
    assert_eq!((c, out.as_str()), (0, "only-here\n"), "{err}");
    assert!(!repo.join("g.txt").exists());
    sb.stop();
    let (code, out, err) = nanosb(&["rm", "--discard-unsaved", &name]);
    assert_eq!(code, 0, "{out}{err}");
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
        echo upper > Case.txt; echo lower > case.txt; ls | grep -i '^case.txt$'; \
        echo '#!/bin/sh' > x.sh; chmod 755 x.sh; stat -c %a x.sh; \
        ln -s g.txt link 2>/dev/null && echo symlink-ok || echo symlink-failed; \
        od -c crlf.txt | head -1 | grep -c '\\\\r'";
    let (c, out, err) = sh(&name, probe);
    println!("shared workspace limits probe:\n{out}{err}");
    assert_eq!(c, 0, "{err}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 4, "{out}");
    // Case: as on Windows, one file, with the name it was made with.
    assert_eq!(lines[0], "Case.txt", "case");
    let text = std::fs::read_to_string(project.join("CASE.TXT")).unwrap();
    assert_eq!(text, "lower\n", "the folder was changed");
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
