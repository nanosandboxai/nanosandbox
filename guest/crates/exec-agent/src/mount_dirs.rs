//! Directories created in the workload user's home to mount something on.
//!
//! `exec-agent boot` mounts shares such as
//! `/home/developer/.local/share/opencode` as root. The directories it has to
//! create on the way (`.local`, `.local/share`) belong to the workload user,
//! or a program running as that user cannot create anything beside the mount.
//! A directory the image ships keeps its owner, and nothing is created or
//! given away through a symlink: a link in the home may lead out of it.

use std::io;
use std::path::{Component, Path, PathBuf};

/// The directories leading to `targets` (each target included) that the image
/// mounted at `image` does not have. A path that meets a symlink or a file in
/// the image is the image's own business and is left out.
pub fn missing_from_image(image: &Path, targets: &[String]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for t in targets {
        let target = Path::new(t);
        if !target.is_absolute() || !is_plain(target) {
            continue;
        }
        let mut in_image = image.to_path_buf();
        let mut guest = PathBuf::from("/");
        let mut missing = false;
        for c in target.components().skip(1) {
            in_image.push(c);
            guest.push(c);
            if !missing {
                match std::fs::symlink_metadata(&in_image) {
                    Ok(m) if m.is_dir() => continue,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => missing = true,
                    _ => break,
                }
            }
            if !out.contains(&guest) {
                out.push(guest.clone());
            }
        }
    }
    out
}

/// Create the missing directories from `home` down to `dir`, calling
/// `give(path, true)` for each one created and `give(path, false)` for each
/// one that exists and is listed in `ours` (made by an earlier boot, see
/// [`missing_from_image`]). Does nothing for a `dir` outside `home`, and stops
/// at a symlink or a file.
pub fn create_in_home(
    home: &Path,
    dir: &Path,
    ours: &[PathBuf],
    give: &mut dyn FnMut(&Path, bool) -> io::Result<()>,
) -> io::Result<()> {
    let Ok(rest) = dir.strip_prefix(home) else {
        return Ok(());
    };
    if !is_plain(dir) || !home.is_dir() {
        return Ok(());
    }
    let mut cur = home.to_path_buf();
    for c in rest.components() {
        cur.push(c);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.is_dir() => {
                if ours.contains(&cur) {
                    give(&cur, false)?;
                }
            }
            Ok(_) => return Ok(()),
            Err(_) => {
                std::fs::create_dir(&cur)?;
                give(&cur, true)?;
            }
        }
    }
    Ok(())
}

/// No `..`: such a path can leave the home it starts with.
fn is_plain(p: &Path) -> bool {
    p.components().all(|c| !matches!(c, Component::ParentDir))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(PathBuf);
    impl Tmp {
        fn new(name: &str) -> Tmp {
            let d = std::env::temp_dir().join(format!("nsb-md-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Tmp(d)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn run(home: &Path, dir: &Path, ours: &[PathBuf]) -> Vec<(PathBuf, bool)> {
        let mut given = Vec::new();
        create_in_home(home, dir, ours, &mut |p, created| {
            given.push((p.to_path_buf(), created));
            Ok(())
        })
        .unwrap();
        given
    }

    #[test]
    fn created_parents_are_given_and_shipped_ones_are_not() {
        let t = Tmp::new("parents");
        let home = t.0.join("home");
        std::fs::create_dir_all(home.join(".local")).unwrap(); // shipped
        let dir = home.join(".local/share/opencode");
        assert_eq!(
            run(&home, &dir, &[]),
            vec![(home.join(".local/share"), true), (dir.clone(), true)]
        );
        assert!(dir.is_dir());
        // Next boot: everything exists, nothing is given again...
        assert_eq!(run(&home, &dir, &[]), vec![]);
        // ...except what an earlier boot made (not in the image).
        assert_eq!(
            run(&home, &dir, &[home.join(".local/share")]),
            vec![(home.join(".local/share"), false)]
        );
    }

    #[test]
    fn outside_the_home_nothing_happens() {
        let t = Tmp::new("outside");
        let home = t.0.join("home");
        std::fs::create_dir_all(&home).unwrap();
        for d in [t.0.join("data/x"), home.join("../data/x")] {
            assert_eq!(run(&home, &d, &[]), vec![]);
        }
        assert!(!t.0.join("data").exists());
        // The home itself is not touched, nor is a home that is missing.
        assert_eq!(run(&home, &home, &[home.clone()]), vec![]);
        let none = t.0.join("none");
        assert_eq!(run(&none, &none.join("a"), &[]), vec![]);
        assert!(!none.exists());
    }

    #[test]
    fn a_link_or_a_file_in_the_home_is_not_followed() {
        let t = Tmp::new("links");
        let home = t.0.join("home");
        let out = t.0.join("out");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        std::os::unix::fs::symlink(&out, home.join(".local")).unwrap();
        std::fs::write(home.join("file"), "").unwrap();
        let ours = [home.join(".local"), home.join("file")];
        assert_eq!(run(&home, &home.join(".local/share/x"), &ours), vec![]);
        assert_eq!(run(&home, &home.join("file/x"), &ours), vec![]);
        assert!(!out.join("share").exists());
    }

    #[test]
    fn a_failed_give_is_reported() {
        let t = Tmp::new("fail");
        let e = create_in_home(&t.0, &t.0.join("a/b"), &[], &mut |_, _| {
            Err(io::Error::other("no"))
        })
        .unwrap_err();
        assert_eq!(e.to_string(), "no");
        let a = [t.0.join("a")];
        assert!(create_in_home(&t.0, &a[0], &a, &mut |_, _| Err(io::Error::other("no"))).is_err());
    }

    #[test]
    fn what_the_image_lacks() {
        let t = Tmp::new("image");
        let img = &t.0;
        std::fs::create_dir_all(img.join("home/dev")).unwrap();
        std::fs::create_dir_all(img.join("data")).unwrap();
        std::os::unix::fs::symlink("/data", img.join("home/dev/link")).unwrap();
        std::fs::write(img.join("home/dev/f"), "").unwrap();
        let got = missing_from_image(
            img,
            &[
                "/home/dev/.local/share/a".into(),
                "/home/dev/.local/state".into(),
                "/home/dev/link/x".into(),
                "/home/dev/f/x".into(),
                "/data".into(),
                "/home/dev/../x".into(),
                "relative".into(),
            ],
        );
        let want: Vec<PathBuf> = [
            "/home/dev/.local",
            "/home/dev/.local/share",
            "/home/dev/.local/share/a",
            "/home/dev/.local/state",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        assert_eq!(got, want);
    }
}
