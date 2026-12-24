//! Saving a clone in a process of its own (`sandbox::clone_worker`), with the
//! real program: what would hang or fill the one that opens it ends in time,
//! and the clone is kept with the reason.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use nanosb_host::gitcmd::{At, CloneGit, NO_SUBMODULES};
use sandbox::{BranchStrategy, ProjectMount};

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
    source: PathBuf,
    clone: PathBuf,
    mount: ProjectMount,
}

fn case() -> Case {
    sandbox::clone_worker::use_program(env!("CARGO_BIN_EXE_nanosb-runtime").into());
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("app");
    std::fs::create_dir(&source).unwrap();
    git(&source, &["init", "-q", "-b", "main"]);
    git(&source, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let mut mount = ProjectMount::detect(&source).unwrap();
    let clones = tmp.path().join("clones");
    let clone = mount
        .setup_in(&clones, "worker01", &BranchStrategy::Auto)
        .unwrap();
    std::fs::write(clone.join("work"), "w").unwrap();
    Case {
        _tmp: tmp,
        source,
        clone,
        mount,
    }
}

impl Case {
    fn kept(&mut self, why: &str) {
        let t = Instant::now();
        let said = self.mount.teardown_with_notes().unwrap_err();
        assert!(said.contains(why), "{said}");
        assert!(self.clone.join("work").exists());
        let refs = git(&self.source, &["for-each-ref", "refs/nanosb-incoming"]);
        assert_eq!(refs, "");
        assert!(t.elapsed() < Duration::from_secs(90), "{:?}", t.elapsed());
    }
}

#[test]
fn it_saves() {
    let mut c = case();
    // Twice: a sync while it lives, then the save.
    git(&c.clone, &["add", "-A"]);
    git(&c.clone, &["commit", "-qm", "one"]);
    c.mount.create_source_branch_and_fetch().unwrap();
    std::fs::write(c.clone.join("late"), "l").unwrap();
    assert_eq!(c.mount.teardown_with_notes().unwrap(), Vec::<String>::new());
    let files = git(
        &c.source,
        &["ls-tree", "--name-only", "refs/nanosb/worker01"],
    );
    assert_eq!(files, "late\nwork");
    assert!(!c.clone.exists());
}

/// A pipe where git reads a file: whoever opens it waits for ever.
#[test]
fn a_pipe_ends_in_time() {
    let left = || {
        let all = std::fs::read_dir(std::env::temp_dir()).unwrap().flatten();
        all.filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with(&format!("nanosb-work-{}-", std::process::id()))
        })
        .map(|e| e.path())
        .collect::<std::collections::HashSet<_>>()
    };
    let before = left();
    for name in [".gitignore", ".gitattributes"] {
        let mut c = case();
        let pipe = c.clone.join(name);
        assert!(Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success());
        let own = CloneGit::open(&c.clone).unwrap();
        let t = Instant::now();
        let status = At::Clone(&own)
            .git()
            .args(["status", "--porcelain", NO_SUBMODULES])
            .output();
        assert!(t.elapsed() < Duration::from_secs(40));
        if let Err(e) = status {
            assert!(e.to_string().contains("never came"), "{e}");
        }
        c.kept("waited for something that never came");
    }
    // What the stopped ones had copied is gone, once the other tests' are too.
    let until = Instant::now() + Duration::from_secs(30);
    while !left().is_subset(&before) {
        assert!(Instant::now() < until, "{:?}", left());
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn an_endless_file_is_not_read() {
    let mut c = case();
    let file = std::fs::File::create(c.clone.join("huge")).unwrap();
    file.set_len(1 << 40).unwrap();
    c.kept("huge is too large to commit (1024 GB)");
    // One that git refuses as well: an index, a pack.
    let mut c = case();
    let file = std::fs::File::create(c.clone.join(".git/index")).unwrap();
    file.set_len(1 << 40).unwrap();
    c.kept("larger than");
}

/// An object that is small in the clone and grows past all memory.
#[test]
#[ignore = "writes a 6 GB object; about a minute"]
fn an_object_that_grows_is_stopped() {
    let mut c = case();
    let file = c._tmp.path().join("zeros");
    std::fs::File::create(&file)
        .unwrap()
        .set_len(6 << 30)
        .unwrap();
    let path = file.display().to_string();
    let id = git(
        &c.clone,
        &[
            "-c",
            "core.bigFileThreshold=1m",
            "hash-object",
            "-w",
            "--no-filters",
            &path,
        ],
    );
    let line = format!("100644,{id},grown");
    git(&c.clone, &["update-index", "--add", "--cacheinfo", &line]);
    git(&c.clone, &["commit", "-qm", "grown"]);
    std::fs::write(c.clone.join("grown"), "").unwrap();
    c.kept("could not be read: it");
}

/// A folder that an earlier sandbox had is looked at before the next one gets it:
/// what never answers there does not hold that one up.
#[test]
fn a_folder_that_never_answers_is_given_up() {
    let c = case();
    let config = c.source.join(".git/config");
    std::fs::remove_file(&config).unwrap();
    let made = Command::new("mkfifo").arg(&config).status().unwrap();
    assert!(made.success());
    let t = Instant::now();
    let why = sandbox::folder_repo::Start::of(&c.source, &c.source).unwrap_err();
    let ended = ["waited for something", "took too long"];
    assert!(ended.iter().any(|e| why.contains(e)), "{why}");
    assert!(t.elapsed() < Duration::from_secs(75), "{:?}", t.elapsed());
}

/// A save that takes long ends when the user keeps the clone: nothing is lost,
/// and the next one goes through.
#[test]
fn a_save_ends_on_request() {
    let mut c = case();
    // A pipe: it waits, for long enough to be asked.
    let pipe = c.clone.join(".gitignore");
    let made = Command::new("mkfifo").arg(&pipe).status().unwrap();
    assert!(made.success());
    assert!(!sandbox::clone_worker::stop_saving(&c.clone));
    let clone = c.clone.clone();
    let t = Instant::now();
    let asker = std::thread::spawn(move || {
        while !sandbox::clone_worker::stop_saving(&clone) {
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    let said = c.mount.teardown_with_notes().unwrap_err();
    asker.join().unwrap();
    assert!(said.contains("stopped on request"), "{said}");
    assert!(t.elapsed() < Duration::from_secs(15), "{:?}", t.elapsed());
    std::fs::remove_file(pipe).unwrap();
    c.mount.teardown_with_notes().unwrap();
    assert!(!c.clone.exists());
}
