//! The folders or the repositories that the last sandbox of a project worked with.
//!
//! They are kept in `$NANOSB_HOME/desktop/project-setup.json` (`{version, projects: {<project>:
//! ProjectSetup}}`, 0600), saved when a sandbox of the project is created ([`save_request`]), and
//! the launch form starts with them ([`get`]). What a sandbox gets from the library is chosen anew
//! for each one. At most [`MAX_PROJECTS`] projects are kept (the oldest saved go first).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::error::ApiError;
use crate::new_agent::NewAgentReq;
use crate::sources::Sources;

/// The file, under the app's data folder.
pub const FILE: &str = "project-setup.json";
/// The format version.
pub const VERSION: u32 = 1;
/// The most projects kept.
pub const MAX_PROJECTS: usize = 200;

/// What a project's last sandbox worked with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ProjectSetup {
    /// The sandbox it was last saved from.
    pub sandbox: String,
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

/// Save what a create request works with as `project`'s setup.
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
            sources: req.sources.clone(),
            saved_ms: now_ms,
        },
    );
    store(desktop, f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save(dir: &Path, project: &str, folder: &str, now_ms: u64) {
        let sources = Sources {
            project: Some(project.into()),
            folders: vec![folder.into()],
            ..Sources::default()
        };
        let req = NewAgentReq {
            sources: Some(sources),
            ..NewAgentReq::default()
        };
        save_request(dir, Path::new(project), "claude-1", &req, now_ms).unwrap();
    }

    #[test]
    fn a_create_saves_what_the_projects_sandbox_works_with() {
        let dir = tempfile::tempdir().unwrap();
        let saved = |project: &str| get(dir.path(), Path::new(project));
        assert_eq!(saved("/work/app"), None);
        save(dir.path(), "/work/app/", "/work/app", 10);
        save(dir.path(), "/work/app", "/work/api", 20);
        let got = saved("/work/app/").unwrap();
        assert_eq!(got.sources.unwrap().folders, ["/work/api"]);
        assert_eq!(got.saved_ms, 20);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = std::fs::metadata(dir.path().join(FILE)).unwrap();
            assert_eq!(file.permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn a_file_of_an_older_app_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let old = r#"{"version":1,"projects":{"/a":{"sandbox":"s","skills":{"picked":["x"],"excluded":[]},"saved_ms":5}}}"#;
        std::fs::write(dir.path().join(FILE), old).unwrap();
        assert_eq!(get(dir.path(), Path::new("/a")).unwrap().saved_ms, 5);
    }

    #[test]
    fn a_bad_file_reads_as_empty_and_the_oldest_projects_go_first() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), b"{not json").unwrap();
        assert_eq!(get(dir.path(), Path::new("/a")), None);
        for i in 0..=MAX_PROJECTS {
            save(dir.path(), &format!("/p{i}"), "/f", i as u64 + 1);
        }
        assert_eq!(get(dir.path(), Path::new("/p0")), None, "the oldest went");
        assert!(get(dir.path(), Path::new("/p1")).is_some());
        assert!(get(dir.path(), &PathBuf::from(format!("/p{MAX_PROJECTS}"))).is_some());
    }
}
