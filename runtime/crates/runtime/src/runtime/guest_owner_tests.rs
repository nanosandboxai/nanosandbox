use super::*;
use std::os::unix::fs::{symlink, MetadataExt};

/// A folder for a root, or `None` where the host keeps no user xattrs.
fn root() -> Option<tempfile::TempDir> {
    let dir = tempfile::tempdir().unwrap();
    if ownership_in_xattrs() && xattr::set(dir.path(), "user.probe", b"1").is_err() {
        eprintln!("SKIPPED: no user xattrs on this file system");
        return None;
    }
    Some(dir)
}

fn host_mode(p: &Path) -> u32 {
    std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o7777
}

/// `uid:gid:mode` as the guest sees `p`.
fn seen(p: &Path) -> String {
    if ownership_in_xattrs() {
        return recorded(p).unwrap_or_else(|| "none".into());
    }
    let m = std::fs::symlink_metadata(p).unwrap();
    format!("{}:{}:{:o}", m.uid(), m.gid(), host_mode(p))
}

fn dev() -> Owner {
    ("1000".into(), Some("1000".into()))
}

const HOME: Option<&str> = Some("/home/developer");

#[test]
fn the_record_is_what_libkruns_servers_parse() {
    assert_eq!(override_value("1000", Some("1000"), 0o755), "1000:1000:755");
    assert_eq!(override_value("1000", None, 0o40755), "1000:x:755");
}

#[test]
fn an_owner_is_what_the_guest_sees() {
    let Some(dir) = root() else { return };
    let f = dir.path().join("f");
    std::fs::write(&f, "x").unwrap();
    set_guest_owner(&f, "1000", Some("1000"), 0o640).unwrap();
    assert_eq!(seen(&f), "1000:1000:640");
    if cfg!(target_os = "linux") && ownership_in_xattrs() {
        assert_eq!(host_mode(&f), 0o600, "the server's own access only");
    }
}

#[test]
fn an_owner_is_never_given_through_a_link() {
    let Some(dir) = root() else { return };
    let outside = dir.path().join("outside");
    std::fs::write(&outside, "x").unwrap();
    let before = (seen(&outside), host_mode(&outside));
    symlink(&outside, dir.path().join("link")).unwrap();
    assert!(set_guest_owner(&dir.path().join("link"), "0", Some("0"), 0o444).is_err());
    assert_eq!((seen(&outside), host_mode(&outside)), before);
}

/// The workload runs `/agent/exec-agent` as itself; 0700 ended it with 126.
#[test]
fn others_may_enter_the_agent_share_only_for_the_program_in_it() {
    let mount = |tag: &str| runtime_config::ExtraMount {
        tag: tag.into(),
        host_path: "/s".into(),
        target: "/t".into(),
        readonly: false,
        give: false,
    };
    assert_eq!(agent_share_mode(&[mount("agent")]) & 0o007, 0o005);
    let own_share = [mount("agent"), mount(runtime_config::AGENT_BIN_MOUNT_TAG)];
    assert_eq!(agent_share_mode(&own_share), 0o700);
}

#[test]
fn only_an_extracted_root_without_an_owner_is_made_roots() {
    let Some(dir) = root() else { return };
    if !ownership_in_xattrs() {
        return;
    }
    // A disk image is the user's file, a local dir the user's folder.
    let image = dir.path().join("disk.img");
    std::fs::write(&image, "x").unwrap();
    std::fs::set_permissions(&image, Permissions::from_mode(0o644)).unwrap();
    own_unowned_root(&image, "disk_image").unwrap();
    own_unowned_root(&image, "oci").unwrap();
    assert_eq!((seen(&image).as_str(), host_mode(&image)), ("none", 0o644));
    let local = dir.path().join("local");
    std::fs::create_dir(&local).unwrap();
    let mode = host_mode(&local);
    own_unowned_root(&local, "local_dir").unwrap();
    assert_eq!((seen(&local).as_str(), host_mode(&local)), ("none", mode));

    own_unowned_root(&local, "oci").unwrap();
    assert_eq!(seen(&local), "0:0:755");
    record(&local, "0:0:700").unwrap();
    own_unowned_root(&local, "oci").unwrap();
    assert_eq!(seen(&local), "0:0:700", "the image's own is kept");
}

