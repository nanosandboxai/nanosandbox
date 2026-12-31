//! What an add-on is told of a repository ([`crate::addon_run`]) once the person
//! picked one of its places: its address, names and commits, never a file or a
//! sign-in.

use std::path::Path;

use nanosb_host::gitcmd::{At, UserRepo};
use serde::Serialize;

use crate::pull_request::{github_slug, origin};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Repository {
    /// Without a user name, password or token.
    pub address: String,
    pub ticked: bool,
    /// The branch to start from, once the person picked one.
    pub start: Option<String>,
    #[serde(flatten)]
    pub here: Here,
}

/// What this computer has of a repository: all `None` without a folder of it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Here {
    pub branch: Option<String>,
    pub commit: Option<String>,
    /// Commits that no branch of `origin` has, as last fetched; `None` when
    /// that could not be read.
    pub unpushed: Option<u32>,
}

/// `address` as others can use it: nothing secret in it, and `None` for a
/// folder of this computer.
pub fn public(address: &str) -> Option<String> {
    let github = github_slug(address).map(|(o, r)| format!("https://github.com/{o}/{r}"));
    let address = github.as_deref().unwrap_or(address);
    // (git's own short form: `[user@]host:path`.)
    let address = match address.split_once(':') {
        // (`name::address` runs a program to reach it.)
        Some((_, path)) if path.starts_with(':') => return None,
        Some((host, path)) if !path.starts_with("//") => {
            let host = host.rsplit('@').next()?;
            // One letter is a Windows drive.
            if host.len() < 2 || host.contains(['/', '\\']) {
                return None;
            }
            format!("ssh://{host}/{}", path.trim_start_matches('/'))
        }
        _ => address.to_string(),
    };
    let mut url = url::Url::parse(&address).ok()?;
    if !matches!(url.scheme(), "https" | "http" | "ssh" | "git") || url.host_str().is_none() {
        return None;
    }
    url.set_username("").ok()?;
    url.set_password(None).ok()?;
    url.set_query(None);
    url.set_fragment(None);
    Some(url.into())
}

/// The address of `folder`'s `origin`, as [`public`] gives it.
pub fn address_of(folder: &Path) -> Option<String> {
    let repo = UserRepo::of(folder, None).ok()?;
    origin(&repo).as_deref().and_then(public)
}

/// What the Git repository in `folder` has, and what of it stays on this computer.
pub fn read(folder: &Path) -> (Here, Vec<String>) {
    let mut here = Here::default();
    let Ok(repo) = UserRepo::of(folder, None) else {
        return (here, Vec::new());
    };
    let ask = |args: &[&str]| {
        let out = At::Own(&repo).git().args(args).output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        out.status.success().then_some(text)
    };
    here.branch = ask(&["symbolic-ref", "--short", "-q", "HEAD"]);
    here.commit = ask(&["rev-parse", "--verify", "-q", "HEAD"]);
    let not_there = ["rev-list", "--count", "HEAD", "--not", "--remotes=origin"];
    here.unpushed = ask(&not_there).and_then(|n| n.parse().ok());
    let mut stays = Vec::new();
    match here.unpushed {
        Some(0) => {}
        Some(1) => stays.push("1 commit that isn't pushed".to_string()),
        Some(n) => stays.push(format!("{n} commits that aren't pushed")),
        None => stays.push("commits that aren't pushed, if any (not known)".to_string()),
    }
    match ask(&["status", "--porcelain"]) {
        Some(changes) if changes.is_empty() => {}
        Some(_) => stays.push("changes that aren't committed".to_string()),
        None => stays.push("changes that aren't committed, if any (not known)".to_string()),
    }
    (here, stays)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_goes_out_without_secrets() {
        for (address, given) in [
            (
                "git@github.com:acme/web.git",
                Some("https://github.com/acme/web"),
            ),
            (
                "https://dana:s3cret@github.com/acme/web.git",
                Some("https://github.com/acme/web.git"),
            ),
            (
                "https://t0ken@git.example.test/a/b.git?key=s3cret#x",
                Some("https://git.example.test/a/b.git"),
            ),
            (
                "dana@git.example.test:a/b.git",
                Some("ssh://git.example.test/a/b.git"),
            ),
            (
                "ssh://dana@git.example.test:2222/a/b",
                Some("ssh://git.example.test:2222/a/b"),
            ),
            (
                "https://github.com/acme/web?key=s3cret",
                Some("https://github.com/acme/web"),
            ),
            ("/Users/dana/bare.git", None),
            ("../other", None),
            ("C:\\repos\\web", None),
            ("file:///Users/dana/bare.git", None),
            ("ext::sh -c s3cret", None),
        ] {
            assert_eq!(public(address).as_deref(), given, "{address}");
        }
    }

    #[test]
    fn a_folder_says_what_stays_here() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join("webshop");
        std::fs::create_dir(&at).unwrap();
        assert_eq!(address_of(&at), None);

        let git = |args: &[&str]| {
            let who = ["-c", "user.name=t", "-c", "user.email=t@example.test"];
            let mut git = std::process::Command::new("git");
            let out = git.args(who).args(args).current_dir(&at).output().unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["commit", "-q", "--allow-empty", "-m", "one"]);
        let first = git(&["rev-parse", "HEAD"]);
        assert_eq!(address_of(&at), None);
        git(&["remote", "add", "origin", "git@github.com:acme/webshop.git"]);
        git(&["update-ref", "refs/remotes/origin/main", &first]);
        let (pushed, stays) = read(&at);
        assert_eq!(
            address_of(&at).as_deref(),
            Some("https://github.com/acme/webshop")
        );
        assert_eq!(pushed.branch.as_deref(), Some("main"));
        assert_eq!((pushed.commit, pushed.unpushed), (Some(first), Some(0)));
        assert!(stays.is_empty(), "{stays:?}");

        git(&["commit", "-q", "--allow-empty", "-m", "two"]);
        std::fs::write(at.join("new"), "").unwrap();
        let (ahead, stays) = read(&at);
        assert_eq!(ahead.unpushed, Some(1));
        assert_eq!(
            stays,
            [
                "1 commit that isn't pushed",
                "changes that aren't committed"
            ]
        );
        // Nothing to count from: not "all pushed".
        git(&["checkout", "-q", "--orphan", "empty"]);
        let (unknown, stays) = read(&at);
        assert_eq!(unknown.unpushed, None);
        assert!(stays[0].contains("not known"), "{stays:?}");
    }
}
