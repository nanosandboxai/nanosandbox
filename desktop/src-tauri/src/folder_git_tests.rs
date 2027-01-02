use super::*;
use crate::branch_changes::tests::{git, write};
use crate::commands::workspace::Workspace;
use crate::folder_first::DoubtKind;
use crate::pull_request::tests::answers;
use crate::pull_request::{self as pr, PrInfo, PrRequest};
use crate::repos::tests::{repository, URL};
use crate::repos::{self, BranchTarget, Of, RepoChanges, RepoKind};
use crate::store::NewPane;

pub(crate) struct Case {
    tmp: tempfile::TempDir,
    ws: Workspace,
    id: u32,
    pub folder: PathBuf,
}

impl Case {
    /// A sandbox that works in `folder` of a temp folder, which `make` fills.
    pub fn new(folder: &str, make: impl FnOnce(&Path)) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        make(tmp.path());
        let folder = tmp.path().join(folder);
        let desktop = tmp.path().join("desktop");
        note(
            &desktop,
            &tmp.path().join("sandboxes"),
            "sb",
            &folder,
            false,
        );
        let ws = Workspace::default();
        let pane = NewPane {
            sandbox: "sb".into(),
            project: Some(folder.display().to_string()),
            folder: true,
            ..NewPane::default()
        };
        let id = ws.add_creating(pane, "Starting");
        Self {
            tmp,
            ws,
            id,
            folder,
        }
    }

    /// Another sandbox, `name`, on the same folder.
    fn other(self, name: &'static str) -> Self {
        let sandboxes = self.tmp.path().join("sandboxes");
        note(&self.desktop(), &sandboxes, name, &self.folder, false);
        let pane = NewPane {
            sandbox: name.into(),
            project: Some(self.folder.display().to_string()),
            folder: true,
            ..NewPane::default()
        };
        let id = self.ws.add_creating(pane, "Starting");
        Self { id, ..self }
    }

    /// The folder `app`, a repository with an `origin` on GitHub.
    pub fn app() -> Self {
        Self::new("app", |at| {
            repository(&at.join("app"));
            git(&at.join("app"), &["remote", "add", "origin", URL]);
        })
    }

    pub fn desktop(&self) -> PathBuf {
        self.tmp.path().join("desktop")
    }

    pub fn changes(&self) -> Vec<RepoChanges> {
        let groups = repos::groups(&self.ws, &self.desktop(), self.id).unwrap();
        repos::changes(&groups, &|_, _| None)
    }

    pub fn target(&self, repo: &str) -> BranchTarget {
        repos::target(&self.ws, &self.desktop(), self.id, repo).unwrap()
    }

    /// A bare repository that GitHub's address stands for, in the settings of
    /// the app's own repository.
    pub fn remote(&self, repo: &str) -> PathBuf {
        let bare = self.tmp.path().join(format!("bare{repo}.git"));
        std::fs::create_dir(&bare).unwrap();
        git(&bare, &["init", "-q", "--bare"]);
        let Of::Folder(f) = self.target(repo).of else {
            panic!("a folder")
        };
        let to = format!("url.{}.insteadOf", bare.display());
        git(f.own().unwrap().path(), &["config", &to, URL]);
        bare
    }

    pub fn info(&self, repo: &str, gh: Option<&Path>) -> PrInfo {
        let t = self.target(repo);
        let known = |on: &str| crate::pushed::from(&self.desktop(), "sb", repo, on);
        pr::info(&t, &tools(gh), known).unwrap()
    }

    fn create(
        &self,
        repo: &str,
        new_branch: Option<&str>,
        gh: Option<&Path>,
    ) -> Result<pr::PrResult, ApiError> {
        let t = self.target(repo);
        let known = |on: &str| crate::pushed::from(&self.desktop(), "sb", repo, on);
        let tools = tools(gh);
        let shown = pr::info(&t, &tools, known)?;
        let req = PrRequest {
            title: "Work".into(),
            commit_first: true,
            new_branch: new_branch.map(str::to_string),
            ..answers(&shown)
        };
        let known = known(&shown.branch);
        pr::create(&t, &req, &tools, known.as_ref(), &|p| {
            crate::pushed::note(&self.desktop(), "sb", p, None)
        })
    }
}

fn tools(gh: Option<&Path>) -> pr::Tools {
    pr::Tools {
        gh: gh.map(Path::to_path_buf),
        ..pr::Tools::default()
    }
}

#[cfg(unix)]
fn script(at: &Path, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, format!("#!/bin/sh\n{text}\n")).unwrap();
    std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn paths(c: &RepoChanges) -> Vec<&str> {
    c.files.iter().map(|f| &*f.path).collect()
}

