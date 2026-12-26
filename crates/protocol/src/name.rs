//! What may name a sandbox (a snapshot, a volume): the name becomes the folder
//! `<root>/<name>`, which is written to and deleted, so it must be one normal
//! path component. Every such path is built by [`dir_of`].

use std::path::{Path, PathBuf};

use crate::ProtocolError;

/// Whether `name` is one normal path component: not empty or blank, not `.` or
/// `..`, without `/`, `\` or control characters, and not on a drive (`C:`),
/// the same on every system. On Windows also without a dot or a space at its end,
/// which the file system leaves out (`box ` is the folder `box`, but
/// `box \state.json` is not found, so such a sandbox would look stopped and
/// empty), and without `:` (a part of another file). No folder can have such a
/// name there.
///
/// Anything else a folder can be called is let through: a sandbox with an
/// unusual name stays usable and removable. What a new sandbox of a
/// `sandbox.yml` may be called is stricter, and decided there.
pub fn is_plain_name(name: &str) -> bool {
    is_plain_on(name, cfg!(windows))
}

/// [`is_plain_name`] on Windows or not.
fn is_plain_on(name: &str, windows: bool) -> bool {
    let on_a_drive = matches!(name.as_bytes(), [d, b':', ..] if d.is_ascii_alphabetic());
    let odd_on_windows = windows && (name.contains(':') || name.ends_with(['.', ' ']));
    !(name.trim().is_empty()
        || matches!(name, "." | "..")
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
        || on_a_drive
        || odd_on_windows)
}

/// `bad_request` when `name` can't be a sandbox's ([`is_plain_name`]).
pub fn check_sandbox_name(name: &str) -> Result<(), ProtocolError> {
    if is_plain_name(name) {
        return Ok(());
    }
    Err(ProtocolError::bad_request(if name.trim().is_empty() {
        "a sandbox name cannot be empty".to_string()
    } else {
        format!(
            "{name:?} is not a sandbox name: it must be a single name, not a path (no `/`, `\\`, drive or control characters, and not `.` or `..`{})",
            match cfg!(windows) {
                true => ", nor with `:` or a dot or space at its end",
                false => "",
            }
        )
    }))
}

/// The folder of `name` under `root`. For text that is no name
/// ([`is_plain_name`]) it is a path that no file system can hold: whoever
/// forgot to check gets an error from every use of it, never `root` itself or a
/// folder elsewhere.
pub fn dir_of(root: &Path, name: &str) -> PathBuf {
    root.join(if is_plain_name(name) { name } else { "\0" })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_NAMES: &[&str] = &[
        "",
        " ",
        "\t",
        ".",
        "..",
        "../x",
        "x/..",
        "a/b",
        "a/",
        "/",
        "/etc",
        r"a\b",
        r"..\x",
        r"C:\x",
        "C:",
        "c:x",
        r"\\host\share",
        "a\0b",
        "a\nb",
    ];

    #[test]
    fn a_name_is_one_path_component() {
        for name in NO_NAMES {
            assert!(!is_plain_name(name), "{name:?}");
            let e = check_sandbox_name(name).unwrap_err();
            assert_eq!(e.code, crate::ErrorCode::BadRequest);
        }
        // Unusual, but folders of their own.
        for name in [
            "box",
            "My Box",
            "Kästchen",
            " box",
            ".hidden",
            "a..b",
            "-rf",
            "*",
            "~",
            "con",
        ] {
            assert!(
                is_plain_on(name, false) && is_plain_on(name, true),
                "{name:?}"
            );
            assert_eq!(dir_of(Path::new("r"), name), Path::new("r").join(name));
        }
        // On Windows another name of `box` or of the folder above, or no folder.
        for name in ["box.", "box ", "box. .", "...", ". .", "ab:c"] {
            assert!(is_plain_on(name, false), "{name:?}");
            assert!(!is_plain_on(name, true), "{name:?}");
            assert_eq!(is_plain_name(name), !cfg!(windows));
        }
    }

    /// Whoever forgets the check can do no harm. (Only names that stay in the
    /// temporary folder, whatever becomes of [`dir_of`].)
    #[test]
    fn the_folder_of_no_name_can_not_be_used() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("home").join("root");
        let elsewhere = tmp.path().join("elsewhere");
        for dir in [root.join("a").join("b"), elsewhere.clone()] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let elsewhere = elsewhere.to_str().unwrap();
        for name in ["", " ", ".", "..", "../x", "a/b", r"a\b", elsewhere] {
            let dir = dir_of(&root, name);
            assert!(dir.symlink_metadata().is_err(), "{name:?}");
            assert!(std::fs::create_dir_all(&dir).is_err(), "{name:?}");
            assert!(std::fs::write(dir.join("f"), "").is_err(), "{name:?}");
            assert!(std::fs::read_dir(&dir).is_err(), "{name:?}");
            assert!(std::fs::remove_dir_all(&dir).is_err(), "{name:?}");
        }
        assert!(root.join("a").join("b").is_dir() && Path::new(elsewhere).is_dir());
    }
}
