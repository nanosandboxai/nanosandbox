//! `apply_one_mount` and the home, with real mounts: each test works in a
//! mount namespace of its own thread. Needs root (see `exec_agent::root_test`).

use std::os::unix::fs::{symlink, MetadataExt};
use std::path::{Path, PathBuf};

use exec_agent::tree::{open_dir, Tree, User};

use crate::{apply_one_mount, home, MountPlan};

const UID: u32 = 4242;

struct Root(PathBuf);

impl Root {
    /// A root tree on a tmpfs, the home `/home/dev` in it.
    fn new(name: &str) -> Option<(Root, Tree)> {
        if !exec_agent::root_test(name) {
            return None;
        }
        let none = std::ptr::null();
        let private = unsafe {
            libc::unshare(libc::CLONE_NEWNS) == 0
                && libc::mount(
                    none,
                    c"/".as_ptr(),
                    none,
                    libc::MS_REC | libc::MS_PRIVATE,
                    none.cast(),
                ) == 0
        };
        assert!(private, "{name}: {}", std::io::Error::last_os_error());
        let dir = std::env::temp_dir().join(format!("nsb-mnt-{name}-{}", std::process::id()));
        for d in ["root/home/dev", "root/etc", "image/home/dev"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        std::os::unix::fs::chown(dir.join("root/home/dev"), Some(UID), Some(UID)).unwrap();
        let image = open_dir(&dir.join("image")).unwrap();
        let user = User {
            uid: UID,
            gid: UID,
            home: Some("/home/dev".into()),
        };
        let tree = Tree::open(&dir.join("root"), Some(image), Some(user), |_| {}).unwrap();
        Some((Root(dir), tree))
    }

    fn at(&self, p: &str) -> PathBuf {
        self.0.join("root").join(p)
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        // The mounts go with the thread's namespace.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn plan(target: &str, kind: &str, source: Option<&Path>) -> MountPlan {
    serde_json::from_value(serde_json::json!({
        "target": target,
        "kind": kind,
        "source": source,
        "options": [],
    }))
    .unwrap()
}

fn dev(p: &Path) -> u64 {
    std::fs::symlink_metadata(p).unwrap().dev()
}

#[test]
fn a_mount_never_follows_a_link_in_the_home() {
    let Some((root, tree)) = Root::new("links") else {
        return;
    };
    let target = "/home/dev/.local/share/app";
    for (n, link) in [".local", ".local/share", ".local/share/app"]
        .iter()
        .enumerate()
    {
        let home = root.at(&format!("home/dev{n}"));
        std::fs::create_dir_all(&home).unwrap();
        std::os::unix::fs::chown(&home, Some(UID), Some(UID)).unwrap();
        let target = target.replace("/dev/", &format!("/dev{n}/"));
        let l = home.join(link);
        // The user's own folders lead to the link.
        let mut d = home.clone();
        for part in Path::new(link).parent().unwrap().components() {
            d.push(part);
            std::fs::create_dir(&d).unwrap();
            std::os::unix::fs::chown(&d, Some(UID), Some(UID)).unwrap();
        }
        symlink("/etc", &l).unwrap();
        apply_one_mount(&plan(&target, "tmpfs", None), &tree).unwrap();
        assert_ne!(
            dev(&root.at(&target[1..])),
            dev(&root.at("")),
            "{link}: mounted there"
        );
        assert_eq!(
            dev(&root.at("etc")),
            dev(&root.at("")),
            "{link}: not on /etc"
        );
        assert_eq!(
            std::fs::read_dir(root.at("etc")).unwrap().count(),
            0,
            "{link}"
        );
    }
}

#[test]
fn the_folders_of_a_mount_are_the_users() {
    let Some((root, tree)) = Root::new("owners") else {
        return;
    };
    // One an earlier build left as root's, one the image ships.
    std::fs::create_dir(root.at("home/dev/.old")).unwrap();
    for r in ["root", "image"] {
        std::fs::create_dir(root.0.join(r).join("home/dev/.shipped")).unwrap();
    }
    for t in [
        "/home/dev/.local/share/x",
        "/home/dev/.old/x",
        "/home/dev/.shipped/x",
        "/opt/x",
    ] {
        apply_one_mount(&plan(t, "tmpfs", None), &tree).unwrap();
    }
    for (p, uid) in [
        ("home/dev/.local", UID),
        ("home/dev/.local/share", UID),
        ("home/dev/.old", UID),
        ("home/dev/.shipped", 0),
        ("opt", 0),
    ] {
        assert_eq!(std::fs::metadata(root.at(p)).unwrap().uid(), uid, "{p}");
    }
}

#[test]
fn a_file_mount_covers_no_link_and_takes_no_source_out_of_its_share() {
    let Some((root, tree)) = Root::new("files") else {
        return;
    };
    // The share, a file system of its own as in a sandbox.
    apply_one_mount(&plan("/share", "tmpfs", None), &tree).unwrap();
    std::fs::write(root.at("share/conf"), "conf").unwrap();
    std::fs::write(root.at("etc/shadow"), "secret").unwrap();
    symlink(root.at("etc/shadow"), root.at("share/evil")).unwrap();
    symlink("conf", root.at("share/same")).unwrap();

    symlink("/etc/shadow", root.at("home/dev/conf")).unwrap();
    let source = root.at("share/conf");
    apply_one_mount(&plan("/home/dev/conf", "file", Some(&source)), &tree).unwrap();
    assert_eq!(
        std::fs::read_to_string(root.at("home/dev/conf")).unwrap(),
        "conf"
    );
    assert_eq!(
        std::fs::read_to_string(root.at("etc/shadow")).unwrap(),
        "secret"
    );
    assert!(!root.at("home/dev/conf").is_symlink());

    let evil = root.at("share/evil");
    let e = apply_one_mount(&plan("/home/dev/evil", "file", Some(&evil)), &tree).unwrap_err();
    assert!(e.contains("out of its share"), "{e}");
    let same = root.at("share/same");
    apply_one_mount(&plan("/home/dev/same", "file", Some(&same)), &tree).unwrap();
    assert_eq!(
        std::fs::read_to_string(root.at("home/dev/same")).unwrap(),
        "conf"
    );
}

#[test]
fn a_home_this_sandbox_made_is_the_users() {
    let Some((root, mut tree)) = Root::new("home") else {
        return;
    };
    // Created by a rootfs patch, as root.
    std::fs::create_dir(root.at("home/patched")).unwrap();
    // Shipped by the image, as root.
    for r in ["root", "image"] {
        std::fs::create_dir_all(root.0.join(r).join("home/shipped")).unwrap();
    }
    for (name, uid) in [("patched", UID), ("shipped", 0), ("new", UID)] {
        home::make_home(&mut tree, &Path::new("/home").join(name)).unwrap();
        let m = std::fs::metadata(root.at("home").join(name)).unwrap();
        assert_eq!(m.uid(), uid, "{name}");
    }
}

/// A project shared at the home itself. What is in the way of a mount is the
/// user's file on the host: it is neither removed, renamed, replaced nor
/// chowned, and only that mount fails.
#[test]
fn nothing_in_a_share_is_changed() {
    let Some((root, tree)) = Root::new("share") else {
        return;
    };
    apply_one_mount(&plan("/home/dev", "tmpfs", None), &tree).unwrap();
    let home = root.at("home/dev");
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(&home, mode).unwrap();
    std::os::unix::fs::chown(&home, Some(UID), Some(UID)).unwrap();
    std::fs::write(home.join(".codex"), "file").unwrap();
    std::fs::create_dir_all(home.join("shared/cache")).unwrap();
    std::fs::create_dir(home.join("roots")).unwrap();
    for (to, link) in [
        ("/etc", ".claude"),
        ("/gone", ".gemini"),
        ("shared", "modules"),
    ] {
        symlink(to, home.join(link)).unwrap();
    }
    let list = || {
        let mut names: Vec<_> = std::fs::read_dir(&home)
            .unwrap()
            .map(|e| e.unwrap())
            .map(|e| {
                (
                    e.file_name(),
                    e.metadata().unwrap().uid(),
                    e.file_type().unwrap(),
                )
            })
            .collect();
        names.sort_by(|a, b| a.0.cmp(&b.0));
        names
    };
    let before = list();
    for t in [".claude", ".claude/x", ".codex", ".codex/x", ".gemini"] {
        let e = apply_one_mount(&plan(&format!("/home/dev/{t}"), "tmpfs", None), &tree);
        let e = e.unwrap_err();
        assert!(
            e.contains("shared from the host") && e.contains("left as it is"),
            "{t}: {e}"
        );
    }
    // A link to a place in the same share is the project's own business.
    apply_one_mount(&plan("/home/dev/modules/cache", "tmpfs", None), &tree).unwrap();
    assert_ne!(dev(&home.join("shared/cache")), dev(&home));
    apply_one_mount(&plan("/home/dev/roots/new/x", "tmpfs", None), &tree).unwrap();
    assert_eq!(list(), before);
    // Root's folder there stays root's; in the user's, a new one is the user's.
    assert_eq!(std::fs::metadata(home.join("roots")).unwrap().uid(), 0);
    apply_one_mount(&plan("/home/dev/.local/x", "tmpfs", None), &tree).unwrap();
    assert_eq!(std::fs::metadata(home.join(".local")).unwrap().uid(), UID);
}

/// Without its source a file mount prepares nothing.
#[test]
fn a_missing_source_leaves_the_target_alone() {
    let Some((root, tree)) = Root::new("nosource") else {
        return;
    };
    std::fs::create_dir(root.at("home/dev/conf")).unwrap();
    let gone = root.at("gone");
    assert!(apply_one_mount(&plan("/home/dev/conf", "file", Some(&gone)), &tree).is_err());
    assert!(root.at("home/dev/conf").is_dir());
}

/// Only what was really mounted is given to the user: not what a refused mount
/// left in place, a read-only share, or one the host did not mark.
#[test]
fn only_mounted_and_marked_shares_are_given() {
    let Some((root, tree)) = Root::new("give") else {
        return;
    };
    apply_one_mount(&plan("/home/dev", "tmpfs", None), &tree).unwrap();
    let home = root.at("home/dev");
    std::fs::create_dir(home.join("real")).unwrap();
    symlink("/etc", home.join(".claude")).unwrap();
    std::fs::write(home.join("real/roots"), "").unwrap();
    let entry = |target: &str, give: bool, readonly: bool| {
        let mut p = plan(target, "virtiofs", None);
        (p.give, p.readonly) = (give, readonly);
        p
    };
    assert!(crate::to_give(&entry("/data", true, false)));
    for (target, give, readonly) in [
        ("/data", false, false),
        ("/data", true, true),
        ("/.nanosb/mnt/mount0", true, false),
    ] {
        assert!(!crate::to_give(&entry(target, give, readonly)), "{target}");
    }
    // Refused, so there is nothing to give, whatever the plan says.
    assert!(apply_one_mount(&plan("/home/dev/.claude", "tmpfs", None), &tree).is_err());
    // What is given is the mounted folder itself, also once another mount
    // covers its path.
    let mounted = apply_one_mount(&plan("/home/dev/real", "tmpfs", None), &tree).unwrap();
    std::fs::write(home.join("real/state"), "").unwrap();
    apply_one_mount(&plan("/home/dev/real", "tmpfs", None), &tree).unwrap();
    let inside = exec_agent::tree::proc_path(&mounted).join("state");
    assert!(inside.exists() && !home.join("real/state").exists());
}
