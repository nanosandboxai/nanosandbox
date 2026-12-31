use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;

use super::*;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .envs([("GIT_AUTHOR_NAME", "t"), ("GIT_AUTHOR_EMAIL", "t@t")])
        .envs([("GIT_COMMITTER_NAME", "t"), ("GIT_COMMITTER_EMAIL", "t@t")])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

/// A folder with a repository in it that has the branches main and next, and its address.
fn theirs() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("theirs");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "one"]);
    git(&repo, &["branch", "next"]);
    let path = repo.to_string_lossy().replace('\\', "/");
    let address = format!("file:///{}", path.trim_start_matches('/'));
    (dir, address)
}

/// The address of a server that wants a sign-in for everything.
fn locked() -> String {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for client in server.incoming() {
            let mut client = client.unwrap();
            let _ = client.read(&mut [0; 4096]);
            let _ = client.write_all(
                b"HTTP/1.1 401 No\r\nWWW-Authenticate: Basic realm=\"x\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    format!("http://127.0.0.1:{port}/acme/web")
}

fn looked(home: &Path, address: &str, open: Option<&str>) -> RepositoryLook {
    look_with(home, address, open, &Tools::find(), ["file:http"; 2])
}

#[test]
fn a_repository_is_public_when_no_sign_in_is_needed() {
    let (dir, address) = theirs();
    let public = RepositoryLook {
        access: Some(RepositoryAccess::Public),
        branches: vec!["main".into(), "next".into()],
        base: Some("main".into()),
        problem: None,
    };
    assert_eq!(looked(dir.path(), &address, Some(&address)), public);
    // Reached with a key, and open to anyone at its other address.
    let other = format!("{address}/.git");
    assert_eq!(looked(dir.path(), &address, Some(&other)), public);
}

#[test]
fn a_repository_is_private_when_only_the_user_can_read_it() {
    let (dir, address) = theirs();
    let access = |open: Option<&str>| looked(dir.path(), &address, open).access;
    assert_eq!(access(Some(&locked())), Some(RepositoryAccess::Private));
    assert_eq!(access(None), Some(RepositoryAccess::Private));
}

#[test]
fn a_repository_that_is_refused_has_no_access() {
    let dir = tempfile::tempdir().unwrap();
    let at = locked();
    let no = looked(dir.path(), &at, Some(&at));
    assert_eq!(no.access, Some(RepositoryAccess::None));
    assert_eq!(no.problem.as_deref(), Some(NO_ACCESS));
}

#[test]
fn a_server_that_can_t_be_reached_says_nothing_of_the_access() {
    let dir = tempfile::tempdir().unwrap();
    let port = {
        let gone = TcpListener::bind("127.0.0.1:0").unwrap();
        gone.local_addr().unwrap().port()
    };
    let at = format!("http://127.0.0.1:{port}/acme/web");
    let no = looked(dir.path(), &at, Some(&at));
    assert_eq!(no.access, None);
    assert_eq!(no.problem.as_deref(), Some("127.0.0.1 can't be reached."));
}

#[test]
fn an_empty_repository_can_t_be_used() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    let path = dir.path().to_string_lossy().replace('\\', "/");
    let address = format!("file:///{}", path.trim_start_matches('/'));
    let home = tempfile::tempdir().unwrap();
    for no in [
        looked(home.path(), &address, Some(&address)),
        look_here(dir.path()),
    ] {
        assert_eq!(no.problem.as_deref(), Some(NO_COMMITS));
    }
}

#[test]
fn a_repository_here_has_its_own_branches() {
    let (dir, _) = theirs();
    let here = look_here(&dir.path().join("theirs"));
    assert_eq!(here.branches, ["main", "next"]);
    assert_eq!(here.base.as_deref(), Some("main"));
    assert_eq!((here.access, here.problem), (None, None));
    assert!(look_here(&dir.path().join("none")).problem.is_some());
}

#[test]
fn anyone_would_read_it_over_https() {
    for (address, open) in [
        (
            "https://github.com/acme/web.git",
            Some("https://github.com/acme/web.git"),
        ),
        (
            "https://me@git.acme.dev:8443/web",
            Some("https://git.acme.dev:8443/web"),
        ),
        (
            "git@github.com:acme/web.git",
            Some("https://github.com/acme/web.git"),
        ),
        (
            "ssh://git@github.com/acme/web",
            Some("https://github.com/acme/web"),
        ),
        ("ssh://git@git.acme.dev:2222/web", None),
        ("work:acme/web", None),
    ] {
        assert_eq!(open_address(address).as_deref(), open, "{address}");
    }
}
