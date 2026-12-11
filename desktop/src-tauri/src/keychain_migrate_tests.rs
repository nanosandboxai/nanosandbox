use std::collections::HashMap;
use std::sync::Mutex;

use super::*;
use crate::keys::SecretStore;

/// A fake keychain: values per account, accounts that fail, and every read.
#[derive(Default)]
struct FakeKeychain {
    values: HashMap<String, String>,
    failing: Vec<String>,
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
    fn get(&self, account: &str) -> Result<Option<String>, String> {
        self.reads.lock().unwrap().push(account.to_string());
        if self.failing.iter().any(|a| a == account) {
            return Err(format!("keychain read {account}: user canceled"));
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
