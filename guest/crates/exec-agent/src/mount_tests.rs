//! `apply_one_mount` and the home, with real mounts: each test works in a
//! mount namespace of its own thread. Needs root (see `exec_agent::root_test`).

use std::os::unix::fs::{symlink, MetadataExt};
use std::path::{Path, PathBuf};

use exec_agent::tree::{open_dir, Tree, User};

use crate::{home, MountPlan};

const UID: u32 = 4242;

/// [`crate::apply_one_mount`] of a mount without folders on top.
fn apply_one_mount(plan: &MountPlan, tree: &Tree) -> Result<std::os::fd::OwnedFd, String> {
    let mut on_top = Vec::new();
    let mounted = crate::apply_one_mount(plan, tree, &mut on_top)?;
    assert!(on_top.is_empty());
    Ok(mounted)
}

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
    symlink(root.at("etc/shadow"), root.at("share/link")).unwrap();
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

    let link = root.at("share/link");
    let e = apply_one_mount(&plan("/home/dev/link", "file", Some(&link)), &tree).unwrap_err();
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

fn owner(p: &Path) -> (u32, u32) {
    let m = std::fs::symlink_metadata(p).unwrap();
    (m.uid(), m.gid())
}

/// A share as the Windows driver plans it (a tmpfs here), mounted, with files
/// in it, and then walked as at the end of the boot.
fn windows_share(
    root: &Root,
    tree: &Tree,
    name: &str,
    change: impl FnOnce(&mut MountPlan),
) -> PathBuf {
    let target = format!("/{name}");
    let at = root.at(name);
    let mut p = plan(&target, "tmpfs", None);
    (p.give, p.give_root) = (true, true);
    change(&mut p);
    let mounted = apply_one_mount(&p, tree).unwrap();
    if !p.readonly {
        std::fs::write(at.join("roots"), "").unwrap();
        std::fs::write(at.join("other"), "").unwrap();
        std::os::unix::fs::chown(at.join("other"), Some(77), Some(78)).unwrap();
    }
    let given = crate::Given {
        mounted,
        uid: p.uid,
        gid: p.gid,
    };
    crate::boot::give_shares(&[given], UID, UID);
    at
}

/// The root of a Windows share gets the spec's owner, else the user, whoever
/// had it, and the walk after it keeps that. What another owner is stored for
/// stays as it is.
#[test]
fn the_root_of_a_windows_share_is_given_whoever_had_it() {
    let Some((root, tree)) = Root::new("shareroot") else {
        return;
    };
    let had = |p: &mut MountPlan, o: &str| p.options = vec![format!("uid={o},gid={o}")];
    for (n, uid, gid, want) in [
        (0, None, None, (UID, UID)),
        (1, None, Some(20), (UID, 20)),
        (2, Some(33), None, (33, UID)),
        (3, Some(0), Some(0), (0, 0)),
        (4, Some(0), None, (0, UID)),
    ] {
        for before in ["0", "1000"] {
            let at = windows_share(&root, &tree, &format!("s{n}-{before}"), |p| {
                had(p, before);
                (p.uid, p.gid) = (uid, gid);
            });
            assert_eq!(owner(&at), want, "{uid:?} {gid:?}, was {before}");
            assert_eq!(owner(&at.join("roots")), want, "{uid:?} {gid:?}");
            assert_eq!(owner(&at.join("other")), (77, 78));
        }
    }
    // Not asked for (macOS, Linux, an older host): only what is root's.
    let at = windows_share(&root, &tree, "unasked", |p| {
        had(p, "1000");
        p.give_root = false;
    });
    assert_eq!(owner(&at), (1000, 1000));
    // Read-only, and the runtime's own folders that are open to the user.
    let at = windows_share(&root, &tree, "ro", |p| {
        had(p, "1000");
        p.readonly = true;
    });
    assert_eq!(owner(&at), (1000, 1000));
    let mut p = plan("/.nanosb/mnt/mount0", "tmpfs", None);
    p.give_root = true;
    apply_one_mount(&p, &tree).unwrap();
    assert_eq!(owner(&root.at(".nanosb/mnt/mount0")), (0, 0));
}

