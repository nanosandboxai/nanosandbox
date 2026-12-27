//! Which of a sandbox's shared folders belong to nanosandbox: its clones, the
//! sandbox's own folders, volumes. Only those are made case-sensitive on Windows
//! (`nanosb_win_vmm::Share::case_sensitive`). A folder of the user's is left as
//! it is, as on macOS, where the guest sees the disk's own rules too: programs on
//! Windows go on finding its files by any spelling, and one that has a file open
//! stops no start.
//!
//! Compiled on every system for its tests; only the Windows driver uses it.

use std::path::{Path, PathBuf};

use nanosb_platform::sys::home_dirs;

/// The folders that hold everything of nanosandbox's: `$NANOSB_HOME`, and the
/// `~/.nanosandbox` that earlier versions kept clones in.
pub fn homes() -> Vec<PathBuf> {
    let user = nanosb_platform::sys::user_home();
    vec![
        nanosb_platform::sys::nanosb_home(),
        user.join(".nanosandbox"),
    ]
}

/// Whether nanosandbox made the shared folder `path`, in one of `homes`. The place
/// alone does not say so: `$NANOSB_HOME` may be a folder with the user's projects
/// in it, and a project may lie in `~/.nanosandbox`. So only what looks like the
/// folder it makes under that name counts ([`home_dirs`]); anything else, or what
/// can't be looked at, is the user's.
pub fn is_ours(path: &Path, homes: &[PathBuf]) -> bool {
    let real = |p: &Path| p.canonicalize().ok();
    let Some(path) = real(path) else {
        return false;
    };
    homes.iter().filter_map(|h| real(h)).any(|home| {
        let Ok(below) = path.strip_prefix(&home) else {
            return false;
        };
        let mut names = below.iter().map(|n| n.to_string_lossy());
        let (Some(kind), Some(name)) = (names.next(), names.next()) else {
            return false;
        };
        let its = home.join(&*kind).join(&*name);
        let hex = |s: &str| s.bytes().all(|b| b.is_ascii_hexdigit());
        match &*kind {
            // One of its folders, never all of it.
            // (Both records are there before the first start; many projects have a
            // `config.json`.)
            home_dirs::SANDBOXES => {
                let recorded = |file: &str| its.join(file).is_file();
                names.next().is_some() && recorded("config.json") && recorded("deploy.json")
            }
            home_dirs::CLONES => names.next().is_some() && name.len() == 16 && hex(&name),
            home_dirs::VOLUMES => its.join("volume.json").is_file(),
            home_dirs::BUNDLES => {
                names.next().is_some() && name.len() == 36 && hex(&name.replace('-', ""))
            }
            _ => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "9da2be34-0acb-473a-b515-aad579ed1f8e";

    fn made(dir: PathBuf) -> PathBuf {
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn clones_of_earlier_versions_are_looked_for_too() {
        let homes = homes();
        assert_eq!(homes[0], nanosb_platform::sys::nanosb_home());
        assert!(homes[1].ends_with(".nanosandbox"));
    }

    #[test]
    fn what_nanosandbox_makes_in_its_home_is_ours() {
        let tmp = tempfile::tempdir().unwrap();
        let (home, old) = (tmp.path().join("home"), tmp.path().join("old"));
        let homes = [home.clone(), old.clone(), tmp.path().join("missing")];
        let sandbox = ["sandboxes/web/config.json", "sandboxes/web/deploy.json"];
        for (dir, records) in [
            ("sandboxes/web/state/.claude", &sandbox[..]),
            ("sandboxes/web/hot", &sandbox[..]),
            ("volumes/v/data", &["volumes/v/volume.json"][..]),
        ] {
            let dir = made(home.join(dir));
            for record in records {
                assert!(!is_ours(&dir, &homes), "{} without {record}", dir.display());
                std::fs::write(home.join(record), "{}").unwrap();
            }
            assert!(is_ours(&dir, &homes), "{}", dir.display());
            for record in records {
                std::fs::remove_file(home.join(record)).unwrap();
            }
        }
        for home in [&home, &old] {
            let clone = made(home.join("clones/00112233aabbccdd/1b2c3d4e"));
            assert!(is_ours(&clone, &homes));
        }
        assert!(is_ours(
            &made(home.join("bundles").join(UUID).join("ws")),
            &homes
        ));
        // One of a clone's repositories, or a folder in a volume.
        assert!(is_ours(
            &made(home.join("clones/00112233aabbccdd/1b2c/api")),
            &homes
        ));
    }

    /// `NANOSB_HOME` set to the folder where the user has the projects, or a
    /// project kept in `~/.nanosandbox`: still the user's.
    #[test]
    fn a_project_in_the_home_is_the_users() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("dev");
        let homes = [home.clone()];
        for dir in [
            "app",
            "app/sandboxes/web/state",
            "sandboxes",
            "sandboxes/my-app/src",
            "clones/my-app",
            "clones/my-app/src",
            "clones/00112233aabbccdd",
            "volumes/my-app",
            "bundles/my-app/src",
            "projects/clones/00112233aabbccdd/1b2c",
        ] {
            assert!(!is_ours(&made(home.join(dir)), &homes), "{dir}");
        }
        for dir in [home.clone(), tmp.path().to_path_buf(), home.join("gone")] {
            assert!(!is_ours(&dir, &homes), "{}", dir.display());
        }
        // By a way through ours.
        #[cfg(unix)]
        {
            let link = made(home.join("clones/00112233aabbccdd")).join("1b2c");
            std::os::unix::fs::symlink(home.join("app"), &link).unwrap();
            assert!(!is_ours(&link, &homes));
        }
    }
}
