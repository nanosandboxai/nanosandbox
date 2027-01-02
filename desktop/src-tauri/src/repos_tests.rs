use super::*;
use crate::branch_changes::tests::{git, write};
use crate::persist::PersistedWorkspace;
use crate::pull_request::tests::answers;
use crate::pull_request::PrRequest;
use crate::store::NewPane;

pub(crate) const URL: &str = "https://github.com/acme/app.git";

/// A repository on `main` with the files `a.txt` and `gone.txt`.
pub(crate) fn repository(at: &Path) {
    std::fs::create_dir_all(at).unwrap();
    git(at, &["init", "-q", "-b", "main"]);
    write(at, "a.txt", "old\nsame\n");
    write(at, "gone.txt", "bye\n");
    git(at, &["add", "-A"]);
    git(at, &["commit", "-q", "-m", "start"]);
}

/// A bare repository, which `repo`'s `origin` on GitHub is for a push.
fn remote(repo: &Path, bare: &Path) {
    std::fs::create_dir(bare).unwrap();
    git(bare, &["init", "-q", "--bare"]);
    git(repo, &["remote", "add", "origin", URL]);
    let to = format!("url.{}.pushInsteadOf", bare.display());
    git(repo, &["config", &to, URL]);
}

pub(crate) struct Case {
    tmp: tempfile::TempDir,
    ws: Workspace,
    id: u32,
    pub clone: PathBuf,
}

impl Case {
    /// The project `all`, which `make` fills, in a sandbox.
    pub fn new(make: impl FnOnce(&Path)) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let all = tmp.path().join("all");
        std::fs::create_dir(&all).unwrap();
        make(&all);
        let mut mount = sandbox::ProjectMount::detect(&all).unwrap();
        let auto = sandbox::BranchStrategy::Auto;
        let clones = tmp.path().join("clones");
        let clone = mount.setup_in(&clones, "x", &auto).unwrap();
        let ws = Workspace::default();
        let pane = NewPane {
            sandbox: "sb".into(),
            project: Some(all.display().to_string()),
            ..NewPane::default()
        };
        let id = ws.add_creating(pane, "Starting");
        note_other_files(&mount, "sb", &tmp.path().join("desktop"));
        ws.set_project(id, Some(mount)).ok().unwrap();
        Self { tmp, ws, id, clone }
    }

    fn several() -> Self {
        Self::new(|all| {
            repository(&all.join("api"));
            repository(&all.join("web"));
            write(all, "Makefile", "all:\n");
        })
    }

    fn desktop(&self) -> PathBuf {
        self.tmp.path().join("desktop")
    }

    pub fn changes(&self) -> Vec<RepoChanges> {
        let groups = groups(&self.ws, &self.desktop(), self.id).unwrap();
        changes(&groups, &|_, _| None)
    }

    pub fn target(&self, repo: &str) -> Result<BranchTarget, ApiError> {
        target(&self.ws, &self.desktop(), self.id, repo)
    }
}

fn rows(c: &RepoChanges) -> Vec<(&str, &str)> {
    c.files.iter().map(|f| (&*f.status, &*f.path)).collect()
}

/// A create leaves the branch deferred until the first sync: the groups are
/// there from the start.
#[test]
fn the_groups_are_there_before_the_first_sync() {
    let tmp = tempfile::tempdir().unwrap();
    let all = tmp.path().join("all");
    repository(&all.join("api"));
    repository(&all.join("web"));
    let mut mount = sandbox::ProjectMount::detect(&all).unwrap();
    let clone = mount
        .setup_in(
            &tmp.path().join("clones"),
            "x",
            &sandbox::BranchStrategy::Auto,
        )
        .unwrap();
    let branch = mount.created_branches[0].1.clone();
    mount.created_branches.clear();
    mount.deferred_branch = Some((all.join("api"), branch));
    let ws = Workspace::default();
    let pane = NewPane {
        sandbox: "sb".into(),
        project: Some(all.display().to_string()),
        ..NewPane::default()
    };
    let id = ws.add_creating(pane, "Starting");
    ws.set_project(id, Some(mount)).ok().unwrap();
    write(&clone, "api/new.rs", "x\n");
    write(&clone, "web/a.txt", "y\n");
    let desktop = tmp.path().join("desktop");
    let all = changes(&groups(&ws, &desktop, id).unwrap(), &|_, _| None);
    let names: Vec<_> = all.iter().map(|g| (&*g.repo, g.files.len())).collect();
    assert_eq!(names, [("api", 1), ("web", 1)]);
}

