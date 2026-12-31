//! A project's saved setup: the skills, MCP servers and Secrets /
//! Environment entries its last sandbox used.
//!
//! A sandbox's own records (`sandbox-skills/`, `sandbox-mcp/`,
//! `sandbox-env/`) go when it is killed or removed, so a new sandbox for
//! the same project would start again from the store defaults. The setup is
//! kept per project instead, in `$NANOSB_HOME/desktop/project-setup.json`
//! (`{version, projects: {<project path>: ProjectSetup}}`, 0600): saved when
//! a sandbox of the project is created ([`save_request`]) and each time its
//! skills, MCP servers or entries are applied or set ([`update`]); never
//! removed by Kill. The New sandbox sheet reads it ([`get`]) to start its
//! pickers ticked the same way. Ids only, never a value. At most
//! [`MAX_PROJECTS`] projects are kept (the oldest saved go first).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::entry_store::EntryPicks;
use crate::error::ApiError;
use crate::new_agent::NewAgentReq;
use crate::sources::Sources;

/// The file, under the app's data folder.
pub const FILE: &str = "project-setup.json";
/// The format version.
pub const VERSION: u32 = 1;
/// The most projects kept.
pub const MAX_PROJECTS: usize = 200;

/// What a project's last sandbox used.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ProjectSetup {
    /// The sandbox it was last saved from.
    pub sandbox: String,
    #[serde(default)]
    pub skills: EntryPicks,
    #[serde(default)]
    pub mcp: EntryPicks,
    /// Secrets and Environment entries.
    #[serde(default)]
    pub picks: EntryPicks,
    /// The folders or the repositories it started with.
    #[serde(default)]
    pub sources: Option<Sources>,
    #[ts(type = "number")]
    pub saved_ms: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct SetupFile {
    version: u32,
    #[serde(default)]
    projects: BTreeMap<String, ProjectSetup>,
}

/// Which part of a setup changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Skills,
    Mcp,
    Picks,
}

/// The key of `project`: its full path, without a trailing `/`.
pub fn key(project: &Path) -> String {
    let s = project.to_string_lossy();
    let t = s.trim_end_matches('/');
    if t.is_empty() {
        s.into_owned()
    } else {
        t.to_string()
    }
}

fn file(desktop: &Path) -> PathBuf {
    desktop.join(FILE)
}

/// The saved file, or an empty one (missing, unreadable or another version:
/// a setup is a convenience, never a reason to fail).
fn load(desktop: &Path) -> SetupFile {
    std::fs::read(file(desktop))
        .ok()
        .and_then(|b| serde_json::from_slice::<SetupFile>(&b).ok())
        .filter(|f| f.version == VERSION)
        .unwrap_or(SetupFile {
            version: VERSION,
            projects: BTreeMap::new(),
        })
}

fn store(desktop: &Path, mut f: SetupFile) -> Result<(), ApiError> {
    while f.projects.len() > MAX_PROJECTS {
        let Some(oldest) = f
            .projects
            .iter()
            .min_by_key(|(_, s)| s.saved_ms)
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        f.projects.remove(&oldest);
    }
    let bytes = serde_json::to_vec_pretty(&f)
        .map_err(|e| ApiError::internal(format!("project setup: {e}")))?;
    crate::sandbox_skills::write_atomic_mode(&file(desktop), &bytes, 0o600)
        .map_err(|e| ApiError::internal(format!("could not save the project setup: {e}")))
}

/// The setup saved for `project`, if any.
pub fn get(desktop: &Path, project: &Path) -> Option<ProjectSetup> {
    load(desktop).projects.remove(&key(project))
}

/// Save everything a create request picked as `project`'s setup.
pub fn save_request(
    desktop: &Path,
    project: &Path,
    sandbox: &str,
    req: &NewAgentReq,
    now_ms: u64,
) -> Result<(), ApiError> {
    let mut f = load(desktop);
    f.projects.insert(
        key(project),
        ProjectSetup {
            sandbox: sandbox.to_string(),
            skills: req.skills.clone(),
            mcp: req.mcp.clone(),
            picks: req.picks.clone(),
            sources: req.sources.clone(),
            saved_ms: now_ms,
        },
    );
    store(desktop, f)
}