/// The root is given by the mount itself, before the walk and before anything
/// can look its files up; without a workload user only the spec counts.
#[test]
fn a_share_root_is_given_by_its_mount() {
    let Some((root, mut tree)) = Root::new("sharefirst") else {
        return;
    };
    let mut p = plan("/a", "tmpfs", None);
    p.give_root = true;
    apply_one_mount(&p, &tree).unwrap();
    assert_eq!(owner(&root.at("a")), (UID, UID));
    tree.user = None;
    p.target = "/b".into();
    p.options = vec!["uid=1000,gid=1000".into()];
    apply_one_mount(&p, &tree).unwrap();
    assert_eq!(owner(&root.at("b")), (1000, 1000));
    p.target = "/c".into();
    p.uid = Some(0);
    apply_one_mount(&p, &tree).unwrap();
    assert_eq!(owner(&root.at("c")), (0, 1000));
}

/// A share's root that cannot be given away (mounted read-only here, which the
/// plan does not say) is a notice; the mount stands.
#[test]
fn a_root_that_cannot_be_given_is_only_a_notice() {
    let Some((root, tree)) = Root::new("nochown") else {
        return;
    };
    let mut p = plan("/refused", "tmpfs", None);
    p.give_root = true;
    p.options = vec!["ro".into()];
    let mounted = apply_one_mount(&p, &tree).expect("the mount itself");
    assert_eq!(exec_agent::tree::stat(&mounted).unwrap().st_uid, 0);
    assert_ne!(dev(&root.at("refused")), dev(&root.at("")));
    let notices = crate::NOTICES.lock().unwrap();
    let ours = notices.iter().filter(|n| n.contains("/refused"));
    assert_eq!(ours.count(), 1, "{notices:?}");
}

/// A link where the staging folder belongs is refused, and what it leads to
/// stays as it is.
#[test]
fn a_link_is_not_closed_instead_of_the_staging_folder() {
    let Some((root, tree)) = Root::new("staginglink") else {
        return;
    };
    let etc = std::fs::metadata(root.at("etc")).unwrap().mode();
    std::fs::create_dir(root.at(".nanosb")).unwrap();
    symlink("/etc", root.at(".nanosb/mnt")).unwrap();
    assert!(crate::close_staging(&tree).is_err());
    assert_eq!(std::fs::metadata(root.at("etc")).unwrap().mode(), etc);
}

/// What a live mount gives away: the folder whoever has it, root's entries
/// below it, nothing through a link and nothing beside it.
#[test]
fn a_live_mount_is_given_and_nothing_else() {
    let Some((root, tree)) = Root::new("live") else {
        return;
    };
    // One file system, as a share is; an overlay has a device for each layer.
    apply_one_mount(&plan("/hot", "tmpfs", None), &tree).unwrap();
    let hot = root.at("hot");
    std::fs::create_dir_all(hot.join("m0/a/b")).unwrap();
    std::fs::create_dir(hot.join("m1")).unwrap();
    for f in ["m0/a/b/roots", "m0/other", "m1/file", "m1/beside"] {
        std::fs::write(hot.join(f), "").unwrap();
    }
    let chown = std::os::unix::fs::chown;
    chown(hot.join("m0"), Some(77), Some(77)).unwrap();
    chown(hot.join("m0/other"), Some(77), Some(77)).unwrap();
    symlink(hot.join("m1"), hot.join("m0/link")).unwrap();
    let give = |p: &str, uid: &str, gid: &str| {
        let p = hot.join(p).to_string_lossy().into_owned();
        crate::give(&[p, uid.into(), gid.into()])
    };
    let id = UID.to_string();
    give("m0", &id, &id).unwrap();
    for p in ["m0", "m0/a", "m0/a/b", "m0/a/b/roots"] {
        assert_eq!(owner(&hot.join(p)), (UID, UID), "{p}");
    }
    assert_eq!(owner(&hot.join("m0/other")), (77, 77));
    for p in ["", "m0/link", "m1", "m1/file"] {
        assert_eq!(owner(&hot.join(p)), (0, 0), "{p}");
    }
    // A single file, without its folder. A link is not followed.
    give("m0/link", &id, &id).unwrap();
    assert_eq!(owner(&hot.join("m1")), (0, 0));
    give("m1/file", &id, "5").unwrap();
    assert_eq!(owner(&hot.join("m1/file")), (UID, 5));
    assert_eq!(owner(&hot.join("m1/beside")), (0, 0));
    assert_eq!(owner(&hot.join("m1")), (0, 0));
    assert!(give("gone", "-", "-").is_err() && give("m1", "x", "-").is_err());
}

