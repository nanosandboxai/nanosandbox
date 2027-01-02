//! Every refusal ends in "not started" or "not opened".

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use super::*;

pub(crate) const SYSTEM: &str = "macos-arm64";

fn keys() -> &'static [minisign::KeyPair; 2] {
    static KEYS: OnceLock<[minisign::KeyPair; 2]> = OnceLock::new();
    KEYS.get_or_init(|| {
        [(); 2].map(|()| {
            minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
                .expect("a key")
        })
    })
}

fn public(n: usize) -> String {
    keys()[n].pk.to_base64()
}

/// An app that takes add-ons signed with key 0.
pub(crate) fn trust() -> Trust {
    Trust {
        key: Some(public(0)),
        test_key: None,
        min_release: 3,
    }
}

fn manifest(release: u64, program: &[u8]) -> serde_json::Value {
    let sum: String = Sha256::digest(program)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    serde_json::json!({
        "kind": KIND, "format": 1, "id": "acme-lab", "name": "Acme Lab",
        "version": "1.2.0", "release": release, "system": SYSTEM,
        "program": "bin/acme-lab", "pages": ["example.test"],
        "files": { "bin/acme-lab": sum }
    })
}

/// A signed add-on whose program is `program`. Only the tests that run one use
/// it, and those need a shell.
#[cfg(unix)]
pub(crate) fn put_program(dir: &Path, program: &[u8]) {
    put(dir, &manifest(14, program).to_string(), 0);
    std::fs::write(dir.join("bin/acme-lab"), program).unwrap();
}

fn put(dir: &Path, manifest: &str, key: usize) {
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::write(dir.join("bin/acme-lab"), b"program").unwrap();
    std::fs::write(dir.join(MANIFEST), manifest).unwrap();
    let signature = minisign::sign(None, &keys()[key].sk, manifest.as_bytes(), None, None).unwrap();
    std::fs::write(dir.join(SIGNATURE), signature.into_string()).unwrap();
}

struct Place {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
}

fn place(release: u64) -> Place {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("desktop/addon");
    put(&dir, &manifest(release, b"program").to_string(), 0);
    Place { _tmp: tmp, dir }
}

fn refusal(dir: &Path) -> String {
    check(dir, &trust(), SYSTEM).expect_err("refused")
}

#[test]
fn a_signed_addon_passes_and_none_is_no_error() {
    let p = place(14);
    std::fs::write(p.dir.join(IGNORED), b"finder").unwrap();
    let found = check(&p.dir, &trust(), SYSTEM).unwrap().expect("found");
    assert_eq!(
        found.program,
        p.dir.canonicalize().unwrap().join("bin/acme-lab")
    );
    assert!(!found.test);
    assert!(check(&p.dir.join("none"), &trust(), SYSTEM)
        .unwrap()
        .is_none());
}

#[test]
fn a_changed_manifest_or_program_is_refused() {
    let p = place(14);
    let changed = manifest(15, b"program").to_string();
    std::fs::write(p.dir.join(MANIFEST), changed).unwrap();
    assert!(refusal(&p.dir).contains("signature"));
    let p = place(14);
    std::fs::write(p.dir.join("bin/acme-lab"), b"another").unwrap();
    assert!(refusal(&p.dir).contains("was changed"));
}

#[test]
fn a_wrong_key_and_a_test_key_in_a_release_build_are_refused() {
    let p = place(14);
    put(&p.dir, &manifest(14, b"program").to_string(), 1);
    assert!(refusal(&p.dir).contains("signature"));
    // Only an app built with the test key takes it, and knows it as one.
    let dev = Trust {
        test_key: Some(public(1)),
        ..trust()
    };
    assert!(check(&p.dir, &dev, SYSTEM).unwrap().expect("found").test);
    // Without any key nothing is even looked at.
    let seen = p.dir.join("../seen.json");
    let none = newest(
        std::slice::from_ref(&p.dir),
        &Trust::default(),
        SYSTEM,
        &seen,
        |_, _| panic!("not looked at"),
    );
    assert!(none.is_none());
}

#[test]
fn an_unlisted_file_is_refused() {
    let p = place(14);
    std::fs::write(p.dir.join("bin/helper.dll"), b"planted").unwrap();
    assert_eq!(refusal(&p.dir), "bin/helper.dll is not listed");
}

#[cfg(unix)]
#[test]
fn links_are_refused() {
    use std::os::unix::fs::symlink;
    let p = place(14);
    let real = p.dir.join("../real");
    std::fs::rename(p.dir.join("bin/acme-lab"), &real).unwrap();
    symlink(&real, p.dir.join("bin/acme-lab")).unwrap();
    assert!(refusal(&p.dir).contains("is a link"));
    let p = place(14);
    let linked = p.dir.join("../linked");
    symlink(&p.dir, &linked).unwrap();
    assert!(refusal(&linked).contains("link"));
    // A link above it leads to the real folder.
    let home = p.dir.join("../../home");
    symlink(p.dir.parent().unwrap(), &home).unwrap();
    assert!(check(&home.join("addon"), &trust(), SYSTEM)
        .unwrap()
        .is_some());
}

