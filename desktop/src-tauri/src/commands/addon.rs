//! The app's add-on, if it has one ([`crate::addon_run`]).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use nanosb_host::supervisor::nanosb_home;
use tauri::ipc::Channel;
use tauri::path::BaseDirectory;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;
use ts_rs::TS;

use crate::addon::{self, Trust};
use crate::addon_form::{AddOnForm, AddOnRepositoryFacts, Picks, Values, Variables, Wanted};
use crate::addon_identities::{self, PlaceIdentity};
use crate::addon_images::{self, PlaceImage};
use crate::addon_library::{
    Here, PlaceAnswer, PlaceAsked, PlaceChange, PlaceEntry, PlaceEntrySheet, PlaceLibrary,
};
use crate::addon_look::{AddOnLook, AddOnSeen};
use crate::addon_place_project::{
    self, PlaceHome, PlaceProjectForm, PlaceProjectSheet, ProjectLeft, ProjectMoved,
};
use crate::addon_pr::{AddOnPrMade, AddOnPrWanted};
use crate::addon_project::{self, Repository};
use crate::addon_run::{
    AddOnAct, AddOnNotice, AddOnView, Cfg, Fault, Host, Runner, NOTICE_EVENT, SILENT, VIEW_EVENT,
};
use crate::addon_terminal::{
    is_session, AddOnTerminalEvent, AddOnTerminalOf, AddOnTerminalSize, Terminals,
};
use crate::commands::keys::Keys;
use crate::commands::projects_cmd::ProjectStores;
use crate::error::{ApiError, ApiErrorCode};
use crate::project_list::{self, ProjectEntry, ProjectFolder};
use crate::settings_store::SettingsStore;

/// What a create is doing: `[request, text]`.
const PROGRESS_EVENT: &str = "app://addon-progress";

struct App(AppHandle);

impl App {
    fn emit<T: serde::Serialize + Clone>(&self, event: &str, payload: T) {
        if let Err(e) = self.0.emit(event, payload) {
            self.log(&format!("{event}: {e}"));
        }
    }
}

impl Host for App {
    fn show(&self, view: Option<&AddOnView>) {
        self.0.state::<Terminals>().keep(view);
        self.emit(VIEW_EVENT, view);
    }

    fn notice(&self, notice: AddOnNotice) {
        self.emit(NOTICE_EVENT, notice);
    }

    fn open(&self, page: &url::Url) {
        // The error could name the page, so it is left out.
        if self
            .0
            .opener()
            .open_url(page.as_str(), None::<&str>)
            .is_err()
        {
            self.log("the browser could not be opened for the add-on");
        }
    }

    fn log(&self, line: &str) {
        eprintln!("nanosb-desktop: {line}");
    }
}

/// Look for an add-on and run it, beside the launch.
pub fn spawn(app: &AppHandle, home: &Path) -> std::io::Result<()> {
    let shipped = app.path().resolve("addon", BaseDirectory::Resource);
    let cfg = Cfg {
        dirs: shipped
            .into_iter()
            .chain([home.join("desktop").join("addon")])
            .collect(),
        trust: Trust::built_in(),
        system: addon::system(),
        home: home.to_owned(),
    };
    let cfg = Arc::new(cfg);
    app.manage(cfg.clone());
    let app = app.clone();
    std::thread::Builder::new()
        .name("addon".into())
        .spawn(move || app.state::<Runner>().run(&cfg, &App(app.clone())))
        .map(drop)
}

/// What the add-on shows now; null without one. A page asks this first, so
/// terminals that are still open are of one that is gone.
#[tauri::command]
pub fn addon_view(runner: State<'_, Runner>, terminals: State<'_, Terminals>) -> Option<AddOnView> {
    terminals.close_all();
    runner.view()
}

/// The person chose a menu line, the box or a dialog's button.
#[tauri::command]
pub fn addon_choose(runner: State<'_, Runner>, item: String) -> Result<(), ApiError> {
    if runner.choose(&item) {
        return Ok(());
    }
    Err(ApiError::internal(SILENT))
}

