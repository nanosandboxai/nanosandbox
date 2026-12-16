//! Rootfs patches and named scripts, applied to a root directory.
//!
//! A directory root (macOS/Linux dir mode) gets them on the host before boot;
//! a disk-mode root gets them in the guest (`exec-agent boot`), on the merged
//! overlay before it becomes `/`. Both use this code.

use crate::RootfsPatchConfig;
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

/// Where named scripts land, relative to the root.
pub const SCRIPTS_DIR: &str = ".nanosb/scripts";

/// Join a guest path onto `root`, rejecting any `..` component that would
/// escape it.
pub fn root_join(root: &Path, guest_path: &str) -> Result<PathBuf, String> {
    let p = Path::new(guest_path);
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!("path escapes rootfs: '{guest_path}'"));
    }
    let rel = p.strip_prefix("/").unwrap_or(p);
    Ok(root.join(rel))
}

fn chmod(target: &Path, mode: Option<u32>) -> Result<(), String> {
    if let Some(m) = mode {
        std::fs::set_permissions(target, std::fs::Permissions::from_mode(m))
            .map_err(|e| format!("chmod {}: {e}", target.display()))?;
    }
    Ok(())
}

/// Apply `patches` to the root at `root`, in order.
///
/// Ops: `Mkdir`, `Text`, `CopyFile`, `CopyDir`, `Remove`; paths in the root are
/// confined to it, `from` paths are read as given. `missing_ok` makes a
/// `Remove` of a path that is already gone succeed: a disk-mode root keeps
/// its writes across boots and gets the patches again on every boot.
pub fn apply(root: &Path, patches: &[RootfsPatchConfig], missing_ok: bool) -> Result<(), String> {
    for patch in patches {
        match patch {
            RootfsPatchConfig::Mkdir { path, mode } => {
                let target = root_join(root, path)?;
                std::fs::create_dir_all(&target)
                    .map_err(|e| format!("mkdir {}: {e}", target.display()))?;
                chmod(&target, *mode)?;
            }
            RootfsPatchConfig::Text {
                path,
                content,
                mode,
            } => {
                let target = root_join(root, path)?;
                std::fs::create_dir_all(target.parent().unwrap_or(root))
                    .map_err(|e| format!("mkdir {}: {e}", target.display()))?;
                std::fs::write(&target, content)
                    .map_err(|e| format!("write {}: {e}", target.display()))?;
                chmod(&target, *mode)?;
            }
            RootfsPatchConfig::CopyFile { from, to, mode } => {
                let target = root_join(root, to)?;
                std::fs::create_dir_all(target.parent().unwrap_or(root))
                    .map_err(|e| format!("mkdir {}: {e}", target.display()))?;
                std::fs::copy(Path::new(from), &target)
                    .map_err(|e| format!("copy {from} -> {}: {e}", target.display()))?;
                chmod(&target, *mode)?;
            }
            RootfsPatchConfig::CopyDir { from, to } => {
                let target = root_join(root, to)?;
                copy_dir_recursive(Path::new(from), &target)
                    .map_err(|e| format!("copy dir {from} -> {}: {e}", target.display()))?;
            }
            RootfsPatchConfig::Remove { path, recursive } => {
                let target = root_join(root, path)?;
                let r = if *recursive {
                    std::fs::remove_dir_all(&target)
                } else {
                    std::fs::remove_file(&target)
                };
                match r {
                    Ok(()) => {}
                    Err(e) if missing_ok && e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(format!("remove {}: {e}", target.display())),
                }
            }
        }
    }
    Ok(())
}

/// Write the named scripts to `<root>/.nanosb/scripts/<name>` (mode 0755).
pub fn write_scripts(root: &Path, scripts: &HashMap<String, String>) -> Result<(), String> {
    let dir = root.join(SCRIPTS_DIR);
    std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
    for (name, content) in scripts {
        if name.is_empty() || name.contains('/') || name == "." || name == ".." {
            return Err(format!("invalid script name '{name}'"));
        }
        let path = dir.join(name);
        std::fs::write(&path, content).map_err(|e| format!("write {}: {e}", path.display()))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("chmod {}: {e}", path.display()))?;
    }
    Ok(())
}

/// Copy a directory tree, keeping symlinks as symlinks.
pub fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let ty = entry.file_type().map_err(|e| e.to_string())?;
        let to = dst.join(entry.file_name());
        if ty.is_symlink() {
            let target = std::fs::read_link(entry.path()).map_err(|e| e.to_string())?;
            let _ = std::fs::remove_file(&to);
            std::os::unix::fs::symlink(&target, &to).map_err(|e| e.to_string())?;
        } else if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), &to).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Stage the host-side sources of `CopyFile`/`CopyDir` patches for a guest
