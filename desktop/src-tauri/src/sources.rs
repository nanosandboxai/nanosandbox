//! What a new sandbox starts with, as the launch form gives it: folders of this
//! computer or Git repositories, one or more, or nothing.
//!
//! One is what a sandbox always had: the folder itself, or a clone. With several
//! folders, or with none, the sandbox works in a folder of its own
//! ([`crate::uncategorized`]); the several are mounted in that one, each under its
//! name, so the agent finds all of them where it starts, and they stay where they are.
//! The choice is the sandbox's: it is saved with its request, and what becomes of the
//! project's lists changes nothing.
//!
//! Several repositories are cloned beside each other like those of a folder that has
//! them ([`sandbox::gathered`]); each clone's work goes back to its own repository.

use std::path::{Path, PathBuf};

use sandbox::gathered::{self, Gathered};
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

    /// The names of the Git repositories, when there are several.
    pub fn several_repositories(&self) -> Vec<String> {
        let all = self.sources.as_ref().map(|s| s.repositories.as_slice());
        let several = all.filter(|r| r.len() > 1).unwrap_or_default();
        let name = |r: &RepositoryPick| project_list::repository_name(&r.address);
        several.iter().map(name).collect()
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
    once(&sources.repositories)?;
    let mut req = req.clone();
    if let [repository] = &sources.repositories[..] {
        req.project = Some(source_of(home, repository)?);
        req.project_mode = ProjectMode::Git;
    } else if !sources.repositories.is_empty() {
        crate::validation::field_error("Name", crate::validation::name(name))?;
        let all = gathered_of(home, &sources.repositories)?;
        req.project = Some(gathered::gather(home, name, &all).map_err(conflict)?);
        req.project_mode = ProjectMode::Git;
        req.name = Some(name.to_string());
        // (It has a list in it: [`unmade`].)
        let folder = req.project.clone();
        req.sources = Some(sources);
        return Ok((planned(&req, home, name), folder));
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
    let Some(sources) = sources else {
        return Ok(());
    };
    folders_of(sources, home)?;
    once(&sources.repositories)
}

/// Take back the folder that [`settle`] made for a sandbox that did not come to be.
/// Whatever has something of a sandbox in it stays.
pub fn unmade(home: &Path, folder: &Path) {
    // (Clones are found by the real path of their project.)
    let real = folder.canonicalize().unwrap_or_else(|_| folder.into());
    let clones = sandbox::project::clones_dirs(&real);
    if folder.parent() == Some(gathered::root(home).as_path()) {
        if clones.iter().all(|c| !c.exists()) {
            let _ = std::fs::remove_dir_all(folder);
        }
        return;
    }
    // Only an empty one goes.
    let _ = std::fs::remove_dir(folder);
}

/// `repositories` with where each is on this computer, and the folder it has in the
/// sandbox: its name, with a number when another one has that already.
fn gathered_of(home: &Path, repositories: &[RepositoryPick]) -> Result<Vec<Gathered>, ApiError> {
    let paths = repositories.iter().map(|r| {
        let path = source_of(home, r)?;
        Ok(path.canonicalize().unwrap_or(path))
    });
    let paths = paths.collect::<Result<Vec<_>, ApiError>>()?;
    for (n, path) in paths.iter().enumerate() {
        if paths[..n].contains(path) {
            return Err(twice(&repositories[n]));
        }
    }
    let called = |r: &RepositoryPick| {
        let name = project_list::repository_name(&r.address);
        PathBuf::from(name.rsplit('/').next().unwrap_or(&name))
    };
    let names = names(&repositories.iter().map(called).collect::<Vec<_>>());
    let all = names.into_iter().zip(paths);
    Ok(all.map(|(name, path)| Gathered { name, path }).collect())
}

/// The repositories of `req`, with their names when there are several, as far as they are
/// on this computer; `None` when it doesn't start with any.
pub fn repositories(req: &NewAgentReq, home: &Path) -> Option<Vec<(PathBuf, Option<PathBuf>)>> {
    let all = &req.sources.as_ref()?.repositories;
    let there: Vec<_> = all
        .iter()
        .filter(|r| source_of(home, r).is_ok())
        .cloned()
        .collect();
    let gathered = gathered_of(home, &there).unwrap_or_default();
    let named = |g: Gathered| (g.path, (all.len() > 1).then(|| g.name.into()));
    (!all.is_empty()).then(|| gathered.into_iter().map(named).collect())
}

/// The repositories that start from another branch than the checked-out one, each with
/// the ref in it. The app's copy has the branches of the server.
pub fn starts(req: &NewAgentReq, home: &Path) -> Vec<(PathBuf, String)> {
    let all = req.sources.iter().flat_map(|s| &s.repositories);
    let named = all.filter_map(|r| {
        let path = source_of(home, r).ok()?;
        let branch = r
            .branch
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())?;
        if crate::commands::project::current_branch_of_project(&path).as_deref() == Some(branch) {
            return None;
        }
        let place = match git_project::is_copy(home, &path) {
            true => "remotes/origin",
            false => "heads",
        };
        let path = path.canonicalize().unwrap_or(path);
        Some((path, format!("refs/{place}/{branch}")))
    });
    named.collect()
}

fn twice(repository: &RepositoryPick) -> ApiError {
    let name = project_list::repository_name(&repository.address);
    conflict(format!("{name} is chosen twice"))
}

/// Not too many, each with a branch that can be one, and none twice.
fn once(repositories: &[RepositoryPick]) -> Result<(), ApiError> {
    if repositories.len() > project_list::MOST {
        let most = project_list::MOST;
        return Err(conflict(format!("At most {most} Git repositories")));
    }
    for (n, r) in repositories.iter().enumerate() {
        if let Some(branch) = r.branch.as_deref().filter(|b| !b.trim().is_empty()) {
            crate::validation::field_error("Branch", crate::validation::branch(branch.trim()))?;
        }
        let same = |o: &RepositoryPick| git_project::same(&o.address, &r.address);
        if repositories[..n].iter().any(same) {
            return Err(twice(r));
        }
    }
    Ok(())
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
    if sources.project.is_none() && sources.folders.len() + sources.repositories.len() != 1 {
        // Nothing would find that home again. (One folder or repository finds its own.)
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
    // (As the folders are written: on Windows a real path has a prefix that those don't.)
    let home = PathBuf::from(project_list::real(&home.to_string_lossy()));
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
