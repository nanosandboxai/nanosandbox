use std::collections::HashMap;
use std::sync::Mutex;

use super::*;
use crate::keys::SecretStore;

/// A fake keychain: values per account, accounts that fail, and every read.
#[derive(Default)]
struct FakeKeychain {
    values: HashMap<String, String>,
    failing: Vec<String>,
    /// Every read answers "no keychain" (Linux without a Secret Service).
    unavailable: bool,
    /// Each read takes this long (a macOS prompt waiting for the user).
    delay: Option<std::time::Duration>,
    reads: Mutex<Vec<String>>,
}

impl FakeKeychain {
    fn with(entries: &[(&str, &str)]) -> Self {
        Self {
            values: entries
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            ..Self::default()
        }
    }
}

impl LegacyKeychain for FakeKeychain {
    fn get(&self, account: &str) -> Result<Option<String>, KeychainError> {
        self.reads.lock().unwrap().push(account.to_string());
        if let Some(d) = self.delay {
            std::thread::sleep(d);
        }
        if self.unavailable {
            return Err(KeychainError::Unavailable(format!(
                "keychain entry {account}: Couldn't access platform secure storage"
            )));
        }
        if self.failing.iter().any(|a| a == account) {
            return Err(KeychainError::Failed(format!(
                "keychain read {account}: user canceled"
            )));
        }
        Ok(self.values.get(account).cloned())
    }
}

fn setup() -> (tempfile::TempDir, std::path::PathBuf, VaultStore) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("desktop");
    let store = VaultStore::new(dir.clone());
    (tmp, dir, store)
}