#[test]
fn a_folder_that_is_a_repository_shows_its_branch_against_the_default_one() {
    let c = Case::new("app", |at| {
        let app = at.join("app");
        repository(&app);
        git(&app, &["checkout", "-qb", "feature"]);
        write(&app, "mine.txt", "mine\n");
        git(&app, &["add", "-A"]);
        git(&app, &["commit", "-qm", "mine"]);
    });
    write(&c.folder, "a.txt", "new\nsame\n");
    let all = c.changes();
    assert_eq!(all.len(), 1);
    let one = &all[0];
    assert_eq!((one.kind, &*one.name), (RepoKind::Repository, "app"));
    assert_eq!((&*one.branch, &*one.base_name), ("feature", "main"));
    assert_eq!(
        (one.commits, one.uncommitted, one.on_default),
        (1, 1, false)
    );
    assert_eq!(paths(one), ["a.txt", "mine.txt"]);
    assert!(one.pr_off.as_deref().unwrap().contains("no origin"));
    let diff = c.target("").file_view("a.txt", false).unwrap();
    assert!(
        matches!(&diff.content, crate::file_view::FileContent::Text { lines, .. }
            if lines.iter().any(|l| l.kind == "+" && l.text == "new")),
        "{diff:?}"
    );
    // Another branch, from before that one: against where it left `main`.
    git(&c.folder, &["stash", "-q"]);
    git(&c.folder, &["checkout", "-q", "main"]);
    let one = &c.changes()[0];
    assert_eq!((&*one.branch, one.on_default), ("main", true));
    assert_eq!(paths(one), Vec::<&str>::new());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = file(&c.desktop(), "sb").metadata().unwrap().permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
    }
}

#[test]
fn a_folder_that_is_a_worktree() {
    let c = Case::new("tree", |at| {
        let app = at.join("app");
        repository(&app);
        git(&app, &["remote", "add", "origin", URL]);
        git(&app, &["worktree", "add", "-q", "-b", "feature", "../tree"]);
    });
    // Its `.git` file is not read again.
    std::fs::write(c.folder.join(".git"), "gitdir: /nowhere\n").unwrap();
    write(&c.folder, "b.txt", "one\n");
    let one = &c.changes()[0];
    assert_eq!((one.kind, &*one.branch), (RepoKind::Worktree, "feature"));
    assert_eq!((paths(one), one.error.as_deref()), (vec!["b.txt"], None));
    let bare = c.remote("");
    c.create("", None, None).unwrap();
    assert_eq!(git(&bare, &["show", "feature:b.txt"]), "one");
    let app = c.tmp.path().join("app");
    assert_eq!(git(&app, &["log", "-1", "--format=%s", "feature"]), "Work");
    assert_eq!(git(&app, &["status", "--porcelain"]), "");
}

/// Several folders are mounted in the sandbox's own one: each has the group a folder has
/// alone, under its name, and what is beside them comes last.
#[test]
fn several_folders_have_their_changes_each() {
    let tmp = tempfile::tempdir().unwrap();
    let at = |p: &str| tmp.path().join(p);
    for dir in ["a/web", "b/web", "own/web"] {
        std::fs::create_dir_all(at(dir)).unwrap();
    }
    repository(&at("a/web"));
    write(&at("b/web"), "note", "1\n");
    let folders = [at("a/web"), at("b/web")];
    let (desktop, sandboxes) = (at("desktop"), at("sandboxes"));
    note(&desktop, &sandboxes, "sb", &at("own"), false);
    for (n, f) in folders.iter().enumerate() {
        let record = crate::sources::record_name("sb", n);
        note(&desktop, &sandboxes, &record, f, false);
        let _ = crate::folder_changes::record_before_start(&desktop, &record, f, &[]);
    }
    let _ = crate::folder_changes::record_before_start(&desktop, "sb", &at("own"), &[]);
    let ws = Workspace::default();
    let text = |f: &PathBuf| f.display().to_string();
    let pane = NewPane {
        sandbox: "sb".into(),
        project: Some(text(&at("own"))),
        folders: folders.iter().map(text).collect(),
        folder: true,
        ..NewPane::default()
    };
    let id = ws.add_creating(pane, "Starting");
    write(&at("a/web"), "new", "x\n");
    write(&at("b/web"), "note", "2\n");
    write(&at("own"), "todo", "y\n");
    // (Where the others are mounted, which is no work of the agent's.)
    write(&at("own/web"), "hidden", "z\n");

    let groups = repos::groups(&ws, &desktop, id).unwrap();
    let all = repos::changes(&groups, &|_, _| None);
    let shown: Vec<_> = all
        .iter()
        .map(|c| {
            let files: Vec<_> = c.files.iter().map(|f| f.path.as_str()).collect();
            (c.repo.as_str(), c.name.as_str(), files)
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("web", "web", vec!["new"]),
            ("web-2", "web-2", vec!["note"]),
            (".", "Other files", vec!["todo"]),
        ]
    );
    let two = repos::group(&ws, &desktop, id, "web-2").unwrap();
    assert_eq!(crate::edit_file::root_of(&two), at("b/web"));
}

