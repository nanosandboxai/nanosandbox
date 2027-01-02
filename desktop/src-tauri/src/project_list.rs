//! The app's own projects: a name that gathers sandboxes, with the folders and the
//! Git repositories a new one of them can start with. None of those is needed.
//! `$NANOSB_HOME/desktop/project-list.json`, an array of [`Own`].
//!
//! Every other known folder ([`list_projects`]: the CLI's, and those from before) is a
//! project too, named like its folder and known by its path; it gets a record here,
//! with the same id, when it is changed. A sandbox says itself which project it is of
//! (`nanosb.project-id`), and one from before belongs to the project of its folder.
//!
//! The lists are only what the launch form offers: a sandbox keeps what it started
//! with, whatever becomes of the project.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::addon_place_project::{Moves, ProjectMoved};
use crate::commands::project::{current_branch_of_project, project_name, MAX_PILLS};
use crate::commands::projects_cmd::{list_projects, ProjectStores};
use crate::error::{ApiError, ApiErrorCode};
use crate::git_project;
use crate::pull_request::without_secrets;

const FILE: &str = "project-list.json";
/// Longest name, in characters.
pub const NAME_MAX: usize = 64;
/// Most folders, and most repositories, of a project or a sandbox.
pub const MOST: usize = 10;

/// One project as it is kept.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Own {
    /// `p-…`, or the path of a project from before.
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub folders: Vec<String>,
    /// Git addresses, and paths of repositories that are only on this computer.
    #[serde(default)]
    pub repositories: Vec<String>,
    /// The known folders that it stands for ([`list_projects`]).
    #[serde(default)]
    pub known: Vec<String>,
    /// The image that its launches start with, instead of one of the agents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Unix epoch ms of its last launch.
    #[serde(default)]
    pub last_used_ms: u64,
}

/// A folder on this computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ProjectFolder {
    pub path: String,
    pub exists: bool,
    /// It is a Git repository itself (one around it doesn't count).
    pub git: bool,
    /// Its `origin`, without a sign-in in it.
    pub address: Option<String>,
    /// Its current branch; not read past the first [`MAX_PILLS`] projects.
    pub branch: Option<String>,
}

/// A Git repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ProjectRepository {
    /// Its Git address, or the path of one that is only on this computer.
    pub address: String,
    /// `owner/repository`, or the folder's name.
    pub name: String,
    /// The app's copy of it, when there is one.
    pub copy: Option<String>,
}

/// One project, as the pages and the menu list it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ProjectEntry {
    pub id: String,
    pub name: String,
    pub folders: Vec<ProjectFolder>,
    pub repositories: Vec<ProjectRepository>,
    /// The image that its launches start with, instead of one of the agents.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image: Option<String>,
    /// Unix epoch ms (0 = unknown).
    #[ts(type = "number")]
    pub last_used_ms: u64,
    /// Its new sandboxes run in a place of the add-on.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub moved: Option<ProjectMoved>,
}

fn conflict(message: impl Into<String>) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, message)
}

/// The folder of the app's own files.
pub fn desktop_of(stores: &ProjectStores) -> PathBuf {
    let file = file_of(stores);
    file.parent().unwrap_or_else(|| Path::new(".")).to_owned()
}

fn file_of(stores: &ProjectStores) -> PathBuf {
    stores.recent.with_file_name(FILE)
}

/// The records; a missing file has none, one that can't be read is an error.
fn read_checked(file: &Path) -> Result<Vec<Own>, String> {
    match std::fs::read(file) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.to_string()),
    }
}

fn read(file: &Path) -> Vec<Own> {
    read_checked(file).unwrap_or_else(|e| {
        eprintln!("nanosb-desktop: cannot read {}: {e}", file.display());
        Vec::new()
    })
}

/// Serializes this process's read-modify-write of the file.
static WRITE_LOCK: Mutex<()> = Mutex::new(());

/// Change the records. A file that can't be read is left alone, and the change is refused.
fn change<T>(
    stores: &ProjectStores,
    with: impl FnOnce(&mut Vec<Own>) -> Result<T, ApiError>,
) -> Result<T, ApiError> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let file = file_of(stores);
    let failed = |e: String| ApiError::internal(format!("cannot update {}: {e}", file.display()));
    let mut list = read_checked(&file).map_err(failed)?;
    let before = list.clone();
    let out = with(&mut list)?;
    if list != before {
        write(&file, &list).map_err(|e| failed(e.to_string()))?;
    }
    Ok(out)
}