fn accounts(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
#[should_panic(expected = "tests must not touch the real keychain")]
fn the_real_keychain_cannot_be_built_in_tests() {
    let _ = OsKeychain::new();
}

#[test]
fn imports_every_known_account_once_and_records_the_marker() {
    let (_t, dir, store) = setup();
    let kc = FakeKeychain::with(&[
        ("ANTHROPIC_API_KEY", "sk-ant"),
        ("env:GH_TOKEN", "ghp"),
        ("sandbox:claude-1:DB_PASS", "pw"),
        ("NOT_KNOWN", "ignored"),
        ("OPENAI_API_KEY", ""),
    ]);
    let known = accounts(&[
        "ANTHROPIC_API_KEY",
        "OPENAI_API_KEY",
        "GEMINI_API_KEY",
        "env:GH_TOKEN",
        "sandbox:claude-1:DB_PASS",
    ]);
    assert!(read_marker(&dir).is_none());
    let out = import(&store, &kc, &known, &dir).unwrap();
    assert!(out.ran && out.ok());
    assert_eq!(
        out.imported,
        accounts(&[
            "ANTHROPIC_API_KEY",
            "env:GH_TOKEN",
            "sandbox:claude-1:DB_PASS"
        ])
    );
    assert_eq!(
        store.get("ANTHROPIC_API_KEY").unwrap().as_deref(),
        Some("sk-ant")
    );
    assert_eq!(store.get("env:GH_TOKEN").unwrap().as_deref(), Some("ghp"));
    assert_eq!(
        store.get("sandbox:claude-1:DB_PASS").unwrap().as_deref(),
        Some("pw")
    );
    assert_eq!(store.get("NOT_KNOWN").unwrap(), None, "only known accounts");
    assert_eq!(
        store.get("OPENAI_API_KEY").unwrap(),
        None,
        "empty values skipped"
    );

    let marker = read_marker(&dir).unwrap();
    assert_eq!(marker, out);
    let text = std::fs::read_to_string(marker_path(&dir)).unwrap();
    assert!(
        !text.contains("sk-ant") && !text.contains("ghp\""),
        "names only"
    );
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(marker_path(&dir))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn the_store_wins_over_the_keychain() {
    let (_t, dir, store) = setup();
    store.set("ANTHROPIC_API_KEY", "newer").unwrap();
    let kc = FakeKeychain::with(&[("ANTHROPIC_API_KEY", "older")]);
    let out = import(&store, &kc, &accounts(&["ANTHROPIC_API_KEY"]), &dir).unwrap();
    assert!(out.imported.is_empty());
    assert!(kc.reads.lock().unwrap().is_empty(), "not even read");
    assert_eq!(
        store.get("ANTHROPIC_API_KEY").unwrap().as_deref(),
        Some("newer")
    );
}

#[test]
fn a_failed_read_is_recorded_and_the_retry_imports_the_rest() {
    let (_t, dir, store) = setup();
    let mut kc = FakeKeychain::with(&[("ANTHROPIC_API_KEY", "a"), ("OPENAI_API_KEY", "o")]);
    kc.failing = accounts(&["OPENAI_API_KEY"]);
    let known = accounts(&["ANTHROPIC_API_KEY", "OPENAI_API_KEY"]);
    let out = import(&store, &kc, &known, &dir).unwrap();
    assert!(!out.ok());
    assert_eq!(out.imported, accounts(&["ANTHROPIC_API_KEY"]));
    assert_eq!(out.failed, accounts(&["OPENAI_API_KEY"]));
    assert!(out.error.as_deref().unwrap().contains("user canceled"));
    // Recorded, so launch does not retry it every time.
    assert_eq!(read_marker(&dir).unwrap(), out);

    // Settings' retry: the keychain now answers.
    kc.failing.clear();
    kc.reads.lock().unwrap().clear();
    let again = import(&store, &kc, &known, &dir).unwrap();
    assert!(again.ok());
    assert_eq!(again.imported, accounts(&["OPENAI_API_KEY"]));
    assert_eq!(*kc.reads.lock().unwrap(), accounts(&["OPENAI_API_KEY"]));
    assert_eq!(store.get("OPENAI_API_KEY").unwrap().as_deref(), Some("o"));
    assert_eq!(read_marker(&dir).unwrap(), again);
}

#[test]
fn an_unreadable_store_stops_the_import_before_anything_is_read_or_written() {
    let (_t, dir, store) = setup();
    store.set("ANTHROPIC_API_KEY", "kept").unwrap();
    let key = std::fs::read(store.key_path()).unwrap();
    std::fs::remove_file(store.key_path()).unwrap();
    let before = std::fs::read(store.vault_path()).unwrap();

    let kc = FakeKeychain::with(&[("OPENAI_API_KEY", "o")]);
    let err = import(&store, &kc, &accounts(&["OPENAI_API_KEY"]), &dir).unwrap_err();
    assert!(err.contains("is missing"), "{err}");
    assert!(kc.reads.lock().unwrap().is_empty());
    assert!(read_marker(&dir).is_none(), "no marker: it runs again");
    assert_eq!(std::fs::read(store.vault_path()).unwrap(), before);
    assert!(!store.key_path().exists());

    std::fs::write(store.key_path(), key).unwrap();
    assert_eq!(
        store.get("ANTHROPIC_API_KEY").unwrap().as_deref(),
        Some("kept")
    );
}

#[test]
fn nothing_to_import_writes_no_vault_but_still_a_marker() {
    let (_t, dir, store) = setup();
    let kc = FakeKeychain::default();
    let out = import(&store, &kc, &accounts(&["ANTHROPIC_API_KEY"]), &dir).unwrap();
    assert!(out.ok() && out.imported.is_empty());
    assert!(!store.vault_path().exists());
    assert!(!store.key_path().exists());
    assert!(read_marker(&dir).is_some());
}

#[test]
fn a_damaged_marker_counts_as_never_ran() {
    let (_t, dir, _store) = setup();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(marker_path(&dir), b"not json").unwrap();
    assert!(read_marker(&dir).is_none());
}

#[test]
fn no_keychain_is_a_quiet_nothing_to_import() {
    let (_t, dir, store) = setup();
    let kc = FakeKeychain {
        unavailable: true,
        ..FakeKeychain::default()
    };
    let known = accounts(&["ANTHROPIC_API_KEY", "OPENAI_API_KEY", "env:GH_TOKEN"]);
    let out = import(&store, &kc, &known, &dir).unwrap();
    assert!(out.ok(), "not a failure");
    assert!(out.failed.is_empty() && out.imported.is_empty());
    assert!(out
        .unavailable
        .as_deref()
        .unwrap()
        .contains("platform secure storage"));
    assert_eq!(
        kc.reads.lock().unwrap().len(),
        1,
        "stops at the first answer"
    );
    assert_eq!(read_marker(&dir).unwrap(), out);
    assert!(
        crate::commands::secret_store::outcome_notice(&out).is_none(),
        "no notice"
    );
    assert!(!store.vault_path().exists());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn keyring_errors_map_to_unavailable_or_failed() {
    let boxed = || -> Box<dyn std::error::Error + Send + Sync> { "no D-Bus session".into() };
    assert!(matches!(
        classify("keychain entry A".into(), keyring::Error::NoStorageAccess(boxed())),
        KeychainError::Unavailable(m) if m.starts_with("keychain entry A")
    ));
    let platform = classify(
        "keychain read A".into(),
        keyring::Error::PlatformFailure(boxed()),
    );
    if cfg!(target_os = "linux") {
        assert!(matches!(platform, KeychainError::Unavailable(_)));
    } else {
        assert!(
            matches!(platform, KeychainError::Failed(_)),
            "a denied prompt on macOS"
        );
    }
    assert!(matches!(
        classify(
            "keychain read A".into(),
            keyring::Error::BadEncoding(vec![0xff])
        ),
        KeychainError::Failed(_)
    ));
}

#[test]
fn secret_reads_and_writes_are_not_blocked_while_the_keychain_is_slow() {
    let (_t, dir, store) = setup();
    store.set("OTHER", "x").unwrap();
    let store = std::sync::Arc::new(store);
    let kc = FakeKeychain {
        values: [("ANTHROPIC_API_KEY".to_string(), "a".to_string())].into(),
        delay: Some(std::time::Duration::from_millis(600)),
        ..FakeKeychain::default()
    };
    let bg = {
        let store = store.clone();
        let dir = dir.clone();
        std::thread::spawn(move || {
            import(
                &store,
                &kc,
                &accounts(&["ANTHROPIC_API_KEY", "OPENAI_API_KEY"]),
                &dir,
            )
            .unwrap()
        })
    };
    std::thread::sleep(std::time::Duration::from_millis(100));
    let started = std::time::Instant::now();
    assert_eq!(store.get("OTHER").unwrap().as_deref(), Some("x"));
    // A value saved meanwhile wins over the keychain's.
    store.set("ANTHROPIC_API_KEY", "typed-meanwhile").unwrap();
    assert!(
        started.elapsed() < std::time::Duration::from_millis(300),
        "the store was blocked by the import: {:?}",
        started.elapsed()
    );
    let out = bg.join().unwrap();
    assert!(out.imported.is_empty(), "the store's newer value is kept");
    assert_eq!(
        store.get("ANTHROPIC_API_KEY").unwrap().as_deref(),
        Some("typed-meanwhile")
    );
}
