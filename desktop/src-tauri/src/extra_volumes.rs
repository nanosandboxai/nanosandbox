//! The extra volumes of a new sandbox: volumes of the Volumes page, each at a folder that
//! the launch form names. A shared volume has one writer at a time
//! (`docs/decisions/shared-volumes.md`): another sandbox can only read it meanwhile, as
//! it was last saved.

use nanosb_host::volumes::VolumeRegistry;
use sandbox::Mount;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// A volume that a new sandbox gets beside its home.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ExtraVolume {
    pub name: String,
    /// The folder it is at in the sandbox: a full path.
    pub path: String,
    #[serde(default)]
    pub readonly: bool,
}

/// Folders that an image starts from: with a volume in their place it would not start.
const SYSTEM: [&str; 13] = [
    "/bin", "/boot", "/dev", "/etc", "/home", "/lib", "/lib64", "/opt", "/proc", "/run", "/sbin",
    "/sys", "/usr",
];
/// The same with everything in them.
const VIRTUAL: [&str; 4] = ["/dev/", "/proc/", "/run/", "/sys/"];

/// What is wrong with the folder `path`, for a sandbox that works in `project`.
fn path_problem(path: &str, project: Option<&str>) -> Option<String> {
    let full = path.strip_prefix('/').is_some_and(|rest| {
        rest.split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.chars().any(char::is_control))
    });
    if !full {
        return Some("Type a full path such as /data.".into());
    }
    if SYSTEM.contains(&path) || VIRTUAL.iter().any(|v| path.starts_with(v)) {
        return Some(format!(
            "The sandbox needs its own {path}. Type another path, such as /data."
        ));
    }
    let within = |place: &str| path == place || path.starts_with(&format!("{place}/"));
    if path == sandbox::deploy::GUEST_HOME || project.is_some_and(within) {
        return Some("The sandbox's own files are there. Type another path.".into());
    }
    None
}

/// The mount of `extra`, or why there is none.
fn mount(extra: &ExtraVolume, volumes: &VolumeRegistry) -> Result<Mount, String> {
    let gone = |_| "This volume was deleted.".to_string();
    let info = volumes.get(&extra.name).map_err(gone)?;
    if info.managed {
        let shared = volumes.shared(&extra.name).map_err(|e| e.to_string())?;
        let (disk, at) = (shared.disk(), &extra.path);
        return Ok(nanosb_host::spec::shared_disk_mount(
            &extra.name,
            disk,
            at,
            extra.readonly,
            &[],
        ));
    }
    let dir = info
        .dir
        .ok_or("A disk image can't be added here. Copy it into a new volume first.")?;
    if !std::path::Path::new(&dir).is_dir() {
        return Err(format!("Its folder {dir} is not there."));
    }
    let mut mount = Mount::virtiofs(dir, &extra.path);
    mount.readonly = extra.readonly;
    Ok(mount)
}

/// Whether the volume can be used as `extra` wants it, now.
fn use_problem(extra: &ExtraVolume, volumes: &VolumeRegistry) -> Option<String> {
    // (A folder has any number of writers.)
    let shared = volumes.shared(&extra.name).ok()?;
    if !shared.in_use().ok()? {
        return None;
    }
    if !extra.readonly {
        return Some("It is in use, so this sandbox can only read it.".into());
    }
    let none = shared.checkpoints().ok()?.is_empty();
    none.then(|| "Nothing was saved in it yet, so there is nothing to read.".into())
}

/// The mounts of `extras` in a sandbox that works in `project`, in their order. The error
/// names the volume.
pub fn mounts(
    extras: &[ExtraVolume],
    project: Option<&str>,
    volumes: &VolumeRegistry,
) -> Result<Vec<Mount>, String> {
    let one = |(n, extra): (usize, &ExtraVolume)| {
        let before = &extras[..n];
        let made = if before.iter().any(|o| o.name == extra.name) {
            Err("It is added twice.".into())
        } else if before.iter().any(|o| o.path == extra.path) {
            Err("Another volume has this path.".into())
        } else if let Some(problem) = path_problem(&extra.path, project) {
            Err(problem)
        } else {
            mount(extra, volumes)
        };
        made.map_err(|e: String| format!("{}: {e}", extra.name))
    };
    extras.iter().enumerate().map(one).collect()
}