fn write(file: &Path, list: &[Own]) -> std::io::Result<()> {
    crate::persist::refuse_linked_desktop(file)?;
    let dir = file.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{FILE}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut f = crate::fsio::create_private(&tmp)?;
        f.write_all(&serde_json::to_vec_pretty(list)?)?;
        f.sync_all()?;
        crate::fsio::rename_into_place(&tmp, file)?;
        crate::fsio::sync_dir(dir)
    })();
    if result.is_err() {
        // Best effort: the write's own error is what matters.
        std::fs::remove_file(&tmp).ok();
    }
    result
}

/// A project's name as typed: some text on one line.
pub fn check_name(name: &str) -> Result<String, ApiError> {
    let name = name.trim();
    let why = if name.is_empty() {
        "Enter a name"
    } else if name.chars().count() > NAME_MAX {
        "Use a shorter name"
    } else if name.chars().any(char::is_control) {
        "Use a name without line breaks or control characters"
    } else {
        return Ok(name.to_string());
    };
    Err(conflict(format!("Name: {why}")))
}

/// Whether `address` is that of a repository on this computer: a full path.
pub fn is_here(address: &str) -> bool {
    Path::new(address).is_absolute()
}

/// `owner/repository` of a Git address, or the name of a folder.
pub fn repository_name(address: &str) -> String {
    if is_here(address) {
        return project_name(address);
    }
    let path = address.split_once("://").map_or(address, |(_, rest)| rest);
    let parts: Vec<&str> = path
        .trim_end_matches('/')
        .split(['/', ':'])
        .filter(|p| !p.is_empty())
        .collect();
    let last = &parts[parts.len().saturating_sub(2).max(1).min(parts.len())..];
    let name = last.join("/");
    let name = name.strip_suffix(".git").unwrap_or(&name);
    if name.is_empty() { address } else { name }.to_string()
}

/// The folder at `path`; `branches`: with the one that is checked out.
pub fn look(path: &str, branches: bool) -> ProjectFolder {
    let dir = Path::new(path);
    let exists = dir.is_absolute() && dir.is_dir();
    let git = exists && dir.join(".git").exists();
    let address = git.then(|| git_project::address_of(dir)).flatten();
    ProjectFolder {
        path: path.to_string(),
        exists,
        git,
        address: address.map(|a| without_secrets(&a)),
        branch: (git && branches)
            .then(|| current_branch_of_project(dir))
            .flatten(),
    }
}

/// The record of a known folder that has none: the folder, and its repository or, for
/// a copy the app made, those in it.
fn of_known(home: &Path, path: &str, last_used_ms: u64) -> Own {
    let copied = git_project::is_copy(home, Path::new(path));
    let repositories = match copied {
        true => git_project::addresses(home, Path::new(path)),
        false if Path::new(path).join(".git").exists() => vec![path.to_string()],
        false => Vec::new(),
    };
    Own {
        id: path.to_string(),
        name: project_name(path),
        folders: if copied { vec![] } else { vec![path.into()] },
        repositories,
        known: vec![path.to_string()],
        image: None,
        last_used_ms,
    }
}

/// Every project's record, the last used first.
fn records(home: &Path, stores: &ProjectStores) -> Vec<Own> {
    let mut all = read(&file_of(stores));
    for p in list_projects(stores) {
        match all.iter_mut().find(|o| o.known.contains(&p.path)) {
            Some(own) => own.last_used_ms = own.last_used_ms.max(p.last_used_ms),
            None => all.push(of_known(home, &p.path, p.last_used_ms)),
        }
    }
    all.sort_by_key(|o| std::cmp::Reverse(o.last_used_ms));
    all
}

/// Every project, the last used first.
pub fn entries(home: &Path, stores: &ProjectStores) -> Vec<ProjectEntry> {
    let copies = git_project::copies(home);
    let all = records(home, stores).into_iter().enumerate();
    let moves = Moves::of(&desktop_of(stores));
    all.map(|(i, own)| entry(own, &copies, &moves, i < MAX_PILLS))
        .collect()
}

