//! A repository of the user's own, as opposed to a sandbox's clone.
//!
//! The host runs git, with the user's settings where that matters, only where
//! a [`UserRepo`] says it may, and [`UserRepo::of`] is the only way to one: it
//! refuses every folder a sandbox works in. The app's own
//! ([`UserRepo::of_the_app`]) counts as one: no sandbox has it.

use std::path::{Path, PathBuf};

/// See the module docs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRepo(PathBuf);

impl UserRepo {
    /// The user's repository at `path`, whose sandbox works in `clone` (`None`
    /// when no clone is involved). `Err` when it is one of a sandbox's own.
    pub fn of(path: &Path, clone: Option<&Path>) -> Result<Self, String> {
        let real = |p: &Path| {
            // One that is not there (any more): as far as it is.
            let known = p
                .ancestors()
                .find_map(|a| Some((a, a.canonicalize().ok()?)));
            match known {
                Some((a, real)) => real.join(p.strip_prefix(a).unwrap_or(Path::new(""))),
                None => p.to_path_buf(),
            }
        };
        // As it really is, so that nothing in it can make it another one later.
        // (Compared like that: Windows' short form is not there for every path.)
        let at = path.canonicalize().map_err(|e| {
            crate::clone_worker::problem(
                crate::clone_worker::Problem::NoProject,
                format!("the project repo cannot be opened: {}: {e}", path.display()),
            )
        })?;
        let same = |other: &Path| at.starts_with(other) || other.starts_with(&at);
        let clones = crate::project::clones_roots();
        if clone.is_some_and(|c| same(&real(c)))
            || clones.iter().any(|root| at.starts_with(real(root)))
            || in_a_clones_folder(&at)
        {
            return Err(format!(
                "{} is the copy a sandbox works in, not a repository of yours",
                path.display()
            ));
        }
        Ok(Self(nanosb_platform::path::simplify(&at)))
    }

    /// A bare repository of the app's own at `path`, made if it is not there:
    /// what a sandbox has in a folder of the user's is taken over to it and
    /// pushed from it, to `origin`; the contents of files in Git LFS go where
    /// `lfs` says ([`crate::folder_repo::Start::lfs`]). It is on no branch, ever:
    /// git-lfs reads settings from the files of the one a repository is on.
    /// `objects`: the user's repository whose objects it reads where they are.
    pub fn of_the_app(
        path: &Path,
        origin: &str,
        lfs: &[(String, String)],
        objects: Option<&UserRepo>,
    ) -> Result<Self, String> {
        let failed = |e: git2::Error| format!("a repository to push from: {e}");
        let repo = git2::Repository::init_bare(path).map_err(failed)?;
        let mut config = git2::Config::open(&repo.path().join("config")).map_err(failed)?;
        let lfs = lfs.iter().map(|(name, value)| (&**name, &**value));
        for (name, value) in std::iter::once(("remote.origin.url", origin)).chain(lfs) {
            if config.get_string(name).ok().as_deref() != Some(value) {
                config.set_str(name, value).map_err(failed)?;
            }
        }
        if let Some(theirs) = objects {
            let theirs = theirs.open()?.commondir().join("objects");
            let list = format!("{}\n", crate::clone_git::slashes(&theirs));
            std::fs::write(repo.path().join("objects/info/alternates"), list)
                .map_err(|e| format!("a repository to push from: {e}"))?;
        }
        // (Libgit2 sets a HEAD only to a branch.)
        std::fs::write(repo.path().join("HEAD"), "ref: refs/nanosb/none\n")
            .map_err(|e| format!("a repository to push from: {e}"))?;
        Self::of(path, None)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// It in libgit2.
    pub fn open(&self) -> Result<git2::Repository, String> {
        crate::bring::few_files();
        git2::Repository::open(&self.0).map_err(|e| {
            crate::clone_worker::problem(
                crate::clone_worker::Problem::NoProject,
                format!("the project repo cannot be opened: {e}"),
            )
        })
    }
}

/// Whether git takes `name` for a ref's.
pub fn is_ref_name(name: &str) -> bool {
    git2::Reference::is_valid_name(name)
}

/// Whether `path` is in a `clones/<hash>` folder, also one of another
/// `NANOSB_HOME`.
fn in_a_clones_folder(path: &Path) -> bool {
    let names: Vec<_> = path.iter().map(|n| n.to_string_lossy()).collect();
    names.windows(2).any(|w| {
        w[0] == "clones" && w[1].len() == 16 && w[1].bytes().all(|b| b.is_ascii_hexdigit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sandboxes_copy_is_no_repository_of_the_users() {
        let tmp = tempfile::tempdir().unwrap();
        let own = tmp.path().join("app");
        let clone = tmp.path().join("clones/0123456789abcdef/x");
        let elsewhere = tmp.path().join("copy");
        for d in [&own, &clone.join("sub"), &elsewhere] {
            std::fs::create_dir_all(d).unwrap();
        }
        let real = own.canonicalize().unwrap();
        let simple = nanosb_platform::path::simplify(&real);
        assert_eq!(UserRepo::of(&own, None).unwrap().path(), simple);
        assert!(UserRepo::of(&own, Some(&clone)).is_ok());
        for (path, of) in [
            (&clone, None),
            (&clone.join("sub"), None),
            (&elsewhere, Some(&elsewhere)),
            (&elsewhere.join("../copy"), Some(&elsewhere)),
            (&own, Some(&own.join("sub"))),
        ] {
            let why = UserRepo::of(path, of.map(|p| p.as_path())).unwrap_err();
            assert!(why.contains("the copy a sandbox works in"), "{why}");
        }
        // Deeper than a plain path can be on Windows.
        let mut deep = elsewhere.clone();
        for _ in 0..4 {
            deep.push("d".repeat(80));
        }
        std::fs::create_dir_all(&deep).unwrap();
        for (path, of) in [(&deep, &elsewhere), (&elsewhere, &deep)] {
            let why = UserRepo::of(path, Some(of)).unwrap_err();
            assert!(why.contains("the copy a sandbox works in"), "{why}");
        }
        // One that is gone by now.
        let gone = own.join("sub/gone");
        assert!(UserRepo::of(&own, Some(&gone)).is_err());
        assert!(UserRepo::of(&own, Some(&tmp.path().join("gone"))).is_ok());
        #[cfg(unix)]
        {
            let link = tmp.path().join("link");
            std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
            assert!(UserRepo::of(&link, Some(&elsewhere)).is_err());
        }
    }
}