/// A plan without the field, as macOS, Linux and older hosts send it.
#[test]
fn a_plan_without_the_field_gives_no_root() {
    let p = plan("/data", "virtiofs", None);
    let parent = open_dir(Path::new("/")).unwrap();
    assert!(!p.give_root && !crate::gives_root(&p, &parent));
}

/// A single file is shared from a folder of its own that no user can reach by
/// path. So that folder can be the user's, and the file works at its target.
#[test]
fn the_folder_of_a_single_file_is_closed_and_the_users() {
    let Some((root, tree)) = Root::new("staging") else {
        return;
    };
    crate::close_staging(&tree).unwrap();
    let staging = root.at(".nanosb/mnt");
    let mode = std::fs::metadata(&staging).unwrap().mode();
    assert_eq!((mode & 0o7777, owner(&staging)), (0o700, (0, 0)));
    let mut share = plan("/.nanosb/mnt/mount0", "tmpfs", None);
    share.give_root = true;
    apply_one_mount(&share, &tree).unwrap();
    assert_eq!(owner(&staging.join("mount0")), (UID, UID));
    // As the spec's owner, and not one that is read-only.
    for (name, readonly, want) in [("mount1", false, (33, UID)), ("mount2", true, (0, 0))] {
        share.target = format!("/.nanosb/mnt/{name}");
        (share.uid, share.readonly) = ((!readonly).then_some(33), readonly);
        apply_one_mount(&share, &tree).unwrap();
        assert_eq!(owner(&staging.join(name)), want, "{name}");
    }
    // The other folders of the runtime stay root's.
    share = plan("/.nanosb/hot", "tmpfs", None);
    share.give_root = true;
    apply_one_mount(&share, &tree).unwrap();
    assert_eq!(owner(&root.at(".nanosb/hot")), (0, 0));

    // The file: root's is given, another stored owner stays.
    for (name, had, want) in [("roots", 0, UID), ("other", 77, 77)] {
        let source = staging.join("mount0").join(name);
        std::fs::write(&source, "host").unwrap();
        std::os::unix::fs::chown(&source, Some(had), Some(had)).unwrap();
        let mounted =
            apply_one_mount(&plan(&format!("/{name}"), "file", Some(&source)), &tree).unwrap();
        let given = crate::Given {
            mounted,
            uid: None,
            gid: None,
        };
        crate::boot::give_shares(&[given], UID, UID);
        assert_eq!(owner(&root.at(name)), (want, want), "{name}");
    }
    let _user = exec_agent::fs_ids::FsIds::enter(Some((UID, UID))).unwrap();
    std::fs::write(root.at("roots"), "guest").unwrap();
    assert_eq!(std::fs::read(root.at("roots")).unwrap(), b"guest");
    for p in [staging.clone(), staging.join("mount0")] {
        let e = std::fs::read_dir(&p).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied, "{p:?}");
    }
    assert!(std::fs::write(staging.join("mount0/new"), "").is_err());
}