#[test]
fn a_folder_with_two_repositories_and_other_files() {
    let c = Case::new("all", |at| {
        for name in ["all/api", "all/web"] {
            repository(&at.join(name));
            git(&at.join(name), &["remote", "add", "origin", URL]);
        }
        write(at, "all/Makefile", "all:\n");
    });
    let none: Vec<_> = c
        .changes()
        .iter()
        .map(|g| (g.repo.clone(), g.files.len()))
        .collect();
    assert_eq!(none, [("api".to_string(), 0), ("web".to_string(), 0)]);
    write(&c.folder, "api/a.txt", "one\n");
    write(&c.folder, "web/a.txt", "two\n");
    write(&c.folder, "notes/a.txt", "loose\n");
    let all = c.changes();
    let keys: Vec<_> = all.iter().map(|g| (&*g.repo, paths(g))).collect();
    let want = [
        ("api", vec!["a.txt"]),
        ("web", vec!["a.txt"]),
        (".", vec!["notes/a.txt"]),
    ];
    assert_eq!(keys, want);
    let (api, web) = (c.remote("api"), c.remote("web"));
    c.create("web", Some("work"), None).unwrap();
    assert_eq!(git(&web, &["show", "work:a.txt"]), "two");
    assert_eq!(git(&api, &["for-each-ref"]), "");
    let api = git(&c.folder.join("api"), &["status", "--porcelain"]);
    assert_eq!(api, "M a.txt");
}

/// What the folder's `.git` says after the start has no say in what runs and
/// where the commits go.
/// Unix only: the program it watches for and the `gh` stand-in are shell
/// scripts the test runs as commands; on Windows `gh` would have to be a
/// `.cmd`. The code it checks is the same on Windows.
#[cfg(unix)]
#[test]
fn the_folders_settings_and_hooks_have_no_effect() {
    let c = Case::app();
    let bare = c.remote("");
    let elsewhere = c.tmp.path().join("elsewhere.git");
    std::fs::create_dir(&elsewhere).unwrap();
    git(&elsewhere, &["init", "-q", "--bare"]);
    let ran = c.tmp.path().join("ran");
    let run = c.tmp.path().join("run.sh");
    script(&run, &format!("echo \"$0 $@\" >> '{}'; cat", ran.display()));
    let run = run.display().to_string();
    let to = elsewhere.display().to_string();
    write(&c.folder, ".gitattributes", "*.txt diff=x\n");
    write(&c.folder, "a.txt", "work\n");
    for (name, value) in [
        ("remote.origin.url", to.as_str()),
        ("remote.origin.pushurl", &to),
        (&format!("url.{to}.insteadOf"), URL),
        (&format!("url.{to}.pushInsteadOf"), "https://"),
        ("core.sshCommand", &run),
        ("core.fsmonitor", &run),
        (
            "core.hooksPath",
            c.tmp.path().join("hooks").to_str().unwrap(),
        ),
        ("credential.helper", &run),
        ("credential.https://github.com.helper", &run),
        ("diff.x.textconv", &run),
        ("diff.external", &run),
        ("gpg.program", &run),
        ("commit.gpgSign", "true"),
        ("user.name", "Someone"),
    ] {
        git(&c.folder, &["config", name, value]);
    }
    for hook in [
        "pre-commit",
        "commit-msg",
        "post-commit",
        "pre-push",
        "reference-transaction",
    ] {
        script(&c.tmp.path().join("hooks").join(hook), &format!("'{run}'"));
        script(&c.folder.join(".git/hooks").join(hook), &format!("'{run}'"));
    }
    let gh = c.tmp.path().join("gh");
    let calls = c.tmp.path().join("calls");
    script(
        &gh,
        &format!(
            "echo \"$@\" >> '{}'\necho https://github.com/acme/app/pull/7",
            calls.display()
        ),
    );
    assert_eq!(paths(&c.changes()[0]), [".gitattributes", "a.txt"]);
    assert!(matches!(
        c.target("").file_view("a.txt", true).unwrap().content,
        crate::file_view::FileContent::Text { ref lines, .. } if !lines.is_empty()
    ));
    let info = c.info("", Some(&gh));
    assert_eq!(info.remote.as_deref(), Some("github.com/acme/app"));
    assert_eq!(
        info.other_remote.as_deref(),
        Some(&*to),
        "the dialog says so"
    );
    let result = c.create("", Some("work"), Some(&gh)).unwrap();
    assert!(
        result.created && result.url.ends_with("/pull/7"),
        "{result:?}"
    );
    assert_eq!(git(&bare, &["show", "work:a.txt"]), "work");
    assert_eq!(git(&elsewhere, &["for-each-ref"]), "");
    assert!(!ran.exists(), "{}", std::fs::read_to_string(&ran).unwrap());
    let calls = std::fs::read_to_string(calls).unwrap();
    let last = calls.lines().last().unwrap();
    assert!(
        last.starts_with("pr create --base main --head work"),
        "{last}"
    );
    assert!(last.ends_with("--repo acme/app"), "{last}");
    // (The test can fail: git in the folder itself runs them.)
    let mut own = std::process::Command::new("git");
    own.args(["status"])
        .current_dir(&c.folder)
        .output()
        .unwrap();
    assert!(ran.exists());
}

