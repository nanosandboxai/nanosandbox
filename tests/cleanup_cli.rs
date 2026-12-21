//! `nanosb cleanup --clone`: a clone over a limit is kept with the way out, and
//! that way works.

use std::path::Path;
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

#[test]
fn a_clone_over_a_limit_is_saved_without_limits() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let home = root.join("home");
    let project = root.join("app");
    std::fs::create_dir_all(&project).unwrap();
    git(&project, &["init", "-q", "-b", "main"]);
    git(&project, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let hash = sandbox::project::clones_dir(&project);
    let clones = home
        .join(".nanosandbox/clones")
        .join(hash.file_name().unwrap());
    std::fs::create_dir_all(&clones).unwrap();
    let mut mount = sandbox::ProjectMount::detect(&project).unwrap();
    let clone = mount
        .setup_in(&clones, "large001", &sandbox::BranchStrategy::Auto)
        .unwrap();
    std::fs::write(clone.join("work"), "w").unwrap();
    // More than a list of refs may have.
    let refs = clone.join(".git/packed-refs");
    let was = std::fs::read_to_string(&refs).unwrap_or_default();
    std::fs::write(&refs, format!("{was}# {}\n", "x".repeat(65 << 20))).unwrap();

    let cleanup = |more: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_nanosb"))
            .args(["cleanup", "--clone"])
            .arg(&clone)
            .args(more)
            .current_dir(&project)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("NANOSB_HOME", home.join(".nanosandbox"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let said = cleanup(&[]);
    let way_out = format!("nanosb cleanup --clone {} --no-limits", clone.display());
    assert!(said.contains("over a limit"), "{said}");
    assert!(said.contains(&way_out), "{said}");
    assert!(clone.join("work").exists());
    let said = cleanup(&["--no-limits"]);
    assert!(!clone.exists(), "{said}");
    assert_eq!(
        git(&project, &["show", "refs/nanosb/large001:work"]),
        "w",
        "{said}"
    );
}