/// Without its journal only a read-only ext4 disk is mounted, and only when ext4
/// said that it cannot recover it.
#[test]
fn only_a_read_only_ext4_disk_goes_without_its_journal() {
    let err = std::io::Error::from_raw_os_error;
    let disk = |kind: &str, fstype: &str, readonly: bool| {
        let mut p = plan("/v", kind, None);
        (p.fstype, p.readonly) = (Some(fstype.into()), readonly);
        p
    };
    let erofs = err(libc::EROFS);
    assert!(crate::skips_journal(&disk("disk", "ext4", true), &erofs));
    for p in [
        disk("disk", "ext4", false),
        disk("disk", "xfs", true),
        disk("virtiofs", "ext4", true),
    ] {
        assert!(!crate::skips_journal(&p, &erofs));
    }
    for e in [libc::EINVAL, libc::EIO, libc::EUCLEAN, libc::ENOENT] {
        assert!(!crate::skips_journal(&disk("disk", "ext4", true), &err(e)));
    }
    let mut volume = disk("disk", "ext4", true);
    volume.volume = true;
    assert!(!crate::skips_journal(&volume, &erofs));
}

/// On a root that is the host's folder nothing is renamed and links are followed;
/// what a user left in a volume is guarded against as ever.
#[test]
fn a_folder_root_is_left_as_it_is_but_not_a_volume() {
    let Some((root, mut tree)) = Root::new("folder-root") else {
        return;
    };
    tree.folder = true;
    let home = root.at("home/dev");
    std::fs::create_dir(root.at("elsewhere")).unwrap();
    symlink("/elsewhere", home.join("link")).unwrap();
    std::fs::write(home.join("file"), "mine").unwrap();
    apply_one_mount(&plan("/home/dev/link", "tmpfs", None), &tree).unwrap();
    assert_ne!(dev(&root.at("elsewhere")), dev(&root.at("")));
    let e = apply_one_mount(&volume("/home/dev/file"), &tree).unwrap_err();
    assert!(e.contains("folder of the host"), "{e}");
    assert_eq!(std::fs::read(home.join("file")).unwrap(), b"mine");

    apply_one_mount(&volume("/data"), &tree).unwrap();
    assert_eq!(owner_and_mode(&root.at("data")).0, UID);
    symlink("/etc", root.at("data/x")).unwrap();
    apply_one_mount(&plan("/data/x", "tmpfs", None), &tree).unwrap();
    assert_eq!(dev(&root.at("etc")), dev(&root.at("")), "mounted on /etc");
    assert_ne!(dev(&root.at("data/x")), dev(&root.at("data")));
}

/// A tmpfs in the place of a shared volume's disk. It is empty at each mount.
fn volume(target: &str) -> MountPlan {
    let mut p = plan(target, "tmpfs", None);
    p.volume = true;
    p
}

fn owner_and_mode(p: &Path) -> (u32, u32, u32) {
    let m = std::fs::symlink_metadata(p).unwrap();
    (m.uid(), m.gid(), m.mode() & 0o7777)
}

/// An empty volume starts with what the image has in its place, as it is there.
#[test]
fn an_empty_volume_gets_the_contents_of_the_image() {
    let Some((root, tree)) = Root::new("vol-fill") else {
        return;
    };
    let home = root.at("home/dev");
    let mode = |p: &str, m: u32| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(home.join(p), std::fs::Permissions::from_mode(m)).unwrap();
    };
    std::fs::create_dir_all(home.join(".config/app")).unwrap();
    std::fs::write(home.join(".config/app/a"), "text").unwrap();
    std::fs::hard_link(home.join(".config/app/a"), home.join("b")).unwrap();
    symlink("/nowhere", home.join("link")).unwrap();
    std::fs::write(home.join("tool"), "x").unwrap();
    std::os::unix::fs::chown(home.join("tool"), Some(77), Some(78)).unwrap();
    mode("tool", 0o4750);
    mode(".config", 0o700);
    mode("", 0o750);
    let time = |p: &Path| std::fs::symlink_metadata(p).unwrap().mtime();
    std::fs::File::open(home.join("tool"))
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1000))
        .unwrap();
    let below = dev(&home);

    apply_one_mount(&volume("/home/dev"), &tree).unwrap();

    assert_ne!(dev(&home), below);
    assert_eq!(owner_and_mode(&home), (UID, UID, 0o750));
    assert_eq!(owner_and_mode(&home.join(".config")).2, 0o700);
    assert_eq!(owner_and_mode(&home.join("tool")), (77, 78, 0o4750));
    assert_eq!(time(&home.join("tool")), 1000);
    assert_eq!(std::fs::read(home.join("b")).unwrap(), b"text");
    let inode = |p: &str| std::fs::metadata(home.join(p)).unwrap().ino();
    assert_eq!(inode("b"), inode(".config/app/a"));
    assert_eq!(
        std::fs::read_link(home.join("link")).unwrap(),
        Path::new("/nowhere")
    );
    let names = std::fs::read_dir(&home).unwrap().count();
    assert_eq!(names, 4);
}

