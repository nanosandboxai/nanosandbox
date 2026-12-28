#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::Ordering;

use super::*;

const SECRET: &str = "sk-test-not-a-real-value-0123456789";

fn store() -> (tempfile::TempDir, VaultStore) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("desktop");
    (tmp, VaultStore::new(dir))
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn an_empty_store_creates_nothing_until_the_first_write() {
    let (_t, s) = store();
    assert_eq!(s.get("ANTHROPIC_API_KEY").unwrap(), None);
    assert_eq!(s.count().unwrap(), 0);
    assert!(s.problem().is_none());
    assert!(!s.vault_path().exists());
    assert!(!s.key_path().exists());
    assert!(!s.remove("ANTHROPIC_API_KEY").unwrap());
    assert!(!s.vault_path().exists(), "a no-op remove writes nothing");
}

#[test]
fn round_trip_set_get_remove() {
    let (_t, s) = store();
    s.set("ANTHROPIC_API_KEY", SECRET).unwrap();
    s.set("env:GH_TOKEN", "ghp_x").unwrap();
    s.set("sandbox:claude-1:DB_PASS", "p=a:s s\u{e9}").unwrap();
    assert_eq!(s.get("ANTHROPIC_API_KEY").unwrap().as_deref(), Some(SECRET));
    assert_eq!(s.get("env:GH_TOKEN").unwrap().as_deref(), Some("ghp_x"));
    assert_eq!(
        s.get("sandbox:claude-1:DB_PASS").unwrap().as_deref(),
        Some("p=a:s s\u{e9}")
    );
    assert_eq!(s.count().unwrap(), 3);
    s.set("ANTHROPIC_API_KEY", "replaced").unwrap();
    assert_eq!(
        s.get("ANTHROPIC_API_KEY").unwrap().as_deref(),
        Some("replaced")
    );
    assert!(s.remove("env:GH_TOKEN").unwrap());
    assert_eq!(s.get("env:GH_TOKEN").unwrap(), None);

    // A second store on the same files (the next launch) reads the same.
    let again = VaultStore::new(s.dir.clone());
    assert_eq!(
        again.get("ANTHROPIC_API_KEY").unwrap().as_deref(),
        Some("replaced")
    );
    assert_eq!(again.count().unwrap(), 2);
    let present = again
        .present(&["ANTHROPIC_API_KEY".into(), "OPENAI_API_KEY".into()])
        .unwrap();
    assert_eq!(
        present.into_iter().collect::<Vec<_>>(),
        vec!["ANTHROPIC_API_KEY"]
    );
}

#[test]
fn the_vault_holds_no_plaintext_and_uses_a_fresh_nonce_per_write() {
    let (_t, s) = store();
    s.set("ANTHROPIC_API_KEY", SECRET).unwrap();
    let first = std::fs::read(s.vault_path()).unwrap();
    assert_eq!(&first[..8], MAGIC);
    assert_eq!(first[8], VERSION);
    let hay = String::from_utf8_lossy(&first);
    assert!(!hay.contains(SECRET), "the value is not in the file");
    assert!(!hay.contains("ANTHROPIC_API_KEY"), "nor its name");

    s.set("ANTHROPIC_API_KEY", SECRET).unwrap();
    let second = std::fs::read(s.vault_path()).unwrap();
    assert_ne!(first[9..33], second[9..33], "a new nonce per write");
    assert_ne!(first, second);
    assert_eq!(std::fs::read(s.key_path()).unwrap().len(), 32);
}

/// Windows: no modes; the store's files are created (restricted to the
/// user, which is not observable inside the profile) and work.
#[cfg(windows)]
#[test]
fn files_are_created_and_usable_on_windows() {
    let (_t, s) = store();
    s.set("ANTHROPIC_API_KEY", SECRET).unwrap();
    assert!(s.dir.is_dir());
    assert!(s.vault_path().is_file());
    assert_eq!(std::fs::read(s.key_path()).unwrap().len(), 32);
    assert!(s.dir.join(LOCK_FILE).is_file());
    assert_eq!(s.get("ANTHROPIC_API_KEY").unwrap().as_deref(), Some(SECRET));
}