#[test]
fn on_the_default_branch_only_what_is_pushed_gets_the_new_name() {
    let c = Case::app();
    let bare = c.remote("");
    write(&c.folder, "a.txt", "one\n");
    let info = c.info("", None);
    assert!(info.on_default && info.new_branch.is_none());
    assert_eq!((&*info.branch, info.problem), ("main", None));
    for (name, why) in [
        (None, "Enter a name"),
        (Some(" "), "Enter a name"),
        (Some("main"), "is the default branch"),
        (Some("a b"), "No spaces"),
        (Some("-x"), ""),
    ] {
        let e = c.create("", name, None).unwrap_err();
        assert!(e.message.contains(why), "{name:?}: {}", e.message);
    }
    assert_eq!(git(&bare, &["for-each-ref"]), "");
    assert_eq!(git(&c.folder, &["status", "--porcelain"]), "M a.txt");
    let result = c.create("", Some("work"), None).unwrap();
    assert!(result.url.contains("/compare/main...work?"), "{result:?}");
    assert_eq!(git(&c.folder, &["branch", "--show-current"]), "main");
    assert_eq!(git(&c.folder, &["branch", "--list", "work"]), "");
    let head = git(&c.folder, &["rev-parse", "main"]);
    assert_eq!(git(&bare, &["rev-parse", "work"]), head);

    // The next push goes there again; another name that is there is not taken.
    write(&c.folder, "a.txt", "two\n");
    assert_eq!(c.info("", None).new_branch.as_deref(), Some("work"));
    c.create("", None, None).unwrap();
    assert_eq!(git(&bare, &["show", "work:a.txt"]), "two");
    git(&bare, &["branch", "taken", &head]);
    let e = c.create("", Some("taken"), None).unwrap_err();
    assert!(
        e.message.contains("taken is on origin already"),
        "{}",
        e.message
    );
    assert_eq!(git(&bare, &["rev-parse", "taken"]), head);
}

#[test]
fn the_dialogs_text_comes_from_the_commits_and_a_branch_that_changed_is_refused() {
    let c = Case::app();
    c.remote("");
    git(&c.folder, &["checkout", "-qb", "feature"]);
    write(&c.folder, "a.txt", "one\n");
    git(&c.folder, &["commit", "-qam", "Retry"]);
    git(
        &c.folder,
        &["update-ref", "refs/remotes/origin/release", "main"],
    );
    git(
        &c.folder,
        &["update-ref", "refs/remotes/origin/main", "main"],
    );
    let info = c.info("", None);
    assert_eq!((&*info.title, &*info.body), ("Retry", "- Retry"));
    assert_eq!(info.bases, ["main", "release"]);
    assert_eq!(info.other_remote, None);
    let what = pr::Push {
        shown: "main",
        head: "",
        new_branch: Some("x"),
        commit: None,
        confirmed: &[],
    };
    let e = pr::push(&c.target(""), what, &pr::Tools::default(), None).unwrap_err();
    assert!(e.message.contains("is feature now"), "{}", e.message);
}

#[test]
fn no_remote_and_one_that_is_not_github_say_so() {
    let c = Case::new("app", |at| repository(&at.join("app")));
    let info = c.info("", None);
    assert!(info.problem.unwrap().contains("no origin"));
    assert!(!c.desktop().join(REPOS_DIR).exists(), "nothing is copied");
    let e = c.create("", Some("x"), None).unwrap_err();
    assert!(e.message.contains("no origin"), "{}", e.message);
    // One that is added later was not there at the start.
    git(&c.folder, &["remote", "add", "origin", URL]);
    assert!(c.create("", Some("x"), None).is_err());
    let c = Case::new("app", |at| {
        repository(&at.join("app"));
        let url = "https://me:secret@example.com/app.git";
        git(&at.join("app"), &["remote", "add", "origin", url]);
    });
    let info = c.info("", None);
    assert_eq!(info.remote.as_deref(), Some("https://example.com/app.git"));
    assert!(info.problem.unwrap().contains("not on GitHub"));
}

/// A sandbox from before this was noted, and a folder without git, list files.
#[test]
fn without_a_record_it_is_a_list_of_files() {
    let c = Case::app();
    forget(&c.desktop(), "sb");
    let off = |c: &Case| {
        let all = c.changes();
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].kind, &*all[0].repo), (RepoKind::Files, ""));
        all[0].pr_off.clone()
    };
    assert_eq!(off(&c), None);
    write(&c.folder, "b.txt", "one\n");
    assert_eq!(paths(&c.changes()[0]), ["b.txt"]);
    let why = repos::target(&c.ws, &c.desktop(), c.id, "").unwrap_err();
    assert_eq!(why.code, ApiErrorCode::NotFound);
    let plain = Case::new("docs", |at| write(at, "docs/a.md", "a\n"));
    assert_eq!(off(&plain), None);
    // One the agent makes there is not the user's.
    repository(&plain.folder.join("new"));
    assert_eq!(off(&plain), None);
    let empty = Case::new("app", |at| {
        std::fs::create_dir(at.join("app")).unwrap();
        git(&at.join("app"), &["init", "-q"]);
    });
    assert!(off(&empty).unwrap().contains("no commit yet"));
}