/// What is in a volume stays, unless its first copy was cut short.
#[test]
fn a_volume_is_filled_once() {
    let Some((root, _tree)) = Root::new("vol-once") else {
        return;
    };
    let (below, disk) = (root.at("home/dev"), root.at("disk"));
    std::fs::write(below.join("new"), "image").unwrap();
    std::fs::create_dir_all(disk.join("lost+found")).unwrap();
    let fds = || (open_dir(&disk).unwrap(), open_dir(&below).unwrap());
    let fill = || {
        let (disk, below) = fds();
        crate::volume::fill(&disk, &below, None, &[]).unwrap()
    };
    assert!(fill());
    std::fs::write(disk.join("new"), "mine").unwrap();
    assert!(!fill());
    assert_eq!(std::fs::read(disk.join("new")).unwrap(), b"mine");
    // Nothing the user can put there empties the volume or is followed.
    let outside = root.at("etc/file");
    std::fs::write(&outside, "root's").unwrap();
    symlink(&outside, disk.join(".nanosb-first-copy")).unwrap();
    assert!(!fill());
    assert_eq!(std::fs::read(&outside).unwrap(), b"root's");
    // As after a power cut in the middle.
    let path = std::ffi::CString::new(disk.to_str().unwrap()).unwrap();
    let name = c"trusted.nanosb.first-copy";
    let marked =
        unsafe { libc::setxattr(path.as_ptr(), name.as_ptr(), c"1".as_ptr().cast(), 1, 0) };
    assert_eq!(marked, 0, "{}", std::io::Error::last_os_error());
    std::fs::create_dir(disk.join("half")).unwrap();
    assert!(fill());
    assert_eq!(std::fs::read(&outside).unwrap(), b"root's");
    assert!(!fill(), "the mark is gone");
    assert_eq!(std::fs::read(disk.join("new")).unwrap(), b"image");
    let mut names: Vec<_> = std::fs::read_dir(&disk)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    names.sort();
    assert_eq!(names, ["lost+found", "new"]);
}

/// A mounted volume that was filled elsewhere, by a user with another number.
fn disk_of(root: &Root, name: &str, uid: u32, gid: u32) -> PathBuf {
    let disk = root.at(name);
    std::fs::create_dir_all(&disk).unwrap();
    let (at, none) = (
        std::ffi::CString::new(disk.to_str().unwrap()).unwrap(),
        std::ptr::null(),
    );
    let tmpfs = c"tmpfs".as_ptr();
    let mounted = unsafe { libc::mount(tmpfs, at.as_ptr(), tmpfs, 0, none) };
    assert_eq!(mounted, 0, "{}", std::io::Error::last_os_error());
    std::fs::write(disk.join("work"), "mine").unwrap();
    std::fs::create_dir(disk.join("closed")).unwrap();
    let own = |p: &Path| std::os::unix::fs::chown(p, Some(uid), Some(gid)).unwrap();
    own(&disk);
    own(&disk.join("work"));
    own(&disk.join("closed"));
    std::fs::write(disk.join("of-root"), "root's").unwrap();
    std::fs::write(disk.join("of-user"), "the user's id").unwrap();
    std::os::unix::fs::chown(disk.join("of-user"), Some(UID), Some(UID)).unwrap();
    disk
}

