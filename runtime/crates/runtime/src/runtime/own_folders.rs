//! Which of a sandbox's shared folders belong to nanosandbox: its clones, the
//! sandbox's own folders, volumes. Only those are made case-sensitive on Windows
//! (`nanosb_win_vmm::Share::case_sensitive`). A folder of the user's is left as
//! it is, as on macOS, where the guest sees the disk's own rules too: programs on
//! Windows go on finding its files by any spelling, and one that has a file open
//! stops no start.
//!
//! Compiled on every system for its tests; only the Windows driver uses it.

use std::path::{Path, PathBuf};

/// The folders that hold everything of nanosandbox's: `$NANOSB_HOME`, and the
/// `~/.nanosandbox` that earlier versions kept clones in.
pub fn homes() -> Vec<PathBuf> {
    let user = nanosb_platform::sys::user_home();
    vec![
        nanosb_platform::sys::nanosb_home(),
        user.join(".nanosandbox"),
    ]
}

/// Whether the shared folder `path` is in one of `homes`. One that can't be
/// looked at counts as the user's.
pub fn is_ours(path: &Path, homes: &[PathBuf]) -> bool {
    let real = |p: &Path| p.canonicalize().ok();
    let Some(path) = real(path) else {
        return false;
    };
    let homes = homes.iter().filter_map(|h| real(h));
    // Below it: the home itself is shared only when the user asks for it.
    homes.into_iter().any(|h| path != h && path.starts_with(h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_folders_in_a_home_of_nanosandbox_are_ours() {
        let tmp = tempfile::tempdir().unwrap();
        let (home, old) = (tmp.path().join("home"), tmp.path().join("old"));
        let homes = [home.clone(), old.clone(), tmp.path().join("missing")];
        let ours = [
            "sandboxes/web/state/.claude",
            "clones/0a/1b",
            "volumes/v/data",
        ];
        for dir in ours {
            std::fs::create_dir_all(home.join(dir)).unwrap();
            assert!(is_ours(&home.join(dir), &homes), "{dir}");
        }
        std::fs::create_dir_all(old.join("clones/x")).unwrap();
        assert!(is_ours(&old.join("clones/x"), &homes));
        for dir in ["app", "home-of-mine/clones"] {
            let dir = tmp.path().join(dir);
            std::fs::create_dir_all(&dir).unwrap();
            assert!(!is_ours(&dir, &homes), "{}", dir.display());
        }
        for dir in [home.clone(), tmp.path().to_path_buf(), home.join("gone")] {
            assert!(!is_ours(&dir, &homes), "{}", dir.display());
        }
        // The user's folder by a way through ours.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(tmp.path().join("app"), home.join("link")).unwrap();
            assert!(!is_ours(&home.join("link"), &homes));
        }
    }
}