/// that applies them: each source is copied to `<stage_dir>/<n>` and the
/// patch's `from` becomes `<guest_stage_dir>/<n>`. Other patches pass
/// through unchanged.
pub fn stage(
    patches: &[RootfsPatchConfig],
    stage_dir: &Path,
    guest_stage_dir: &str,
) -> Result<Vec<RootfsPatchConfig>, String> {
    let mut out = Vec::with_capacity(patches.len());
    for (n, patch) in patches.iter().enumerate() {
        let staged = || -> Result<(PathBuf, String), String> {
            std::fs::create_dir_all(stage_dir)
                .map_err(|e| format!("mkdir {}: {e}", stage_dir.display()))?;
            Ok((
                stage_dir.join(n.to_string()),
                format!("{guest_stage_dir}/{n}"),
            ))
        };
        out.push(match patch {
            RootfsPatchConfig::CopyFile { from, to, mode } => {
                let (host, guest) = staged()?;
                std::fs::copy(from, &host)
                    .map_err(|e| format!("stage {from} -> {}: {e}", host.display()))?;
                RootfsPatchConfig::CopyFile {
                    from: guest,
                    to: to.clone(),
                    mode: *mode,
                }
            }
            RootfsPatchConfig::CopyDir { from, to } => {
                let (host, guest) = staged()?;
                copy_dir_recursive(Path::new(from), &host)
                    .map_err(|e| format!("stage dir {from} -> {}: {e}", host.display()))?;
                RootfsPatchConfig::CopyDir {
                    from: guest,
                    to: to.clone(),
                }
            }
            other => other.clone(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_escape() {
        let d = tempfile::tempdir().unwrap();
        assert!(root_join(d.path(), "/../etc").is_err());
        assert_eq!(
            root_join(d.path(), "/etc/x").unwrap(),
            d.path().join("etc/x")
        );
    }

    #[test]
    fn remove_missing_ok_only_when_asked() {
        let d = tempfile::tempdir().unwrap();
        let rm = [RootfsPatchConfig::Remove {
            path: "/gone".into(),
            recursive: false,
        }];
        assert!(apply(d.path(), &rm, false).is_err());
        apply(d.path(), &rm, true).unwrap();
    }

    #[test]
    fn staged_copies_apply_from_the_stage() {
        let host = tempfile::tempdir().unwrap();
        std::fs::write(host.path().join("f"), "file").unwrap();
        std::fs::create_dir_all(host.path().join("d/sub")).unwrap();
        std::fs::write(host.path().join("d/sub/g"), "dir").unwrap();
        let patches = vec![
            RootfsPatchConfig::Mkdir {
                path: "/a".into(),
                mode: None,
            },
            RootfsPatchConfig::CopyFile {
                from: host.path().join("f").to_string_lossy().into_owned(),
                to: "/a/f".into(),
                mode: Some(0o640),
            },
            RootfsPatchConfig::CopyDir {
                from: host.path().join("d").to_string_lossy().into_owned(),
                to: "/a/d".into(),
            },
        ];
        // The "guest" sees the stage dir at the same path here.
        let stage_dir = host.path().join("stage");
        let guest = stage_dir.to_string_lossy().into_owned();
        let staged = stage(&patches, &stage_dir, &guest).unwrap();
        match &staged[1] {
            RootfsPatchConfig::CopyFile { from, .. } => assert_eq!(from, &format!("{guest}/1")),
            p => panic!("{p:?}"),
        }
        let root = tempfile::tempdir().unwrap();
        apply(root.path(), &staged, true).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.path().join("a/f")).unwrap(),
            "file"
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join("a/d/sub/g")).unwrap(),
            "dir"
        );
        let mode = std::fs::metadata(root.path().join("a/f"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o640);
    }

    #[test]
    fn scripts_are_executable_and_names_checked() {
        let root = tempfile::tempdir().unwrap();
        let mut s = HashMap::new();
        s.insert("hi".to_string(), "#!/bin/sh\necho hi\n".to_string());
        write_scripts(root.path(), &s).unwrap();
        let m = std::fs::metadata(root.path().join(SCRIPTS_DIR).join("hi")).unwrap();
        assert_eq!(m.permissions().mode() & 0o777, 0o755);
        s.insert("../x".to_string(), String::new());
        assert!(write_scripts(root.path(), &s).is_err());
    }
}