/// Replace one part of `project`'s setup (the rest stays as saved; a project
/// with no setup yet gets one with only that part).
pub fn update(
    desktop: &Path,
    project: &Path,
    sandbox: &str,
    part: Part,
    picks: &EntryPicks,
    now_ms: u64,
) -> Result<(), ApiError> {
    let mut f = load(desktop);
    let entry = f.projects.entry(key(project)).or_default();
    entry.sandbox = sandbox.to_string();
    entry.saved_ms = now_ms;
    match part {
        Part::Skills => entry.skills = picks.clone(),
        Part::Mcp => entry.mcp = picks.clone(),
        Part::Picks => entry.picks = picks.clone(),
    }
    store(desktop, f)
}

/// A launch in `project` no longer starts with the entries that `gone` says yes to.
pub fn drop_picks(
    desktop: &Path,
    project: &Path,
    gone: &dyn Fn(&String) -> bool,
) -> Result<(), ApiError> {
    let mut f = load(desktop);
    let Some(entry) = f.projects.get_mut(&key(project)) else {
        return Ok(());
    };
    let before = entry.clone();
    for picks in [&mut entry.skills, &mut entry.mcp, &mut entry.picks] {
        picks.picked.retain(|id| !gone(id));
    }
    if *entry == before {
        return Ok(());
    }
    store(desktop, f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picks(p: &[&str], x: &[&str]) -> EntryPicks {
        EntryPicks {
            picked: p.iter().map(|s| s.to_string()).collect(),
            excluded: x.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn req(skills: EntryPicks, mcp: EntryPicks, picks: EntryPicks) -> NewAgentReq {
        NewAgentReq {
            skills,
            mcp,
            picks,
            ..NewAgentReq::default()
        }
    }

    #[test]
    fn a_create_saves_the_projects_setup_and_a_later_apply_replaces_one_part() {
        let dir = tempfile::tempdir().unwrap();
        let project = Path::new("/work/app/");
        assert_eq!(get(dir.path(), project), None);
        save_request(
            dir.path(),
            project,
            "claude-1",
            &req(
                picks(&["s1"], &[]),
                picks(&["m1"], &["m0"]),
                picks(&["e1"], &[]),
            ),
            10,
        )
        .unwrap();
        let got = get(dir.path(), Path::new("/work/app")).unwrap();
        assert_eq!(got.skills, picks(&["s1"], &[]));
        assert_eq!(got.mcp, picks(&["m1"], &["m0"]));
        update(
            dir.path(),
            project,
            "claude-2",
            Part::Skills,
            &picks(&["s2"], &[]),
            20,
        )
        .unwrap();
        let got = get(dir.path(), project).unwrap();
        assert_eq!(got.sandbox, "claude-2");
        assert_eq!(got.skills, picks(&["s2"], &[]));
        assert_eq!(got.mcp, picks(&["m1"], &["m0"]), "the other parts stay");
        assert_eq!(got.picks, picks(&["e1"], &[]));
        assert_eq!(got.saved_ms, 20);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn a_bad_file_reads_as_empty_and_the_oldest_projects_go_first() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), b"{not json").unwrap();
        assert_eq!(get(dir.path(), Path::new("/a")), None);
        for i in 0..=MAX_PROJECTS {
            let p = PathBuf::from(format!("/p{i}"));
            update(
                dir.path(),
                &p,
                "s",
                Part::Mcp,
                &picks(&["m"], &[]),
                i as u64 + 1,
            )
            .unwrap();
        }
        assert_eq!(get(dir.path(), Path::new("/p0")), None, "the oldest went");
        assert!(get(dir.path(), Path::new("/p1")).is_some());
        assert!(get(dir.path(), &PathBuf::from(format!("/p{MAX_PROJECTS}"))).is_some());
    }
}
