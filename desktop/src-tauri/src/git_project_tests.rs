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

    fn wanted(&self, name: &str) -> Wanted {
        let path = self.theirs.to_string_lossy().replace('\\', "/");
        Wanted {
            address: format!("file:///{}", path.trim_start_matches('/')),
            name: name.into(),
            branch: None,
            project: None,
        }
    }

    fn copy(&self, wanted: &Wanted) -> Result<Option<PathBuf>, String> {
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
fn a_repository_becomes_a_project_and_stays_up_to_date() {
    let p = Place::new();
    commit(&p.theirs, "one");
    let copy = p.copy(&p.wanted("web")).unwrap().unwrap();
    assert_eq!(p.there(), ["web"]);
    assert_eq!(std::fs::read(copy.join("one")).unwrap(), b"one");
    assert!(is_copy(&p.home(), &copy) && !is_copy(&p.home(), &p.theirs));
    assert!(!is_copy(&p.home(), &projects_root(&p.home())));
    assert_eq!(address_of(&copy), Some(p.wanted("web").address));

    commit(&p.theirs, "two");
    let tools = Tools::find();
    update_with(&copy, &tools, "file").unwrap();
    assert!(copy.join("two").exists());

    // Added again it is the same one; another repository can't have its name.
    let mut again = p.wanted("web");
    assert_eq!(p.copy(&again).unwrap(), Some(copy.clone()));
    again.address.push_str("-other");
    assert_eq!(
        p.copy(&again).unwrap_err(),
        "Name: A project named web exists already"
    );

    // What can't be brought forward stays, and says why.
    commit(&copy, "own");
    commit(&p.theirs, "three");
    let why = update_with(&copy, &tools, "file").unwrap_err();
    assert_eq!(why, "its copy on this computer has changes of its own");
    assert!(copy.join("own").exists() && !copy.join("three").exists());
    std::fs::rename(&p.theirs, p.dir.path().join("gone")).unwrap();
    let why = update_with(&copy, &tools, "file").unwrap_err();
    let told = not_updated(&copy, &why);
    assert!(told.starts_with("web could not be updated: "), "{told}");
    assert!(told.contains("(last commit "), "{told}");
}

#[test]
fn a_project_can_have_several_repositories() {
    let p = Place::new();
    commit(&p.theirs, "one");
    git(&p.theirs, &["branch", "dev"]);
    let shop = p.copy(&p.wanted("shop")).unwrap().unwrap();
    let into = |name: &str, branch: Option<&str>| Wanted {
        branch: branch.map(str::to_string),
        project: Some(shop.clone()),
        ..p.wanted(name)
    };
    let folders = || {
        let all = sources(&p.home(), &shop).into_iter();
        all.map(|s| (s.folder, s.branch.unwrap()))
            .collect::<Vec<_>>()
    };
    assert_eq!(folders(), [(String::new(), "main".into())]);

    // The first one moves beside the second, with all that is in it.
    git(&shop, &["update-ref", "refs/nanosb/x", "HEAD"]);
    let twice = p.copy(&into("api", None)).unwrap_err();
    assert_eq!(twice, "Address: The project has this repository already");
    let own = p.copy(&into("theirs", Some("dev"))).unwrap_err();
    assert_eq!(own, "Name: The project has a repository in theirs already");
    assert_eq!(
        p.copy(&into("api", Some("dev"))).unwrap(),
        Some(shop.clone())
    );
    let both = [
        ("api".into(), "dev".into()),
        ("theirs".into(), "main".into()),
    ];
    assert_eq!(folders(), both);
    git(
        &shop.join("theirs"),
        &["rev-parse", "-q", "--verify", "refs/nanosb/x"],
    );
    assert_eq!(p.there(), ["shop"]);
    assert!(!has_own_work(&shop.join("theirs"), &Tools::find()).unwrap());

    // A sandbox gets a clone of each.
    let mount = sandbox::ProjectMount::detect(&shop).unwrap();
    let sandbox::ProjectLayout::MultiRepo { repos, .. } = mount.layout else {
        panic!("{:?}", mount.layout);
    };
    assert_eq!(repos.len(), 2);

    // Each is brought forward by itself.
    commit(&p.theirs, "two");
    let tools = Tools::find();
    for (_, copy) in copies_in(&shop) {
        update_with(&copy, &tools, "file").unwrap();
    }
    assert!(shop.join("theirs/two").exists() && !shop.join("api/two").exists());

    // Work that is only here keeps it.
    let no = |folder: &str| {
        remove(&p.home(), &shop, folder, &Tools::find())
            .unwrap_err()
            .message
    };
    assert_eq!(no("web"), "The project has no such repository");
    std::fs::write(shop.join("api/note"), "n").unwrap();
    assert!(no("api").contains("only on this computer"));
    commit(&shop.join("api"), "note");
    assert!(no("api").contains("only on this computer"));
    git(&shop.join("api"), &["reset", "-q", "--hard", "HEAD~1"]);
    remove(&p.home(), &shop, "api", &Tools::find()).unwrap();
    assert_eq!(folders(), [("theirs".into(), "main".into())]);
    assert!(no("theirs").contains("only repository"));
    assert_eq!(p.there(), ["shop"]);
}

#[test]
fn a_folder_of_the_persons_own_gets_no_repository() {
    let p = Place::new();
    commit(&p.theirs, "one");
    let mut wanted = p.wanted("api");
    wanted.project = Some(p.theirs.clone());
    let no = p.copy(&wanted).unwrap_err();
    assert!(no.starts_with("Only a project made from a Git"), "{no}");
    assert_eq!(sources(&p.home(), &p.theirs), []);
}

#[test]
fn a_branch_can_be_chosen() {
    let p = Place::new();
    commit(&p.theirs, "one");
    git(&p.theirs, &["switch", "-q", "-c", "dev"]);
    commit(&p.theirs, "two");
    git(&p.theirs, &["switch", "-q", "main"]);
    git(&p.theirs, &["tag", "v1"]);
    let on = |branch: &str| Wanted {
        branch: Some(branch.into()),
        ..p.wanted("web")
    };
    let no = p.copy(&on("nope")).unwrap_err();
    assert_eq!(no, "The repository has no such branch");
    let tag = p.copy(&on("v1")).unwrap_err();
    assert_eq!(tag, "Branch: That is a tag, not a branch");
    assert!(p.there().is_empty());
    let copy = p.copy(&on("dev")).unwrap().unwrap();
    assert!(copy.join("two").exists());
    // The copy that is there is on another branch.
    assert!(p.copy(&on("main")).unwrap_err().contains("exists already"));
}

#[test]
fn what_cannot_be_copied_leaves_nothing_behind() {
    let p = Place::new();
    let empty = p.copy(&p.wanted("web")).unwrap_err();
    assert_eq!(empty, "The repository has no commits yet");
    let mut gone = p.wanted("web");
    gone.address.push_str("-gone");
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
    let mut wanted = p.wanted("web");
    wanted.address = format!("http://127.0.0.1:{port}/acme/web");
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
    let mut wanted = p.wanted("web");
    wanted.address = format!("http://127.0.0.1:{port}/acme/web");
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
        ("fatal: Remote branch x not found in upstream origin", "The repository has no such branch"),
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