/// Start, stop, remove, pause, resume or extend a sandbox of one of the add-on's places.
#[tauri::command]
pub async fn addon_act(
    app: AppHandle,
    place: String,
    sandbox: String,
    act: AddOnAct,
) -> Result<(), ApiError> {
    super::sandboxes::blocking(move || {
        let runner = app.state::<Runner>();
        runner.act(&place, &sandbox, act).map_err(told)
    })
    .await
}

/// Delete a saved conversation of the agent in a sandbox of one of the add-on's places.
#[tauri::command]
pub async fn addon_forget(
    app: AppHandle,
    place: String,
    sandbox: String,
    session: String,
) -> Result<(), ApiError> {
    super::sandboxes::blocking(move || {
        if !is_session(&session) {
            return Err(told(Fault::Refused(
                "This conversation can't be deleted.".into(),
            )));
        }
        let runner = app.state::<Runner>();
        runner.forget(&place, &sandbox, &session).map_err(told)
    })
    .await
}

/// Look into a sandbox in one of the add-on's places.
#[tauri::command]
pub async fn addon_look(
    app: AppHandle,
    place: String,
    sandbox: String,
    look: AddOnLook,
) -> Result<AddOnSeen, ApiError> {
    super::sandboxes::blocking(move || {
        let runner = app.state::<Runner>();
        look.ask(&runner, &place, &sandbox).map_err(told)
    })
    .await
}

/// Push the new commits of a repository in a sandbox of a place, and open a pull request.
#[tauri::command]
pub async fn addon_pull_request(
    app: AppHandle,
    place: String,
    sandbox: String,
    wanted: AddOnPrWanted,
) -> Result<AddOnPrMade, ApiError> {
    super::sandboxes::blocking(move || {
        let runner = app.state::<Runner>();
        wanted.make(&runner, &place, &sandbox).map_err(told)
    })
    .await
}

/// Open the terminal of a sandbox in one of the add-on's places, or a shell (`what`).
#[tauri::command]
pub async fn addon_terminal_open(
    app: AppHandle,
    place: String,
    sandbox: String,
    what: AddOnTerminalOf,
    size: AddOnTerminalSize,
    on_event: Channel<AddOnTerminalEvent>,
) -> Result<u32, ApiError> {
    let page = app.state::<Terminals>().page();
    super::sandboxes::blocking(move || {
        let cfg = app.state::<Arc<Cfg>>();
        let show = move |event| {
            // The page is gone: it closes the terminal too.
            on_event.send(event).ok();
        };
        app.state::<Terminals>()
            .open(
                &app.state(),
                &cfg,
                page,
                (&place, &sandbox, &what),
                size,
                show,
            )
            .map_err(told)
    })
    .await
}

/// What was typed. (Not async: the keys keep their order.)
#[tauri::command]
pub fn addon_terminal_input(terminals: State<'_, Terminals>, id: u32, b64: String) -> bool {
    terminals.input(id, &b64)
}

#[tauri::command]
pub fn addon_terminal_resize(
    terminals: State<'_, Terminals>,
    id: u32,
    size: AddOnTerminalSize,
) -> bool {
    terminals.resize(id, size)
}

#[tauri::command]
pub fn addon_terminal_drawn(terminals: State<'_, Terminals>, id: u32, bytes: usize) {
    terminals.drawn(id, bytes);
}

#[tauri::command]
pub fn addon_terminal_close(terminals: State<'_, Terminals>, id: u32) {
    terminals.close(id);
}

/// A refusal is a Conflict; without an answer it is open what was done.
pub fn told(e: Fault) -> ApiError {
    match e {
        Fault::Refused(why) => ApiError::new(ApiErrorCode::Conflict, why),
        Fault::Unsure(why) => ApiError::new(ApiErrorCode::NoAnswer, why),
        Fault::Changed(why) => ApiError::new(ApiErrorCode::Changed, why),
        Fault::Over(why) => ApiError::new(ApiErrorCode::RequestOver, why),
        Fault::Silent => ApiError::new(ApiErrorCode::NoAnswer, SILENT),
    }
}

/// A repository of the new sandbox's form: the project's, or only for this sandbox.
#[derive(Debug, Clone, serde::Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnListed {
    pub address: String,
    pub ticked: bool,
    /// The branch to start from, once one is picked.
    pub branch: Option<String>,
}