/// Another computer has another number for its user: here the files of the home are the
/// workload user's, and on the disk they stay who they were.
#[test]
fn a_home_of_another_computer_is_the_users() {
    let Some((root, _tree)) = Root::new("vol-owner") else {
        return;
    };
    for (n, (uid, gid)) in [(501, 20), (502, 20), (1000, 1000), (1_234_567_890, 20)]
        .into_iter()
        .enumerate()
    {
        let disk = disk_of(&root, &format!("disk{n}"), uid, gid);
        let seen = crate::owner::seen_as(&open_dir(&disk).unwrap(), (UID, UID), true, "")
            .unwrap()
            .expect("another owner");
        let here = exec_agent::tree::proc_path(&seen);
        let owner = |p: &Path| {
            let of = owner_and_mode(p);
            (of.0, of.1)
        };
        for p in [".", "work", "closed"] {
            assert_eq!(owner(&here.join(p)), (UID, UID), "{uid}: {p}");
        }
        assert_eq!(owner(&here.join("of-root")), (0, 0));
        assert_eq!(
            owner(&here.join("of-user")),
            (uid, gid),
            "they change places"
        );
        // Made here by the user, it is the owner's there; root's stays root's.
        std::fs::write(here.join("new"), "x").unwrap();
        assert_eq!(owner(&disk.join("new")), (0, 0));
        std::os::unix::fs::chown(here.join("new"), Some(UID), Some(UID)).unwrap();
        assert_eq!(owner(&disk.join("new")), (uid, gid));
        assert_eq!(owner(&disk), (uid, gid));
    }
}

/// The same through a start: the home, its folders for conversations and those that it
/// does not have are the user's, and the volume is mounted once.
#[test]
fn a_start_with_a_home_of_another_computer() {
    let Some((root, tree)) = Root::new("vol-moved") else {
        return;
    };
    let way = exec_agent::tree::InTheWay::Refuse;
    let below = home::make(
        &tree,
        Path::new("/home/dev"),
        exec_agent::tree::Want::Dir,
        way,
    )
    .unwrap();
    let home = disk_of(&root, "home/dev", 501, 20);
    let mut plan = volume("/home/dev");
    plan.on_top = vec![".agent/talks".into()];
    plan.keep_out = vec![".tool".into()];
    let mounted = open_dir(&home).unwrap();
    let seen = crate::prepare_volume(&plan, &tree, &below, &mounted).unwrap();
    let seen = seen.expect("another owner");
    crate::replace_mount(&mounted, &seen, &below.fd).unwrap();
    let now = open_dir(&home).unwrap();
    for folder in crate::part_volume(&plan, &tree, &below.fd, &now).unwrap() {
        folder.put(&tree).unwrap();
    }
    for p in ["", "work", "closed", ".agent/talks", ".tool"] {
        assert_eq!(owner_and_mode(&home.join(p)).0, UID, "{p}");
    }
    let on_disk = exec_agent::tree::proc_path(&mounted);
    for p in ["work", ".agent", ".agent/talks"] {
        assert_eq!(owner_and_mode(&on_disk.join(p)).0, 501, "{p}");
    }
    let mounts = std::fs::read_to_string("/proc/thread-self/mountinfo").unwrap();
    let at = format!(" {} ", home.display());
    assert_eq!(mounts.lines().filter(|l| l.contains(&at)).count(), 1);
}

/// A volume at another place, beside a home of yet another computer, and one that is
/// only read: each has its own owner. Those of root and of a service of the image are
/// left as they are.
#[test]
fn volumes_of_several_computers_in_one_sandbox() {
    let Some((root, tree)) = Root::new("vol-several") else {
        return;
    };
    std::fs::write(root.at("etc/passwd"), "pg:x:999:999::/:/bin/sh\n").unwrap();
    let mount = |place: &str, uid: u32, readonly: bool| {
        let way = exec_agent::tree::InTheWay::Refuse;
        let want = exec_agent::tree::Want::Dir;
        let below = home::make(&tree, Path::new(place), want, way).unwrap();
        let at = disk_of(&root, &place[1..], uid, 20);
        let mut plan = volume(place);
        plan.readonly = readonly;
        let mounted = open_dir(&at).unwrap();
        let seen = crate::prepare_volume(&plan, &tree, &below, &mounted).unwrap();
        if let Some(seen) = &seen {
            crate::replace_mount(&mounted, seen, &below.fd).unwrap();
        }
        (seen.is_some(), owner_and_mode(&at.join("work")).0)
    };
    assert_eq!(mount("/home/dev", 501, false), (true, UID));
    assert_eq!(mount("/project", 1000, false), (true, UID));
    assert_eq!(mount("/read", 502, true), (true, UID));
    assert_eq!(mount("/of-root", 0, false), (false, 0));
    assert_eq!(mount("/of-system", 100, false), (false, 100));
    assert_eq!(mount("/of-service", 999, false), (false, 999));
    assert_eq!(mount("/own", UID, false), (false, UID));
}

