//! Every place that starts git or opens a repository, by file. A sandbox's
//! agent writes its clone, `.git` included, so a new place is added here on
//! purpose, after a look at what it works on:
//!
//! - a clone only through `CloneGit` (libgit2) or `At::Clone` (the command),
//! - the user's repository through `UserRepo` / `At::Own`,
//! - and saving a clone's work only in `clone_worker`.
use std::collections::BTreeMap;
use std::path::Path;

/// `(file, how many places, what they work on)`.
const PLACES: &[(&str, usize, &str)] = &[
    (
        "crates/host/src/clone_ops.rs",
        1,
        "as_the_user in a UserRepo: git lfs checkout after an apply",
    ),
    (
        "crates/host/src/gitcmd.rs",
        1,
        "host_git, private: only At uses it",
    ),
    (
        "desktop/src-tauri/src/pull_request.rs",
        5,
        "as_the_user in a UserRepo: identity; Tools::run_in: the remote's address, its branches, push, and whether the user's settings go by folder",
    ),
    (
        "runtime/crates/runtime/src/runtime/whp/workspace.rs",
        2,
        "Windows: the user's project (also one setting of it, for the guest's git), a bundle's branch",
    ),
    (
        "sandbox/crates/sandbox/src/bring.rs",
        5,
        "a folder of its own, made by the host: opened twice, and git checks it; the user's own, to look for what came",
    ),
    (
        "sandbox/crates/sandbox/src/clone_git.rs",
        2,
        "the host's own git directory: for a look or a save, and to say in its index what git can't see",
    ),
    (
        "sandbox/crates/sandbox/src/project.rs",
        12,
        "detecting and copying the user's project, before a sandbox has it (its shallow list, its LFS store); its git worktrees",
    ),
    (
        "sandbox/crates/sandbox/src/user_repo.rs",
        3,
        "UserRepo::open, and one of the app's own to push a folder's commits from; an origin on this computer, only to ask where its files are, once it is known to be in no sandbox's folder",
    ),
];

const MARKS: &[&str] = &[
    "Command::new(\"git\")",
    "command(\"git\")",
    "as_the_user(\"git\"",
    "run_in(\"git\"",
    "Repository::open",
    "Repository::init",
    "Repository::discover",
    "RepoBuilder::new",
];

fn count(file: &Path) -> usize {
    let text = std::fs::read_to_string(file).unwrap();
    // The tests of a file are at its end.
    let end = [
        "\nmod tests",
        "\npub(crate) mod tests",
        "\npub(crate) mod test_support",
    ];
    let end = end.iter().filter_map(|m| text.find(m)).min();
    let code = &text[..end.unwrap_or(text.len())];
    code.lines()
        .map(str::trim_start)
        .filter(|l| !l.starts_with("//"))
        .filter(|l| MARKS.iter().any(|m| l.contains(m)))
        .count()
}

fn walk(dir: &Path, root: &Path, found: &mut BTreeMap<String, usize>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let (path, name) = (entry.path(), entry.file_name());
        let name = name.to_string_lossy();
        if path.is_dir() {
            if !matches!(&*name, "target" | "node_modules" | "tests" | "deps")
                && !name.starts_with('.')
            {
                walk(&path, root, found);
            }
        } else if name.ends_with(".rs")
            && !name.ends_with("tests.rs")
            && !name.ends_with("_test.rs")
        {
            let n = count(&path);
            if n > 0 {
                let rel = path.strip_prefix(root).unwrap();
                found.insert(rel.to_string_lossy().replace('\\', "/"), n);
            }
        }
    }
}

/// Where a file is read or copied by its path in the code that saves a clone:
/// each one is looked at, as git's places are, for whether the agent can put a
/// link or a pipe there.
const READS: &[(&str, usize, &str)] = &[
    (
        "crates/host/src/clone_ops.rs",
        8,
        "the host's sandbox records",
    ),
    (
        "sandbox/crates/sandbox/src/big_blob.rs",
        5,
        "the host's side folder, the user's objects",
    ),
    (
        "sandbox/crates/sandbox/src/bring.rs",
        4,
        "the user's repository, the host's side folder",
    ),
    (
        "sandbox/crates/sandbox/src/clone_git.rs",
        4,
        "the host's git directory (and the copy of its index as it was read), the user's settings",
    ),
    (
        "sandbox/crates/sandbox/src/clone_worker.rs",
        3,
        "the host's temp folder, the user's locks",
    ),
    (
        "sandbox/crates/sandbox/src/lfs.rs",
        2,
        "the user's LFS store",
    ),
];

const READ_MARKS: &[&str] = &[
    "fs::read(",
    "fs::read_to_string(",
    "File::open(",
    "fs::copy(",
    "fs::read_dir(",
];

#[test]
fn every_read_by_path_is_known() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for (file, known, _) in READS {
        let text = std::fs::read_to_string(root.join(file)).unwrap();
        let end = ["\nmod tests", "\n#[cfg(test)]"];
        let end = end.iter().filter_map(|m| text.find(m)).min();
        let code = &text[..end.unwrap_or(text.len())];
        let n = code
            .lines()
            .map(str::trim_start)
            .filter(|l| !l.starts_with("//"))
            .filter(|l| READ_MARKS.iter().any(|m| l.contains(m)))
            .count();
        assert_eq!(n, *known, "{file}: read the top of this file");
    }
}

#[test]
fn every_place_that_runs_git_is_known() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = BTreeMap::new();
    for dir in [
        "src",
        "crates",
        "desktop/src-tauri/src",
        "runtime/crates",
        "sandbox/crates",
    ] {
        walk(&root.join(dir), root, &mut found);
    }
    let known: BTreeMap<String, usize> = PLACES.iter().map(|p| (p.0.to_string(), p.1)).collect();
    assert_eq!(found, known, "read the top of this file");
}