/// A new sandbox in one of the add-on's places, as the page asks for it.
#[derive(Debug, Clone, serde::Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnWanted {
    pub place: String,
    pub agent: String,
    /// The id of its project on this computer, whose folders say what stays here.
    pub project: Option<String>,
    /// The place's own id of the project it belongs to; none: to no project.
    pub place_project: Option<String>,
    pub repositories: Vec<AddOnListed>,
    /// Its home volume, as `agent_check` named it.
    pub home_volume: Option<String>,
    /// Look again at what could not be read.
    pub again: bool,
    pub values: Values,
    pub picks: Picks,
    /// Volumes of the place, by what it calls them.
    pub extras: Vec<crate::extra_volumes::ExtraVolume>,
}

const NO_ADDRESS: &str =
    "The address of a Git repository can't be used there. One looks like https://github.com/acme/shop.";

/// The repositories of a form, as the add-on gets them.
#[derive(Debug, Default)]
struct Told {
    /// The page's name for each of `repositories`.
    names: Vec<String>,
    repositories: Vec<Repository>,
    /// Those that no other computer can reach: the add-on never hears of them.
    only_here: Vec<String>,
    /// What of the ticked ones stays here.
    stays: Vec<String>,
}

/// `folders`: the project's Git folders with their address. A repository that the page knows by
/// its folder goes out with the address of its `origin`.
fn told_of(all: &[AddOnListed], folders: &[(String, PathBuf)]) -> Result<Told, ApiError> {
    let several = all.iter().filter(|r| r.ticked).count() > 1;
    let mut out = Told::default();
    for r in all {
        let (address, folder) = if project_list::is_here(&r.address) {
            let at = crate::new_agent::expand_home(Path::new(&r.address));
            let Some(address) = addon_project::address_of(&at) else {
                out.only_here.push(r.address.clone());
                continue;
            };
            (address, Some(at))
        } else {
            let no = || ApiError::new(ApiErrorCode::InvalidInput, NO_ADDRESS);
            let address = addon_project::public(r.address.trim()).ok_or_else(no)?;
            let folder = folders.iter().find(|(of, _)| *of == address);
            (address, folder.map(|(_, at)| at.clone()))
        };
        // (Its commits matter only for one that goes along.)
        let read = folder.filter(|_| r.ticked);
        let (here, left) = read.map(|at| addon_project::read(&at)).unwrap_or_default();
        let name = project_list::repository_name(&address);
        out.stays.extend(left.into_iter().map(|what| match several {
            true => format!("{what} in {name}"),
            false => what,
        }));
        out.names.push(r.address.clone());
        out.repositories.push(Repository {
            address,
            ticked: r.ticked,
            start: r.branch.clone(),
            here,
        });
    }
    Ok(out)
}

/// The Git folders of the project `id`, each with its address.
fn folders(id: Option<&str>) -> Vec<(String, PathBuf)> {
    let stores = ProjectStores::default_paths();
    let project = id.and_then(|id| project_list::project(&nanosb_home(), &stores, id).ok());
    let folders = project.map(|p| p.folders).unwrap_or_default();
    let with = |f: ProjectFolder| Some((addon_project::public(&f.address?)?, f.path.into()));
    folders.into_iter().filter_map(with).collect()
}

