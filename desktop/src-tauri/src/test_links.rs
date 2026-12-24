//! Tests: links on Windows, for the link-refusal tests' Windows variants.
//!
//! A junction (`mklink /J`) needs no privilege, so it stands in for every
//! directory link (and, placed where a file is expected, for "a link at the
//! target"). A file symlink needs `SeCreateSymbolicLinkPrivilege` (Developer
//! Mode or an elevated token): [`file_link`] returns `false` when this user
//! may not create one, and the caller then relies on the junction case.

use std::path::Path;

/// A junction at `link` to the folder `target` (`cmd /C mklink /J`, which
/// takes `\` separators only).
pub fn junction(target: &Path, link: &Path) {
    let back = |p: &Path| p.to_string_lossy().replace('/', "\\");
    let st = std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(back(link))
        .arg(back(target))
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(st.success(), "mklink /J {} failed: {st}", link.display());
    assert!(std::fs::symlink_metadata(link)
        .unwrap()
        .file_type()
        .is_symlink());
}

/// A file symlink at `link` to `target`; `false` when this user may not
/// create symlinks (`ERROR_PRIVILEGE_NOT_HELD`).
pub fn file_link(target: &Path, link: &Path) -> bool {
    match std::os::windows::fs::symlink_file(target, link) {
        Ok(()) => true,
        Err(e) if e.raw_os_error() == Some(1314) => {
            eprintln!("symlinks not permitted for this user ({e}); the junction case covers it");
            false
        }
        Err(e) => panic!("symlink_file {}: {e}", link.display()),
    }
}
