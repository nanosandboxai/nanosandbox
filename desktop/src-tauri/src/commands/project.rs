//! The title bar's project switcher: the selected project filters the
//! Workspace grid and pre-fills New agent. The selection is saved in
//! `workspace.json` (an optional `project` field).

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use nanosb_host::gitcmd::{At, UserRepo};
use nanosb_host::supervisor::nanosb_home;
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_opener::OpenerExt;
use ts_rs::TS;

use super::projects_cmd::{add_project, forget, now_ms, ProjectStores};
use super::sandboxes::blocking;
use super::workspace::Workspace;
use crate::addon_form::{AddOnGets, Picks};
use crate::addon_run::Runner;
use crate::error::{ApiError, ApiErrorCode};
use crate::git_project::{self, CopiedProject, CopyProgress};
use crate::new_agent::expand_home;
use crate::persist::Persister;
use crate::project_list::{self, ProjectEntry, ProjectFolder, ProjectForm};
use crate::pull_request::Tools;
use crate::repo_list::{self, RepoChoice};
use crate::repo_look::{self, RepositoryLook};
use crate::settings_store::SettingsStore;

/// The switcher's project: `◇ <name> · <branch>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ProjectPill {
    /// The project's id: the path of one from before.
    pub path: String,
    pub name: String,
    /// The current branch of its one folder, when that is a Git repository.
    pub branch: Option<String>,
}

/// `git rev-parse --abbrev-ref HEAD` in `project` (hardened git), or `None`
/// when `project` itself is not a git repo (a parent repo does not count:
/// discovery stops at `project`, like the project clone's detection).
pub fn current_branch_of_project(project: &Path) -> Option<String> {
    let ceiling = project.parent().unwrap_or(project);
    let repo = UserRepo::of(project, None).ok()?;
    let out = At::Own(&repo)
        .git()
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .env("GIT_CEILING_DIRECTORIES", ceiling)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let branch = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!branch.is_empty()).then_some(branch)
}

/// The last path segment (`/code/app/` → `app`; on Windows `\` separates
/// too: `C:\code\app` → `app`).
pub fn project_name(path: &str) -> String {
    let seps: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
    path.trim_end_matches(seps)
        .rsplit(seps)
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
        .to_string()
}

fn pill_of(p: ProjectEntry) -> ProjectPill {
    ProjectPill {
        branch: match &p.folders[..] {
            [one] => one.branch.clone(),
            _ => None,
        },
        path: p.id,
        name: p.name,
    }
}

/// How many projects are asked for their branches at most.
pub const MAX_PILLS: usize = 20;

/// The pills of the projects `ids`, at most [`MAX_PILLS`]; one that is in no list is
/// named like its folder.
pub fn pills(home: &Path, stores: &ProjectStores, ids: &[String]) -> Vec<ProjectPill> {
    let mut all = project_list::entries(home, stores);
    let mut of = |id: &String| match all.iter().position(|p| p.id == *id) {
        Some(at) => pill_of(all.swap_remove(at)),
        None => ProjectPill {
            path: id.clone(),
            name: project_name(id),
            branch: None,
        },
    };
    ids.iter().take(MAX_PILLS).map(&mut of).collect()
}

/// `None` for one that isn't known (any more). `app`: its add-on knows those of its places.
fn pill(app: &AppHandle, id: &str) -> Option<ProjectPill> {
    if let Some(p) = app
        .state::<Runner>()
        .view()
        .as_ref()
        .and_then(|v| v.project(id))
    {
        return Some(ProjectPill {
            path: id.into(),
            name: p.name.clone(),
            branch: None,
        });
    }
    let stores = ProjectStores::default_paths();
    let project = project_list::project(&nanosb_home(), &stores, id);
    project.ok().map(pill_of)
}

/// A selectable project: an absolute path to an existing directory.
pub fn check_project(path: &str) -> Result<(), ApiError> {
    let p = Path::new(path);
    if !p.is_absolute() {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            format!("a project must be an absolute path: {path}"),
        ));
    }
    if !p.is_dir() {
        return Err(ApiError::new(
            ApiErrorCode::NotFound,
            format!("no such directory: {path}"),
        ));
    }
    Ok(())
}

