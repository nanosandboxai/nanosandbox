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

use super::projects_cmd::{add_project, forget, list_projects, now_ms, ProjectStores};
use super::sandboxes::blocking;
use super::workspace::Workspace;
use crate::error::{ApiError, ApiErrorCode};
use crate::git_project::{self, CopiedProject, CopyProgress, ProjectSource, Wanted};
use crate::persist::Persister;
use crate::pull_request::Tools;
use crate::repo_list::{self, RepoChoice};

/// The switcher pill: `◇ <name> · <branch>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ProjectPill {
    pub path: String,
    /// The last path segment.
    pub name: String,
    /// The project's current branch; `None` when it is not a git repo.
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

/// The pill for `path` (runs git).
pub fn pill(path: &str) -> ProjectPill {
    ProjectPill {
        path: path.to_string(),
        name: project_name(path),
        branch: current_branch_of_project(Path::new(path)),
    }
}

/// How many rows the project menu asks branches for at most.
pub const MAX_PILLS: usize = 20;

/// The pills of `paths` (the project menu's recent projects), at most
/// [`MAX_PILLS`]. Git runs only in absolute paths; any other path, or one
/// that is gone or not a repo, has no branch.
pub fn pills(paths: &[String]) -> Vec<ProjectPill> {
    paths
        .iter()
        .take(MAX_PILLS)
        .map(|p| {
            if Path::new(p).is_absolute() {
                pill(p)
            } else {
                ProjectPill {
                    path: p.clone(),
                    name: project_name(p),
                    branch: None,
                }
            }
        })
        .collect()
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
            .map(|p| pill(&p)))
    })
    .await
}

/// The project menu's rows: name and current branch of each recent project.
#[tauri::command]
pub async fn project_pills(paths: Vec<String>) -> Result<Vec<ProjectPill>, ApiError> {
    blocking(move || Ok(pills(&paths))).await
}

/// Select `path` (or "All projects" with `None`) and save it.
#[tauri::command]
pub async fn project_select(
    app: AppHandle,
    path: Option<String>,
) -> Result<Option<ProjectPill>, ApiError> {
    blocking(move || {
        if let Some(p) = &path {
            check_project(p)?;
        }
        app.state::<Workspace>().select_project(path.clone());
        if let Some(persister) = app.try_state::<Persister>() {
            persister.touch();
        }
        Ok(path.as_deref().map(pill))
    })
    .await
}

/// One row of the Projects page and the menu's list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ProjectEntry {
    pub path: String,
    /// The last path segment.
    pub name: String,
    /// The folder's current branch; `None` when it is not a git repo (or is
    /// past the first [`MAX_PILLS`] projects, whose branches are not read).
    pub branch: Option<String>,
    /// The folder is still there.
    pub exists: bool,
    /// The Git repositories the app copied for it; none for a folder of the
    /// person's own.
    pub sources: Vec<ProjectSource>,
    /// Unix epoch ms (0 = unknown).
    #[ts(type = "number")]
    pub last_used_ms: u64,
}

/// The projects `/projects` lists, as the Projects page shows them.
pub fn entries(stores: &ProjectStores) -> Vec<ProjectEntry> {
    let home = nanosb_home();
    list_projects(stores)
        .into_iter()
        .enumerate()
        .map(|(i, p)| {
            let dir = Path::new(&p.path);
            let exists = dir.is_absolute() && dir.is_dir();
            ProjectEntry {
                branch: (exists && i < MAX_PILLS)
                    .then(|| current_branch_of_project(dir))
                    .flatten(),
                name: project_name(&p.path),
                sources: match exists {
                    true => git_project::sources(&home, dir),
                    false => Vec::new(),
                },
                exists,
                last_used_ms: p.last_used_ms,
                path: p.path,
            }
        })
        .collect()
}

/// The known projects (the CLI's and the app's), most recent first.
#[tauri::command]
pub async fn projects_list() -> Result<Vec<ProjectEntry>, ApiError> {
    blocking(|| Ok(entries(&ProjectStores::default_paths()))).await
}

/// Add the folder `path` to the known projects.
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

/// The copies that are being made, by the number the page gave them.
#[derive(Default)]
pub struct Copies(Mutex<HashMap<u32, Arc<AtomicBool>>>);