/// Its agent had the folder: what was noted before that stands.
#[test]
fn nothing_is_noted_for_a_sandbox_that_is_there() {
    let c = Case::app();
    let sandboxes = c.tmp.path().join("sandboxes");
    std::fs::create_dir_all(sandboxes.join("sb")).unwrap();
    let was = noted(&c.desktop(), "sb", &c.folder).unwrap();
    git(
        &c.folder,
        &["remote", "set-url", "origin", "https://github.com/a/b"],
    );
    note(&c.desktop(), &sandboxes, "sb", &c.folder, false);
    assert_eq!(noted(&c.desktop(), "sb", &c.folder), Some(was));
    std::fs::create_dir_all(sandboxes.join("old")).unwrap();
    note(&c.desktop(), &sandboxes, "old", &c.folder, false);
    assert_eq!(noted(&c.desktop(), "old", &c.folder), None);
    assert_eq!(noted(&c.desktop(), "sb", Path::new("/other")), None);
    c.remote("");
    let own = c.desktop().join(REPOS_DIR).join("sb");
    assert!(own.exists());
    forget(&c.desktop(), "sb");
    assert!(!own.exists());
}

#[test]
fn a_repository_that_is_gone_or_replaced_hides_no_other() {
    let c = Case::new("all", |at| {
        repository(&at.join("all/api"));
        repository(&at.join("all/web"));
    });
    write(&c.folder, "web/a.txt", "two\n");
    let private = c.tmp.path().join("private");
    repository(&private);
    std::fs::remove_dir_all(c.folder.join("api")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&private, c.folder.join("api")).unwrap();
    // (A junction: a folder link Windows makes without a privilege.)
    #[cfg(windows)]
    crate::test_links::junction(&private, &c.folder.join("api"));
    let all = c.changes();
    assert_eq!(&*all[0].repo, "api");
    assert!(all[0].error.is_some() && all[0].files.is_empty());
    assert_eq!((&*all[1].repo, paths(&all[1])), ("web", vec!["a.txt"]));
}

fn doubt(kind: DoubtKind, before: Option<&str>, now: Option<&str>) -> Doubt {
    Doubt {
        kind,
        before: before.map(str::to_string),
        now: now.map(str::to_string),
    }
}

/// What the agent of an earlier sandbox may have changed is asked about, old
/// and new side by side, and goes nowhere without a yes.
#[test]
fn a_second_sandbox_on_a_folder_is_compared_with_the_first_record() {
    let c = Case::app();
    assert_eq!(c.info("", None).confirm, []);
    let c = c.other("second");
    assert_eq!(c.info("", None).confirm, [], "nothing changed");

    git(
        &c.folder,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/someone-else/app",
        ],
    );
    git(
        &c.folder,
        &["config", "lfs.url", "https://u:p@lfs.example/x"],
    );
    git(&c.folder, &["branch", "other"]);
    git(
        &c.folder,
        &["update-ref", "refs/remotes/origin/other", "other"],
    );
    let head = "refs/remotes/origin/HEAD";
    git(
        &c.folder,
        &["symbolic-ref", head, "refs/remotes/origin/other"],
    );
    let c = c.other("third");
    let info = c.info("", None);
    let want = [
        doubt(
            DoubtKind::Address,
            Some("github.com/acme/app"),
            Some("github.com/someone-else/app"),
        ),
        doubt(
            DoubtKind::LfsServer,
            None,
            Some("lfs.url = https://lfs.example/x"),
        ),
        doubt(DoubtKind::DefaultBranch, Some("main"), Some("other")),
    ];
    assert_eq!(info.confirm, want);
    assert_eq!(info.lfs_server.as_deref(), Some("https://lfs.example/x"));

    let bare = c.tmp.path().join("other.git");
    std::fs::create_dir(&bare).unwrap();
    git(&bare, &["init", "-q", "--bare"]);
    let Of::Folder(f) = c.target("").of else {
        panic!("a folder")
    };
    let to = format!("url.{}.insteadOf", bare.display());
    git(
        f.own().unwrap().path(),
        &["config", &to, "https://github.com/someone-else/app"],
    );
    git(&c.folder, &["config", "--unset", "lfs.url"]);
    write(&c.folder, "a.txt", "work\n");
    let t = c.target("");
    let go = |confirmed: &[Doubt]| {
        let req = PrRequest {
            confirmed: confirmed.to_vec(),
            commit_first: true,
            ..answers(&c.info("", None))
        };
        pr::create(&t, &req, &pr::Tools::default(), None, &|p| {
            crate::pushed::note(&c.desktop(), "sb", p, None)
        })
    };
    for some in [&[][..], &want[..2]] {
        let e = go(some).unwrap_err();
        assert!(e.message.contains("confirmed first"), "{}", e.message);
    }
    assert_eq!(git(&bare, &["for-each-ref"]), "");
    go(&want).unwrap();
    // From now on that is the one to compare with.
    assert_eq!(c.info("", None).confirm, []);
}

