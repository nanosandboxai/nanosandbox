//! Host mounts declared by sandboxes, read from each sandbox's
//! `<sandboxes_root>/<name>/config.json` (`mounts[].host_path` /
//! `container_path`). Shared by the runtime helper (refusing to remove a
//! volume a running sandbox mounts) and the desktop's Volumes view ("Mounted
//! in"). No FFI.

use std::path::{Path, PathBuf};

use crate::supervisor::client::SupervisorClient;

/// A host path some sandbox mounts at `guest_path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxMount {
    pub sandbox: String,
    pub host_path: String,
    pub guest_path: String,
}

/// The mounts in `<root>/<name>/config.json` for each of `sandboxes`
/// (missing configs are skipped; unparsable ones are skipped with a warning).
pub fn read_mounts(root: &Path, sandboxes: &[String]) -> Vec<SandboxMount> {
    let mut out = Vec::new();
    for name in sandboxes {
        let Ok(text) =
            std::fs::read_to_string(nanosb_protocol::dir_of(root, name).join("config.json"))
        else {
            continue;
        };
        let v = match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("nanosb: unreadable config.json for '{name}': {e}");
                continue;
            }
        };
        for m in v
            .get("mounts")
            .and_then(|m| m.as_array())
            .into_iter()
            .flatten()
        {
            let field = |k: &str| m.get(k).and_then(|x| x.as_str()).map(str::to_string);
            if let (Some(host_path), Some(guest_path)) =
                (field("host_path"), field("container_path"))
            {
                out.push(SandboxMount {
                    sandbox: name.clone(),
                    host_path,
                    guest_path,
                });
            }
        }
    }
    out
}

/// Names of the sandboxes under `root` whose supervisor is running (its
/// control socket answers, or its recorded state is active with a live PID),
/// sorted.
pub fn running_sandboxes(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter(|e| SupervisorClient::at(e.path()).is_running())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    names
}

/// The mounts of running sandboxes under `root` that expose `backing` (the
/// path itself or anything inside it). Both sides are canonicalised when they
/// exist, so a symlinked spelling (macOS `/var` vs `/private/var`) matches.
pub fn running_mounts_of(root: &Path, backing: &Path) -> Vec<SandboxMount> {
    let backing = canonical(backing);
    read_mounts(root, &running_sandboxes(root))
        .into_iter()
        .filter(|m| canonical(Path::new(&m.host_path)).starts_with(&backing))
        .collect()
}

/// `path` with symlinks resolved, or as given when it cannot be (missing).
fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox(root: &Path, name: &str, config: &str) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.json"), config).unwrap();
    }

    #[test]
    fn read_mounts_skips_missing_and_bad_configs() {
        let root = tempfile::tempdir().unwrap();
        sandbox(
            root.path(),
            "pg",
            r#"{"mounts":[{"host_path":"/v/pg.img","container_path":"/var/lib/pg"},{"host_path":"/x"}]}"#,
        );
        sandbox(root.path(), "bad", "not json");
        let names = ["pg", "bad", "missing"].map(String::from);
        assert_eq!(
            read_mounts(root.path(), &names),
            vec![SandboxMount {
                sandbox: "pg".into(),
                host_path: "/v/pg.img".into(),
                guest_path: "/var/lib/pg".into(),
            }]
        );
    }

    #[test]
    fn running_mounts_of_only_counts_running_sandboxes() {
        let root = tempfile::tempdir().unwrap();
        let cfg = r#"{"mounts":[{"host_path":"/v/data/sub","container_path":"/d"}]}"#;
        sandbox(root.path(), "live", cfg);
        sandbox(root.path(), "idle", cfg);
        // Each check below connects again, as to a live supervisor.
        let _live = crate::test_endpoint::serve(
            &root
                .path()
                .join("live")
                .join(nanosb_protocol::CONTROL_SOCKET_FILE),
        );
        assert_eq!(running_sandboxes(root.path()), vec!["live".to_string()]);
        let hits = running_mounts_of(root.path(), Path::new("/v/data"));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].sandbox, "live");
        assert!(running_mounts_of(root.path(), Path::new("/v/other")).is_empty());
        assert!(running_mounts_of(&root.path().join("none"), Path::new("/v")).is_empty());
    }

    /// A mount spelled through a symlink matches the real backing path, and
    /// the other way round.
    #[cfg(unix)]
    #[test]
    fn running_mounts_of_matches_through_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real");
        std::fs::create_dir_all(real.join("vol")).unwrap();
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let cfg = serde_json::json!({
            "mounts": [{"host_path": link.join("vol"), "container_path": "/d"}]
        });
        let sandboxes = root.path().join("sandboxes");
        sandbox(&sandboxes, "live", &cfg.to_string());
        let _live = std::os::unix::net::UnixListener::bind(
            sandboxes
                .join("live")
                .join(nanosb_protocol::CONTROL_SOCKET_FILE),
        )
        .unwrap();
        assert_eq!(running_mounts_of(&sandboxes, &real.join("vol")).len(), 1);
        assert_eq!(running_mounts_of(&sandboxes, &link.join("vol")).len(), 1);
        assert!(running_mounts_of(&sandboxes, &real.join("other")).is_empty());
    }
}
