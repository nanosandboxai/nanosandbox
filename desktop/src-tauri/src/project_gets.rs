//! What each new sandbox of a project on this computer gets: skills, MCP servers, secrets,
//! variables and files that are given to the project, beside those that all sandboxes get.
//!
//! Each entry says itself for which projects it is (`projects`, or [`Given`] of a file). A launch
//! form starts with them ticked ([`start`]), and the sandbox keeps what was ticked then: a change
//! here is for new sandboxes only.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::json;

use crate::addon_form::{AddOnGets, AddOnGetsEntry, AddOnGetsKind, Picks};
use crate::artifact_store::{starts_with, Given};
use crate::entry_store::{self, Entry, EntryPicks};
use crate::error::{ApiError, ApiErrorCode};
use crate::project_setup::{self, ProjectSetup};
use crate::settings_store::{Settings, SettingsStore};

/// Why an entry can't be taken from one project.
const FOR_ALL: &str = "All sandboxes get it. Change that where it is listed in the library.";

fn key(project: &str) -> String {
    project_setup::key(Path::new(project))
}

fn conflict(why: String) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, why)
}

/// Everything a project can get, and what it gets now; `None`: a new project.
pub fn sheet(s: &Settings, project: Option<&str>) -> Vec<AddOnGets> {
    let project = project.map(key);
    let line = |id: &str, name: &str, about: &str, default: bool, projects: &[String]| {
        let mine = project.as_ref().is_some_and(|p| projects.contains(p));
        AddOnGetsEntry {
            id: id.into(),
            name: name.into(),
            about: (!about.is_empty()).then(|| about.into()),
            secret: false,
            given: None,
            on: default || mine,
            slot: None,
            held: default.then(|| FOR_ALL.into()),
        }
    };
    let variable = |e: &Entry, secret: bool| AddOnGetsEntry {
        secret,
        // One project gets a variable once, beside one for all.
        slot: (!e.default).then(|| e.variable.clone()),
        ..line(&e.id, &e.name, &e.variable, e.default, &e.projects)
    };
    let group = |kind, entries| AddOnGets {
        kind,
        off: None,
        entries,
    };
    let skills = s.skills.entries.iter();
    let servers = s.mcp.entries.iter();
    let secrets = s.secrets.entries.iter().map(|e| variable(e, true));
    let env = s.env.entries.iter().map(|e| variable(e, false));
    let files = s.artifacts.entries.iter().map(|e| {
        let all = e.given == Given::All;
        AddOnGetsEntry {
            on: starts_with(&e.given, project.as_deref()),
            ..line(&e.id, &e.name, "", all, &[])
        }
    });
    vec![
        group(
            AddOnGetsKind::Skills,
            skills
                .map(|e| line(&e.id, &e.name, &e.description, e.default, &e.projects))
                .collect(),
        ),
        group(
            AddOnGetsKind::Mcp,
            servers
                .map(|e| line(&e.id, &e.name, &e.description, e.default, &e.projects))
                .collect(),
        ),
        group(AddOnGetsKind::Variables, secrets.chain(env).collect()),
        group(AddOnGetsKind::Artifacts, files.collect()),
    ]
}

/// One entry of a store, as far as it matters here.
struct Target<'a> {
    name: &'a str,
    default: bool,
    projects: &'a mut Vec<String>,
}

impl Target<'_> {
    fn set(self, project: &str, on: bool) -> Result<(), ApiError> {
        if self.default {
            return Err(conflict(format!("{}: {FOR_ALL}", self.name)));
        }
        self.projects.retain(|p| p != project);
        if on {
            self.projects.push(project.into());
        }
        Ok(())
    }
}

/// Give (`true`) entries to `project` or take them away, all of `picks` or none. One that was
/// deleted meanwhile can be taken away, not given.
pub fn give(
    settings: &SettingsStore,
    desktop: &Path,
    project: &str,
    picks: &Picks,
) -> Result<(), ApiError> {
    let project = key(project);
    settings.update_with(|cur| {
        let mut next = cur.clone();
        // (What is taken first makes room for another entry with the same variable.)
        let order = [false, true].map(|on| picks.iter().filter(move |(_, o)| **o == on));
        for (id, on) in order.into_iter().flatten() {
            set(&mut next, &project, id, *on)?;
        }
        Ok(patch(&next))
    })?;
    // Its last sandbox had them, and a launch starts as that one did.
    let taken = |id: &String| picks.get(id) == Some(&false);
    project_setup::drop_picks(desktop, Path::new(&project), &taken)
}

