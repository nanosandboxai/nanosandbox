//! Projects in the add-on's places ([`crate::addon_run`]): a new one, and a project of this
//! computer whose new sandboxes run in a place from then on.
//!
//! Which project moved where is in `$NANOSB_HOME/desktop/project-places.json`, apart from the
//! project list: an app from before moves drops what it doesn't know when it writes that one.

use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ts_rs::TS;

use crate::addon;
use crate::addon_form::{self, AddOnField, AddOnGets, Picks, Values, MAX_FIELDS, SILENCE};
use crate::addon_project::{address_of, public, read};
use crate::addon_run::{
    long, once, short, AddOnProjectRepository, AddOnView, Fault, Runner, ANSWER,
};
use crate::error::ApiError;
use crate::project_list::{check_name, is_here, repository_name, ProjectEntry};
use nanosb_protocol::VolumeInfo;

/// How long a new project may take to be in the add-on's list.
const LISTED: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });
const FILE: &str = "project-places.json";
const MAX_AGENTS: usize = 100;

/// Where a project of this computer has its new sandboxes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ProjectMoved {
    pub place: String,
    /// Its id there.
    pub project: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Link {
    /// The project's id on this computer.
    id: String,
    #[serde(flatten)]
    moved: ProjectMoved,
}

/// The moves that are written down.
pub struct Moves(Vec<Link>);

static WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn read_file(desktop: &Path) -> Result<Vec<Link>, String> {
    match std::fs::read(desktop.join(FILE)) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.to_string()),
    }
}

impl Moves {
    pub fn of(desktop: &Path) -> Self {
        Self(read_file(desktop).unwrap_or_else(|e| {
            eprintln!("nanosb-desktop: cannot read {FILE}: {e}");
            Vec::new()
        }))
    }

    pub fn get(&self, id: &str) -> Option<ProjectMoved> {
        let link = self.0.iter().find(|l| l.id == id)?;
        Some(link.moved.clone())
    }
}

/// Write down where the project `id` is; `None`: on this computer again.
pub fn set(desktop: &Path, id: &str, moved: Option<ProjectMoved>) -> Result<(), ApiError> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let failed = |e: String| ApiError::internal(format!("cannot update {FILE}: {e}"));
    let before = read_file(desktop).map_err(failed)?;
    let mut all = before.clone();
    all.retain(|l| l.id != id);
    all.extend(moved.map(|moved| Link {
        id: id.into(),
        moved,
    }));
    if all == before {
        return Ok(());
    }
    let file = desktop.join(FILE);
    crate::persist::refuse_linked_desktop(&file).map_err(|e| failed(e.to_string()))?;
    let bytes = serde_json::to_vec_pretty(&all).map_err(|e| failed(e.to_string()))?;
    crate::sandbox_skills::write_atomic_mode(&file, &bytes, 0o600)
        .map_err(|e| failed(e.to_string()))
}

/// A repository of a new project in a place.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PlaceProjectRepository {
    pub address: String,
    /// The branch that work is based on; `None`: the repository's own.
    pub branch: Option<String>,
}

/// A project in a place: a new one, or one that is changed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PlaceProjectForm {
    pub place: String,
    /// Its id there, the same one at each try: no second one is made for it.
    pub id: String,
    pub name: String,
    pub repositories: Vec<PlaceProjectRepository>,
    /// The agent for it; `""`: chosen at each launch, `None`: not said.
    #[serde(default)]
    pub agent: Option<String>,
    /// With the agent `custom`: the image, which the person confirms on the place's own page.
    #[serde(default)]
    pub image: Option<String>,
    /// The values of the place's own fields.
    #[serde(default)]
    pub values: Values,
    /// What was ticked or unticked of what its sandboxes get.
    #[serde(default)]
    pub picks: Picks,
    /// The project of this computer that moves there.
    pub from: Option<String>,
    /// The home volume of that one goes along.
    #[serde(default)]
    pub home_volume: Option<String>,
}

