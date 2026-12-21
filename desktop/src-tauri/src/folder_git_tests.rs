use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::branch_changes::tests::{git, write};
use crate::commands::workspace::Workspace;
use crate::pull_request::{self as pr, PrInfo, PrRequest};
use crate::repos::tests::{repository, URL};
use crate::repos::{self, BranchTarget, Of, RepoChanges, RepoKind};
use crate::store::NewPane;

struct Case {
    tmp: tempfile::TempDir,
    ws: Workspace,
    id: u32,
    folder: PathBuf,
}

impl Case {
    /// A sandbox that works in `folder` of a temp folder, which `make` fills.
    fn new(folder: &str, make: impl FnOnce(&Path)) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        make(tmp.path());
        let folder = tmp.path().join(folder);
        let desktop = tmp.path().join("desktop");
        note(&desktop, &tmp.path().join("sandboxes"), "sb", &folder);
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

    /// The folder `app`, a repository with an `origin` on GitHub.
    fn app() -> Self {
        Self::new("app", |at| {
            repository(&at.join("app"));
            git(&at.join("app"), &["remote", "add", "origin", URL]);
        })
    }

    fn desktop(&self) -> PathBuf {
        self.tmp.path().join("desktop")
    }

    fn changes(&self) -> Vec<RepoChanges> {
        let groups = repos::groups(&self.ws, &self.desktop(), self.id).unwrap();
        repos::changes(&groups, &|_, _| None)
    }

    fn target(&self, repo: &str) -> BranchTarget {
        repos::target(&self.ws, &self.desktop(), self.id, repo).unwrap()
    }

    /// A bare repository that GitHub's address stands for, in the settings of
    /// the app's own repository.
    fn remote(&self, repo: &str) -> PathBuf {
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

    fn info(&self, repo: &str, gh: Option<&Path>) -> PrInfo {
        let t = self.target(repo);
        let (s, files, _) = t.read().unwrap();
        let known = |on: &str| crate::pushed::from(&self.desktop(), "sb", repo, on);
        pr::info(&t, s.uncommitted, &files, gh, known).unwrap()
    }

    fn create(
        &self,
        repo: &str,
        new_branch: Option<&str>,
        gh: Option<&Path>,
    ) -> Result<pr::PrResult, ApiError> {
        let t = self.target(repo);
        let (s, _, _) = t.read()?;
        let req = PrRequest {
            title: "Work".into(),
            body: String::new(),
            base: "main".into(),
            draft: false,
            commit_first: true,
            branch: s.branch.clone(),
            new_branch: new_branch.map(str::to_string),
        };
        let known = crate::pushed::from(&self.desktop(), "sb", repo, &s.branch);
        let tools = pr::Tools {
            gh: gh.map(Path::to_path_buf),
            ..pr::Tools::default()
        };
        pr::create(&t, s.uncommitted, &req, &tools, known.as_ref(), &|p| {
            crate::pushed::note(&self.desktop(), "sb", p, None)
        })
    }
}

fn script(at: &Path, text: &str) {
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
    let diff = c.target("").file_diff("a.txt").unwrap();
    assert!(diff.lines.contains(&"+new".to_string()), "{diff:?}");
    // Another branch, from before that one: against where it left `main`.
    git(&c.folder, &["stash", "-q"]);
    git(&c.folder, &["checkout", "-q", "main"]);
    let one = &c.changes()[0];
    assert_eq!((&*one.branch, one.on_default), ("main", true));
    assert_eq!(paths(one), Vec::<&str>::new());
    let mode = file(&c.desktop(), "sb").metadata().unwrap().permissions();
    assert_eq!(mode.mode() & 0o777, 0o600);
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

#[test]
fn a_folder_with_two_repositories_and_other_files() {
    let c = Case::new("all", |at| {
        for name in ["all/api", "all/web"] {
            repository(&at.join(name));
            git(&at.join(name), &["remote", "add", "origin", URL]);
        }
        write(at, "all/Makefile", "all:\n");
    });
    assert_eq!(c.changes(), vec![]);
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
    assert!(!c.target("").file_diff("a.txt").unwrap().lines.is_empty());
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
        e.message.contains("taken is on GitHub already"),
        "{}",
        e.message
    );
    assert_eq!(git(&bare, &["rev-parse", "taken"]), head);
}

#[test]
fn the_dialogs_text_comes_from_the_commits_and_a_branch_that_changed_is_refused() {
    let c = Case::app();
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
        new_branch: Some("x"),
        commit: None,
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
    assert_eq!(off(&c).as_deref(), Some(NOT_NOTED));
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
    note(&c.desktop(), &sandboxes, "sb", &c.folder);
    assert_eq!(noted(&c.desktop(), "sb", &c.folder), Some(was));
    std::fs::create_dir_all(sandboxes.join("old")).unwrap();
    note(&c.desktop(), &sandboxes, "old", &c.folder);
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
    std::os::unix::fs::symlink(&private, c.folder.join("api")).unwrap();
    let all = c.changes();
    assert_eq!(&*all[0].repo, "api");
    assert!(all[0].error.is_some() && all[0].files.is_empty());
    assert_eq!((&*all[1].repo, paths(&all[1])), ("web", vec!["a.txt"]));
}