fn set(s: &mut Settings, project: &str, id: &str, on: bool) -> Result<(), ApiError> {
    if on {
        let all = || s.env.entries.iter().chain(&s.secrets.entries);
        if let Some(e) = all().find(|e| e.id == id) {
            let mine = |o: &&Entry| !o.default && o.projects.iter().any(|p| p == project);
            let other = all().filter(mine);
            if let Some(o) = other
                .filter(|o| o.id != id)
                .find(|o| o.variable == e.variable)
            {
                return Err(conflict(format!(
                    "{} already sets {} for this project. Leave it out first",
                    o.name, e.variable
                )));
            }
        }
    }
    if let Some(e) = s.artifacts.entries.iter_mut().find(|e| e.id == id) {
        let mut projects = match &e.given {
            Given::Projects { paths } => paths.iter().map(|p| key(p)).collect(),
            _ => Vec::new(),
        };
        let target = Target {
            name: &e.name,
            default: e.given == Given::All,
            projects: &mut projects,
        };
        target.set(project, on)?;
        e.given = match projects.is_empty() {
            true => Given::Picked,
            false => Given::Projects { paths: projects },
        };
        return Ok(());
    }
    macro_rules! target {
        ($list:expr) => {
            $list.iter_mut().find(|e| e.id == id).map(|e| Target {
                name: &e.name,
                default: e.default,
                projects: &mut e.projects,
            })
        };
    }
    let target = target!(s.skills.entries)
        .or_else(|| target!(s.mcp.entries))
        .or_else(|| target!(s.env.entries))
        .or_else(|| target!(s.secrets.entries));
    match target {
        Some(target) => target.set(project, on),
        None if !on => Ok(()),
        None => Err(ApiError::new(
            ApiErrorCode::NotFound,
            "One of the chosen entries is no longer in the library",
        )),
    }
}

fn patch(s: &Settings) -> serde_json::Value {
    json!({
        "skills": { "entries": s.skills.entries },
        "mcp": { "entries": s.mcp.entries },
        "env": { "entries": s.env.entries },
        "secrets": { "entries": s.secrets.entries },
        "artifacts": { "entries": s.artifacts.entries },
    })
}

/// `project` was deleted: nothing is for it any more.
pub fn forget(settings: &SettingsStore, project: &str) -> Result<(), ApiError> {
    let its = |g: &AddOnGets| -> Vec<(String, bool)> {
        let mine = g.entries.iter().filter(|e| e.on && e.held.is_none());
        mine.map(|e| (e.id.clone(), false)).collect()
    };
    let now = settings.get();
    let picks: BTreeMap<_, _> = sheet(&now, Some(project)).iter().flat_map(its).collect();
    if picks.is_empty() {
        return Ok(());
    }
    settings.update_with(|cur| {
        let mut next = cur.clone();
        for id in picks.keys() {
            set(&mut next, &key(project), id, false)?;
        }
        Ok(patch(&next))
    })?;
    Ok(())
}

/// What a launch in `project` starts with: as its last sandbox did (`last`), and with what is
/// given to the project. (A create gives the files itself.)
pub fn start(s: &Settings, project: &str, last: Option<ProjectSetup>) -> Option<ProjectSetup> {
    let project = key(project);
    let mine = |default: bool, projects: &[String]| !default && projects.contains(&project);
    let mut next = last.clone().unwrap_or_default();
    let pick = |picks: &mut EntryPicks, id: &String| {
        if !picks.picked.contains(id) {
            picks.picked.push(id.clone());
        }
    };
    let skills = s.skills.entries.iter();
    for e in skills.filter(|e| mine(e.default, &e.projects)) {
        pick(&mut next.skills, &e.id);
    }
    for e in s
        .mcp
        .entries
        .iter()
        .filter(|e| mine(e.default, &e.projects))
    {
        pick(&mut next.mcp, &e.id);
    }
    let (env, secrets) = (&s.env.entries, &s.secrets.entries);
    let given = env.iter().chain(secrets);
    for e in given.filter(|e| mine(e.default, &e.projects)) {
        entry_store::tick(env, secrets, &mut next.picks, &e.id, true);
    }
    (last.is_some() || next != ProjectSetup::default()).then_some(next)
}

#[cfg(test)]
#[path = "project_gets_tests.rs"]
mod tests;