#[test]
fn a_project_that_is_one_repository_is_one_group() {
    let c = Case::new(repository);
    let all = c.changes();
    assert_eq!(all.len(), 1, "also without changes");
    assert_eq!((&*all[0].repo, &*all[0].name), ("", "all"));
    assert_eq!((&*all[0].branch, &*all[0].base_name), ("nanosb/x", "main"));
    assert!(all[0].files.is_empty() && all[0].error.is_none());
    assert!(all[0].pr_off.as_deref().unwrap().contains("no origin"));
    for unknown in ["all", ".", "..", "/"] {
        let e = c.target(unknown).unwrap_err();
        assert_eq!(e.code, ApiErrorCode::NotFound, "{unknown}");
    }
}

#[test]
fn each_repository_is_a_group_and_the_other_files_come_last() {
    let c = Case::several();
    let all = c.changes();
    let keys: Vec<_> = all.iter().map(|g| (&*g.repo, g.files.len())).collect();
    assert_eq!(keys, [("api", 0), ("web", 0)], "also without changes");
    write(&c.clone, "web/a.txt", "new\nsame\n");
    let all = c.changes();
    assert_eq!(all.len(), 2, "no other files");
    assert_eq!((&*all[1].repo, all[1].kind), ("web", RepoKind::Repository));
    assert_eq!(
        (all[1].added, all[1].removed, all[1].uncommitted),
        (1, 1, 1)
    );

    // The same name in each, and beside them.
    git(&c.clone.join("web"), &["commit", "-qam", "edit"]);
    write(&c.clone, "api/a.txt", "other\n");
    write(&c.clone, "a.txt", "loose\n");
    let all = c.changes();
    let keys: Vec<_> = all
        .iter()
        .map(|g| (&*g.repo, &*g.name, g.commits))
        .collect();
    let want = [
        ("api", "api", 0),
        ("web", "web", 1),
        (".", "Other files", 0),
    ];
    assert_eq!(keys, want);
    assert_eq!(rows(&all[2]), [("A", "a.txt")], "the Makefile was there");
    let diff = |repo: &str| {
        let g = group(&c.ws, &c.desktop(), c.id, repo).unwrap();
        let view = match g {
            Group::Repo(t) => t.file_view("a.txt", true),
            Group::Files(f) => f.file_view("a.txt", true),
        }
        .unwrap();
        let crate::file_view::FileContent::Text { lines, .. } = view.content else {
            panic!("{view:?}")
        };
        lines
            .iter()
            .map(|l| format!("{}{}", l.kind, l.text))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(diff("web").contains("+new"));
    assert!(diff("api").contains("+other"));
    assert_eq!(diff("."), "+loose");
    for unknown in ["", "cli", "web/", "../all/web", "."] {
        let e = c.target(unknown).unwrap_err();
        assert_eq!(e.code, ApiErrorCode::NotFound, "{unknown}");
    }
}

/// Deleted, replaced by a file or damaged: it says why, and hides no other.
#[test]
fn a_repository_that_cannot_be_read_hides_no_other() {
    let c = Case::several();
    write(&c.clone, "web/a.txt", "new\n");
    let dot = c.clone.join("api/.git");
    std::fs::remove_dir_all(&dot).unwrap();
    let check = |why: &str| {
        let all = c.changes();
        assert_eq!(all.len(), 2, "{all:?}");
        let said = all[0].error.as_deref().unwrap();
        assert!(said.contains(why), "{said}");
        assert_eq!((&*all[0].repo, all[0].files.len()), ("api", 0));
        assert_eq!(rows(&all[1]), [("M", "a.txt")]);
        assert_eq!(all[1].error, None);
    };
    check("no .git directory");
    std::fs::write(&dot, "gitdir: ../web/.git\n").unwrap();
    check("not a real directory");
    std::fs::remove_dir_all(c.clone.join("api")).unwrap();
    check("could not be opened");
}

#[test]
fn a_pull_request_is_for_one_repository_only() {
    let c = Case::several();
    let all = c.tmp.path().join("all");
    let (api, web) = (c.tmp.path().join("api.git"), c.tmp.path().join("web.git"));
    remote(&all.join("api"), &api);
    remote(&all.join("web"), &web);
    write(&c.clone, "api/a.txt", "one\n");
    write(&c.clone, "web/a.txt", "two\n");
    let t = c.target("web").unwrap();
    let shown = pr::info(&t, &pr::Tools::default(), |_| None).unwrap();
    let req = PrRequest {
        title: "Two".into(),
        ..answers(&shown)
    };
    let seen = std::cell::RefCell::new(Vec::new());
    let note = |p: &crate::pushed::Pushed| seen.borrow_mut().push(p.clone());
    pr::create(&t, &req, &pr::Tools::default(), None, &note).unwrap();
    assert_eq!(git(&web, &["show", "nanosb/x:a.txt"]), "two");
    assert_eq!(git(&api, &["for-each-ref"]), "");
    let api = &c.changes()[0];
    assert_eq!((&*api.repo, api.commits, api.uncommitted), ("api", 0, 1));
    let seen = seen.borrow().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!((&*seen[0].repo, &*seen[0].slug), ("web", "acme/app"));
    // Not another branch than the one the dialog showed.
    let old = PrRequest {
        branch: "nanosb/y".into(),
        ..req
    };
    let e = pr::create(&t, &old, &pr::Tools::default(), None, &note).unwrap_err();
    assert!(e.message.contains("is nanosb/x now"), "{}", e.message);
}

#[test]
fn a_push_without_a_pull_request_takes_what_is_committed() {
    let c = Case::new(repository);
    let bare = c.tmp.path().join("bare.git");
    remote(&c.tmp.path().join("all"), &bare);
    write(&c.clone, "a.txt", "one\n");
    git(&c.clone, &["commit", "-qam", "one"]);
    write(&c.clone, "a.txt", "two\n");
    let t = c.target("").unwrap();
    let what = pr::Push {
        shown: "nanosb/x",
        head: &t.head().unwrap(),
        new_branch: None,
        commit: None,
        confirmed: &[],
    };
    pr::push(&t, what, &pr::Tools::default(), None).unwrap();
    assert_eq!(git(&bare, &["show", "nanosb/x:a.txt"]), "one");
    assert_eq!(git(&c.clone, &["status", "--porcelain"]), "M a.txt");
}

/// Each repository's start is kept over a restart of the app; a file from
/// before that still loads, with its one start or without any.
#[test]
fn the_starts_are_saved_and_an_older_file_loads() {
    let c = Case::several();
    let web = c.clone.join("web");
    let start = git(&web, &["rev-parse", "HEAD"]);
    write(&web, "a.txt", "new\nsame\n");
    git(&web, &["commit", "-qam", "edit"]);
    let saved = serde_json::to_value(c.ws.persisted()).unwrap();
    let clone = &saved["panes"][0]["project_clone"];
    assert_eq!(clone["bases"]["web"], start);
    let again = |saved: serde_json::Value| {
        let saved: PersistedWorkspace = serde_json::from_value(saved).unwrap();
        let ws = Workspace::from_persisted(saved);
        let groups = groups(&ws, &c.desktop(), c.id).unwrap();
        changes(&groups, &|_, _| None)
    };
    assert_eq!(again(saved.clone()), c.changes());
    let mut old = saved;
    let clone = old["panes"][0]["project_clone"].as_object_mut().unwrap();
    clone.remove("bases").unwrap();
    let all = again(old);
    assert_eq!(all.len(), 2, "{all:?}");
    let why = Some(crate::folder_git::NOT_NOTED);
    assert!(all.iter().all(|r| r.error.as_deref() == why), "{all:?}");

    let c = Case::new(repository);
    write(&c.clone, "a.txt", "new\nsame\n");
    let saved = serde_json::to_value(c.ws.persisted()).unwrap();
    let clone = &saved["panes"][0]["project_clone"];
    assert!(clone.get("bases").is_none() && clone["base"].is_string());
    let ws = Workspace::from_persisted(serde_json::from_value(saved).unwrap());
    let groups = groups(&ws, &c.desktop(), c.id).unwrap();
    assert_eq!(rows(&changes(&groups, &|_, _| None)[0]), [("M", "a.txt")]);
}

/// The editor drawer reads and writes a clone's file in the clone, compared
/// with the branch's start.
#[test]
fn a_clones_file_opens_against_its_start_and_saves_in_the_clone() {
    use crate::edit_file::{open_in, root_of, save_in, CHANGED};
    let c = Case::new(repository);
    write(&c.clone, "a.txt", "new\nsame\n");
    write(&c.clone, "added.rs", "fn a() {}\n");
    let g = group(&c.ws, &c.desktop(), c.id, "").unwrap();
    assert_eq!(root_of(&g), c.clone.as_path());
    let o = open_in(&g, "a.txt", None).unwrap();
    assert!(o.editable, "{:?}", o.why);
    assert_eq!(o.text.as_deref(), Some("new\nsame\n"));
    assert_eq!(o.base.as_deref(), Some("old\nsame\n"));
    let added = open_in(&g, "added.rs", None).unwrap();
    assert_eq!((added.base, &*added.language), (None, "rs"));

    let saved = save_in(&g, "a.txt", "mine\n", Some(&o.sha256)).unwrap();
    assert_eq!(
        std::fs::read_to_string(c.clone.join("a.txt")).unwrap(),
        "mine\n"
    );
    let project = c.tmp.path().join("all/a.txt");
    assert_eq!(std::fs::read_to_string(project).unwrap(), "old\nsame\n");
    // The agent writes meanwhile: the old hash is refused.
    write(&c.clone, "a.txt", "agent\n");
    let e = save_in(&g, "a.txt", "again\n", Some(&saved.sha256)).unwrap_err();
    assert_eq!((e.code, &*e.message), (ApiErrorCode::Conflict, CHANGED));
    assert_eq!(
        std::fs::read_to_string(c.clone.join("a.txt")).unwrap(),
        "agent\n"
    );
    for git in [".git/config", ".git/HEAD"] {
        assert!(open_in(&g, git, None).is_err() && save_in(&g, git, "x", None).is_err());
    }
}

#[test]
fn the_other_files_open_in_the_folder_and_not_a_repositorys() {
    use crate::edit_file::{open_in, root_of, save_in};
    let c = Case::several();
    let g = group(&c.ws, &c.desktop(), c.id, OTHER_FILES).unwrap();
    assert_eq!(root_of(&g), c.clone.as_path());
    write(&c.clone, "Makefile", "all: x\n");
    let o = open_in(&g, "Makefile", None).unwrap();
    assert_eq!((o.text.as_deref(), &*o.language), (Some("all: x\n"), ""));
    save_in(&g, "Makefile", "all: y\n", Some(&o.sha256)).unwrap();
    assert_eq!(
        std::fs::read_to_string(c.clone.join("Makefile")).unwrap(),
        "all: y\n"
    );
    // A repository's file is not one of these.
    assert_eq!(
        open_in(&g, "api/a.txt", None).unwrap_err().code,
        ApiErrorCode::NotFound
    );
    let e = save_in(&g, "api/a.txt", "x", None).unwrap_err();
    assert_eq!(e.code, ApiErrorCode::NotFound);
    let e = open_in(&g, "Makefile", Some("refs/nanosb/x")).unwrap_err();
    assert_eq!(e.code, ApiErrorCode::NotFound);
    // A repository's group opens its own.
    let api = group(&c.ws, &c.desktop(), c.id, "api").unwrap();
    assert_eq!(root_of(&api), c.clone.join("api").as_path());
    let o = open_in(&api, "a.txt", None).unwrap();
    assert_eq!(o.base.as_deref(), Some("old\nsame\n"));
}

#[test]
fn a_temp_file_of_a_save_is_never_a_change() {
    let c = Case::new(repository);
    write(&c.clone, ".nsb-save-0123456789abcdef", "x");
    write(&c.clone, "sub/.nsb-save-0123456789abcdef", "x");
    assert!(c.changes()[0].files.is_empty());
    let s = Case::several();
    write(&s.clone, ".nsb-save-0123456789abcdef", "x");
    assert!(s
        .changes()
        .iter()
        .all(|g| g.repo != OTHER_FILES && g.files.is_empty()));
}

/// Outputs (a folder's files, a sandbox's) keep the newest when the list is
/// capped; a repository's files stay in Git's order.
#[test]
fn outputs_are_listed_newest_first_before_the_cap() {
    let files = || -> Vec<ChangedFile> {
        (0..crate::branch_changes::MAX_LIST + 1)
            .map(|i| ChangedFile {
                changed_ms: Some(i as u64),
                status: "?".into(),
                path: format!("f{i}"),
                added: None,
                removed: None,
            })
            .collect()
    };
    for kind in [RepoKind::Files, RepoKind::Guest] {
        let mut g = RepoChanges::empty(kind, "", "Files");
        g.list(files());
        assert!(g.truncated);
        assert_eq!(
            g.files[0].path,
            format!("f{}", crate::branch_changes::MAX_LIST)
        );
        assert!(g.files.iter().all(|f| f.path != "f0"), "{kind:?}");
    }
    let mut g = RepoChanges::empty(RepoKind::Repository, "web", "web");
    g.list(files());
    assert_eq!(g.files[0].path, "f0");
}