impl PlaceProjectForm {
    /// Make it, and get its id there.
    pub fn make(&self, runner: &Runner) -> Result<String, Fault> {
        // (A place that saves a home says now and then that it goes on.)
        let made = self.send(runner, "project_new", None)?;
        let id = made["id"].as_str().filter(|id| addon::is_id(id));
        // (Made, but it can't be found again: the list shows it.)
        let id = id.map(String::from).ok_or(Fault::Silent)?;
        // It is one of the place's projects once the add-on lists it, which it does right after.
        until(runner, |v| v.project(&at(&self.place, &id)).is_some());
        Ok(id)
    }

    /// Change it, when it still has the `revision` that the person saw.
    pub fn change(&self, runner: &Runner, revision: &str) -> Result<(), Fault> {
        self.send(runner, "project_change", Some(revision))?;
        let its = |v: &AddOnView| v.project(&at(&self.place, &self.id))?.revision.clone();
        until(runner, |v| its(v).as_deref() != Some(revision));
        Ok(())
    }

    fn send(&self, runner: &Runner, what: &str, revision: Option<&str>) -> Result<Value, Fault> {
        let refuse = |e: ApiError| Fault::Refused(e.message);
        let name = check_name(&self.name).map_err(refuse)?;
        let mut repositories = Vec::new();
        for r in &self.repositories {
            let Some(address) = public(r.address.trim()).filter(|_| !is_here(&r.address)) else {
                let which = repository_name(&r.address);
                return Err(Fault::Refused(format!(
                    "{which} is only on this computer, so it can't be used there."
                )));
            };
            repositories.push(json!({ "address": address, "branch": r.branch }));
        }
        let image = self.image.as_deref().map(crate::addon_images::image_name);
        let image = image
            .transpose()
            .map_err(|why| Fault::Refused(format!("Image: {why}")))?;
        let line = json!({
            "do": what, "place": self.place, "project": self.id, "revision": revision, "name": name,
            "repositories": repositories, "agent": self.agent, "image": image, "values": self.values,
            "picks": self.picks, "home_volume": self.home_volume,
        });
        let offered = |v: &AddOnView| {
            v.takes_projects(&self.place) && (image.is_none() || v.takes_images(&self.place))
        };
        match image {
            // (It says now and then that it waits for the person's yes on its page.)
            Some(_) => runner.ask_page(offered, line, SILENCE, &|_| {}),
            None => {
                let limit = self.home_volume.as_ref().map_or(ANSWER, |_| SILENCE);
                runner.ask(offered, line, limit, &|_| {})
            }
        }
    }
}

/// The app's id of a project in a place.
fn at(place: &str, project: &str) -> String {
    format!("{place}/{project}")
}

/// Wait until the add-on's list shows what it did, but not for long.
fn until(runner: &Runner, shown: impl Fn(&AddOnView) -> bool) {
    let end = Instant::now() + LISTED;
    while !runner.view().is_some_and(|v| shown(&v)) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Delete `project` of `place`, when it still has the `revision` that the person saw.
pub fn delete(runner: &Runner, place: &str, project: &str, revision: &str) -> Result<(), Fault> {
    let line =
        json!({ "do": "project_delete", "place": place, "project": project, "revision": revision });
    runner.ask(|v| v.takes_projects(place), line, ANSWER, &|_| {})?;
    until(runner, |v| v.project(&at(place, project)).is_none());
    Ok(())
}

/// A project of a place as it is now, or a new one, and what can be chosen for it.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PlaceProjectSheet {
    pub name: String,
    pub repositories: Vec<AddOnProjectRepository>,
    /// See [`AddOnProject::revision`]; `None` for a new one.
    pub revision: Option<String>,
    /// The agents that can be chosen.
    pub agents: Vec<String>,
    /// Its agent, or `custom` with `image`.
    pub agent: Option<String>,
    pub image: Option<String>,
    pub fields: Vec<AddOnField>,
    /// What its new sandboxes get. Empty: the place says nothing of it.
    pub gets: Vec<AddOnGets>,
}