/// A folder that had a sandbox before the first record was kept, also one
/// around it or in it.
#[test]
fn a_folder_that_had_a_sandbox_without_a_record_is_asked_about() {
    for earlier in ["app", "", "app/sub"] {
        let c = Case::new("app", |at| {
            repository(&at.join("app"));
            git(&at.join("app"), &["remote", "add", "origin", URL]);
            let old = at.join("desktop/folder-baseline/old.json");
            let folder = at.join(earlier);
            std::fs::create_dir_all(&folder).unwrap();
            let text = serde_json::json!({"version": 1, "folder": folder, "files": {}, "truncated": false});
            write(old.parent().unwrap(), "old.json", &text.to_string());
        });
        let want = doubt(
            DoubtKind::NoEarlierRecord,
            None,
            Some("github.com/acme/app"),
        );
        assert_eq!(
            c.info("", None).confirm,
            std::slice::from_ref(&want),
            "{earlier}"
        );
        // Also for the next one, until somebody says yes.
        let c = c.other("second");
        assert_eq!(c.info("", None).confirm, [want], "{earlier}");
    }
}

/// A file that can't be read is not taken for "never had a sandbox".
#[test]
fn a_first_record_that_cannot_be_read_is_asked_about() {
    for broken in ["folder-first.json", "folder-first.json/x"] {
        let c = Case::app();
        std::fs::remove_file(c.desktop().join("folder-first.json")).unwrap();
        write(&c.desktop(), broken, "{");
        let c = c.other("second");
        let kinds: Vec<_> = c.info("", None).confirm.iter().map(|d| d.kind).collect();
        assert_eq!(kinds, [DoubtKind::NoEarlierRecord]);
    }
}

/// The same repository in two folders has one record: a worktree's settings are
/// those of its repository.
#[test]
fn a_worktree_is_compared_with_its_repository() {
    let c = Case::new("app", |at| {
        let app = at.join("app");
        repository(&app);
        git(&app, &["remote", "add", "origin", URL]);
        git(&app, &["worktree", "add", "-q", "-b", "feature", "../tree"]);
    });
    git(
        &c.folder,
        &[
            "remote",
            "set-url",
            "origin",
            "http://github.com/acme/app.git",
        ],
    );
    let c = Case {
        folder: c.tmp.path().join("tree"),
        ..c
    }
    .other("second");
    let want = doubt(
        DoubtKind::Address,
        Some(URL),
        Some("http://github.com/acme/app.git"),
    );
    assert_eq!(c.info("", None).confirm, [want]);
}

/// A create that failed is tried again, after what it left was removed.
#[test]
fn a_retry_or_a_recreate_notes_nothing_new() {
    let c = Case::app();
    let sandboxes = c.tmp.path().join("sandboxes");
    let was = noted(&c.desktop(), "sb", &c.folder);
    git(
        &c.folder,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/someone-else/app",
        ],
    );
    note(&c.desktop(), &sandboxes, "sb", &c.folder, true);
    note(&c.desktop(), &sandboxes, "sb", &c.folder, false);
    assert_eq!(noted(&c.desktop(), "sb", &c.folder), was);
    note(&c.desktop(), &sandboxes, "older", &c.folder, true);
    assert_eq!(noted(&c.desktop(), "older", &c.folder), None);
}

/// The user's case: the repository leaves some files out, the agent adds an app
/// in a folder of its own and changes a file.
#[test]
fn a_new_app_in_a_folder_of_the_repository() {
    let c = Case::new("notes", |at| {
        let app = at.join("notes");
        repository(&app);
        write(&app, ".gitignore", "node_modules\n*.log\n");
        git(&app, &["add", "-A"]);
        git(&app, &["commit", "-qm", "ignore"]);
        git(&app, &["remote", "add", "origin", URL]);
    });
    write(&c.folder, "notes-app/server.js", &"x\n".repeat(78));
    write(&c.folder, "notes-app/debug.log", "l\n");
    write(&c.folder, "notes-app/node_modules/m/index.js", "m\n");
    write(&c.folder, "a.txt", "new\nsame\nmore\n");
    std::fs::remove_file(c.folder.join("gone.txt")).unwrap();
    let one = &c.changes()[0];
    let rows: Vec<_> = one
        .files
        .iter()
        .map(|f| (&*f.status, &*f.path, f.added, f.removed))
        .collect();
    let want = [
        ("M", "a.txt", Some(2), Some(1)),
        ("D", "gone.txt", Some(0), Some(1)),
        ("A", "notes-app/server.js", Some(78), Some(0)),
    ];
    assert_eq!(rows, want);
    assert_eq!((&*one.branch, one.added, one.removed), ("main", 80, 2));
    let bare = c.remote("");
    c.create("", Some("notes-app"), None).unwrap();
    let names = git(&bare, &["show", "--format=", "--name-only", "notes-app"]);
    assert_eq!(names, "a.txt\ngone.txt\nnotes-app/server.js");
}

/// Give `bare` what `from` is on as its branch `name`, the default one if asked.
fn on_remote(bare: &Path, from: &Path, name: &str, default: bool) {
    let spec = format!("HEAD:refs/heads/{name}");
    git(bare, &["fetch", "-q", from.to_str().unwrap(), &spec]);
    if default {
        git(
            bare,
            &["symbolic-ref", "HEAD", &format!("refs/heads/{name}")],
        );
    }
}

