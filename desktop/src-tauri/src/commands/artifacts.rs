//! The Artifacts page and a sandbox's Artifacts section: the library
//! ([`crate::artifact_store`]) and what each sandbox was given
//! ([`crate::sandbox_artifacts`]). Everything stays on this computer.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use ts_rs::TS;

use super::fs::{progress_thread, UPLOAD_CAP};
use super::sandboxes::{blocking, connect, refuse_paused, require_cap};
use super::workspace::Workspace;
use crate::artifact_store::{self, ArtifactEntry, ArtifactPicks, Given};
use crate::error::{ApiError, ApiErrorCode};
use crate::repos::{self, Group};
use crate::sandbox_artifacts::{self, ArtifactUpdate, Give, SandboxArtifact};
use crate::settings_store::SettingsStore;
use crate::{edit_file, file_view};

/// A library file as the page lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ArtifactRow {
    pub entry: ArtifactEntry,
    /// The sandboxes that have it.
    pub used_by: Vec<String>,
}

/// A file of this computer the user chose or dropped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ChosenFile {
    pub path: String,
    pub name: String,
    #[ts(type = "number")]
    pub size: u64,
    /// Why it can't be used (a folder, a link, too large).
    pub problem: Option<String>,
}

/// A file to add to the library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct NewArtifact {
    pub path: String,
    pub name: String,
    /// Replace the content of the file the library has under this name.
    pub replace: bool,
}

/// What became of one [`NewArtifact`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddedArtifact {
    pub name: String,
    /// Why it was not added.
    pub error: Option<String>,
}

/// A library file's new name, sandboxes and (with `path`) content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ArtifactInput {
    pub id: String,
    pub name: String,
    pub given: Given,
    pub path: Option<String>,
}

/// Where a pane lists an output: the group of its files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PaneOutput {
    pub pane: u32,
    pub repo: String,
}

/// A file of a sandbox to keep in the library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct KeepArtifact {
    pub sandbox: String,
    /// Its absolute path in the guest, or with `output` its path in that list.
    pub path: String,
    /// Set for a file of a pane's Outputs.
    pub output: Option<PaneOutput>,
    pub name: String,
    pub given: Given,
    pub replace: bool,
}

/// Files on their way into a sandbox: progress comes as `app://upload`
/// events with this id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PutHandle {
    pub upload_id: u32,
    /// Where each file goes in the guest, in the order asked.
    pub paths: Vec<String>,
}

fn home() -> PathBuf {
    nanosb_host::supervisor::nanosb_home()
}

/// An output `path` of `group`, whole: a listed file of the project's folder
/// on this computer, never read through a link.
fn read_output(group: &Group, path: &str) -> Result<Vec<u8>, ApiError> {
    if let Group::Files(f) = group {
        f.has(path)?;
    }
    let max = artifact_store::ARTIFACT_MAX;
    let (size, data) = file_view::read_file(edit_file::root_of(group), path, max)?;
    data.ok_or_else(|| super::fs::too_large(path.rsplit('/').next().unwrap_or(path), size))
}

/// The guest path of the file to keep and its content; an output on this
/// computer has no guest path here.
fn read_kept(app: &AppHandle, input: &KeepArtifact) -> Result<(Option<String>, Vec<u8>), ApiError> {
    if let Some(out) = &input.output {
        let panes = app.state::<Workspace>();
        let work = panes.work_of(out.pane)?;
        if work.folder.is_some() || work.project.is_some() {
            let desktop = super::branch::desktop();
            let group = repos::group(&panes, &desktop, out.pane, &out.repo)?;
            return Ok((None, read_output(&group, &input.path)?));
        }
    }
    let (client, status) = connect(app)?;
    require_cap(&status.capabilities, "fs")?;
    refuse_paused(&client, &input.sandbox, "read its files")?;
    let path = match input.output {
        Some(_) => crate::guest_files::listed(&input.sandbox, &input.path)?.0,
        None => input.path.clone(),
    };
    let data = sandbox_artifacts::read(&client.sandbox(input.sandbox.clone()), &path)?;
    Ok((Some(path), data))
}

/// What each chosen path is, for the forms: nothing is copied.
pub fn check(paths: Vec<String>) -> Vec<ChosenFile> {
    paths
        .into_iter()
        .map(|path| {
            let p = Path::new(&path);
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.clone());
            let (size, problem) = match Give::local(p) {
                Ok(g) => (g.size, None),
                Err(e) => (0, Some(e.message)),
            };
            ChosenFile {
                path,
                name,
                size,
                problem,
            }
        })
        .collect()
}

/// Add each file on its own: one that fails doesn't stop the others.
pub fn add(
    settings: &SettingsStore,
    home: &Path,
    items: Vec<NewArtifact>,
    given: &Given,
) -> Vec<AddedArtifact> {
    items
        .into_iter()
        .map(|i| {
            let result = artifact_store::open(Path::new(&i.path)).and_then(|(mut file, _, _)| {
                artifact_store::add(settings, home, &i.name, &mut file, given.clone(), i.replace)
            });
            AddedArtifact {
                name: i.name,
                error: result.err().map(|e| e.message),
            }
        })
        .collect()
}

