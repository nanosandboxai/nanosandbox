//! The runtime shipped inside the app bundle (spec §4.1).
//!
//! `scripts/desktop/bundle-sidecars.sh` packs the runtime bundle layout into
//! the app: `nanosb-runtime` and `gvproxy` as Tauri `externalBin` sidecars
//! (next to the app executable), and `libs/libkrunfw*`, `guest-bin/exec-agent`
//! and `entitlements.plist` as resources under `<resource dir>/runtime/`.
//!
//! The helper and the supervisors it starts find `gvproxy`, `libkrunfw` and
//! the exec agent under `$NANOSB_HOME` (`bin/`, `libs/`, `guest-bin/`), exactly
//! where `scripts/install.sh` and the SDK provisioner put them. So before the
//! bundled helper can be used, [`stage`] copies every bundled file that is
//! **missing** there. Existing files are never replaced: an installed runtime
//! (CLI or SDK) always wins.

use std::io;
use std::path::{Path, PathBuf};

/// The resources' root inside the app's resource directory.
pub const RESOURCE_SUBDIR: &str = "runtime";

/// Copy the bundled runtime dependencies that `nanosb_home` lacks.
///
/// * `sidecar_dir` holds the `gvproxy` sidecar (the app executable's dir).
/// * `resources` is `<resource dir>/runtime` (`libs/`, `guest-bin/`,
///   `entitlements.plist`).
///
/// Returns the files it created. A source that is absent is skipped (a dev
/// build has no bundle); a copy failure is an error and leaves no partial file.
pub fn stage(sidecar_dir: &Path, resources: &Path, nanosb_home: &Path) -> io::Result<Vec<PathBuf>> {
    let mut plan: Vec<(PathBuf, PathBuf)> = vec![
        (sidecar_dir.join("gvproxy"), nanosb_home.join("bin/gvproxy")),
        (
            resources.join("guest-bin/exec-agent"),
            nanosb_home.join("guest-bin/exec-agent"),
        ),
        (
            resources.join("entitlements.plist"),
            nanosb_home.join("entitlements.plist"),
        ),
    ];
    if let Ok(entries) = std::fs::read_dir(resources.join("libs")) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("libkrunfw") {
                plan.push((entry.path(), nanosb_home.join("libs").join(name)));
            }
        }
    }

    let mut staged = Vec::new();
    for (src, dst) in plan {
        if !src.is_file() || dst.symlink_metadata().is_ok() {
            continue;
        }
        copy_atomic(&src, &dst)?;
        staged.push(dst);
    }
    Ok(staged)
}

/// Copy `src` to `dst` via a temp file + rename, so a reader never sees a
/// half-written binary. Permissions (the executable bit) are copied too.
fn copy_atomic(src: &Path, dst: &Path) -> io::Result<()> {
    let dir = dst
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no parent dir"))?;
    std::fs::create_dir_all(dir)?;
    let name = dst.file_name().unwrap_or_default().to_string_lossy();
    let tmp = dir.join(format!(".{name}.staging-{}", std::process::id()));
    let result = std::fs::copy(src, &tmp).and_then(|_| std::fs::rename(&tmp, dst));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn write(path: &Path, body: &str, mode: u32) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn bundle(root: &Path) -> (PathBuf, PathBuf) {
        let sidecars = root.join("MacOS");
        let res = root.join("Resources").join(RESOURCE_SUBDIR);
        write(&sidecars.join("nanosb-runtime"), "helper", 0o755);
        write(&sidecars.join("gvproxy"), "gvproxy", 0o755);
        write(&res.join("libs/libkrunfw.5.dylib"), "fw", 0o644);
        write(&res.join("guest-bin/exec-agent"), "agent", 0o755);
        write(&res.join("entitlements.plist"), "plist", 0o644);
        (sidecars, res)
    }

    #[test]
    fn stages_the_runtime_layout_into_an_empty_home() {
        let tmp = tempfile::tempdir().unwrap();
        let (sidecars, res) = bundle(tmp.path());
        let home = tmp.path().join("home");

        let mut staged = stage(&sidecars, &res, &home).unwrap();
        staged.sort();

        let mut want = vec![
            home.join("bin/gvproxy"),
            home.join("entitlements.plist"),
            home.join("guest-bin/exec-agent"),
            home.join("libs/libkrunfw.5.dylib"),
        ];
        want.sort();
        assert_eq!(staged, want);
        assert_eq!(
            std::fs::read_to_string(home.join("libs/libkrunfw.5.dylib")).unwrap(),
            "fw"
        );
        let mode = std::fs::metadata(home.join("guest-bin/exec-agent"))
            .unwrap()
            .permissions()
            .mode();
        assert_ne!(mode & 0o111, 0, "exec-agent stays executable");
        // The helper itself runs from the bundle; it is never copied out.
        assert!(!home.join("bin/nanosb-runtime").exists());
        // No temp files left behind.
        let leftovers: Vec<_> = std::fs::read_dir(home.join("bin"))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains("staging"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn never_replaces_an_installed_runtime() {
        let tmp = tempfile::tempdir().unwrap();
        let (sidecars, res) = bundle(tmp.path());
        let home = tmp.path().join("home");
        write(&home.join("bin/gvproxy"), "installed", 0o755);
        write(&home.join("libs/libkrunfw.5.dylib"), "installed", 0o644);

        let staged = stage(&sidecars, &res, &home).unwrap();

        assert!(!staged.contains(&home.join("bin/gvproxy")));
        assert!(!staged.contains(&home.join("libs/libkrunfw.5.dylib")));
        assert_eq!(
            std::fs::read_to_string(home.join("bin/gvproxy")).unwrap(),
            "installed"
        );
        assert_eq!(
            std::fs::read_to_string(home.join("libs/libkrunfw.5.dylib")).unwrap(),
            "installed"
        );
        assert!(staged.contains(&home.join("guest-bin/exec-agent")));
    }

    #[test]
    fn a_dev_build_without_a_bundle_stages_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let staged = stage(&tmp.path().join("none"), &tmp.path().join("none"), &home).unwrap();
        assert!(staged.is_empty());
        assert!(!home.exists());
    }
}