/// What keeps a new sandbox from having `extras` now: the first problem of each.
pub fn problems(
    extras: &[ExtraVolume],
    project: Option<&str>,
    volumes: &VolumeRegistry,
) -> Vec<String> {
    let mut out: Vec<String> = mounts(extras, project, volumes).err().into_iter().collect();
    if out.is_empty() {
        let used = |e: &ExtraVolume| Some(format!("{}: {}", e.name, use_problem(e, volumes)?));
        out.extend(extras.iter().filter_map(used));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/home/developer/shop";

    fn extra(name: &str, path: &str, readonly: bool) -> ExtraVolume {
        ExtraVolume {
            name: name.into(),
            path: path.into(),
            readonly,
        }
    }

    /// The shared volume `data`, and the folder `docs`.
    fn volumes() -> (tempfile::TempDir, VolumeRegistry) {
        let tmp = tempfile::tempdir().unwrap();
        let all = VolumeRegistry::with_root(tmp.path().join("volumes"));
        all.create_home("data", Some("/code/x"), 64 << 20).unwrap();
        let docs = tmp.path().join("docs");
        std::fs::create_dir(&docs).unwrap();
        let spec = nanosb_protocol::VolumeSpec {
            name: "docs".into(),
            dir: Some(docs.to_string_lossy().into_owned()),
            disk_image: None,
            fstype: None,
            quota_bytes: None,
            managed: false,
        };
        all.create(&spec).unwrap();
        (tmp, all)
    }

    #[test]
    fn a_volume_is_mounted_at_its_path() {
        let (tmp, all) = volumes();
        let extras = [extra("data", "/data", false), extra("docs", "/docs", true)];
        let made = mounts(&extras, Some(HOME), &all).unwrap();
        assert_eq!(made[0].volume.as_deref(), Some("data"));
        assert_eq!(made[0].host_path, all.shared("data").unwrap().disk());
        assert_eq!(
            (made[0].container_path.as_str(), made[0].readonly),
            ("/data", false)
        );
        assert_eq!(made[1].host_path, tmp.path().join("docs"));
        assert_eq!(
            (made[1].container_path.as_str(), made[1].readonly),
            ("/docs", true)
        );
        assert_eq!(made[1].volume, None);
        assert!(problems(&extras, Some(HOME), &all).is_empty());
    }

    #[test]
    fn a_path_that_cannot_be_is_said_with_the_volume() {
        let (_tmp, all) = volumes();
        let says = |path: &str| problems(&[extra("data", path, false)], Some(HOME), &all).join("");
        for path in ["", "data", "/", "/a//b", "/a/", "/a/../b", "/a/.", "/a\n"] {
            assert_eq!(
                says(path),
                "data: Type a full path such as /data.",
                "{path:?}"
            );
        }
        for path in ["/usr", "/etc", "/proc/x", "/home"] {
            assert!(says(path).contains("needs its own"), "{path:?}");
        }
        for path in ["/home/developer", HOME, "/home/developer/shop/data"] {
            assert!(says(path).contains("own files are there"), "{path:?}");
        }
        for path in ["/data", "/home/developer/shop-data", "/usr/share/x", "/a b"] {
            assert_eq!(says(path), "", "{path:?}");
        }
    }

    #[test]
    fn each_volume_and_each_path_is_there_once() {
        let (_tmp, all) = volumes();
        let says = |a, b| problems(&[a, b], None, &all).join("");
        let data = || extra("data", "/data", false);
        assert_eq!(
            says(data(), extra("data", "/b", false)),
            "data: It is added twice."
        );
        let same = says(data(), extra("docs", "/data", false));
        assert_eq!(same, "docs: Another volume has this path.");
        let gone = says(data(), extra("none", "/b", false));
        assert_eq!(gone, "none: This volume was deleted.");
    }

    #[test]
    fn a_volume_in_use_is_only_read_once_something_was_saved() {
        let (_tmp, all) = volumes();
        let says = |readonly| problems(&[extra("data", "/data", readonly)], None, &all).join("");
        let lock = all.root().join("data").join("disk.lock");
        let _vm = nanosb_platform::sys::try_lock_exclusive(&lock)
            .unwrap()
            .unwrap();
        assert_eq!(
            says(false),
            "data: It is in use, so this sandbox can only read it."
        );
        assert_eq!(
            says(true),
            "data: Nothing was saved in it yet, so there is nothing to read."
        );
    }
}
