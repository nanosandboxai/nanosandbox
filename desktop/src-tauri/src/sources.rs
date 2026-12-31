//! What a new sandbox starts with, as the launch form gives it: folders of this
//! computer or Git repositories, one or more, or nothing.
//!
//! One is what a sandbox always had: the folder itself, or a clone. With several
//! folders, or with none, the sandbox works in a folder of its own
//! ([`crate::uncategorized`]); the several are mounted in that one, each under its
//! name, so the agent finds all of them where it starts, and they stay where they are.
//! The choice is the sandbox's: it is saved with its request, and what becomes of the
//! project's lists changes nothing.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::commands::projects_cmd::ProjectStores;
use crate::error::ApiError;
use crate::home_volume::HomeChoice;
use crate::new_agent::{conflict, NewAgentReq, ProjectMode};
use crate::{git_project, project_list};

/// A Git repository a new sandbox gets a clone of.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct RepositoryPick {
    /// See [`project_list::ProjectRepository::address`].
    pub address: String,
    /// The branch it starts from; `None`: the one that is checked out.
    #[serde(default)]
    pub branch: Option<String>,
}

/// What the form chose. Folders and repositories never come together.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct Sources {
    /// The project it is of; `None`: it is listed as Uncategorized.
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub folders: Vec<String>,
    #[serde(default)]
    pub repositories: Vec<RepositoryPick>,
}

impl NewAgentReq {
    /// The folders mounted beside each other in the sandbox's own one, when there are
    /// several.
    pub fn several_folders(&self) -> Vec<PathBuf> {
        let all = self.sources.as_ref().map(|s| s.folders.as_slice());
        let several = all.filter(|f| f.len() > 1).unwrap_or_default();
        several.iter().map(PathBuf::from).collect()
    }

    /// The app's project it is of, for a label: `""` for none, `None` when it doesn't say.
    pub fn project_id(&self) -> Option<String> {
        let sources = self.sources.as_ref()?;
        Some(sources.project.clone().unwrap_or_default())
    }
}

/// The name each of `folders` has in the sandbox: its own, with a number when another
/// one has that already.
pub fn names(folders: &[PathBuf]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for f in folders {
        let place = place_name(f);
        let more = (2..).map(|n| format!("{place}-{n}"));
        let mut all = std::iter::once(place.clone()).chain(more);
        let taken = |n: &String| out.iter().any(|o| o.eq_ignore_ascii_case(n));
        let free = all.find(|n| !taken(n)).unwrap_or(place);
        out.push(free);
    }
    out
}

/// As a sandbox's one folder is called ([`sandbox::deploy::project_mount_point`]).
fn place_name(folder: &Path) -> String {
    let place = sandbox::deploy::project_mount_point(folder);
    place.rsplit('/').next().unwrap_or("project").to_string()
}

/// What the record of the folder `n` of `sandbox` is called, among those that have one
/// for each sandbox. (No sandbox can have a `+` in its name.)
pub fn record_name(sandbox: &str, n: usize) -> String {
    format!("{sandbox}+{n}")
}

/// `req` with what its sources come to: its project's folder, how it is used, and the
/// folder that was made for it, if any. `name` is the sandbox's.
pub fn settle(
    req: &NewAgentReq,
    home: &Path,
    name: &str,
) -> Result<(NewAgentReq, Option<PathBuf>), ApiError> {
    let Some(sources) = &req.sources else {
        let req = crate::uncategorized::request(req, home, name)?;
        let folder = req.project.clone();
        return Ok((req, folder));
    };
    if let Some(id) = &sources.project {
        project_list::project(home, &ProjectStores::default_paths(), id)?;
    }
    let sources = Sources {
        folders: folders_of(sources, home)?,
        ..sources.clone()
    };
    let mut req = req.clone();
    if let [repository] = &sources.repositories[..] {
        req.project = Some(source_of(home, repository)?);
        req.project_mode = ProjectMode::Git;
    } else if !sources.repositories.is_empty() {
        return Err(conflict("Choose one Git repository"));
    }
    req.sources = Some(sources);
    let settled = planned(&req, home, name);
    if !alone(&req) {
        return Ok((settled, None));
    }
    let made = crate::uncategorized::request(&settled, home, name)?;
    let folder = made.project.clone();
    let home_volume = settled.home_volume;
    Ok((
        NewAgentReq {
            home_volume,
            ..made
        },
        folder,
    ))
}

/// Whether a sandbox can have what `req` chose, but for repositories that aren't on this
/// computer yet.
pub fn check(req: &NewAgentReq, home: &Path) -> Result<(), ApiError> {
    let sources = req.sources.as_ref();
    sources.map_or(Ok(()), |s| folders_of(s, home).map(drop))
}

/// The folders of `sources`, which a sandbox can have together.
fn folders_of(sources: &Sources, home: &Path) -> Result<Vec<String>, ApiError> {
    if !sources.folders.is_empty() && !sources.repositories.is_empty() {
        return Err(conflict("Choose folders or Git repositories, not both"));
    }
    let folders = project_list::check_folders(&sources.folders, &[])?;
    apart(&folders, home)?;
    Ok(folders)
}

/// Whether the sandbox works in a folder of its own.
fn alone(req: &NewAgentReq) -> bool {
    let of = |s: &Sources| s.repositories.is_empty() && s.folders.len() != 1;
    req.sources.as_ref().is_some_and(of)
}

/// What `req` comes to for the sandbox `name`, but for what has to be made or can be
/// refused: the form's check asks this too.
pub fn planned(req: &NewAgentReq, home: &Path, name: &str) -> NewAgentReq {
    let mut req = req.clone();
    let Some(sources) = &req.sources else {
        return req;
    };
    if sources.project.is_none() {
        // Nothing would find that home again.
        req.home_volume = HomeChoice::Off;
    }
    if let [folder] = &sources.folders[..] {
        req.project = Some(PathBuf::from(folder));
        req.project_mode = ProjectMode::Folder;
        req.branch = None;
    } else if alone(&req) {
        req.project = Some(crate::uncategorized::root(home).join(name));
        req.project_mode = ProjectMode::Folder;
        req.branch = None;
    }
    req
}

/// The folder of this computer that `repository` is cloned from.
fn source_of(home: &Path, repository: &RepositoryPick) -> Result<PathBuf, ApiError> {
    if project_list::is_here(&repository.address) {
        return Ok(PathBuf::from(&repository.address));
    }
    let copies = git_project::copies(home);
    let copy = git_project::among(&copies, &repository.address);
    copy.map(Path::to_path_buf).ok_or_else(|| {
        let name = project_list::repository_name(&repository.address);
        conflict(format!("{name} is not copied to this computer yet"))
    })
}

/// No folder is in another one, or is the app's: the sandbox would have the same files
/// twice, or those of others.
fn apart(folders: &[String], home: &Path) -> Result<(), ApiError> {
    let home = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    let name = |f: &str| crate::commands::project::project_name(f);
    for (n, f) in folders.iter().enumerate() {
        let path = Path::new(f);
        if path.starts_with(&home) || home.starts_with(path) {
            return Err(conflict(format!(
                "{} has the files of this app. Choose another folder",
                name(f)
            )));
        }
        let inside = |o: &&String| Path::new(o).starts_with(path);
        let others = folders.iter().enumerate().filter(|(m, _)| *m != n);
        if let Some(o) = others.map(|(_, o)| o).find(inside) {
            return Err(conflict(format!(
                "{} is inside {}. Choose only one of them",
                name(o),
                name(f)
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "sources_tests.rs"]
mod tests;