impl PlaceProjectSheet {
    pub fn of(runner: &Runner, place: &str, project: Option<&str>) -> Result<Self, Fault> {
        let line = json!({ "do": "project_form", "place": place, "project": project });
        let raw = runner.ask(|v| v.takes_projects(place), line, ANSWER, &|_| {})?;
        // (The rules of the list, which has them too.)
        let its = project.map(|id| {
            let mut its = raw.clone();
            its["id"] = id.into();
            crate::addon_run::project(its).ok_or(Fault::Silent)
        });
        let its = its.transpose()?;
        let list = |of: &str| raw[of].as_array().cloned().unwrap_or_default();
        let agents = list("agents").into_iter();
        let agents = agents.filter_map(|a| a.as_str().filter(|a| addon::is_id(a)).map(short));
        let fields = list("fields").into_iter().filter_map(addon_form::field);
        Ok(Self {
            name: its.as_ref().map(|p| p.name.clone()).unwrap_or_default(),
            revision: its.as_ref().and_then(|p| p.revision.clone()),
            agent: its.as_ref().and_then(|p| p.agent.clone()),
            repositories: its.map(|p| p.repositories).unwrap_or_default(),
            agents: agents.take(MAX_AGENTS).collect(),
            image: raw["image"].as_str().map(long),
            gets: list("gets")
                .into_iter()
                .filter_map(addon_form::gets)
                .collect(),
            fields: once(fields, |f| &f.id).take(MAX_FIELDS).collect(),
        })
    }
}

/// The home volume of a project of this computer, as a move sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PlaceHome {
    pub volume: String,
    /// It can go along.
    pub can: bool,
    /// What the place says of that.
    pub about: String,
}

impl PlaceHome {
    /// `None`: the project `id` has none.
    pub fn of(
        runner: &Runner,
        place: &str,
        id: &str,
        all: &[VolumeInfo],
    ) -> Result<Option<Self>, Fault> {
        let folder = Path::new(id).canonicalize().ok();
        let folder = folder.as_ref().and_then(|f| f.to_str()).unwrap_or(id);
        let home = all.iter().find(|v| v.home_of.as_deref() == Some(folder));
        let Some(volume) = home.map(|v| v.name.clone()) else {
            return Ok(None);
        };
        let line = json!({ "do": "project_home", "place": place, "home_volume": volume });
        let said = runner.ask(|v| v.takes_projects(place), line, ANSWER, &|_| {})?;
        Ok(Some(Self {
            volume,
            can: said["can"] == true,
            about: said["about"].as_str().map(long).unwrap_or_default(),
        }))
    }
}

/// A folder of a project, as a move sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct LeftFolder {
    pub path: String,
    /// Where its Git repository can be read by others; `None`: it is only here.
    pub address: Option<String>,
    /// What of its repository is only here, such as commits that aren't pushed.
    pub stays: Vec<String>,
}

/// What of a project a place can't have.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ProjectLeft {
    pub folders: Vec<LeftFolder>,
    /// Its repositories that others can read.
    pub repositories: Vec<String>,
    /// Those that are only on this computer.
    pub only_here: Vec<String>,
}