/// The selected project (restored from `workspace.json`), or `None` for
/// "All projects".
#[tauri::command]
pub async fn project_current(app: AppHandle) -> Result<Option<ProjectPill>, ApiError> {
    blocking(move || {
        Ok(app
            .state::<Workspace>()
            .selected_project()
            .and_then(|p| pill(&app, &p)))
    })
    .await
}

/// The project menu's rows: name and current branch of each recent project.
#[tauri::command]
pub async fn project_pills(paths: Vec<String>) -> Result<Vec<ProjectPill>, ApiError> {
    blocking(move || {
        Ok(pills(
            &nanosb_home(),
            &ProjectStores::default_paths(),
            &paths,
        ))
    })
    .await
}

/// Select the project `path` (its id, or "All projects" with `None`) and save it.
#[tauri::command]
pub async fn project_select(
    app: AppHandle,
    path: Option<String>,
) -> Result<Option<ProjectPill>, ApiError> {
    blocking(move || {
        if let Some(id) = &path {
            if pill(&app, id).is_none() {
                project_list::project(&nanosb_home(), &ProjectStores::default_paths(), id)?;
            }
        }
        app.state::<Workspace>().select_project(path.clone());
        if let Some(persister) = app.try_state::<Persister>() {
            persister.touch();
        }
        Ok(path.as_deref().and_then(|id| pill(&app, id)))
    })
    .await
}

/// The known projects, as the Projects page shows them.
pub fn entries(stores: &ProjectStores) -> Vec<ProjectEntry> {
    project_list::entries(&nanosb_home(), stores)
}

/// The known projects (the CLI's and the app's), most recent first.
#[tauri::command]
pub async fn projects_list() -> Result<Vec<ProjectEntry>, ApiError> {
    blocking(|| Ok(entries(&ProjectStores::default_paths()))).await
}

/// Make the folder `path` a project of its own.
#[tauri::command]
pub async fn project_add(path: String) -> Result<Vec<ProjectEntry>, ApiError> {
    blocking(move || {
        check_project(&path)?;
        let stores = ProjectStores::default_paths();
        add_project(&stores, Path::new(&path), now_ms())?;
        Ok(entries(&stores))
    })
    .await
}

/// The projects after a change of one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SavedProject {
    pub id: String,
    pub projects: Vec<ProjectEntry>,
}

/// What the new sandboxes of `project` can get, and what they get now; `None`: a new project.
#[tauri::command]
pub async fn project_gets(
    app: AppHandle,
    project: Option<String>,
) -> Result<Vec<AddOnGets>, ApiError> {
    blocking(move || {
        let settings = app.state::<SettingsStore>().get();
        Ok(crate::project_gets::sheet(&settings, project.as_deref()))
    })
    .await
}

/// Give entries to `project`, or take them away.
#[tauri::command]
pub async fn project_give(app: AppHandle, project: String, picks: Picks) -> Result<(), ApiError> {
    blocking(move || {
        let desktop = project_list::desktop_of(&ProjectStores::default_paths());
        let settings = app.state::<SettingsStore>();
        crate::project_gets::give(&settings, &desktop, &project, &picks)
    })
    .await
}

/// Make a project, or change one ([`project_list::save`]).
#[tauri::command]
pub async fn project_save(form: ProjectForm) -> Result<SavedProject, ApiError> {
    blocking(move || {
        let stores = ProjectStores::default_paths();
        let id = project_list::save(&nanosb_home(), &stores, &form)?;
        let projects = entries(&stores);
        Ok(SavedProject { id, projects })
    })
    .await
}

/// The folder `folder`, for the forms; refused when a sandbox can't have it.
#[tauri::command]
pub async fn project_folder_look(folder: String) -> Result<ProjectFolder, ApiError> {
    blocking(move || {
        let path = project_list::real(&folder);
        crate::validation::field_error("Folder", crate::validation::project_dir(Path::new(&path)))?;
        Ok(project_list::look(&path, true))
    })
    .await
}