fn entry(own: Own, copies: &[(String, PathBuf)], moves: &Moves, branches: bool) -> ProjectEntry {
    let repository = |a: &String| ProjectRepository {
        address: without_secrets(a),
        name: repository_name(&without_secrets(a)),
        copy: git_project::among(copies, a).map(|c| c.to_string_lossy().into_owned()),
    };
    ProjectEntry {
        folders: own.folders.iter().map(|f| look(f, branches)).collect(),
        repositories: own.repositories.iter().map(repository).collect(),
        moved: moves.get(&own.id),
        id: own.id,
        name: own.name,
        image: own.image,
        last_used_ms: own.last_used_ms,
    }
}

/// The project `id`.
pub fn project(home: &Path, stores: &ProjectStores, id: &str) -> Result<ProjectEntry, ApiError> {
    let all = records(home, stores);
    let own = find(&all, id)?.clone();
    let moves = Moves::of(&desktop_of(stores));
    Ok(entry(own, &git_project::copies(home), &moves, true))
}

fn find<'a>(all: &'a [Own], id: &str) -> Result<&'a Own, ApiError> {
    all.iter().find(|p| p.id == id).ok_or_else(|| {
        ApiError::new(
            ApiErrorCode::NotFound,
            "The project is not in the list any more",
        )
    })
}

/// What the person set for a project.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ProjectForm {
    /// `None`: a new one.
    pub id: Option<String>,
    pub name: String,
    pub folders: Vec<String>,
    pub repositories: Vec<String>,
    /// See [`ProjectEntry::image`].
    #[serde(default)]
    pub image: Option<String>,
}

/// The real path of `folder`, as the lists have it.
pub fn real(folder: &str) -> String {
    let path = crate::new_agent::expand_home(Path::new(folder.trim()));
    let real = path.canonicalize().unwrap_or(path);
    let real = nanosb_platform::path::simplify(&real);
    real.to_string_lossy().into_owned()
}

/// `folders` as they are kept: each is there, once, and not among `had`, which are
/// left as they are.
pub fn check_folders(folders: &[String], had: &[String]) -> Result<Vec<String>, ApiError> {
    let mut out: Vec<String> = Vec::new();
    for f in folders {
        let folder = if had.contains(f) {
            f.clone()
        } else {
            let folder = real(f);
            let good = crate::validation::project_dir(Path::new(&folder));
            crate::validation::field_error(&format!("Folder {}", project_name(&folder)), good)?;
            folder
        };
        if !out.contains(&folder) {
            out.push(folder);
        }
    }
    few("folders", out)
}

/// `repositories` as they are kept: addresses, and repositories on this computer.
pub fn check_repositories(
    repositories: &[String],
    had: &[String],
) -> Result<Vec<String>, ApiError> {
    let mut out: Vec<String> = Vec::new();
    for r in repositories {
        let r = r.trim();
        let kept = had.iter().find(|h| without_secrets(h) == r);
        let one = match kept {
            Some(kept) => kept.clone(),
            None if is_here(&crate::new_agent::expand_home(Path::new(r)).to_string_lossy()) => {
                let path = real(r);
                let dir = Path::new(&path);
                let name = format!("Repository {}", project_name(&path));
                crate::validation::field_error(&name, crate::validation::project_dir(dir))?;
                if !dir.join(".git").exists() {
                    return Err(conflict(format!("{name}: It is no Git repository")));
                }
                path
            }
            None => {
                crate::validation::field_error("Address", crate::validation::git_address(r))?;
                r.to_string()
            }
        };
        if !out.iter().any(|o| git_project::same(o, &one)) {
            out.push(one);
        }
    }
    few("repositories", out)
}

fn few(what: &str, list: Vec<String>) -> Result<Vec<String>, ApiError> {
    match list.len() > MOST {
        true => Err(conflict(format!("At most {MOST} {what}"))),
        false => Ok(list),
    }
}