/// The files a new sandbox of `project` gets by `picks`: from the library,
/// then this computer's; and why others can't come along.
pub fn gives(
    library: &[ArtifactEntry],
    home: &Path,
    picks: &ArtifactPicks,
    project: Option<&str>,
) -> (Vec<Give>, Vec<String>) {
    // (One from before may say its folder.)
    let project = project.map(|p| crate::project_list::id_of(home, p));
    let mut out: Vec<Give> = artifact_store::effective(library, picks, project.as_deref())
        .into_iter()
        .map(|e| Give::library(home, e))
        .collect();
    let mut problems = Vec::new();
    for f in &picks.files {
        match Give::local(Path::new(f)) {
            Ok(g) => out.push(g),
            Err(e) => problems.push(e.message),
        }
    }
    (out, problems)
}

/// Put a new sandbox's files into it, before its agent starts in the pane.
/// What can't be put is told in a notice; the sandbox goes on without it.
/// Files it has already (a recreate) are not put again.
pub(crate) fn place(app: &AppHandle, name: &str, picks: &ArtifactPicks, project: Option<&str>) {
    let home = home();
    let library = artifact_store::list(&app.state::<SettingsStore>());
    let (mut gives, mut problems) = gives(&library, &home, picks, project);
    if gives.is_empty() && problems.is_empty() {
        return;
    }
    let mut put = || -> Result<(), ApiError> {
        let (client, status) = connect(app)?;
        require_cap(&status.capabilities, "fs")?;
        require_cap(&status.capabilities, UPLOAD_CAP)?;
        let sb = client.sandbox(name.to_string());
        let record = sandbox_artifacts::load(&home, name)?;
        let there = sandbox_artifacts::there(&sb, &record)?;
        gives.retain(|g| !sandbox_artifacts::has(&record, &there, g));
        sandbox_artifacts::number(&mut gives, &there);
        if !gives.is_empty() {
            sandbox_artifacts::put(&home, &sb, &gives, &mut |_, _| {})?;
        }
        Ok(())
    };
    if let Err(e) = put() {
        problems.push(e.message);
    }
    if !problems.is_empty() {
        super::app::notify(
            app,
            format!(
                "Sandbox {name} was created, but not all of its files could be added: {}. Add them in its Artifacts.",
                problems.join("; ")
            ),
        );
    }
}

/// The library, in the order the files were added.
#[tauri::command]
pub async fn artifacts_list(app: AppHandle) -> Result<Vec<ArtifactRow>, ApiError> {
    blocking(move || {
        let home = home();
        Ok(artifact_store::list(&app.state::<SettingsStore>())
            .into_iter()
            .map(|entry| ArtifactRow {
                used_by: sandbox_artifacts::users(&home, &entry.id),
                entry,
            })
            .collect())
    })
    .await
}

/// What each chosen or dropped path is ([`check`]).
#[tauri::command]
pub async fn artifacts_check(paths: Vec<String>) -> Result<Vec<ChosenFile>, ApiError> {
    blocking(move || Ok(check(paths))).await
}

/// Copy files of this computer into the library ([`add`]).
#[tauri::command]
pub async fn artifacts_add(
    app: AppHandle,
    items: Vec<NewArtifact>,
    given: Given,
) -> Result<Vec<AddedArtifact>, ApiError> {
    blocking(move || {
        let out = add(&app.state::<SettingsStore>(), &home(), items, &given);
        if out.iter().any(|r| r.error.is_none()) {
            super::prefs::emit_settings(&app);
        }
        Ok(out)
    })
    .await
}

/// Change a library file ([`artifact_store::edit`]).
#[tauri::command]
pub async fn artifact_save(
    app: AppHandle,
    input: ArtifactInput,
) -> Result<ArtifactEntry, ApiError> {
    blocking(move || {
        let mut file = input
            .path
            .as_deref()
            .map(|p| artifact_store::open(Path::new(p)).map(|(f, _, _)| f))
            .transpose()?;
        let saved = artifact_store::edit(
            &app.state::<SettingsStore>(),
            &home(),
            &input.id,
            &input.name,
            input.given,
            file.as_mut().map(|f| f as &mut dyn std::io::Read),
        )?;
        super::prefs::emit_settings(&app);
        Ok(saved)
    })
    .await
}

/// Delete library file `id`; sandboxes keep their copies.
#[tauri::command]
pub async fn artifact_delete(app: AppHandle, id: String) -> Result<(), ApiError> {
    blocking(move || {
        let result = artifact_store::delete(&app.state::<SettingsStore>(), &home(), &id);
        super::prefs::emit_settings(&app);
        result
    })
    .await
}