/// Nobody becomes root, or a user of the system, through a volume.
#[test]
fn a_home_of_root_or_the_system_is_refused() {
    let Some((root, _tree)) = Root::new("vol-root") else {
        return;
    };
    for uid in [0, 1, 499, 65534, 65535] {
        let disk = disk_of(&root, &format!("disk{uid}"), uid, 20);
        let e = crate::owner::seen_as(&open_dir(&disk).unwrap(), (UID, UID), true, "").unwrap_err();
        assert!(e.contains(&format!("user id {uid}")), "{e}");
    }
    let own = disk_of(&root, "own", UID, 7);
    let same = crate::owner::seen_as(&open_dir(&own).unwrap(), (UID, UID), true, "").unwrap();
    assert!(same.is_none(), "its own user's is left alone");
    let root_group = disk_of(&root, "group", 501, 0);
    let seen = crate::owner::seen_as(&open_dir(&root_group).unwrap(), (UID, UID), true, "");
    let seen = seen.unwrap().unwrap();
    let of = owner_and_mode(&exec_agent::tree::proc_path(&seen).join("work"));
    assert_eq!((of.0, of.1), (UID, 0), "the group of root stays root's");
}

/// A volume is the user's like the sandbox's own disk: a place the image does
/// not have, and folders made for mounts in it.
#[test]
fn a_volume_belongs_to_the_user() {
    let Some((root, tree)) = Root::new("vol-user") else {
        return;
    };
    apply_one_mount(&volume("/data"), &tree).unwrap();
    assert_eq!(owner_and_mode(&root.at("data")).0, UID);
    apply_one_mount(&volume("/home/dev"), &tree).unwrap();
    apply_one_mount(&plan("/home/dev/.config/x/y", "tmpfs", None), &tree).unwrap();
    for made in [".config", ".config/x"] {
        assert_eq!(
            owner_and_mode(&root.at("home/dev").join(made)).0,
            UID,
            "{made}"
        );
    }
}

/// What the volume mounted at `home` itself has, without what is mounted in it.
fn alone(root: &Root, home: &Path) -> PathBuf {
    let volume = root.at("volume");
    std::fs::create_dir(&volume).unwrap();
    let c = |p: &Path| std::ffi::CString::new(p.to_str().unwrap()).unwrap();
    let (from, to, none) = (c(home), c(&volume), std::ptr::null());
    let bound =
        unsafe { libc::mount(from.as_ptr(), to.as_ptr(), none, libc::MS_BIND, none.cast()) };
    assert_eq!(bound, 0, "{}", std::io::Error::last_os_error());
    volume
}

