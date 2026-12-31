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
        dir.to_string_lossy().into_owned()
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

    let (several, made) = h.settle(folders(&[&web, &other, &docs])).unwrap();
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
