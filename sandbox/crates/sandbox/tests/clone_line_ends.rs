//! What the guest's git says of a new clone when the user's git turns line ends
//! to CRLF, as Git for Windows does unless told otherwise. A test program of its
//! own: libgit2 reads the user's settings once for a process.
#![cfg(unix)]

use std::path::Path;
use std::process::Command;

use sandbox::{BranchStrategy, ProjectMount};

fn git(dir: &Path, home: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The clone has the line ends the project has in git, so a guest, whose git has
/// none of the user's settings, sees no file as changed, and its scripts run.
/// `.gitattributes` still counts.
#[test]
fn a_new_clone_shows_no_change_to_the_guests_git() {
    let tmp = tempfile::tempdir().unwrap();
    let (user, guest) = (tmp.path().join("user"), tmp.path().join("guest-home"));
    std::fs::create_dir_all(&user).unwrap();
    std::fs::create_dir_all(&guest).unwrap();
    // `eol`: what `text` files get on Windows without a setting.
    let settings = "[core]\n\tautocrlf = true\n\teol = crlf\n";
    std::fs::write(user.join(".gitconfig"), settings).unwrap();
    std::env::set_var("HOME", &user);
    std::env::set_var("XDG_CONFIG_HOME", user.join("none"));
    std::env::set_var("NANOSB_HOME", tmp.path().join("home"));

    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &guest, &["init", "-q", "-b", "main"]);
    let write = |name: &str, text: &[u8]| std::fs::write(src.join(name), text).unwrap();
    write(".gitattributes", b"*.md text=auto\n*.bat text eol=crlf\n");
    write("run.sh", b"#!/bin/sh\necho ok\n");
    write("readme.md", b"one\ntwo\n");
    write("win.bat", b"echo ok\r\n");
    write("kept.txt", b"with\r\ncrlf in git\r\n");
    git(&src, &guest, &["add", "-A"]);
    git(&src, &guest, &["commit", "-q", "-m", "init"]);

    for deferred in [false, true] {
        let mut pm = ProjectMount::detect(&src).unwrap();
        let clone = match deferred {
            true => pm.setup_deferred("lineend2", &BranchStrategy::Auto),
            false => pm.setup("lineend1", &BranchStrategy::Auto),
        }
        .unwrap();
        let read = |name: &str| std::fs::read(clone.join(name)).unwrap();
        assert_eq!(read("run.sh"), b"#!/bin/sh\necho ok\n");
        assert_eq!(read("readme.md"), b"one\ntwo\n");
        assert_eq!(read("win.bat"), b"echo ok\r\n");
        assert_eq!(read("kept.txt"), b"with\r\ncrlf in git\r\n");
        // As the guest has it: the same files, with other inodes and times, so
        // git has to read each.
        let copy = tmp.path().join(format!("copy-{deferred}"));
        let done = Command::new("cp").arg("-R").args([&clone, &copy]).status();
        assert!(done.unwrap().success());
        assert_eq!(git(&copy, &guest, &["status", "--porcelain"]), "");
        // To the host nothing changed either, and what it writes there (Discard)
        // has the same line ends.
        let host = sandbox::clone_git::CloneGit::open(&clone).unwrap();
        let config = std::fs::read_to_string(host.git_dir().join("config")).unwrap();
        assert!(config.contains("autocrlf = input"), "{config}");
        assert!(config.contains("eol = lf"), "{config}");
        drop(host);
        pm.teardown().unwrap();
        let id = if deferred { "lineend2" } else { "lineend1" };
        let saved = git(&src, &guest, &["rev-parse", &format!("refs/nanosb/{id}")]);
        assert_eq!(saved, git(&src, &guest, &["rev-parse", "main"]));
    }
}