/// Copy library file `id` into a folder of this computer; where it is now.
#[tauri::command]
pub async fn artifact_export(
    app: AppHandle,
    id: String,
    folder: String,
) -> Result<String, ApiError> {
    blocking(move || {
        artifact_store::export(
            &app.state::<SettingsStore>(),
            &home(),
            &id,
            Path::new(&folder),
        )
        .map(|p| p.display().to_string())
    })
    .await
}

/// The files `sandbox` was given ([`sandbox_artifacts::view`]). `ask`: it
/// runs, so what is there now is read from it.
#[tauri::command]
pub async fn sandbox_artifacts(
    app: AppHandle,
    sandbox: String,
    ask: bool,
) -> Result<Vec<SandboxArtifact>, ApiError> {
    blocking(move || {
        let record = sandbox_artifacts::load(&home(), &sandbox)?;
        let library = artifact_store::list(&app.state::<SettingsStore>());
        let there = if ask {
            let (client, status) = connect(&app)?;
            require_cap(&status.capabilities, "fs")?;
            refuse_paused(&client, &sandbox, "list its files")?;
            Some(sandbox_artifacts::there(
                &client.sandbox(sandbox.clone()),
                &record,
            )?)
        } else {
            None
        };
        Ok(sandbox_artifacts::view(&record, there.as_deref(), &library))
    })
    .await
}

/// Put library files (`ids`) and files of this computer (`paths`) into a
/// running sandbox. Everything is checked first; the copy then runs in the
/// background with progress on `app://upload`.
#[tauri::command]
pub async fn sandbox_artifacts_put(
    app: AppHandle,
    sandbox: String,
    ids: Vec<String>,
    paths: Vec<String>,
) -> Result<PutHandle, ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        require_cap(&status.capabilities, "fs")?;
        require_cap(&status.capabilities, UPLOAD_CAP)?;
        refuse_paused(&client, &sandbox, "add files to it")?;
        let home = home();
        let settings = app.state::<SettingsStore>();
        let mut gives = Vec::new();
        for id in &ids {
            gives.push(Give::library(&home, &artifact_store::get(&settings, id)?));
        }
        for p in &paths {
            gives.push(Give::local(Path::new(p))?);
        }
        if gives.is_empty() {
            return Err(ApiError::new(ApiErrorCode::InvalidInput, "Choose a file"));
        }
        let sb = client.sandbox(sandbox.clone());
        let there = sandbox_artifacts::there(&sb, &Default::default())?;
        sandbox_artifacts::number(&mut gives, &there);
        let total = gives.iter().map(|g| g.size).sum();
        let guest = gives
            .iter()
            .map(|g| sandbox_artifacts::guest_path(&g.name))
            .collect();
        let handle = progress_thread(&app, sandbox, total, Vec::new(), move |tell| {
            sandbox_artifacts::put(&home, &sb, &gives, tell)
        })?;
        Ok(PutHandle {
            upload_id: handle.upload_id,
            paths: guest,
        })
    })
    .await
}

/// Give the sandbox the library's version of its file `name`
/// ([`sandbox_artifacts::refresh`]).
#[tauri::command]
pub async fn sandbox_artifact_update(
    app: AppHandle,
    sandbox: String,
    name: String,
    force: bool,
) -> Result<ArtifactUpdate, ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        require_cap(&status.capabilities, "fs")?;
        require_cap(&status.capabilities, UPLOAD_CAP)?;
        refuse_paused(&client, &sandbox, "change its files")?;
        sandbox_artifacts::refresh(
            &home(),
            &client.sandbox(sandbox),
            &artifact_store::list(&app.state::<SettingsStore>()),
            &name,
            force,
        )
    })
    .await
}

/// Delete file `name` in the sandbox.
#[tauri::command]
pub async fn sandbox_artifact_remove(
    app: AppHandle,
    sandbox: String,
    name: String,
) -> Result<(), ApiError> {
    blocking(move || {
        let (client, _) = connect(&app)?;
        refuse_paused(&client, &sandbox, "change its files")?;
        sandbox_artifacts::remove(&home(), &client, &sandbox, &name)
    })
    .await
}

/// Copy a file of a sandbox into the library.
#[tauri::command]
pub async fn sandbox_artifact_keep(
    app: AppHandle,
    input: KeepArtifact,
) -> Result<ArtifactEntry, ApiError> {
    blocking(move || {
        artifact_store::check_name(&input.name)?;
        let (path, data) = read_kept(&app, &input)?;
        let entry = artifact_store::add(
            &app.state::<SettingsStore>(),
            &home(),
            &input.name,
            &mut data.as_slice(),
            input.given,
            input.replace,
        )?;
        // Its copy in the sandbox is the library's file from now on.
        if let Some(path) = path {
            sandbox_artifacts::adopt(&home(), &input.sandbox, &path, &entry)?;
        }
        super::prefs::emit_settings(&app);
        Ok(entry)
    })
    .await
}

#[cfg(test)]
#[path = "artifacts_tests.rs"]
mod tests;
