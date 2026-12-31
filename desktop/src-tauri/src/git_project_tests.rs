use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{mpsc, Arc};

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

fn commit(repo: &Path, file: &str) {
    std::fs::write(repo.join(file), file).unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-q", "-m", file]);
}

/// A home folder of the app, and a repository elsewhere with its address.
struct Place {
    dir: tempfile::TempDir,
    theirs: PathBuf,
}

impl Place {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let theirs = dir.path().join("theirs");
        std::fs::create_dir(&theirs).unwrap();
        git(&theirs, &["init", "-q", "-b", "main"]);
        Self { dir, theirs }
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn address(&self) -> String {
        let path = self.theirs.to_string_lossy().replace('\\', "/");
        format!("file:///{}", path.trim_start_matches('/'))
    }

    fn copy(&self, wanted: &str) -> Result<Option<PathBuf>, String> {
        let go = AtomicBool::new(false);
        let tools = Tools::find();
        copy_with(&self.home(), wanted, &tools, "file:http", &go, |_| {}).map_err(|e| e.message)
    }

    /// What is in the folder of the copies.
    fn there(&self) -> Vec<String> {
        let list = std::fs::read_dir(projects_root(&self.home())).unwrap();
        list.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    }
}

#[test]
fn a_repository_is_copied_once_and_stays_up_to_date() {
    let p = Place::new();
    commit(&p.theirs, "one");
    let copy = p.copy(&p.address()).unwrap().unwrap();
    assert_eq!(p.there(), ["theirs"]);
    assert_eq!(std::fs::read(copy.join("one")).unwrap(), b"one");
    assert!(is_copy(&p.home(), &copy) && !is_copy(&p.home(), &p.theirs));
    assert!(!is_copy(&p.home(), &projects_root(&p.home())));
    assert_eq!(addresses(&p.home(), &copy), [p.address()]);
    assert!(addresses(&p.home(), &p.theirs).is_empty());

    commit(&p.theirs, "two");
    let tools = Tools::find();
    update_with(&copy, &tools, "file").unwrap();
    assert!(copy.join("two").exists());

    // Asked for again it is the same one, also when an earlier version called it
    // something else, or had it beside another one.
    assert_eq!(p.copy(&p.address()).unwrap(), Some(copy.clone()));
    let shop = projects_root(&p.home()).join("shop");
    std::fs::create_dir(&shop).unwrap();
    std::fs::rename(&copy, shop.join("api")).unwrap();
    let copy = shop.join("api");
    assert_eq!(p.copy(&p.address()).unwrap(), Some(copy.clone()));
    assert_eq!(addresses(&p.home(), &shop), [p.address()]);

    // What can't be brought forward stays, and says why.
    commit(&copy, "own");
    commit(&p.theirs, "three");
    let why = update_with(&copy, &tools, "file").unwrap_err();
    assert_eq!(why, "its copy on this computer has changes of its own");
    assert!(copy.join("own").exists() && !copy.join("three").exists());
    std::fs::rename(&p.theirs, p.dir.path().join("gone")).unwrap();
    let why = update_with(&copy, &tools, "file").unwrap_err();
    let told = not_updated(&copy, &why);
    assert!(told.starts_with("api could not be updated: "), "{told}");
    assert!(told.contains("(last commit "), "{told}");
}

#[test]
fn two_repositories_with_one_name_get_a_folder_each() {
    let root = tempfile::tempdir().unwrap();
    let at = |address: &str| {
        let dir = free_folder(root.path(), address);
        std::fs::create_dir(&dir).unwrap();
        dir.file_name().unwrap().to_string_lossy().into_owned()
    };
    assert_eq!(at("https://github.com/acme/web.git"), "web");
    assert_eq!(at("git@github.com:dana/web.git"), "web-2");
    assert_eq!(at("https://x.dev/.."), "repository");
}

#[test]
fn what_cannot_be_copied_leaves_nothing_behind() {
    let p = Place::new();
    let empty = p.copy(&p.address()).unwrap_err();
    assert_eq!(empty, "The repository has no commits yet");
    let mut gone = p.address();
    gone.push_str("-gone");
    let why = p.copy(&gone).unwrap_err();
    assert!(why.contains("no repository at this address"), "{why}");
    assert!(p.there().is_empty());

    // Kinds of address that aren't allowed never get to git.
    let go = AtomicBool::new(false);
    let no = copy(&p.home(), &gone, &Tools::find(), &go, |_| {}).unwrap_err();
    assert!(no.message.starts_with("Address: "), "{}", no.message);
}

#[test]
fn a_sign_in_is_never_asked_for() {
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
    let p = Place::new();
    let wanted = format!("http://127.0.0.1:{port}/acme/web");
    let why = p.copy(&wanted).unwrap_err();
    assert!(why.starts_with("127.0.0.1 wants a sign-in"), "{why}");
    assert!(p.there().is_empty());
}

#[test]
fn a_copy_can_be_cancelled() {
    // It takes the call and never answers.
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let (called, calls) = mpsc::channel();
    std::thread::spawn(move || {
        let client = server.accept().unwrap();
        called.send(()).unwrap();
        std::thread::sleep(Duration::from_secs(60));
        drop(client);
    });
    let p = Place::new();
    let wanted = format!("http://127.0.0.1:{port}/acme/web");
    let asked = stop.clone();
    std::thread::spawn(move || {
        calls.recv().unwrap();
        asked.store(true, Ordering::SeqCst);
    });
    let tools = Tools::find();
    let done = copy_with(&p.home(), &wanted, &tools, "http", &stop, |_| {}).unwrap();
    assert_eq!(done, None);
    assert!(p.there().is_empty());
}

#[test]
fn progress_is_said_in_plain_words() {
    let step = |line: &str| progress(line).map(|p| (p.step, p.percent));
    assert_eq!(
        step("Receiving objects:  45% (450/1000), 1.20 MiB | 2.00 MiB/s"),
        Some(("Copying the repository".into(), Some(45)))
    );
    assert_eq!(
        step("remote: Counting objects: 100% (12/12), done."),
        Some(("Waiting for the server".into(), Some(100)))
    );
    assert_eq!(
        step("remote: Enumerating objects: 12, done."),
        Some(("Waiting for the server".into(), None))
    );
    assert_eq!(step("Cloning into 'x'..."), None);
    assert_eq!(step("remote: Welcome: 5% off"), None);
}

#[test]
fn errors_are_said_in_plain_words() {
    let github = "git@github.com:acme/web.git";
    for (said, starts) in [
        ("git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository.", "github.com wants a sign-in"),
        ("Host key verification failed.\nfatal: Could not read", "This computer doesn't know github.com yet"),
        ("ssh: Could not resolve hostname github.com: x", "github.com can't be reached"),
        ("ERROR: Repository not found.\nfatal: Could not read", "github.com has no repository at this address"),
        ("\rReceiving: 5%\rfatal: early EOF\n", "fatal: early EOF"),
    ] {
        let why = why(github, said);
        assert!(why.starts_with(starts), "{why}");
    }
    assert_eq!(
        host_of("https://dana@git.example.test:8443/a/b"),
        "git.example.test"
    );
}
