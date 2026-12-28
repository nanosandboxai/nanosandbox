//! Single-file mounts, for every VM driver.
//!
//! virtio-fs shares folders, so a file is shared from a folder of its own
//! (`<bundle>/files/mount<n>`), and nothing beside it reaches the guest. The
//! folder is made anew on every boot: the host may have replaced the file
//! since, and the guest can write to the folder of a writable one.
//!
//! The file there is a hard link, so each side sees the other's changes, as
//! with a file bind mount. A file that the host *replaces* while the sandbox
//! runs (as most editors do) is another file from then on: the guest keeps the
//! old one until the next boot, and what it writes there is lost.

use std::io;
use std::path::{Path, PathBuf};

use crate::config::{Mount, MountType};

/// Says which process a `files` folder belongs to, for [`sweep`].
const OWNER_FILE: &str = "owner";

/// The mounts to share, with each single file's `host_path` in its folder.
#[derive(Debug, Default)]
pub struct Staged {
    pub mounts: Vec<Mount>,
    /// What the user should know: a mount left out, a copy instead of the file.
    pub notices: Vec<String>,
}

/// Whether the mount shares a single file.
pub fn is_file_mount(m: &Mount) -> bool {
    m.disk_image.is_none() && m.mount_type != MountType::Tmpfs && (m.file || m.host_path.is_file())
}

/// Put every single file among `mounts` into its folder below `root`.
///
/// Where a file cannot be hard-linked (another disk, another user's file), a
/// read-only mount gets a copy as of this boot. A writable one is an error when
/// the spec asks for a file (`file`); a plain mount that merely names one (a
/// Pod's `/etc/hosts` or termination log) is left out, and the start goes on.
pub fn stage(mounts: &[Mount], root: &Path) -> Result<Staged, String> {
    stage_with(mounts, root, |from, to| std::fs::hard_link(from, to))
}