#[test]
fn folders_made_in_the_home_are_the_workloads_and_others_roots() {
    let Some(dir) = root() else { return };
    let r = dir.path();
    // SAFETY: getuid has no preconditions and cannot fail.
    if !ownership_in_xattrs() && unsafe { libc::getuid() } != 0 {
        return;
    }
    make_guest_dir(r, "/home/developer/.config/goose", HOME, Some(&dev())).unwrap();
    make_guest_dir(r, "/srv/work", HOME, Some(&dev())).unwrap();
    for p in ["home", "srv", "srv/work"] {
        assert_eq!(seen(&r.join(p)), "0:0:755", "{p}");
    }
    for p in [
        "home/developer",
        "home/developer/.config",
        "home/developer/.config/goose",
    ] {
        assert_eq!(seen(&r.join(p)), "1000:1000:755", "{p}");
    }
}

#[test]
fn a_guest_folder_stays_inside_the_root() {
    let Some(dir) = root() else { return };
    let r = dir.path().join("root");
    std::fs::create_dir_all(r.join("srv")).unwrap();
    // `/home -> /srv` is the root's own /srv, never the host's.
    symlink("/srv", r.join("home")).unwrap();
    make_guest_dir(&r, "/home/nanosb-test-user", None, None).unwrap();
    assert!(r.join("srv/nanosb-test-user").is_dir());
    symlink("../..", r.join("up")).unwrap();
    assert!(make_guest_dir(&r, "/up/made", None, None).is_err());
    assert!(make_guest_dir(&r, "/../made", None, None).is_err());
    assert!(!dir.path().join("made").exists());
}

#[test]
fn the_user_file_replaces_a_link_and_leaves_its_target() {
    let Some(dir) = root() else { return };
    let outside = dir.path().join("outside");
    std::fs::write(&outside, "keep").unwrap();
    let mode = host_mode(&outside);
    let file = dir.path().join(".nanosb_user.json");
    symlink(&outside, &file).unwrap();
    for _ in 0..2 {
        write_root_file(&file, b"{}", 0o444).unwrap();
    }
    assert_eq!(std::fs::read(&file).unwrap(), b"{}");
    assert_eq!(std::fs::read(&outside).unwrap(), b"keep");
    assert_eq!(host_mode(&outside), mode);
}

#[test]
fn a_patchs_mode_and_home_reach_the_guest() {
    let Some(dir) = root() else { return };
    if !ownership_in_xattrs() {
        return;
    }
    let r = dir.path();
    std::fs::create_dir(r.join("etc")).unwrap();
    for f in ["etc/secret", "etc/plain"] {
        std::fs::write(r.join(f), "old").unwrap();
        record(&r.join(f), "0:42:644").unwrap();
    }
    let text = |path: &str, mode| RootfsPatchConfig::Text {
        path: path.into(),
        content: "new".into(),
        mode,
    };
    let patches = [
        text("/etc/secret", Some(0o600)),
        text("/etc/plain", None),
        text("/home/developer/.config/a/conf", Some(0o640)),
    ];
    runtime_config::patch::apply(r, &patches).unwrap();
    own_patched(r, &patches, HOME, Some(&dev())).unwrap();
    assert_eq!(seen(&r.join("etc/secret")), "0:42:600");
    assert_eq!(seen(&r.join("etc/plain")), "0:42:644");
    assert_eq!(
        seen(&r.join("home/developer/.config/a/conf")),
        "1000:1000:640"
    );
    for p in ["home/developer", "home/developer/.config/a"] {
        assert!(seen(&r.join(p)).starts_with("1000:1000:7"), "{p}");
    }
    assert_eq!(seen(&r.join("home")), "none", "above the home: root's");
}