pub fn left(project: &ProjectEntry) -> ProjectLeft {
    let folders = project.folders.iter().map(|f| {
        let git = f.exists && f.git;
        let address = git.then(|| address_of(Path::new(&f.path))).flatten();
        let stays = address.as_ref().map(|_| read(Path::new(&f.path)).1);
        LeftFolder {
            path: f.path.clone(),
            address,
            stays: stays.unwrap_or_default(),
        }
    });
    let mut left = ProjectLeft {
        folders: folders.collect(),
        repositories: Vec::new(),
        only_here: Vec::new(),
    };
    for r in &project.repositories {
        let at = match is_here(&r.address) {
            true => address_of(Path::new(&r.address)),
            false => public(&r.address),
        };
        match at {
            Some(at) if !left.repositories.contains(&at) => left.repositories.push(at),
            Some(_) => {}
            None => left.only_here.push(r.address.clone()),
        }
    }
    left
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_list::{look, ProjectRepository};

    #[test]
    fn a_move_is_written_down_and_taken_back() {
        let dir = tempfile::tempdir().unwrap();
        let desktop = dir.path().join("desktop");
        std::fs::create_dir(&desktop).unwrap();
        let moved = |project: &str| ProjectMoved {
            place: "lab".into(),
            project: project.into(),
        };
        assert_eq!(Moves::of(&desktop).get("a"), None);
        set(&desktop, "a", Some(moved("1"))).unwrap();
        set(&desktop, "b", Some(moved("2"))).unwrap();
        set(&desktop, "a", Some(moved("3"))).unwrap();
        let all = Moves::of(&desktop);
        assert_eq!(
            (all.get("a"), all.get("b")),
            (Some(moved("3")), Some(moved("2")))
        );
        set(&desktop, "a", None).unwrap();
        assert_eq!(Moves::of(&desktop).get("a"), None);
        assert_eq!(Moves::of(&desktop).get("b"), Some(moved("2")));
        // One that can't be read is never written over.
        std::fs::write(desktop.join(FILE), "{").unwrap();
        assert!(set(&desktop, "a", Some(moved("1"))).is_err());
        assert_eq!(std::fs::read(desktop.join(FILE)).unwrap(), b"{");
    }

    #[test]
    fn a_move_says_what_stays_here() {
        let dir = tempfile::tempdir().unwrap();
        let git = |at: &Path, args: &[&str]| {
            let who = ["-c", "user.name=t", "-c", "user.email=t@example.test"];
            let mut git = std::process::Command::new("git");
            let out = git.args(who).args(args).current_dir(at).output().unwrap();
            assert!(out.status.success(), "{out:?}");
        };
        let at = |name: &str| {
            let at = dir.path().join(name);
            std::fs::create_dir(&at).unwrap();
            at
        };
        let (shop, alone, notes) = (at("shop"), at("alone"), at("notes"));
        for repo in [&shop, &alone] {
            git(repo, &["init", "-q", "-b", "main"]);
            git(repo, &["commit", "-q", "--allow-empty", "-m", "one"]);
        }
        let origin = "git@github.com:acme/shop.git";
        git(&shop, &["remote", "add", "origin", origin]);
        let text = |p: &Path| p.to_string_lossy().into_owned();
        let repository = |address: String| ProjectRepository {
            name: String::new(),
            copy: None,
            address,
        };
        let project = ProjectEntry {
            id: "p".into(),
            name: "Shop".into(),
            folders: [&shop, &alone, &notes, &dir.path().join("gone")]
                .map(|p| look(&text(p), false))
                .into(),
            image: None,
            repositories: [
                origin.to_string(),
                text(&shop),
                text(&alone),
                "https://dana:s3cret@git.example.test/a/b".into(),
            ]
            .map(repository)
            .into(),
            last_used_ms: 0,
            moved: None,
        };
        let left = left(&project);
        let shop_at = "https://github.com/acme/shop";
        assert_eq!(left.folders[0].address.as_deref(), Some(shop_at));
        assert_eq!(left.folders[0].stays, ["1 commit that isn't pushed"]);
        for folder in &left.folders[1..] {
            assert_eq!((&folder.address, folder.stays.len()), (&None, 0));
        }
        assert_eq!(left.repositories[0], shop_at);
        assert_eq!(
            left.repositories.last().unwrap(),
            "https://git.example.test/a/b"
        );
        assert_eq!(left.only_here, [text(&alone)]);
    }
}
