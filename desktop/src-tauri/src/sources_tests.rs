use super::*;
use crate::new_agent::NewAgentReq;

struct Home {
    _tmp: tempfile::TempDir,
    root: PathBuf,
}

impl Home {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = PathBuf::from(project_list::real(tmp.path().to_str().unwrap()));
        std::fs::create_dir(root.join("home")).unwrap();
        Self { _tmp: tmp, root }
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    fn folder(&self, at: &str) -> String {
        let dir = self.root.join(at);
        std::fs::create_dir_all(&dir).unwrap();
        project_list::real(&dir.to_string_lossy())
    }

    fn settle(&self, sources: Sources) -> Result<(NewAgentReq, Option<PathBuf>), String> {
        let req = NewAgentReq {
            agent: "claude".into(),
            home_volume: HomeChoice::Auto,
            sources: Some(sources),
            ..NewAgentReq::default()
        };
        settle(&req, &self.home(), "claude-1").map_err(|e| e.message)
    }
}

fn folders(folders: &[&String]) -> Sources {
    Sources {
        folders: folders.iter().map(|f| f.to_string()).collect(),
        ..Sources::default()
    }
}

#[test]
fn one_folder_is_used_itself_and_several_are_beside_each_other() {
    let h = Home::new();
    let (web, other, docs) = (h.folder("a/web"), h.folder("b/Web"), h.folder("docs"));
    let (one, made) = h.settle(folders(&[&web])).unwrap();
    assert_eq!(one.project, Some(PathBuf::from(&web)));
    assert!(one.works_in_folder() && made.is_none());
    assert!(one.several_folders().is_empty());

    // Its next sandbox finds the home by the folder; several have none that is found.
    assert_eq!(one.home_volume, HomeChoice::Auto);

    let (several, made) = h.settle(folders(&[&web, &other, &docs])).unwrap();
    assert_eq!(several.home_volume, HomeChoice::Off);
    let own = h.home().join("uncategorized/claude-1");
    assert_eq!(
        (several.project.as_ref(), made.as_ref()),
        (Some(&own), Some(&own))
    );
    assert!(several.works_in_folder());
    let all = several.several_folders();
    assert_eq!(names(&all), ["web", "Web-2", "docs"]);
    // It is what a retry starts from, and that comes to the same.
    let again = settle(&several, &h.home(), "claude-1").unwrap().0;
    assert_eq!(again, several);
}

#[test]
fn nothing_is_an_empty_folder_and_no_project_has_no_home() {
    let h = Home::new();
    let (req, made) = h.settle(Sources::default()).unwrap();
    assert_eq!(req.project, made);
    assert!(made.unwrap().is_dir());
    assert_eq!(req.home_volume, HomeChoice::Off);
    assert_eq!(req.project_id().as_deref(), Some(""));
}

fn repository(dir: &str) {
    let git = |args: &[&str]| {
        let mut git = std::process::Command::new("git");
        git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
        assert!(git.args(args).current_dir(dir).status().unwrap().success());
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "i"]);
    git(&["branch", "next"]);
}

fn pick(address: &str, branch: Option<&str>) -> RepositoryPick {
    RepositoryPick {
        address: address.into(),
        branch: branch.map(Into::into),
    }
}

fn picks(repositories: &[RepositoryPick]) -> Sources {
    Sources {
        repositories: repositories.to_vec(),
        ..Sources::default()
    }
}

#[test]
fn several_repositories_are_listed_and_a_retry_lists_the_same() {
    let h = Home::new();
    let (web, other) = (h.folder("a/web"), h.folder("b/Web"));
    repository(&web);
    repository(&other);
    let chosen = picks(&[pick(&web, Some("next")), pick(&other, Some("main"))]);
    let (req, made) = h.settle(chosen).unwrap();
    let folder = made.unwrap();
    assert_eq!(folder, h.home().join("gathered/claude-1"));
    assert_eq!(req.project.as_ref(), Some(&folder));
    assert!(req.project_mode == ProjectMode::Git && !req.works_in_folder());
    let listed = gathered::listed(&h.home(), &folder).unwrap().unwrap();
    let names: Vec<_> = listed.iter().map(|g| g.name.as_str()).collect();
    assert_eq!(names, ["web", "Web-2"]);
    // (main is checked out already.)
    let next = (
        Path::new(&web).canonicalize().unwrap(),
        "refs/heads/next".to_string(),
    );
    assert_eq!(starts(&req, &h.home()), [next]);
    let again = settle(&req, &h.home(), "claude-1").unwrap().0;
    assert_eq!(again, req);

    unmade(&h.home(), &folder);
    assert!(!folder.exists() && Path::new(&web).join(".git").exists());
}

#[test]
fn a_repository_is_chosen_once_and_has_to_be_there() {
    let h = Home::new();
    let web = h.folder("web");
    repository(&web);
    let no = |s: Sources| h.settle(s).unwrap_err();
    let twice = picks(&[pick(&web, None), pick(&web, Some("next"))]);
    assert_eq!(no(twice), "web is chosen twice");
    let away = "https://github.com/acme/api.git";
    let one_away = picks(&[pick(&web, None), pick(away, None)]);
    assert_eq!(no(one_away), "acme/api is not copied to this computer yet");
    let bad = picks(&[pick(&web, Some("a..b"))]);
    assert!(no(bad).starts_with("Branch"));
    assert!(!h.home().join("gathered").exists());
}

#[test]
fn what_would_show_the_same_files_twice_is_refused() {
    let h = Home::new();
    let (web, inside) = (h.folder("web"), h.folder("web/api"));
    let no = |s: Sources| h.settle(s).unwrap_err();
    assert_eq!(
        no(folders(&[&web, &inside])),
        "api is inside web. Choose only one of them"
    );
    let own = h.folder("home/sandboxes");
    assert!(no(folders(&[&own])).contains("the files of this app"));
    assert!(no(folders(&[&h.folder("")])).contains("the files of this app"));
    let both = Sources {
        repositories: vec![RepositoryPick::default()],
        ..folders(&[&web])
    };
    assert!(no(both).contains("not both"));
    let away = Sources {
        repositories: vec![RepositoryPick {
            address: "https://github.com/acme/web.git".into(),
            ..RepositoryPick::default()
        }],
        ..Sources::default()
    };
    assert_eq!(no(away), "acme/web is not copied to this computer yet");
}