/// The copies that are being made, by the number the page gave them.
#[derive(Default)]
pub struct Copies(Mutex<HashMap<u32, Arc<AtomicBool>>>);

impl Copies {
    fn lock(&self) -> MutexGuard<'_, HashMap<u32, Arc<AtomicBool>>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// Copy the repository at `address` to this computer, for the sandboxes that get a
/// clone of it. The one that is there already is used again. `None` when
/// `project_copy_cancel` stopped it.
#[tauri::command]
pub async fn project_copy(
    app: AppHandle,
    id: u32,
    address: String,
    on_progress: Channel<CopyProgress>,
) -> Result<Option<CopiedProject>, ApiError> {
    let stop = Arc::new(AtomicBool::new(false));
    app.state::<Copies>().lock().insert(id, stop.clone());
    let copied = blocking(move || {
        let told = move |p| {
            // (A closed page: the copy goes on.)
            let _ = on_progress.send(p);
        };
        git_project::copy(&nanosb_home(), &address, &Tools::find(), &stop, told)
    })
    .await;
    app.state::<Copies>().lock().remove(&id);
    copied
}

/// Stop the copy `id`; nothing of it stays.
#[tauri::command]
pub fn project_copy_cancel(copies: State<'_, Copies>, id: u32) {
    if let Some(stop) = copies.lock().get(&id) {
        stop.store(true, Ordering::SeqCst);
    }
}

/// The user's repositories on GitHub to pick from ([`repo_list::list`]);
/// `None` without a `gh` that is signed in.
#[tauri::command]
pub async fn project_repositories() -> Result<Option<Vec<RepoChoice>>, ApiError> {
    blocking(|| match crate::pull_request::find_gh() {
        Some(gh) => repo_list::list(&gh),
        None => Ok(None),
    })
    .await
}

/// Whether the repository at `address` (or in that folder of this computer) can be used,
/// who can read it, and its branches ([`repo_look`]).
#[tauri::command]
pub async fn project_repository_look(address: String) -> Result<RepositoryLook, ApiError> {
    blocking(move || {
        let folder = expand_home(Path::new(address.trim()));
        match folder.is_absolute() {
            true => Ok(repo_look::look_here(&folder)),
            false => repo_look::look(&nanosb_home(), &address, &Tools::find()),
        }
    })
    .await
}

/// Take the project `path` off the list (its folders, the app's copies and its sandboxes
/// stay as they are), and stop showing only it when it is the selected one.
#[tauri::command]
pub async fn project_forget(app: AppHandle, path: String) -> Result<Vec<ProjectEntry>, ApiError> {
    blocking(move || {
        let stores = ProjectStores::default_paths();
        let ws = app.state::<Workspace>();
        // Those of the app's own project go on without one. A folder that is a project by its
        // path would be there again: its sandboxes name it.
        let of = |p: &crate::store::Pane| p.project_id.as_deref() == Some(&path);
        if project_list::is_here(&path) && ws.panes().iter().any(of) {
            return Err(ApiError::new(
                ApiErrorCode::Conflict,
                "Its sandboxes work in this folder. Remove them first",
            ));
        }
        for p in project_list::known(&stores, &path) {
            forget(&stores, &p)?;
        }
        project_list::forget(&stores, &path)?;
        crate::project_gets::forget(&app.state::<SettingsStore>(), &path)?;
        crate::addon_place_project::set(&project_list::desktop_of(&stores), &path, None)?;
        if ws.selected_project().is_some_and(|p| p == path) {
            ws.select_project(None);
            if let Some(persister) = app.try_state::<Persister>() {
                persister.touch();
            }
        }
        Ok(entries(&stores))
    })
    .await
}

/// Show a project's folder in Finder / the file manager.
#[tauri::command]
pub async fn project_reveal(app: AppHandle, path: String) -> Result<(), ApiError> {
    blocking(move || {
        check_project(&path)?;
        app.opener()
            .reveal_item_in_dir(&path)
            .map_err(|e| ApiError::internal(format!("cannot show {path}: {e}")))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }

    #[test]
    fn current_branch_of_project() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("app");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a"), "1").unwrap();
        git(&repo, &["add", "a"]);
        git(&repo, &["commit", "-q", "-m", "i"]);
        assert_eq!(
            super::current_branch_of_project(&repo).as_deref(),
            Some("main")
        );
        git(&repo, &["checkout", "-q", "-b", "feature/x"]);
        assert_eq!(
            super::current_branch_of_project(&repo).as_deref(),
            Some("feature/x")
        );
        // A plain folder, even inside a repo, has no branch of its own.
        let plain = repo.join("docs");
        std::fs::create_dir(&plain).unwrap();
        assert_eq!(super::current_branch_of_project(&plain), None);
        let other = dir.path().join("plain");
        std::fs::create_dir(&other).unwrap();
        assert_eq!(super::current_branch_of_project(&other), None);
        assert_eq!(
            super::current_branch_of_project(&dir.path().join("gone")),
            None
        );
    }

    #[test]
    fn the_selection_is_saved_and_older_files_still_load() {
        use crate::persist::{load, write_atomic, WORKSPACE_FILE};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(WORKSPACE_FILE);
        // A Task 8 file (no `project` field) is still version 1 and loads.
        std::fs::write(
            &file,
            r#"{"version":1,"panes":[],"focused":null,"zoomed":null,"hidden":[]}"#,
        )
        .unwrap();
        let loaded = load(&file);
        assert_eq!(loaded.warning, None);
        let ws = Workspace::from_persisted(loaded.workspace);
        assert_eq!(ws.selected_project(), None);

        ws.select_project(Some("/code/app".into()));
        write_atomic(&file, &ws.persisted()).unwrap();
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(raw["version"], 1);
        assert_eq!(raw["project"], "/code/app");
        let again = Workspace::from_persisted(load(&file).workspace);
        assert_eq!(again.selected_project().as_deref(), Some("/code/app"));

        // "All projects" leaves the field out (the Task 8 shape).
        again.select_project(None);
        write_atomic(&file, &again.persisted()).unwrap();
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert!(raw.get("project").is_none(), "{raw}");
    }

    #[test]
    fn pills_have_the_names_of_the_list_and_the_branch_of_one_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::path::PathBuf::from(project_list::real(dir.path().to_str().unwrap()));
        let stores = ProjectStores {
            registry: root.join("projects.json"),
            recent: root.join("recent.json"),
        };
        let repo = root.join("app");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "dev"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "i"]);
        add_project(&stores, &repo, 1).unwrap();
        let form = ProjectForm {
            name: "Notes".into(),
            ..ProjectForm::default()
        };
        let notes = project_list::save(&root, &stores, &form).unwrap();
        let ids = [repo.to_str().unwrap(), &notes, "/gone/web"].map(str::to_string);
        let got = pills(&root, &stores, &ids).into_iter();
        let got: Vec<_> = got.map(|p| (p.name, p.branch)).collect();
        let of = |name: &str, branch: Option<&str>| (name.into(), branch.map(str::to_string));
        assert_eq!(
            got,
            [of("app", Some("dev")), of("Notes", None), of("web", None)]
        );
    }

    #[test]
    fn only_existing_absolute_directories_are_selectable() {
        let dir = tempfile::tempdir().unwrap();
        assert!(check_project(dir.path().to_str().unwrap()).is_ok());
        assert_eq!(
            check_project("code/app").unwrap_err().code,
            ApiErrorCode::Conflict
        );
        let gone = dir.path().join("gone");
        assert_eq!(
            check_project(gone.to_str().unwrap()).unwrap_err().code,
            ApiErrorCode::NotFound
        );
        assert_eq!(project_name("/a/b/"), "b");
        assert_eq!(project_name("/"), "/");
    }
}
