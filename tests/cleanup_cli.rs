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
    let way_out = format!("nanosb cleanup --clone {clone} --no-limits");
    assert!(said.contains("over a limit"), "{said}");
    assert!(said.contains(&way_out), "{said}");
    assert!(c.clone.join("work").exists());
    let said = c.run(nanosb, &["cleanup", "--clone", &clone, "--no-limits"]);
    assert!(!c.clone.exists(), "{said}");
    let work = git(&c.project, &["show", "refs/nanosb/large001:work"]);
    assert_eq!(work, "w", "{said}");
}

/// An app that was started from the Finder may have 256 files open: more files
/// in Git LFS, and more packs in the project, are no obstacle.
#[cfg(unix)]
#[test]
fn many_files_are_saved_with_few_open_at_once() {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt;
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
    let script = c.home.join("packs");
    std::fs::write(
        &script,
        "set -e\nfor n in $(seq 300); do\n\
         id=$(echo $n | git hash-object -w --stdin)\n\
         tree=$(printf '100644 blob %s\\tf\\n' $id | git mktree)\n\
         last=$(git -c user.name=t -c user.email=t@t commit-tree -m $n ${last:+-p $last} $tree)\n\
         printf '%s\\n' $id $tree $last | git pack-objects -q .git/objects/pack/pack >/dev/null\n\
         done\ngit prune-packed\ngit update-ref refs/heads/many $last\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, PermissionsExt::from_mode(0o755)).unwrap();
    c.run("sh", &[&script.display().to_string()]);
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
