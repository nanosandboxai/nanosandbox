//! Whether a branch has files in Git LFS that are new to it, and where the
//! user's own settings send their contents.

use std::path::Path;

use git2::{ObjectType, Oid, Repository};

use crate::user_repo::UserRepo;

/// Pointers are smaller than this.
const POINTER_MAX: usize = 1024;
const VERSIONS: [&[u8]; 3] = [
    b"version https://git-lfs.github.com/spec/v1",
    b"version https://hawser.github.com/spec/v1",
    b"version http://git-media.io/v/2",
];

/// Whether the commits that `branch` has and `base` has not put a pointer of Git
/// LFS in `repo`: its content has to be where the branch goes. A `base` that is
/// not there leaves none out.
pub fn branch_has_lfs(repo: &UserRepo, branch: &str, base: &str) -> Result<bool, String> {
    let failed = |e: git2::Error| format!("looking for files in Git LFS: {e}");
    let repo = repo.open()?;
    let mut walk = repo.revwalk().map_err(failed)?;
    walk.push_ref(branch).map_err(failed)?;
    if let Ok(base) = repo.revparse_single(base).and_then(|o| o.peel_to_commit()) {
        walk.hide(base.id()).map_err(failed)?;
    }
    for id in walk {
        let commit = repo.find_commit(id.map_err(failed)?).map_err(failed)?;
        let tree = commit.tree().map_err(failed)?;
        let before = commit.parent(0).ok().and_then(|p| p.tree().ok());
        let mut options = git2::DiffOptions::new();
        options.ignore_submodules(true).skip_binary_check(true);
        let diff = repo
            .diff_tree_to_tree(before.as_ref(), Some(&tree), Some(&mut options))
            .map_err(failed)?;
        for file in diff.deltas() {
            if is_pointer(&repo, file.new_file().id()).map_err(failed)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn is_pointer(repo: &Repository, id: Oid) -> Result<bool, git2::Error> {
    if id.is_zero() {
        return Ok(false);
    }
    let odb = repo.odb()?;
    let (size, kind) = match odb.read_header(id) {
        Ok(h) => h,
        // A submodule's commit.
        Err(e) if e.code() == git2::ErrorCode::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if kind != ObjectType::Blob || size >= POINTER_MAX {
        return Ok(false);
    }
    let blob = odb.read(id)?;
    Ok(VERSIONS.iter().any(|v| blob.data().starts_with(v)))
}

/// Where the user's own settings send the contents of Git LFS files: those of
/// their repository and account, else those that go with their HEAD
/// (`.lfsconfig`). Empty: where git sends the commits.
pub fn servers_of(repo: &UserRepo) -> Vec<(String, String)> {
    repo.open().map(|r| servers(&r)).unwrap_or_default()
}

/// [`servers_of`].
pub(crate) fn servers(repo: &Repository) -> Vec<(String, String)> {
    let names = [
        "lfs.url",
        "lfs.pushurl",
        "remote.origin.lfsurl",
        "remote.origin.lfspushurl",
    ];
    let read = |mut config: git2::Config| -> Option<Vec<(String, String)>> {
        let config = config.snapshot().ok()?;
        let one = |name: &&str| {
            let value = config.get_string(name).ok()?;
            let good = !value.trim().is_empty() && !value.chars().any(char::is_control);
            good.then(|| (name.to_string(), value.trim().to_string()))
        };
        Some(names.iter().filter_map(one).collect())
    };
    let committed = || {
        let tree = repo.head().ok()?.peel_to_tree().ok()?;
        let file = tree.get_path(Path::new(".lfsconfig")).ok()?;
        let blob = repo.find_blob(file.id()).ok()?;
        let copy = tempfile::NamedTempFile::new().ok()?;
        std::fs::write(copy.path(), blob.content()).ok()?;
        read(git2::Config::open(copy.path()).ok()?)
    };
    // As git-lfs: what is set wins over what is committed, name by name.
    let mut out = repo.config().ok().and_then(read).unwrap_or_default();
    for (name, value) in committed().unwrap_or_default() {
        if !out.iter().any(|(n, _)| *n == name) {
            out.push((name, value));
        }
    }
    out
}