/// Conversations go into the volume, and a sign-in beside them does not: neither where a
/// share of the host covers the folder, nor where the sandbox's own does. What is in that
/// one, from this sandbox's last run, does not come with the first contents either.
#[test]
fn a_volume_has_the_conversations_and_no_sign_in() {
    let Some((root, tree)) = Root::new("vol-top") else {
        return;
    };
    let home = root.at("home/dev");
    std::fs::create_dir_all(home.join(".tool")).unwrap();
    std::fs::write(home.join(".tool/key"), "from before").unwrap();
    std::fs::write(home.join("settings"), "mine").unwrap();
    let mut plan_home = volume("/home/dev");
    plan_home.on_top = vec![".agent/talks".into(), ".hand/new/talks".into()];
    plan_home.keep_out = vec![".hand".into(), ".tool".into(), ".config/tool".into()];
    let mut on_top = Vec::new();
    crate::apply_one_mount(&plan_home, &tree, &mut on_top).unwrap();
    apply_one_mount(&plan("/home/dev/.agent", "tmpfs", None), &tree).unwrap();
    assert!(!home.join(".agent/talks").exists());
    on_top.iter().for_each(|folder| folder.put(&tree).unwrap());

    let write = |p: &str| std::fs::write(home.join(p), "new").unwrap();
    let talks = [".agent/talks/one", ".hand/new/talks/one", ".config/other"];
    let sign_ins = [
        ".agent/sign-in",
        ".hand/sign-in",
        ".tool/key.new",
        ".config/tool/key",
    ];
    talks.iter().chain(&sign_ins).for_each(|p| write(p));
    // A tool renews its sign-in like this.
    std::fs::rename(home.join(".tool/key.new"), home.join(".tool/key")).unwrap();
    assert_eq!(std::fs::read(home.join(".tool/key")).unwrap(), b"new");
    for own in [
        ".hand",
        ".hand/new",
        ".hand/new/talks",
        ".config",
        ".config/tool",
    ] {
        assert_eq!(owner_and_mode(&home.join(own)).0, UID, "{own}");
    }
    assert_eq!(owner_and_mode(&home.join(".config/tool")).2, 0o700);

    let volume = alone(&root, &home);
    for there in talks.iter().chain(&["settings"]) {
        assert!(volume.join(there).exists(), "{there}");
    }
    for not in [
        ".agent/sign-in",
        ".hand/sign-in",
        ".tool/key",
        ".config/tool/key",
    ] {
        assert!(!volume.join(not).exists(), "{not}");
    }
}

/// A volume can come from another sandbox: a link in it, or a file, stops the start.
#[test]
fn a_link_in_a_volume_leads_nowhere() {
    let Some((root, tree)) = Root::new("vol-top-link") else {
        return;
    };
    let home = root.at("home/dev");
    let disk = apply_one_mount(&volume("/home/dev"), &tree).unwrap();
    std::fs::create_dir(home.join(".agent")).unwrap();
    symlink("/etc", home.join(".agent/talks")).unwrap();
    symlink("../../../etc", home.join(".other")).unwrap();
    std::fs::write(home.join(".file"), "").unwrap();
    let below = open_dir(&root.at("etc")).unwrap();
    let part = |folder: &str, on_top: bool| {
        let mut plan = volume("/home/dev");
        let list = if on_top {
            &mut plan.on_top
        } else {
            &mut plan.keep_out
        };
        list.push(folder.into());
        crate::part_volume(&plan, &tree, &below, &disk).map(drop)
    };
    for folder in [".agent/talks", ".other/talks", ".other", ".file", "../etc"] {
        for on_top in [true, false] {
            let e = part(folder, on_top).unwrap_err();
            assert!(e.contains(&format!("its folder {folder}: ")), "{e}");
        }
    }
    part(".agent/others", true).unwrap();
}

/// Without its folder on the host, an agent would write its sign-in into the volume.
#[test]
fn a_share_that_keeps_files_out_of_a_volume_must_be_mounted() {
    let share = |target: &str| plan(target, "virtiofs", None);
    let mut home = volume("/home/dev");
    let keeps_out =
        |plan: &MountPlan, home: &MountPlan| crate::keeps_out(plan, std::slice::from_ref(home));
    assert!(!keeps_out(&share("/home/dev/.agent"), &home));
    home.keep_out = vec![".tool".into()];
    assert!(keeps_out(&share("/home/dev/.agent"), &home));
    home.on_top = vec![".agent/talks".into()];
    assert!(keeps_out(&share("/home/dev/.agent"), &home));
    assert!(keeps_out(&share("/home/dev/.config/agent"), &home));
    assert!(!keeps_out(&share("/home/developer/.agent"), &home));
    assert!(!keeps_out(&plan("/home/dev/.agent", "tmpfs", None), &home));
}