/// Make the project of `form`, or change it; its id.
pub fn save(home: &Path, stores: &ProjectStores, form: &ProjectForm) -> Result<String, ApiError> {
    let name = check_name(&form.name)?;
    let all = records(home, stores);
    let had = form.id.as_deref().map(|id| find(&all, id)).transpose()?;
    let same = |p: &&Own| {
        Some(p.id.as_str()) != form.id.as_deref() && p.name.to_lowercase() == name.to_lowercase()
    };
    // (Its own name again is fine: two folders from before can have one name.)
    if had.is_none_or(|h| h.name != name) {
        if let Some(p) = all.iter().find(same) {
            let there = format!("Name: There is a project named {} already", p.name);
            return Err(conflict(there));
        }
    }
    let none = Own::default();
    let before = had.unwrap_or(&none);
    let own = Own {
        id: form.id.clone().unwrap_or_else(new_id),
        name,
        folders: check_folders(&form.folders, &before.folders)?,
        repositories: check_repositories(&form.repositories, &before.repositories)?,
        known: before.known.clone(),
        image: match form.image.as_deref().map(crate::addon_images::image_name) {
            Some(Err(why)) => return Err(conflict(format!("Image: {why}"))),
            image => image.and_then(Result::ok).map(String::from),
        },
        last_used_ms: match had {
            Some(p) => p.last_used_ms,
            None => crate::commands::projects_cmd::now_ms(),
        },
    };
    change(stores, |list| {
        let id = own.id.clone();
        match list.iter_mut().find(|o| o.id == id) {
            Some(o) => *o = own,
            None => list.push(own),
        }
        Ok(id)
    })
}

fn new_id() -> String {
    // (The same source of chance as a sandbox's name.)
    crate::new_agent::generate_name("p")
}

/// A sandbox of the project `id` was launched.
pub fn touch(stores: &ProjectStores, id: &str, now_ms: u64) -> Result<(), ApiError> {
    if let Some(known) = list_projects(stores).iter().find(|p| p.path == id) {
        crate::recent::record(&stores.recent, &known.path, now_ms)
            .map_err(|e| ApiError::internal(e.to_string()))?;
    }
    change(stores, |list| {
        if let Some(own) = list.iter_mut().find(|o| o.id == id) {
            own.last_used_ms = now_ms;
        }
        Ok(())
    })
}

/// The repositories of this computer that sandboxes were cloned from, but for the app's
/// copies: a project's list can lose one while there still is work to bring back to it.
const CLONED_FILE: &str = "cloned-from.json";

/// Remember that a sandbox was cloned from the repository at `path`.
pub fn note_cloned(desktop: &Path, path: &str) -> std::io::Result<()> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let file = desktop.join(CLONED_FILE);
    let mut all = noted_clones(&file)?;
    if all.iter().any(|p| p == path) {
        return Ok(());
    }
    all.push(path.to_string());
    let bytes = serde_json::to_vec_pretty(&all)?;
    crate::sandbox_skills::write_atomic_mode(&file, &bytes, 0o600).map_err(std::io::Error::other)
}

fn noted_clones(file: &Path) -> std::io::Result<Vec<String>> {
    match std::fs::read(file) {
        Ok(b) => Ok(serde_json::from_slice(&b)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// The repositories of this computer that sandboxes were cloned from, the app's copies
/// among them.
pub fn cloned_from(home: &Path) -> Vec<PathBuf> {
    let file = crate::persist::desktop_dir(home).join(CLONED_FILE);
    let noted = noted_clones(&file).unwrap_or_else(|e| {
        eprintln!("nanosb-desktop: cannot read {}: {e}", file.display());
        Vec::new()
    });
    let mut all: Vec<PathBuf> = noted.into_iter().map(PathBuf::from).collect();
    all.extend(git_project::copies(home).into_iter().map(|(_, copy)| copy));
    all
}

/// The id of the project that has the known folder `path`: `path` itself when it has no
/// record.
pub fn id_of(home: &Path, path: &str) -> String {
    let file = crate::persist::desktop_dir(home).join(FILE);
    let own = read(&file)
        .into_iter()
        .find(|o| o.known.iter().any(|k| k == path));
    own.map_or_else(|| path.to_string(), |o| o.id)
}

/// The known folders the project `id` stands for.
pub fn known(stores: &ProjectStores, id: &str) -> Vec<String> {
    let own = read(&file_of(stores)).into_iter().find(|o| o.id == id);
    own.map_or_else(|| vec![id.to_string()], |o| o.known)
}

/// Drop the record of `id`, or that of the known folder `id`.
pub fn forget(stores: &ProjectStores, id: &str) -> Result<bool, ApiError> {
    change(stores, |list| {
        let before = list.len();
        list.retain(|o| o.id != id && !o.known.iter().any(|k| k == id));
        Ok(list.len() != before)
    })
}

#[cfg(test)]
#[path = "project_list_tests.rs"]
mod tests;
