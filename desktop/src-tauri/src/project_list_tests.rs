use super::*;
use crate::commands::projects_cmd::add_project;

fn git(dir: &Path, origin: &str) {
    for args in [vec!["init", "-q"], vec!["remote", "add", "origin", origin]] {
        let done = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .status();
        assert!(done.unwrap().success());
    }
}

struct Home {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    stores: ProjectStores,
}

impl Home {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root =
            nanosb_platform::path::simplify(&tmp.path().canonicalize().unwrap()).to_path_buf();
        let stores = ProjectStores {
            registry: root.join("projects.json"),
            recent: root.join("desktop/recent.json"),
        };
        Self {
            _tmp: tmp,
            root,
            stores,
        }
    }

    /// A folder; with `origin`, a Git repository from there.
    fn folder(&self, at: &str, origin: Option<&str>) -> String {
        let dir = self.root.join(at);
        std::fs::create_dir_all(&dir).unwrap();
        if let Some(origin) = origin {
            git(&dir, origin);
        }
        real(&dir.to_string_lossy())
    }

    fn save(&self, form: ProjectForm) -> Result<String, ApiError> {
        save(&self.root, &self.stores, &form)
    }

    fn one(&self, id: &str) -> ProjectEntry {
        project(&self.root, &self.stores, id).unwrap()
    }
}

fn form(id: Option<&str>, name: &str, folders: &[&str], repositories: &[&str]) -> ProjectForm {
    let own = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
    ProjectForm {
        id: id.map(str::to_string),
        name: name.into(),
        folders: own(folders),
        repositories: own(repositories),
        image: None,
    }
}

const SHOP: &str = "https://github.com/acme/shop.git";

#[test]
fn a_project_needs_only_a_name_and_can_have_several_of_each() {
    let h = Home::new();
    let bare = h.save(form(None, " Notes ", &[], &[])).unwrap();
    assert!(bare.starts_with("p-"), "{bare}");
    let p = h.one(&bare);
    assert_eq!((p.name.as_str(), p.folders.len()), ("Notes", 0));

    let (web, docs) = (h.folder("code/web", Some(SHOP)), h.folder("docs", None));
    let api = "git@github.com:acme/api.git";
    let more = form(Some(&bare), "Web shop", &[&web, &docs, &web], &[SHOP, api]);
    assert_eq!(h.save(more).unwrap(), bare, "it stays the same project");
    let p = h.one(&bare);
    assert_eq!(p.name, "Web shop");
    let folders: Vec<_> = p.folders.iter().map(|f| (&f.path, f.git)).collect();
    assert_eq!(folders, [(&web, true), (&docs, false)]);
    assert_eq!(p.folders[0].address.as_deref(), Some(SHOP));
    let names: Vec<_> = p.repositories.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["acme/shop", "acme/api"]);
}

#[test]
fn what_can_t_be_used_is_refused_but_what_it_had_stays() {
    let h = Home::new();
    let no = |f: ProjectForm| h.save(f).unwrap_err().message;
    assert!(no(form(None, " ", &[], &[])).starts_with("Name:"));
    let gone = h.root.join("gone");
    let gone = gone.to_str().unwrap();
    assert!(no(form(None, "a", &[gone], &[])).starts_with("Folder gone:"));
    assert!(no(form(None, "a", &[], &["http://x/y"])).starts_with("Address:"));
    let plain = h.folder("plain", None);
    assert!(no(form(None, "a", &[], &[&plain])).contains("no Git repository"));
    let many: Vec<String> = (0..11)
        .map(|n| format!("https://x.dev/a/{n}.git"))
        .collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    assert_eq!(no(form(None, "a", &[], &many)), "At most 10 repositories");

    let dir = h.folder("soon", None);
    let id = h.save(form(None, "Shop", &[&dir], &[])).unwrap();
    assert!(no(form(None, "shop", &[], &[])).contains("a project named Shop"));
    // A folder that went doesn't keep the project from being changed.
    std::fs::remove_dir(&dir).unwrap();
    h.save(form(Some(&id), "Shop 2", &[&dir], &[])).unwrap();
    assert!(!h.one(&id).folders[0].exists);
}

#[test]
fn known_folders_are_projects_that_keep_their_id_when_they_are_changed() {
    let h = Home::new();
    let web = h.folder("code/web", Some("https://dana:x@github.com/acme/web.git"));
    add_project(&h.stores, Path::new(&web), 5).unwrap();
    let p = h.one(&web);
    assert_eq!((p.id.as_str(), p.name.as_str()), (web.as_str(), "web"));
    // It is offered as a folder and as a repository, as it always was, and no sign-in
    // of its address is shown.
    assert_eq!(p.repositories[0].address, web);
    let shown = p.folders[0].address.as_deref();
    assert_eq!(shown, Some("https://github.com/acme/web.git"));

    h.save(form(Some(&web), "Web", &[&web], &[&web])).unwrap();
    let all = entries(&h.root, &h.stores);
    let ids: Vec<_> = all.iter().map(|p| (&p.id, p.name.as_str())).collect();
    assert_eq!(ids, [(&web, "Web")], "one project, not two");
    assert_eq!(id_of(&h.root, &web), web);

    // A folder in another project's list is still that project of its own.
    h.save(form(None, "Both", &[&web], &[])).unwrap();
    assert_eq!(entries(&h.root, &h.stores).len(), 2);
    assert_eq!(id_of(&h.root, &web), web);
}

#[test]
fn a_launch_makes_it_the_last_used_and_forget_drops_it() {
    let h = Home::new();
    let a = h.save(form(None, "a", &[], &[])).unwrap();
    let b = h.save(form(None, "b", &[], &[])).unwrap();
    let far = crate::commands::projects_cmd::now_ms() + 1000;
    touch(&h.stores, &a, far).unwrap();
    let ids = |h: &Home| -> Vec<String> {
        let all = entries(&h.root, &h.stores);
        all.into_iter().map(|p| p.id).collect()
    };
    assert_eq!(ids(&h), [a.clone(), b.clone()]);
    assert!(forget(&h.stores, &a).unwrap());
    assert_eq!(ids(&h), [b]);
}

#[test]
fn a_list_that_can_t_be_read_is_not_written_over() {
    let h = Home::new();
    let file = file_of(&h.stores);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "broken").unwrap();
    assert!(h.save(form(None, "a", &[], &[])).is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "broken");
}

#[test]
fn a_repository_is_called_by_its_owner_and_name() {
    for (address, name) in [
        (SHOP, "acme/shop"),
        ("git@github.com:acme/shop.git", "acme/shop"),
        ("ssh://git@host:22/deep/er/shop", "er/shop"),
        ("https://host.dev/shop.git/", "shop"),
        ("/code/shop", "shop"),
    ] {
        assert_eq!(repository_name(address), name, "{address}");
    }
}

#[test]
fn a_project_keeps_its_image_until_it_is_taken_away() {
    let at = Home::new();
    let with = |id: Option<&str>, image: &str| ProjectForm {
        image: Some(image.into()),
        ..form(id, "Tools", &[], &[])
    };
    let id = at.save(with(None, " ghcr.io/acme/tools:1 ")).unwrap();
    assert_eq!(at.one(&id).image.as_deref(), Some("ghcr.io/acme/tools:1"));
    for wrong in ["a b", " ", &"x".repeat(600)] {
        assert!(at.save(with(Some(&id), wrong)).is_err());
    }
    at.save(form(Some(&id), "Tools", &[], &[])).unwrap();
    assert_eq!(at.one(&id).image, None);
}