impl Copies {
    fn lock(&self) -> MutexGuard<'_, HashMap<u32, Arc<AtomicBool>>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// Copy the repository at `address` into a project of the app's own and add it
/// to the known ones; with `project` into that one, where `name` is its folder. `None` when `project_copy_cancel` stopped it.
#[tauri::command]
pub async fn project_copy(
    app: AppHandle,
    id: u32,
    address: String,
    name: String,
    branch: Option<String>,
    project: Option<String>,
    on_progress: Channel<CopyProgress>,
) -> Result<Option<CopiedProject>, ApiError> {
    let stop = Arc::new(AtomicBool::new(false));
    app.state::<Copies>().lock().insert(id, stop.clone());
    let copied = blocking(move || {
        let text = |s: String| s.trim().to_string();
        let wanted = Wanted {
            address: text(address),
            name: text(name),
            branch: branch.map(text).filter(|b| !b.is_empty()),
            project: project.map(Into::into),
        };
        let told = move |p| {
            // (A closed page: the copy goes on.)
            let _ = on_progress.send(p);
        };
        let Some(dir) = git_project::copy(&nanosb_home(), &wanted, &Tools::find(), &stop, told)?
        else {
            return Ok(None);
        };
        let path = add_project(&ProjectStores::default_paths(), &dir, now_ms())?;
        let copy = match wanted.project {
            Some(_) => dir.join(&wanted.name),
            None => dir,
        };
        let submodules = copy.join(".gitmodules").is_file();
        Ok(Some(CopiedProject { path, submodules }))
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

/// Take the repository in `folder` out of the project `path` and delete the app's
/// copy of it. Refused while a sandbox works in it, or it has work of its own.
#[tauri::command]
pub async fn project_source_remove(path: String, folder: String) -> Result<(), ApiError> {
    blocking(move || git_project::remove(&nanosb_home(), Path::new(&path), &folder, &Tools::find()))
        .await
}

/// Take `path` off the known projects (its folder stays as it is), and stop
/// showing only it when it is the selected one.
#[tauri::command]
pub async fn project_forget(app: AppHandle, path: String) -> Result<Vec<ProjectEntry>, ApiError> {
    blocking(move || {
        let stores = ProjectStores::default_paths();
        forget(&stores, &path)?;
        let ws = app.state::<Workspace>();
        if ws.selected_project().as_deref() == Some(path.as_str()) {
            ws.select_project(None);
            if let Some(persister) = app.try_state::<Persister>() {
                persister.touch();
            }
        }
        Ok(entries(&stores))
    })
    .await
}

/// Show a known project's folder in Finder / the file manager.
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

        let p = pill(repo.to_str().unwrap());
        assert_eq!(
            (p.name.as_str(), p.branch.as_deref()),
            ("app", Some("feature/x"))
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
    fn pills_name_every_path_and_branch_only_absolute_repos() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("app");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "dev"]);
        std::fs::write(repo.join("a"), "1").unwrap();
        git(&repo, &["add", "a"]);
        git(&repo, &["commit", "-q", "-m", "i"]);
        let paths = vec![
            repo.to_str().unwrap().to_string(),
            dir.path().join("gone").to_str().unwrap().to_string(),
            "app".to_string(),
        ];
        let got: Vec<(String, Option<String>)> = pills(&paths)
            .into_iter()
            .map(|p| (p.name, p.branch))
            .collect();
        assert_eq!(
            got,
            [
                ("app".to_string(), Some("dev".to_string())),
                ("gone".to_string(), None),
                ("app".to_string(), None),
            ]
        );
        let many: Vec<String> = (0..MAX_PILLS + 5).map(|i| format!("rel{i}")).collect();
        assert_eq!(pills(&many).len(), MAX_PILLS);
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

    /// Added folders are listed once with their branch, a folder that is gone
    /// says so, and a forgotten one leaves the list but stays on the disk.
    #[test]
    fn projects_are_added_listed_and_forgotten() {
        let tmp = tempfile::tempdir().unwrap();
        let root =
            nanosb_platform::path::simplify(&tmp.path().canonicalize().unwrap()).to_path_buf();
        let stores = ProjectStores {
            registry: root.join("projects.json"),
            recent: root.join("recent.json"),
        };
        let (app, gone) = (root.join("app"), root.join("gone"));
        std::fs::create_dir(&app).unwrap();
        std::fs::create_dir(&gone).unwrap();
        git(&app, &["init", "-q", "-b", "main"]);
        git(
            &app,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "x",
            ],
        );
        add_project(&stores, &gone, 1).unwrap();
        add_project(&stores, &app, 2).unwrap();
        add_project(&stores, &app, 3).unwrap();
        std::fs::remove_dir(&gone).unwrap();
        let got = entries(&stores);
        assert_eq!(got.len(), 2);
        let of = |name: &str| got.iter().find(|p| p.name == name).unwrap();
        assert_eq!(
            (of("app").branch.as_deref(), of("app").exists),
            (Some("main"), true)
        );
        assert_eq!(
            (of("gone").branch.as_deref(), of("gone").exists),
            (None, false)
        );

        forget(&stores, &of("app").path).unwrap();
        assert_eq!(
            entries(&stores)
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>(),
            ["gone"]
        );
        assert!(app.is_dir());
        forget(&stores, &of("gone").path).unwrap();
        assert!(entries(&stores).is_empty());
    }
}