impl AddOnWanted {
    /// The project is read only here: the person has picked the place.
    fn with<T>(
        self,
        ask: impl FnOnce(Wanted<'_>, &Told) -> Result<T, Fault>,
    ) -> Result<T, ApiError> {
        let told_of = told_of(&self.repositories, &folders(self.project.as_deref()))?;
        let wanted = Wanted {
            place: &self.place,
            agent: &self.agent,
            project: self.place_project.as_deref(),
            repositories: &told_of.repositories,
            home_volume: self.home_volume.as_deref(),
            again: self.again,
            values: &self.values,
            picks: &self.picks,
            extras: &self.extras,
        };
        ask(wanted, &told_of).map_err(told)
    }
}

/// The page's own address on each answer, `sent` being those that the add-on was given.
fn under_their_names(form: &mut AddOnForm, told: &Told) {
    let known = std::mem::take(&mut form.repositories);
    let pairs = told.repositories.iter().zip(&told.names);
    form.repositories = pairs
        .filter_map(|(sent, name)| {
            let found = known.iter().find(|r| r.address == sent.address)?;
            Some(AddOnRepositoryFacts {
                address: name.clone(),
                ..found.clone()
            })
        })
        .collect();
}

/// What a place asks for a new sandbox, with the values so far.
#[tauri::command]
pub async fn addon_form(app: AppHandle, wanted: AddOnWanted) -> Result<AddOnForm, ApiError> {
    super::sandboxes::blocking(move || {
        let runner = app.state::<Runner>();
        wanted.with(|w, told| {
            let mut form = w.form(&runner)?;
            under_their_names(&mut form, told);
            Ok(AddOnForm {
                stays: told.stays.clone(),
                only_here: told.only_here.clone(),
                ..form
            })
        })
    })
    .await
}

/// Make it, and get its id when the place says it; what it is doing comes as `app://addon-progress`.
#[tauri::command]
pub async fn addon_create(
    app: AppHandle,
    wanted: AddOnWanted,
    request: String,
    variables: Variables,
) -> Result<Option<String>, ApiError> {
    super::sandboxes::blocking(move || {
        let runner = app.state::<Runner>();
        let to = App(app.clone());
        let progress = |text: &str| to.emit(PROGRESS_EVENT, (&request, text));
        wanted.with(|w, told| match told.only_here.is_empty() {
            true => w.create(&runner, &request, &variables, &progress),
            false => Err(Fault::Refused(NO_ADDRESS.into())),
        })
    })
    .await
}

/// Make a project in a place. With `from` that project of this computer moves there: its new
/// sandboxes run in the place, and nothing of it here changes. The projects after it.
#[tauri::command]
pub async fn place_project_new(
    app: AppHandle,
    form: PlaceProjectForm,
) -> Result<super::project::SavedProject, ApiError> {
    super::sandboxes::blocking(move || {
        let (home, stores) = (nanosb_home(), ProjectStores::default_paths());
        if let Some(from) = &form.from {
            let project = project_list::project(&home, &stores, from)?;
            if project.moved.is_some() {
                let why = format!("{} isn't on this computer any more", project.name);
                return Err(ApiError::new(ApiErrorCode::Conflict, why));
            }
        }
        let made = form.make(&app.state::<Runner>()).map_err(told)?;
        let id = match &form.from {
            Some(from) => {
                let moved = ProjectMoved {
                    place: form.place.clone(),
                    project: made,
                };
                addon_place_project::set(&project_list::desktop_of(&stores), from, Some(moved))?;
                from.clone()
            }
            None => format!("{}/{made}", form.place),
        };
        let projects = project_list::entries(&home, &stores);
        Ok(super::project::SavedProject { id, projects })
    })
    .await
}

/// What can be chosen for a project of a place, or for a new one there.
#[tauri::command]
pub async fn place_project_form(
    app: AppHandle,
    place: String,
    project: Option<String>,
) -> Result<PlaceProjectSheet, ApiError> {
    super::sandboxes::blocking(move || {
        let runner = app.state::<Runner>();
        PlaceProjectSheet::of(&runner, &place, project.as_deref()).map_err(told)
    })
    .await
}

/// Change a project of a place, as the person last saw it.
#[tauri::command]
pub async fn place_project_change(
    app: AppHandle,
    form: PlaceProjectForm,
    revision: String,
) -> Result<(), ApiError> {
    super::sandboxes::blocking(move || {
        let runner = app.state::<Runner>();
        form.change(&runner, &revision).map_err(told)
    })
    .await
}

/// Delete a project of a place. Its sandboxes go on without one.
#[tauri::command]
pub async fn place_project_delete(
    app: AppHandle,
    place: String,
    project: String,
    revision: String,
) -> Result<(), ApiError> {
    super::sandboxes::blocking(move || {
        let runner = app.state::<Runner>();
        addon_place_project::delete(&runner, &place, &project, &revision).map_err(told)
    })
    .await
}

/// Use a project that moved to a place on this computer again. The place's own one stays there.
#[tauri::command]
pub async fn place_project_back(id: String) -> Result<Vec<ProjectEntry>, ApiError> {
    super::sandboxes::blocking(move || {
        let stores = ProjectStores::default_paths();
        addon_place_project::set(&project_list::desktop_of(&stores), &id, None)?;
        Ok(project_list::entries(&nanosb_home(), &stores))
    })
    .await
}

/// The home volume of the project `id`, and whether it can go along to `place`.
#[tauri::command]
pub async fn place_home(
    app: AppHandle,
    place: String,
    id: String,
) -> Result<Option<PlaceHome>, ApiError> {
    super::sandboxes::blocking(move || {
        let all = nanosb_host::volumes::VolumeRegistry::new().list();
        PlaceHome::of(&app.state::<Runner>(), &place, &id, &all).map_err(told)
    })
    .await
}

/// What of the project `id` a place can't have.
#[tauri::command]
pub async fn project_left(id: String) -> Result<ProjectLeft, ApiError> {
    super::sandboxes::blocking(move || {
        let stores = ProjectStores::default_paths();
        let project = project_list::project(&nanosb_home(), &stores, &id)?;
        Ok(addon_place_project::left(&project))
    })
    .await
}

/// The entries of one kind of a place's library.
#[tauri::command]
pub async fn place_library(app: AppHandle, of: PlaceLibrary) -> Result<Vec<PlaceEntry>, ApiError> {
    super::sandboxes::blocking(move || of.entries(&app.state::<Runner>()).map_err(told)).await
}

/// One of them, whole. Never the value of a secret.
#[tauri::command]
pub async fn place_library_entry(
    app: AppHandle,
    of: PlaceLibrary,
    id: String,
) -> Result<PlaceEntrySheet, ApiError> {
    super::sandboxes::blocking(move || of.entry(&app.state::<Runner>(), &id).map_err(told)).await
}

/// Prepare new and changed entries, or copies from this computer. Nothing is saved before the
/// person says yes on the place's own page, which opens.
#[tauri::command]
pub async fn place_library_save(
    app: AppHandle,
    of: PlaceLibrary,
    changes: Vec<PlaceChange>,
) -> Result<PlaceAsked, ApiError> {
    super::sandboxes::blocking(move || {
        let (settings, keys) = (app.state::<SettingsStore>(), app.state::<Keys>());
        let here = Here {
            settings: &settings,
            secrets: keys.secrets(),
            home: &nanosb_home(),
        };
        of.save(&app.state::<Runner>(), &here, changes)
    })
    .await
}

/// What became of them.
#[tauri::command]
pub async fn place_library_asked(
    app: AppHandle,
    of: PlaceLibrary,
    asked: String,
) -> Result<PlaceAnswer, ApiError> {
    super::sandboxes::blocking(move || of.asked(&app.state::<Runner>(), &asked).map_err(told)).await
}

/// Open their page once more.
#[tauri::command]
pub async fn place_library_again(
    app: AppHandle,
    of: PlaceLibrary,
    asked: String,
) -> Result<(), ApiError> {
    super::sandboxes::blocking(move || of.again(&app.state::<Runner>(), &asked).map_err(told)).await
}

/// Take them back.
#[tauri::command]
pub async fn place_library_cancel(
    app: AppHandle,
    of: PlaceLibrary,
    asked: String,
) -> Result<(), ApiError> {
    super::sandboxes::blocking(move || of.cancel(&app.state::<Runner>(), &asked).map_err(told))
        .await
}

/// Delete an entry of a place, as the person last saw it.
#[tauri::command]
pub async fn place_library_delete(
    app: AppHandle,
    of: PlaceLibrary,
    id: String,
    revision: String,
) -> Result<(), ApiError> {
    super::sandboxes::blocking(move || {
        let runner = app.state::<Runner>();
        of.delete(&runner, &id, &revision).map_err(told)
    })
    .await
}

/// Open the place's page where the person signs in to an MCP server.
#[tauri::command]
pub async fn place_library_sign_in(
    app: AppHandle,
    of: PlaceLibrary,
    id: String,
) -> Result<(), ApiError> {
    super::sandboxes::blocking(move || of.sign_in(&app.state::<Runner>(), &id).map_err(told)).await
}

/// End the sign-in to an MCP server.
#[tauri::command]
pub async fn place_library_sign_out(
    app: AppHandle,
    of: PlaceLibrary,
    id: String,
) -> Result<(), ApiError> {
    super::sandboxes::blocking(move || of.sign_out(&app.state::<Runner>(), &id).map_err(told)).await
}

/// Whether a sandbox in `place` can start from `image`.
#[tauri::command]
pub async fn place_image_check(
    app: AppHandle,
    place: String,
    image: String,
) -> Result<PlaceImage, ApiError> {
    super::sandboxes::blocking(move || {
        addon_images::check(&app.state::<Runner>(), &place, &image).map_err(told)
    })
    .await
}

#[tauri::command]
pub async fn place_identities(
    app: AppHandle,
    place: String,
) -> Result<Vec<PlaceIdentity>, ApiError> {
    super::sandboxes::blocking(move || {
        addon_identities::list(&app.state::<Runner>(), &place).map_err(told)
    })
    .await
}

#[tauri::command]
pub async fn place_identity_off(app: AppHandle, place: String, id: String) -> Result<(), ApiError> {
    super::sandboxes::blocking(move || {
        addon_identities::turn_off(&app.state::<Runner>(), &place, &id).map_err(told)
    })
    .await
}

#[tauri::command]
pub async fn place_identity_page(app: AppHandle, place: String) -> Result<(), ApiError> {
    super::sandboxes::blocking(move || {
        addon_identities::open_page(&app.state::<Runner>(), &place).map_err(told)
    })
    .await
}

/// Whether this is a trial build, which takes add-ons signed with a test key.
#[tauri::command]
pub fn addon_trial() -> bool {
    Trust::built_in().test_key.is_some()
}

/// The window got or lost the focus.
#[tauri::command]
pub fn addon_focus(runner: State<'_, Runner>, on: bool) {
    runner.focus(on);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_goes_out_with_clean_addresses_and_comes_back_as_the_page_has_it() {
        let row = |address: &str, ticked| AddOnListed {
            address: address.into(),
            ticked,
            branch: None,
        };
        let ssh = "git@github.com:acme/web.git";
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let mut git = std::process::Command::new("git");
            assert!(git
                .args(args)
                .current_dir(dir.path())
                .status()
                .unwrap()
                .success());
        };
        git(&["init", "-q", "-b", "main"]);
        let path = dir.path().to_str().unwrap();
        let folders = [("https://github.com/acme/web".into(), dir.path().into())];
        let told = told_of(&[row(ssh, false), row(path, false)], &folders).unwrap();
        // Without an address it is only on this computer, and never told.
        assert_eq!(
            (&told.names[..], &told.only_here[..]),
            (&[ssh.to_string()][..], &[path.to_string()][..])
        );
        let sent = &told.repositories;
        assert_eq!(sent[0].address, "https://github.com/acme/web");
        assert_eq!(
            sent[0].here.branch, None,
            "one that isn't ticked is not read"
        );

        let mut form = AddOnForm {
            repositories: vec![AddOnRepositoryFacts {
                address: sent[0].address.clone(),
                access: None,
                branches: Vec::new(),
                base: None,
                problem: None,
                give: None,
            }],
            ..AddOnForm::default()
        };
        under_their_names(&mut form, &told);
        assert_eq!(form.repositories[0].address, ssh);

        // With one, it goes out by that, and says what it has here.
        git(&["remote", "add", "origin", "git@github.com:acme/web.git"]);
        let told = told_of(&[row(path, true)], &[]).unwrap();
        assert_eq!((told.names[0].as_str(), told.only_here.len()), (path, 0));
        assert_eq!(told.repositories[0].address, "https://github.com/acme/web");
        assert_eq!(told.repositories[0].here.branch.as_deref(), Some("main"));
        // One that is no address is never left out in silence.
        for bad in ["shop", ""] {
            let why = told_of(&[row(bad, true)], &[]).unwrap_err();
            assert_eq!(why.code, ApiErrorCode::InvalidInput, "{bad}");
        }
    }
}
