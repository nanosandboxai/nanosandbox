//! How long making and saving a clone takes, by the public API alone, so that
//! the same file measures an earlier version too:
//!
//!   cargo test --release -p sandbox --test measure_clone -- --ignored --nocapture
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

use sandbox::{BranchStrategy, ProjectMount};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// `n` refs `<prefix><i>` in `repo`, each with a commit of its own.
fn add_commits(repo: &Path, prefix: &str, n: usize) {
    let mut git = Command::new("git")
        .args(["-c", "fastimport.unpackLimit=0"])
        .args(["fast-import", "--quiet", "--force"])
        .current_dir(repo)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut to = std::io::BufWriter::new(git.stdin.take().unwrap());
    for i in 0..n {
        let text = format!("own {i}");
        let when = 1_700_000_000 + i;
        let size = text.len();
        write!(
            to,
            "commit {prefix}{i}\ncommitter t <t@t> {when} +0000\ndata 1\nx\n\
             from refs/heads/main^0\nM 100644 inline f{i}\ndata {size}\n{text}\n"
        )
        .unwrap();
    }
    drop(to);
    assert!(git.wait().unwrap().success());
}

#[test]
#[ignore = "a measurement"]
fn measure() {
    for (what, files, big_mb, tags, own, pack) in [
        ("small", 10, 0, 0, 0, false),
        ("20,000 files, packed", 20_000, 0, 0, 0, true),
        ("20,000 files, loose objects", 20_000, 0, 0, 0, false),
        ("a 300 MB pack", 10, 300, 0, 0, true),
        ("1,000 tags", 10, 0, 1_000, 0, false),
        ("10,000 tags", 10, 0, 10_000, 0, false),
        ("1,000 tags of the agent's", 10, 0, 0, 1_000, false),
        ("10,000 tags of the agent's", 10, 0, 0, 10_000, false),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("app");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        for n in 0..files {
            let dir = repo.join(format!("d{}", n % 200));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("f{n}")), format!("{n}\n").repeat(100)).unwrap();
        }
        if big_mb > 0 {
            let mut noise = vec![0; big_mb << 20];
            let mut random = std::fs::File::open("/dev/urandom").unwrap();
            std::io::Read::read_exact(&mut random, &mut noise).unwrap();
            std::fs::write(repo.join("big"), noise).unwrap();
        }
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "init"]);
        add_commits(&repo, "refs/tags/v", tags);
        if pack {
            git(&repo, &["repack", "-qad"]);
        }
        let mut pm = ProjectMount::detect(&repo).unwrap();
        let t = Instant::now();
        let clone = pm
            .setup_in(
                &tmp.path().join("clones"),
                "measure1",
                &BranchStrategy::Auto,
            )
            .unwrap();
        let made = t.elapsed();
        std::fs::write(clone.join("work"), "w").unwrap();
        add_commits(&clone, "refs/tags/own", own);
        let t = Instant::now();
        let all = pm.teardown().is_ok();
        println!(
            "{what}: made in {made:.2?}, saved in {:.2?}{}",
            t.elapsed(),
            if all { "" } else { " (not all of it at once)" }
        );
    }
}