#[cfg(unix)]
#[test]
fn files_are_0600_and_the_directory_0700() {
    let (_t, s) = store();
    s.set("ANTHROPIC_API_KEY", SECRET).unwrap();
    assert_eq!(mode(&s.dir), 0o700);
    assert_eq!(mode(&s.vault_path()), 0o600);
    assert_eq!(mode(&s.key_path()), 0o600);
    assert_eq!(mode(&s.dir.join(LOCK_FILE)), 0o600);

    // Looser modes (a restore from a backup) are narrowed on the next use.
    std::fs::set_permissions(&s.dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(s.key_path(), std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::set_permissions(s.vault_path(), std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(s.get("ANTHROPIC_API_KEY").unwrap().as_deref(), Some(SECRET));
    assert_eq!(mode(&s.dir), 0o700);
    assert_eq!(mode(&s.vault_path()), 0o600);
    assert_eq!(mode(&s.key_path()), 0o600);
}

/// Every read and write fails, the files stay as they are, and the
/// problem names the cause (never a value).
fn assert_unusable(s: &VaultStore, needle: &str) {
    let before = std::fs::read(s.vault_path()).unwrap();
    let err = s.get("ANTHROPIC_API_KEY").unwrap_err();
    assert!(err.contains(needle), "{err}");
    assert!(!err.contains(SECRET));
    assert!(
        s.set("OPENAI_API_KEY", "new").is_err(),
        "a write never replaces it"
    );
    assert!(s.remove("ANTHROPIC_API_KEY").is_err());
    assert!(s.count().is_err());
    assert!(s.present(&["ANTHROPIC_API_KEY".into()]).is_err());
    assert!(s.problem().is_some_and(|p| p.contains(needle)));
    assert_eq!(std::fs::read(s.vault_path()).unwrap(), before, "untouched");
}

#[test]
fn a_changed_byte_anywhere_is_an_error_never_an_empty_store() {
    let (_t, s) = store();
    s.set("ANTHROPIC_API_KEY", SECRET).unwrap();
    let good = std::fs::read(s.vault_path()).unwrap();
    // The nonce, the body, the tag (the header is checked separately).
    for at in [9usize, 40, good.len() - 1] {
        let mut bad = good.clone();
        bad[at] ^= 0x01;
        std::fs::write(s.vault_path(), &bad).unwrap();
        assert_unusable(&s, "could not be decrypted");
    }
    std::fs::write(s.vault_path(), &good).unwrap();
    assert_eq!(s.get("ANTHROPIC_API_KEY").unwrap().as_deref(), Some(SECRET));
}

#[test]
fn truncated_foreign_and_newer_files_are_errors() {
    let (_t, s) = store();
    s.set("ANTHROPIC_API_KEY", SECRET).unwrap();
    let good = std::fs::read(s.vault_path()).unwrap();

    std::fs::write(s.vault_path(), &good[..good.len() - 5]).unwrap();
    assert_unusable(&s, "could not be decrypted");
    std::fs::write(s.vault_path(), &good[..20]).unwrap();
    assert_unusable(&s, "too short");
    std::fs::write(s.vault_path(), b"").unwrap();
    assert_unusable(&s, "not a Nanosandbox secret store");
    std::fs::write(s.vault_path(), b"{\"ANTHROPIC_API_KEY\":\"x\"}").unwrap();
    assert_unusable(&s, "not a Nanosandbox secret store");
    let mut newer = good.clone();
    newer[8] = VERSION + 1;
    std::fs::write(s.vault_path(), &newer).unwrap();
    assert_unusable(&s, "newer Nanosandbox");
    newer[8] = 0;
    std::fs::write(s.vault_path(), &newer).unwrap();
    assert_unusable(&s, "unknown format");
}

#[test]
fn a_missing_or_wrong_key_file_is_an_error_and_never_replaced() {
    let (_t, s) = store();
    s.set("ANTHROPIC_API_KEY", SECRET).unwrap();
    let key = std::fs::read(s.key_path()).unwrap();

    std::fs::remove_file(s.key_path()).unwrap();
    assert_unusable(&s, "is missing");
    assert!(!s.key_path().exists(), "no new key over an existing vault");

    // Another store's key: authentic-looking but wrong.
    let (_t2, other) = store();
    other.set("X", "y").unwrap();
    std::fs::write(s.key_path(), std::fs::read(other.key_path()).unwrap()).unwrap();
    assert_unusable(&s, "is not its key");

    std::fs::write(s.key_path(), &key[..31]).unwrap();
    assert_unusable(&s, "damaged");
    std::fs::write(s.key_path(), [key.as_slice(), b"x"].concat()).unwrap();
    assert_unusable(&s, "damaged");

    std::fs::write(s.key_path(), &key).unwrap();
    assert_eq!(s.get("ANTHROPIC_API_KEY").unwrap().as_deref(), Some(SECRET));
}

#[test]
fn a_key_file_without_a_vault_is_an_empty_store_that_reuses_the_key() {
    let (_t, s) = store();
    s.set("A", "1").unwrap();
    let key = std::fs::read(s.key_path()).unwrap();
    std::fs::remove_file(s.vault_path()).unwrap();
    assert_eq!(s.count().unwrap(), 0);
    s.set("B", "2").unwrap();
    assert_eq!(std::fs::read(s.key_path()).unwrap(), key);
}

#[test]
fn a_crash_before_the_rename_leaves_the_old_vault_readable() {
    let (_t, s) = store();
    s.set("ANTHROPIC_API_KEY", SECRET).unwrap();
    let before = std::fs::read(s.vault_path()).unwrap();

    s.crash_before_rename.store(true, Ordering::SeqCst);
    assert!(s.set("ANTHROPIC_API_KEY", "half-written").is_err());
    s.crash_before_rename.store(false, Ordering::SeqCst);

    let leftovers: Vec<_> = std::fs::read_dir(&s.dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert_eq!(leftovers.len(), 1, "the crash left its tmp file");
    assert_eq!(std::fs::read(s.vault_path()).unwrap(), before);
    assert_eq!(s.get("ANTHROPIC_API_KEY").unwrap().as_deref(), Some(SECRET));

    // The next write replaces the leftover and succeeds.
    s.set("ANTHROPIC_API_KEY", "after").unwrap();
    assert_eq!(
        s.get("ANTHROPIC_API_KEY").unwrap().as_deref(),
        Some("after")
    );
    #[cfg(unix)]
    assert_eq!(mode(&s.vault_path()), 0o600);
}

#[test]
fn a_crash_while_creating_the_key_leaves_no_key_and_no_vault() {
    let (_t, s) = store();
    s.crash_before_rename.store(true, Ordering::SeqCst);
    assert!(s.set("A", "1").is_err());
    s.crash_before_rename.store(false, Ordering::SeqCst);
    assert!(!s.key_path().exists());
    assert!(!s.vault_path().exists());
    assert_eq!(s.count().unwrap(), 0);
    s.set("A", "1").unwrap();
    assert_eq!(s.get("A").unwrap().as_deref(), Some("1"));
}

#[test]
fn reset_deletes_vault_and_key_and_recovers_a_broken_store() {
    let (_t, s) = store();
    s.set("ANTHROPIC_API_KEY", SECRET).unwrap();
    std::fs::write(s.key_path(), [0u8; 32]).unwrap();
    assert!(s.problem().is_some());
    s.reset().unwrap();
    assert!(!s.vault_path().exists());
    assert!(!s.key_path().exists());
    assert!(s.problem().is_none());
    assert_eq!(s.get("ANTHROPIC_API_KEY").unwrap(), None);
    s.set("OPENAI_API_KEY", "new").unwrap();
    assert_eq!(s.count().unwrap(), 1);
    s.reset().unwrap();
    s.reset().unwrap(); // nothing left: still fine
}

#[test]
fn concurrent_writers_never_lose_an_update() {
    let (_t, s) = store();
    let s = std::sync::Arc::new(s);
    // Two stores on one directory: like two app processes (flock), plus
    // threads sharing one store (mutex).
    let other = std::sync::Arc::new(VaultStore::new(s.dir.clone()));
    let mut handles = Vec::new();
    for t in 0..4 {
        let st = if t % 2 == 0 { s.clone() } else { other.clone() };
        handles.push(std::thread::spawn(move || {
            for i in 0..10 {
                st.set(&format!("K{t}_{i}"), &format!("v{t}{i}")).unwrap();
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(s.count().unwrap(), 40);
    assert_eq!(other.get("K3_9").unwrap().as_deref(), Some("v39"));
}

#[test]
fn the_plaintext_encoding_round_trips_and_rejects_garbage() {
    let mut m = SecretMap::default();
    m.insert("a", "");
    m.insert("b:c", "multi\nline\0nul");
    let bytes = m.encode().unwrap();
    let back = SecretMap::decode(&bytes).unwrap();
    assert_eq!(back.get("a"), Some(""));
    assert_eq!(back.get("b:c"), Some("multi\nline\0nul"));
    assert!(SecretMap::decode(&bytes[..bytes.len() - 1]).is_err());
    assert!(SecretMap::decode(&[bytes.as_slice(), b"x"].concat()).is_err());
    assert!(SecretMap::decode(&[0xff, 0xff, 0xff, 0xff]).is_err());
    assert_eq!(SecretMap::decode(&[0, 0, 0, 0]).unwrap().len(), 0);
}

#[test]
fn a_damaged_key_file_without_a_vault_is_reported_before_any_write() {
    let (_t, s) = store();
    std::fs::create_dir_all(&s.dir).unwrap();
    std::fs::write(s.key_path(), b"short").unwrap();
    assert!(s.problem().is_some_and(|p| p.contains("damaged")));
    assert!(s.get("A").is_err());
    assert!(s.set("A", "1").is_err());
    assert!(!s.vault_path().exists());
    s.reset().unwrap();
    s.set("A", "1").unwrap();
    assert_eq!(s.get("A").unwrap().as_deref(), Some("1"));
}

#[cfg(unix)]
#[test]
fn a_symlinked_tmp_path_is_replaced_not_followed() {
    let (_t, s) = store();
    std::fs::create_dir_all(&s.dir).unwrap();
    let target = s.dir.parent().unwrap().join("elsewhere");
    std::fs::write(&target, b"untouched").unwrap();
    let tmp = s
        .dir
        .join(format!(".{VAULT_FILE}.{}.tmp", std::process::id()));
    std::os::unix::fs::symlink(&target, &tmp).unwrap();
    s.set("A", "1").unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"untouched");
    assert_eq!(s.get("A").unwrap().as_deref(), Some("1"));
}

/// Windows: a link planted at the old temp name (a junction; a file
/// symlink too where this user may create one) is never written through.
#[cfg(windows)]
#[test]
fn a_linked_tmp_path_is_not_followed_on_windows() {
    let (_t, s) = store();
    std::fs::create_dir_all(&s.dir).unwrap();
    let tmp = s
        .dir
        .join(format!(".{VAULT_FILE}.{}.tmp", std::process::id()));
    let folder = s.dir.parent().unwrap().join("elsewhere dir");
    std::fs::create_dir_all(&folder).unwrap();
    crate::test_links::junction(&folder, &tmp);
    s.set("A", "1").unwrap();
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
    assert_eq!(s.get("A").unwrap().as_deref(), Some("1"));
    let _ = std::fs::remove_dir(&tmp);
    let target = s.dir.parent().unwrap().join("elsewhere");
    std::fs::write(&target, b"untouched").unwrap();
    if crate::test_links::file_link(&target, &tmp) {
        s.set("B", "2").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"untouched");
        assert_eq!(s.get("B").unwrap().as_deref(), Some("2"));
    }
}

/// N4: a store folder that is a link (Unix: a symlink; Windows: a
/// junction) is refused before anything is restricted or written through
/// it; its target is untouched.
#[test]
fn a_store_folder_that_is_a_link_is_refused() {
    let (_t, s) = store();
    let target = s.dir.parent().unwrap().join("elsewhere store");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::create_dir_all(s.dir.parent().unwrap()).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &s.dir).unwrap();
    #[cfg(windows)]
    crate::test_links::junction(&target, &s.dir);
    let err = s.set("A", "1").unwrap_err();
    assert!(err.contains("is a link"), "{err}");
    assert!(err.contains("NANOSB_HOME"), "the fix is named: {err}");
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
}

#[test]
fn a_duplicate_account_in_the_plaintext_keeps_the_last_value() {
    let mut bytes = 2u32.to_le_bytes().to_vec();
    for v in ["old", "new"] {
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(b"a");
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(v.as_bytes());
    }
    let m = SecretMap::decode(&bytes).unwrap();
    assert_eq!((m.len(), m.get("a")), (1, Some("new")));
}
