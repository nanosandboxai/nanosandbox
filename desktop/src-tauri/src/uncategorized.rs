//! Sandboxes without a project. Each one works in a folder of its own in
//! `$NANOSB_HOME/uncategorized`, named after it, so its files are on this computer and
//! no two share them. The app never lists these folders as projects. One with a project
//! that starts with nothing, or with several folders, has such a folder too
//! ([`crate::sources`]). It stays when its sandbox is deleted.

use std::path::{Path, PathBuf};

use crate::error::ApiError;
use crate::home_volume::HomeChoice;
use crate::new_agent::{conflict, NewAgentReq, ProjectMode};

/// The folder of all of them.
pub fn root(home: &Path) -> PathBuf {
    home.join("uncategorized")
}

/// Whether `path` is the folder of such a sandbox.
pub fn is_in(home: &Path, path: &Path) -> bool {
    path.parent() == Some(root(home).as_path())
}

/// `req` in the folder of the sandbox `name`, which is made. Its agent's own home ends
/// with the sandbox: no other one would use it again.
pub fn request(req: &NewAgentReq, home: &Path, name: &str) -> Result<NewAgentReq, ApiError> {
    // It becomes a folder's name, so it is checked before anything else is.
    crate::validation::field_error("Name", crate::validation::name(name))?;
    let folder = root(home).join(name);
    std::fs::create_dir_all(&folder).map_err(|e| {
        conflict(format!(
            "Could not make the folder {}: {e}",
            folder.display()
        ))
    })?;
    Ok(NewAgentReq {
        name: Some(name.to_string()),
        project: Some(folder),
        project_mode: ProjectMode::Folder,
        branch: None,
        home_volume: HomeChoice::Off,
        ..req.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sandbox_without_a_project_gets_a_folder_of_its_own() {
        let home = tempfile::tempdir().unwrap();
        let req = NewAgentReq {
            agent: "claude".into(),
            branch: Some("main".into()),
            ..NewAgentReq::default()
        };
        let one = request(&req, home.path(), "claude-1").unwrap();
        let two = request(&req, home.path(), "claude-2").unwrap();
        assert!(one.works_in_folder() && one.branch.is_none());
        assert_eq!(one.home_volume, HomeChoice::Off);
        assert_ne!(one.project, two.project);
        let folder = one.project.unwrap();
        assert!(folder.is_dir() && is_in(home.path(), &folder));
        assert!(!is_in(home.path(), &root(home.path())));
        assert!(!is_in(home.path(), &home.path().join("sandboxes/claude-1")));
        // A name can't lead out of it.
        assert!(request(&req, home.path(), "../sandboxes").is_err());
        assert!(!home.path().join("sandboxes").exists());
    }
}