#[test]
fn paths_that_are_not_plain_are_refused() {
    for path in [
        "../x", "/x", "bin//x", "./x", "bin\\x", "C:x", "x:stream", "x.", "x ", "", "a\nb", "é",
    ] {
        assert!(!is_plain(path), "{path:?}");
    }
    assert!(is_plain("bin/acme lab-1.2.dylib"));
    for (file, why) in [("../outside", "plain"), ("BIN/acme-lab", "plain")] {
        let p = place(14);
        let mut m = manifest(14, b"program");
        m["files"][file] = "00".into();
        put(&p.dir, &m.to_string(), 0);
        assert!(refusal(&p.dir).contains(why), "{file}");
    }
}

#[test]
fn a_key_given_twice_is_refused() {
    let once = manifest(14, b"program").to_string();
    for (from, to) in [
        ("\"release\":14", "\"release\":14,\"release\":15"),
        ("\"files\":{", "\"files\":{\"bin/acme-lab\":\"00\","),
    ] {
        let p = place(14);
        assert!(once.contains(from));
        put(&p.dir, &once.replace(from, to), 0);
        assert!(refusal(&p.dir).starts_with(MANIFEST), "{to}");
    }
}

#[test]
fn another_kind_system_id_or_program_is_refused() {
    for (field, value) in [
        ("kind", "something-else"),
        ("system", "linux-amd64"),
        ("id", "-rf"),
        ("program", "bin/other"),
    ] {
        let p = place(14);
        let mut m = manifest(14, b"program");
        m[field] = value.into();
        put(&p.dir, &m.to_string(), 0);
        refusal(&p.dir);
    }
}

#[test]
fn a_release_too_low_is_refused() {
    let p = place(2);
    assert!(refusal(&p.dir).contains("too old"));
    // Older than one that has run here.
    let p = place(14);
    let seen = p.dir.join("../seen.json");
    let pick = || {
        newest(
            std::slice::from_ref(&p.dir),
            &trust(),
            SYSTEM,
            &seen,
            |_, _| {},
        )
    };
    note_seen(&seen, &pick().expect("found")).unwrap();
    assert!(pick().is_some(), "the same one goes on");
    put(&p.dir, &manifest(13, b"program").to_string(), 0);
    assert!(pick().is_none());
}

#[test]
fn the_highest_valid_release_of_both_folders_is_taken() {
    let (old, new, bad) = (place(13), place(14), place(15));
    std::fs::write(bad.dir.join("bin/acme-lab"), b"another").unwrap();
    let dirs = [old.dir.clone(), new.dir.clone(), bad.dir.clone()];
    let mut refused = Vec::new();
    let found = newest(
        &dirs,
        &trust(),
        SYSTEM,
        &old.dir.join("../seen"),
        |dir, _| {
            refused.push(dir.to_owned());
        },
    );
    assert_eq!(found.expect("found").manifest.release, 14);
    assert_eq!(refused, [bad.dir]);
}

#[test]
fn only_its_own_pages_open() {
    let p = place(14);
    let mut addon = check(&p.dir, &trust(), SYSTEM).unwrap().unwrap();
    let page = "https://example.test/device?code=ABCD";
    assert_eq!(may_open(&addon, page).expect("opens").as_str(), page);
    let local = "http://127.0.0.1:28190/device";
    for page in [
        "https://example.test.evil.test/",
        "https://sub.example.test/",
        "https://example.test\\@evil.test/",
        "https://dana@example.test/",
        "https://dana:pw@example.test/",
        "https://example.test:8443/",
        "https://example.test/a\nb",
        "https://example.test/a b",
        "http://example.test/",
        "file:///etc/passwd",
        "javascript:alert(1)",
        local,
    ] {
        assert!(may_open(&addon, page).is_none(), "{page}");
    }
    addon.test = true;
    assert!(may_open(&addon, local).is_some());
    assert!(may_open(&addon, "http://127.0.0.1.evil.test/").is_none());
    assert!(may_open(&addon, "http://example.test/").is_none());
}

#[cfg(unix)]
#[test]
fn what_others_can_change_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    for (path, mode) in [
        ("", 0o775),
        ("bin", 0o777),
        ("bin/acme-lab", 0o722),
        ("..", 0o770),
    ] {
        let p = place(14);
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(p.dir.join(path), mode).unwrap();
        let folder = p.dir.canonicalize().unwrap();
        assert!(refusal(&folder).contains("by others"), "{path}");
    }
}

#[test]
fn too_many_folders_are_refused() {
    let p = place(14);
    for n in 0..MAX_FILES {
        std::fs::create_dir(p.dir.join(format!("d{n}"))).unwrap();
    }
    assert_eq!(refusal(&p.dir), "it has too many files");
}

#[test]
fn a_minimum_nobody_can_read_takes_nothing_and_a_damaged_note_is_made_anew() {
    assert_eq!(min_release(None), 0);
    assert_eq!(min_release(Some("12")), 12);
    assert_eq!(min_release(Some("twelve")), u64::MAX);
    let p = place(14);
    let seen = p.dir.join("../seen.json");
    std::fs::write(&seen, "{damaged").unwrap();
    let found = newest(
        std::slice::from_ref(&p.dir),
        &trust(),
        SYSTEM,
        &seen,
        |_, _| {},
    );
    note_seen(&seen, &found.expect("found")).unwrap();
    assert_eq!(read_seen(&seen).len(), 1);
}