fn stage_with(
    mounts: &[Mount],
    root: &Path,
    link: impl Fn(&Path, &Path) -> io::Result<()>,
) -> Result<Staged, String> {
    let mut out = Staged::default();
    clear(root).map_err(|e| format!("clear {}: {e}", root.display()))?;
    for m in mounts {
        if !is_file_mount(m) {
            out.mounts.push(m.clone());
            continue;
        }
        let shown = m.host_path.display();
        let file = m
            .host_path
            .canonicalize()
            .map_err(|e| format!("mount {shown}: {e}"))?;
        let name = m
            .host_path
            .file_name()
            .ok_or_else(|| format!("mount {shown}: no file name"))?;
        let dir = root.join(format!("mount{}", out.mounts.len()));
        make_private(root, &dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        let staged = dir.join(name);
        if let Err(e) = link(&file, &staged) {
            let why = format!(
                "{e}; only your own file on the same disk as {} can be shared itself",
                root.display()
            );
            if m.readonly {
                std::fs::copy(&file, &staged).map_err(|e| format!("mount {shown}: {e}"))?;
                out.notices.push(format!(
                    "{} is a copy of {shown} as of this start ({why})",
                    m.container_path
                ));
            } else if m.file {
                return Err(format!(
                    "{shown} cannot be mounted writable: {why}. Mount it read-only, or its folder"
                ));
            } else {
                let _ = std::fs::remove_dir_all(&dir);
                out.notices.push(format!(
                    "{} is not mounted: {shown} cannot be shared writable ({why})",
                    m.container_path
                ));
                continue;
            }
        }
        let mut m = m.clone();
        m.host_path = staged;
        m.file = true;
        out.mounts.push(m);
    }
    Ok(out)
}

/// Remove the staged files. A hard link or a copy must not outlive the sandbox:
/// the user may have deleted the file itself.
pub fn clear(root: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(root) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The folder for one file, in a `root` that only this user can enter.
fn make_private(root: &Path, dir: &Path) -> io::Result<()> {
    if !root.exists() {
        std::fs::create_dir_all(root)?;
        nanosb_platform::sys::restrict_to_user(root, true)?;
        std::fs::write(root.join(OWNER_FILE), std::process::id().to_string())?;
    }
    std::fs::create_dir(dir)
}

/// Clear the staged files that a crashed supervisor left in the bundles beside
/// `bundle`. Called when a sandbox boots.
pub fn sweep(bundle: &Path) {
    let Some(entries) = bundle.parent().and_then(|p| std::fs::read_dir(p).ok()) else {
        return;
    };
    for e in entries.flatten() {
        let files = files_dir(&e.path());
        let owner = std::fs::read_to_string(files.join(OWNER_FILE))
            .ok()
            .and_then(|pid| pid.trim().parse::<i32>().ok());
        if owner.is_some_and(|pid| !nanosb_platform::process::is_alive(pid)) {
            let _ = clear(&files);
        }
    }
}

/// Where the files of the sandbox with this bundle are staged.
pub fn files_dir(bundle: &Path) -> PathBuf {
    bundle.join("files")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mount(host: &Path, file: bool, readonly: bool) -> Mount {
        let mut m = Mount::bind(host, "/etc/conf");
        m.file = file;
        m.readonly = readonly;
        m
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut n: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        n.sort();
        n
    }

    #[test]
    fn a_file_is_shared_alone_and_anew_on_each_boot() {
        let d = tempfile::tempdir().unwrap();
        let root = files_dir(d.path());
        let file = d.path().join("conf");
        std::fs::write(&file, "one").unwrap();
        std::fs::write(d.path().join("secret"), "").unwrap();
        let mounts = [
            mount(d.path(), false, false),
            mount(&file, true, false),
            Mount::tmpfs("/scratch"),
        ];
        let s = stage(&mounts, &root).unwrap();
        assert!(s.notices.is_empty(), "{:?}", s.notices);
        assert_eq!(s.mounts[0].host_path, d.path(), "a folder stays");
        let staged = s.mounts[1].host_path.clone();
        assert_eq!(names(staged.parent().unwrap()), ["conf"]);
        // The same file: a change on either side shows on the other.
        std::fs::write(&staged, "guest").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "guest");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&root).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        // Replaced on the host, and something else left by the guest.
        std::fs::write(d.path().join("new"), "two").unwrap();
        std::fs::rename(d.path().join("new"), &file).unwrap();
        std::fs::create_dir(staged.with_file_name("dir")).unwrap();
        let s = stage(&mounts, &root).unwrap();
        assert_eq!(names(s.mounts[1].host_path.parent().unwrap()), ["conf"]);
        assert_eq!(std::fs::read_to_string(&staged).unwrap(), "two");
        clear(&root).unwrap();
        assert!(!root.exists() && file.exists());
    }

    /// On another file system there is no hard link.
    #[test]
    fn without_a_link_the_kind_of_mount_decides() {
        let d = tempfile::tempdir().unwrap();
        let root = files_dir(d.path());
        let file = d.path().join("conf");
        std::fs::write(&file, "x").unwrap();
        let stage = |m: Mount| {
            let folder = mount(d.path(), false, false);
            stage_with(&[m, folder], &root, |_, _| {
                Err(io::Error::from(io::ErrorKind::CrossesDevices))
            })
        };
        // Read-only: a copy, and it says so.
        let s = stage(mount(&file, true, true)).unwrap();
        assert_eq!(
            std::fs::read_to_string(&s.mounts[0].host_path).unwrap(),
            "x"
        );
        assert!(s.notices[0].contains("is a copy of"), "{:?}", s.notices);
        // A Pod's plain mount of a file: left out, the rest goes on.
        let s = stage(mount(&file, false, false)).unwrap();
        assert_eq!(s.mounts.len(), 1);
        assert_eq!(s.mounts[0].host_path, d.path());
        assert!(s.notices[0].contains("is not mounted"), "{:?}", s.notices);
        // Asked for as a file, and writable: an error that says what to do.
        let e = stage(mount(&file, true, false)).unwrap_err();
        assert!(
            e.contains("cannot be mounted writable") && e.contains("read-only"),
            "{e}"
        );
    }

    #[test]
    fn files_of_a_dead_supervisor_are_swept() {
        let d = tempfile::tempdir().unwrap();
        for (name, owner) in [("dead", "2147483600"), ("mine", ""), ("none", "x")] {
            let files = files_dir(&d.path().join(name));
            std::fs::create_dir_all(files.join("mount0")).unwrap();
            let pid = std::process::id().to_string();
            let owner = if owner.is_empty() { &pid } else { owner };
            std::fs::write(files.join(OWNER_FILE), owner).unwrap();
        }
        sweep(&d.path().join("booting"));
        assert!(!files_dir(&d.path().join("dead")).exists());
        assert!(files_dir(&d.path().join("mine")).exists());
        assert!(files_dir(&d.path().join("none")).exists());
    }
}
