//! Repositories from different places that one sandbox works in. A project with several
//! repositories is a folder that has them; for these, [`gather`] makes a folder in
//! `$NANOSB_HOME/gathered` that only lists them, and [`crate::ProjectMount::detect`]
//! reads that list as if they were in it. So their clones, and the way of their work
//! back into each repository, are those of any project with several.
//!
//! No sandbox ever has such a folder itself, and a list elsewhere means nothing: an
//! agent could write one and be given any repository of this computer. The folder stays
//! when its sandbox is gone: a clone that was kept is brought back by it.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const LIST: &str = "repositories.json";

/// A repository of the list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gathered {
    /// The folder it has in the sandbox.
    pub name: String,
    /// Where it is on this computer.
    pub path: PathBuf,
}

/// The folder of all of them.
pub fn root(home: &Path) -> PathBuf {
    home.join("gathered")
}

/// The folder in `home` that lists `repositories`, for the sandbox `name`. One that
/// lists others stays as it is: this one gets a number.
pub fn gather(home: &Path, name: &str, repositories: &[Gathered]) -> Result<PathBuf, String> {
    for (n, r) in repositories.iter().enumerate() {
        let plain = Path::new(&r.name).file_name() == Some(r.name.as_ref());
        let again = repositories[..n].iter().any(|o| o.name == r.name);
        if !plain || r.name.starts_with('.') || again {
            return Err(format!("{:?} can't be a repository's folder", r.name));
        }
    }
    let root = root(home);
    std::fs::create_dir_all(&root).map_err(|e| format!("{}: {e}", root.display()))?;
    let more = (2..).map(|n| format!("{name}-{n}"));
    for name in std::iter::once(name.to_string()).chain(more) {
        let folder = root.join(name);
        let failed = |e: std::io::Error| format!("{}: {e}", folder.display());
        match std::fs::create_dir(&folder) {
            Ok(()) => {
                let text = serde_json::to_vec_pretty(repositories).map_err(|e| e.to_string())?;
                std::fs::write(folder.join(LIST), text).map_err(failed)?;
                return Ok(folder);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if list(&folder).is_ok_and(|l| l == repositories) {
                    return Ok(folder);
                }
            }
            Err(e) => return Err(failed(e)),
        }
    }
    unreachable!("the numbers don't end")
}

fn list(folder: &Path) -> Result<Vec<Gathered>, String> {
    let file = folder.join(LIST);
    let failed = |e: &dyn std::fmt::Display| format!("{}: {e}", file.display());
    let text = std::fs::read(&file).map_err(|e| failed(&e))?;
    serde_json::from_slice(&text).map_err(|e| failed(&e))
}

/// What `folder` lists; `None` when it is no such folder of `home`.
pub fn listed(home: &Path, folder: &Path) -> Result<Option<Vec<Gathered>>, String> {
    let same = |p: &Path| p.canonicalize().ok();
    let ours = same(&root(home));
    if ours.is_none() || folder.parent().and_then(same) != ours {
        return Ok(None);
    }
    list(folder).map(Some)
}

/// Every folder in `home` that lists the repository at `path`, with its name there.
pub fn with(home: &Path, path: &Path) -> Vec<(PathBuf, String)> {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let path = real(path);
    let all = std::fs::read_dir(root(home)).into_iter().flatten();
    let folders = all.flatten().map(|e| e.path());
    folders
        .filter_map(|folder| {
            let of = list(&folder).ok()?;
            let one = of.into_iter().find(|r| real(&r.path) == path)?;
            Some((folder, one.name))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_lists_the_repositories_and_never_changes() {
        let home = tempfile::tempdir().unwrap();
        let one = |name: &str, path: &str| Gathered {
            name: name.into(),
            path: path.into(),
        };
        let both = [one("web", "/code/web"), one("api", "/other/api")];
        let folder = gather(home.path(), "box", &both).unwrap();
        assert_eq!(listed(home.path(), &folder).unwrap().unwrap(), both);
        assert_eq!(gather(home.path(), "box", &both).unwrap(), folder);
        let next = gather(home.path(), "box", &both[..1]).unwrap();
        assert!(next.ends_with("gathered/box-2"));
        assert_eq!(listed(home.path(), &folder).unwrap().unwrap(), both);

        let api = with(home.path(), Path::new("/other/api"));
        assert_eq!(api, [(folder, "api".to_string())]);
        assert_eq!(with(home.path(), Path::new("/code/web")).len(), 2);
    }

    #[test]
    fn only_a_folder_that_was_made_here_counts() {
        let home = tempfile::tempdir().unwrap();
        let all = [Gathered {
            name: "web".into(),
            path: "/code/web".into(),
        }];
        let folder = gather(home.path(), "box", &all).unwrap();
        // One an agent wrote in its project.
        let theirs = home.path().join("project");
        std::fs::create_dir(&theirs).unwrap();
        std::fs::copy(folder.join(LIST), theirs.join(LIST)).unwrap();
        assert_eq!(listed(home.path(), &theirs).unwrap(), None);
        // One that can't be read is never taken for a plain folder.
        std::fs::write(folder.join(LIST), "{").unwrap();
        assert!(listed(home.path(), &folder).is_err());
        for name in ["../web", "", ".git", "a/b"] {
            let bad = [Gathered {
                name: name.into(),
                path: "/code/web".into(),
            }];
            assert!(gather(home.path(), "other", &bad).is_err(), "{name}");
        }
    }
}