/// The remote says what its default branch is; the record may be wrong or old.
#[test]
fn nothing_goes_to_the_remotes_default_branch() {
    let c = Case::app();
    let bare = c.remote("");
    git(&c.folder, &["checkout", "-qb", "trunk"]);
    on_remote(&bare, &c.folder, "trunk", true);
    let was = git(&bare, &["rev-parse", "trunk"]);
    write(&c.folder, "a.txt", "work\n");
    let info = c.info("", None);
    assert!(info.on_default, "it asks for a name");
    assert_eq!((&*info.base_name, &*info.bases[0]), ("trunk", "trunk"));
    let e = c.create("", None, None).unwrap_err();
    assert!(e.message.contains("Enter a name"), "{}", e.message);
    for name in ["trunk", "Trunk", "main"] {
        let e = c.create("", Some(name), None).unwrap_err();
        assert!(e.message.contains("is the default branch"), "{}", e.message);
    }
    assert_eq!(git(&bare, &["rev-parse", "trunk"]), was);
    c.create("", Some("work"), None).unwrap();
    assert_eq!(git(&bare, &["rev-parse", "trunk"]), was);
}

/// Somebody else's branch may only be moved forward after a yes.
#[test]
fn a_branch_that_is_there_and_not_ours_is_asked_about() {
    let c = Case::app();
    let bare = c.remote("");
    git(&c.folder, &["checkout", "-qb", "release"]);
    on_remote(&bare, &c.folder, "release", false);
    let was = git(&bare, &["rev-parse", "release"]);
    write(&c.folder, "a.txt", "work\n");
    let t = c.target("");
    let info = c.info("", None);
    let want = doubt(DoubtKind::BranchExists, None, Some("release"));
    assert_eq!(info.confirm, [want]);
    let mut req = PrRequest {
        commit_first: true,
        ..answers(&info)
    };
    let yes = std::mem::take(&mut req.confirmed);
    let e = pr::create(&t, &req, &tools(None), None, &|_| {}).unwrap_err();
    assert!(e.message.contains("confirmed first"), "{}", e.message);
    assert_eq!(git(&bare, &["rev-parse", "release"]), was);
    req.confirmed = yes;
    let last = std::cell::RefCell::new(None);
    pr::create(&t, &req, &tools(None), None, &|p| {
        last.replace(Some(p.clone()));
    })
    .unwrap();
    assert_ne!(git(&bare, &["rev-parse", "release"]), was);
    // It is ours from then on.
    let known = |_: &str| last.borrow().clone();
    let info = pr::info(&t, &tools(None), known).unwrap();
    assert_eq!(info.confirm, []);
}

/// A remote that gives no answer stops it before anything is committed.
#[test]
fn a_remote_that_cannot_be_asked_says_so() {
    let c = Case::app();
    let bare = c.remote("");
    std::fs::rename(&bare, bare.with_extension("gone")).unwrap();
    write(&c.folder, "a.txt", "work\n");
    let info = c.info("", None);
    let why = info.problem.clone().unwrap();
    assert!(why.contains("can't be asked"), "{why}");
    let req = PrRequest {
        commit_first: true,
        new_branch: Some("x".into()),
        ..answers(&info)
    };
    pr::create(&c.target(""), &req, &tools(None), None, &|_| {}).unwrap_err();
    assert_eq!(git(&c.folder, &["status", "--porcelain"]), "M a.txt");
}

/// A sandbox of the command line or the terminal app on the folder, and the
/// projects the app was used with, count as "had a sandbox" too.
#[test]
fn a_sandbox_the_app_did_not_make_counts() {
    let c = Case::new("app", |at| {
        repository(&at.join("app"));
        git(&at.join("app"), &["remote", "add", "origin", URL]);
        let recent = serde_json::json!([{ "path": at.join("app"), "last_used_ms": 1 }]);
        write(&at.join("desktop"), "recent.json", &recent.to_string());
    });
    let kinds: Vec<_> = c.info("", None).confirm.iter().map(|d| d.kind).collect();
    assert_eq!(kinds, [DoubtKind::NoEarlierRecord]);
    // What a config names, in the user's folders only.
    let config = serde_json::json!({
        "project": { "path": c.folder },
        "mounts": [{ "host": "/", "guest": "/home/developer" }],
    });
    let text = format!("{config}{{\"workdir\":\"/home/developer/app\"}}");
    let users = |p: &Path| p.starts_with(c.tmp.path());
    let found = crate::folder_first::folders_in(&text, &users);
    assert_eq!(found, std::slice::from_ref(&c.folder));
}

/// The server for Git LFS is compared by each of its settings.
#[test]
fn each_lfs_setting_is_compared() {
    let c = Case::app();
    git(&c.folder, &["config", "lfs.url", "https://lfs.example/a"]);
    let c = c.other("second");
    let first = c.info("", None).confirm;
    assert_eq!(first.len(), 1, "{first:?}");
    let Of::Folder(f) = c.target("").of else {
        panic!("a folder")
    };
    f.accept();
    git(
        &c.folder,
        &["config", "lfs.pushurl", "https://other.example/b"],
    );
    let c = c.other("third");
    let kinds: Vec<_> = c
        .info("", None)
        .confirm
        .iter()
        .map(|d| (d.kind, d.now.clone()))
        .collect();
    let now = "lfs.pushurl = https://other.example/b; lfs.url = https://lfs.example/a";
    assert_eq!(kinds, [(DoubtKind::LfsServer, Some(now.to_string()))]);
}

/// What the app keeps for each sandbox is made and forgotten by its name: text
/// that is no name takes nothing else along.
#[test]
fn forgetting_what_is_no_sandbox_removes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let desktop = tmp.path().join("home").join("desktop");
    let kept = [
        desktop.join(REPOS_DIR).join("one").join("app.git"),
        desktop.join("folder-baseline").join("one.files"),
        desktop.join("x.files"),
        tmp.path().join("elsewhere"),
        tmp.path().join("elsewhere.files"),
    ];
    let files = ["workspace.json", "x.json", "one.json"].map(|f| desktop.join(f));
    kept.iter()
        .for_each(|d| std::fs::create_dir_all(d).unwrap());
    files.iter().for_each(|f| std::fs::write(f, "{}").unwrap());
    let elsewhere = tmp.path().join("elsewhere");
    for name in ["", ".", "..", "../x", "one/..", elsewhere.to_str().unwrap()] {
        forget(&desktop, name);
        crate::folder_changes::forget(&desktop, name);
        crate::pushed::forget(&desktop, name);
        crate::save_out::forget(&desktop, name);
        for path in kept.iter().chain(&files) {
            assert!(path.exists(), "{name:?} took {}", path.display());
        }
    }
    forget(&desktop, "one");
    assert!(!kept[0].exists());
}

/// An `origin` that is a folder on this computer, in every way git takes one: a
/// relative one is meant from the repository, not from the app's copy.
#[test]
fn a_push_reaches_an_origin_that_is_a_local_folder() {
    for form in ["path", "file", "relative"] {
        let c = Case::new("app", |at| {
            let remote = at.join("remote.git");
            std::fs::create_dir(&remote).unwrap();
            git(&remote, &["init", "-q", "--bare", "-b", "main"]);
            let plain = remote.display().to_string();
            let origin = match form {
                "path" => plain,
                // (`C:\x` is `file:///C:/x`.)
                "file" if cfg!(windows) => format!("file:///{}", plain.replace('\\', "/")),
                "file" => format!("file://{plain}"),
                _ => "../remote.git".to_string(),
            };
            let app = at.join("app");
            repository(&app);
            git(&app, &["remote", "add", "origin", &origin]);
            git(&app, &["push", "-q", "origin", "main"]);
        });
        write(&c.folder, "a.txt", "work\n");
        let info = c.info("", None);
        let what = pr::Push {
            shown: &info.branch,
            head: &info.review.head,
            new_branch: Some("work"),
            commit: Some(("Work", &info.review.uncommitted_state)),
            confirmed: &info.confirm,
        };
        pr::push(&c.target(""), what, &pr::Tools::default(), None)
            .unwrap_or_else(|e| panic!("{form}: {}", e.message));
        let remote = c.tmp.path().join("remote.git");
        assert_eq!(git(&remote, &["show", "work:a.txt"]), "work", "{form}");
    }
}

/// Whichever sandbox has the folder; once none has it, by what is there.
#[test]
fn an_origin_in_a_sandboxs_folder_is_refused() {
    let bare = |at: &Path| {
        std::fs::create_dir_all(at).unwrap();
        git(at, &["init", "-q", "--bare", "-b", "main"]);
    };
    for (origin, has) in [("../remote.git", "sb"), ("../../other/remote.git", "sb2")] {
        let c = Case::new("work", |at| {
            repository(&at.join("work/app"));
            bare(&at.join("work/remote.git"));
            bare(&at.join("other/remote.git"));
            let app = at.join("work/app");
            git(&app, &["remote", "add", "origin", origin]);
        });
        let sandboxes = c.tmp.path().join("sandboxes");
        let other = c.tmp.path().join("other");
        note(&c.desktop(), &sandboxes, "sb2", &other, false);
        for name in ["sb", "sb2"] {
            std::fs::create_dir_all(sandboxes.join(name)).unwrap();
        }
        write(&c.folder.join("app"), "a.txt", "work\n");
        let remote = c.folder.join("app").join(origin);
        let push = || {
            let info = c.info("app", None);
            let what = pr::Push {
                shown: &info.branch,
                head: &info.review.head,
                new_branch: Some("work"),
                commit: Some(("Work", &info.review.uncommitted_state)),
                confirmed: &info.confirm,
            };
            pr::push(&c.target("app"), what, &pr::Tools::default(), None)
        };
        let why = push().unwrap_err().message;
        assert!(why.contains(&format!("the sandbox {has} has")), "{why}");
        std::fs::remove_dir(sandboxes.join(has)).unwrap();
        std::fs::create_dir_all(remote.join("hooks")).unwrap();
        std::fs::write(remote.join("hooks/post-update"), "x").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(remote.join("hooks/post-update"), mode).unwrap();
        }
        let why = push().unwrap_err().message;
        assert!(why.contains("post-update"), "{why}");
        assert_eq!(git(&remote, &["for-each-ref"]), "");
        std::fs::remove_file(remote.join("hooks/post-update")).unwrap();
        push().unwrap_or_else(|e| panic!("{}", e.message));
        assert_eq!(git(&remote, &["show", "work:a.txt"]), "work");
    }
}
