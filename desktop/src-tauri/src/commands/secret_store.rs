//! Settings → Provider keys → Secret store over IPC: the store's state, its
//! Reset, and the one-time Keychain import ([`crate::keychain_migrate`]).
//! Names and paths only; no value ever crosses IPC.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, Manager};
use ts_rs::TS;

use super::keys::Keys;
use super::sandboxes::blocking;
use crate::env_vars::{app_account, SandboxEnvStore};
use crate::error::{ApiError, ApiErrorCode};
use crate::keychain_migrate::{self, KeychainImport, LegacyKeychain, OsKeychain};
use crate::settings_store::SettingsStore;
use crate::vault::{self, VaultStore};

/// The store as managed state (the key resolver holds the same one).
pub type Vault = Arc<VaultStore>;

/// A Keychain import is running (launch or Settings): a second one waits
/// its turn as an error instead of reading the keychain twice.
#[derive(Default)]
pub struct KeychainImporting(AtomicBool);

/// How long a sandbox create waits for a running Keychain import, so keys
/// still being imported count as found.
pub const IMPORT_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

impl KeychainImporting {
    /// Wait (at most `limit`) until no Keychain import runs. Returns `true`
    /// when none runs any more, `false` when the limit passed first (the
    /// create then goes on with the keys the store has).
    pub fn wait_idle(&self, limit: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + limit;
        while self.0.load(Ordering::SeqCst) {
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        true
    }
}

/// Settings' view of the secret store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SecretStoreStatus {
    /// "encrypted secret store".
    pub label: String,
    /// The vault file and its key file (paths only).
    pub vault: String,
    pub key_file: String,
    /// How many values it holds (`None` when it can't be read).
    pub count: Option<u32>,
    /// Why it can't be read; Reset starts a new, empty store.
    pub problem: Option<String>,
    /// The last Keychain import (names only).
    pub keychain: KeychainImport,
    /// A Keychain import is running.
    pub importing: bool,
}

fn conflict(msg: String) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

/// Every account the app may have kept in the keychain: provider key names,
/// app-wide secrets, each sandbox's secrets (names only).
pub fn known_accounts(
    keys: &Keys,
    settings: &SettingsStore,
    sandbox_env: &SandboxEnvStore,
) -> Vec<String> {
    let mut all: BTreeSet<String> = keys.names();
    all.extend(
        settings
            .get()
            .env
            .vars
            .iter()
            .filter(|v| v.secret)
            .map(|v| app_account(&v.name)),
    );
    all.extend(sandbox_env.secret_accounts());
    all.into_iter().collect()
}

pub fn status(app: &AppHandle) -> SecretStoreStatus {
    let store = app.state::<Vault>();
    let (count, problem) = match store.count() {
        Ok(n) => (Some(u32::try_from(n).unwrap_or(u32::MAX)), None),
        Err(e) => (None, Some(e)),
    };
    let desktop = crate::persist::desktop_dir(&nanosb_host::supervisor::nanosb_home());
    SecretStoreStatus {
        label: vault::LABEL.to_string(),
        vault: store.vault_path().display().to_string(),
        key_file: store.key_path().display().to_string(),
        count,
        problem,
        keychain: keychain_migrate::read_marker(&desktop).unwrap_or_default(),
        importing: app.state::<KeychainImporting>().0.load(Ordering::SeqCst),
    }
}

/// Run one import (refused while another runs).
fn run_import(app: &AppHandle, keychain: &dyn LegacyKeychain) -> Result<KeychainImport, String> {
    struct Running<'a>(&'a AtomicBool);
    impl Drop for Running<'_> {
        fn drop(&mut self) {
            self.0.store(false, Ordering::SeqCst);
        }
    }
    let busy = &app.state::<KeychainImporting>().0;
    if busy.swap(true, Ordering::SeqCst) {
        return Err("an import from the Keychain is already running".into());
    }
    let _running = Running(busy);
    let accounts = known_accounts(
        &app.state::<Keys>(),
        &app.state::<SettingsStore>(),
        &app.state::<SandboxEnvStore>(),
    );
    let desktop = crate::persist::desktop_dir(&nanosb_host::supervisor::nanosb_home());
    keychain_migrate::import(&app.state::<Vault>(), keychain, &accounts, &desktop)
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

/// What went wrong in an import that did not read every account.
pub fn failure_text(outcome: &KeychainImport) -> String {
    let why = outcome.error.as_deref().unwrap_or("unknown error");
    let failed = outcome.failed.len();
    format!(
        "Could not import {failed} secret{} from the Keychain ({why}); imported {}. Retry in Settings → Provider keys",
        plural(failed),
        outcome.imported.len()
    )
}

/// The notice for an import's outcome (names and counts only); `None` when
/// there was nothing to import.
pub fn outcome_notice(outcome: &KeychainImport) -> Option<String> {
    if !outcome.ok() {
        return Some(failure_text(outcome));
    }
    let n = outcome.imported.len();
    (n > 0).then(|| {
        format!(
            "Imported {n} secret{} from the Keychain into the {}",
            plural(n),
            vault::LABEL
        )
    })
}

/// At launch: import from the Keychain once (in the background; macOS may
/// ask one last time for each entry). Skipped when the marker exists. An
/// unreadable store is reported instead (and the import waits for a Reset
/// or a fixed key file).
pub fn spawn_launch_import(app: &AppHandle) {
    let desktop = crate::persist::desktop_dir(&nanosb_host::supervisor::nanosb_home());
    if let Some(problem) = app.state::<Vault>().problem() {
        super::app::notify(
            app,
            format!(
                "The secret store can't be read: {problem}. Reset it in Settings → Provider keys"
            ),
        );
        return;
    }
    if keychain_migrate::read_marker(&desktop).is_some() {
        return;
    }
    let handle = app.clone();
    let spawned = std::thread::Builder::new()
        .name("keychain-import".into())
        .spawn(move || match run_import(&handle, &OsKeychain::new()) {
            Ok(outcome) => {
                let home = nanosb_host::supervisor::nanosb_home();
                for text in after_launch_import(
                    &outcome,
                    &home,
                    &handle.state::<SettingsStore>(),
                    &*handle.state::<Vault>(),
                    &handle.state::<SandboxEnvStore>(),
                ) {
                    super::app::notify(&handle, text);
                }
            }
            Err(e) => super::app::notify(
                &handle,
                format!("Could not import secrets from the Keychain: {e}"),
            ),
        });
    if let Err(e) = spawned {
        super::app::notify(app, format!("Could not start the Keychain import: {e}"));
    }
}

/// What follows the launch Keychain import, whatever its outcome: the
/// one-time move into the stores ([`crate::entry_migrate`]) runs this same
/// launch, so no ordinary action meets a version 1 sandbox file whose own
/// variables were not moved yet. A value a partial import left only in the
/// Keychain is moved without it and shows as "Value missing" (set again on
/// the Secrets page; the move's notice counts them). Returns the notices:
/// the import's, then the move's.
pub fn after_launch_import(
    outcome: &KeychainImport,
    home: &std::path::Path,
    settings: &SettingsStore,
    store: &dyn crate::keys::SecretStore,
    sandbox_env: &SandboxEnvStore,
) -> Vec<String> {
    let moved = crate::entry_migrate::migrate(home, settings, store, sandbox_env);
    outcome_notice(outcome)
        .into_iter()
        .chain(store_migration_notice(moved))
        .collect()
}

/// The notice for a run of the one-time move into the stores
/// ([`crate::entry_migrate`]): its failure, or the secrets it moved without
/// a value; `None` when there is nothing to say.
pub fn store_migration_notice(
    result: Result<crate::entry_migrate::MigrateReport, String>,
) -> Option<String> {
    match result {
        // The message says what state the variables are in.
        Err(e) => Some(format!(
            "Could not move your environment variables into Secrets and Environment: {e}"
        )),
        Ok(r) => {
            let mut lines = Vec::new();
            if r.missing > 0 {
                lines.push(format!(
                    "{} moved secret{} had no stored value; set {} again on the Secrets page",
                    r.missing,
                    plural(r.missing),
                    if r.missing == 1 { "it" } else { "them" }
                ));
            }
            if !r.not_default.is_empty() {
                let n = r.not_default.len();
                lines.push(format!(
                    "{} moved app-wide variable{} ({}) {} not a default, since an entry you added is the default for {}",
                    n,
                    plural(n),
                    r.not_default.join(", "),
                    if n == 1 { "is" } else { "are" },
                    if n == 1 { "it" } else { "them" }
                ));
            }
            if r.renamed > 0 {
                lines.push(format!(
                    "{} moved entr{} got a number because an entry you added has {} name",
                    r.renamed,
                    if r.renamed == 1 { "y" } else { "ies" },
                    if r.renamed == 1 { "its" } else { "their" }
                ));
            }
            (!lines.is_empty()).then(|| lines.join(". "))
        }
    }
}

/// Run the one-time move into the stores ([`crate::entry_migrate`]) when
/// it can run now: the secret store can be read and the one-time Keychain
/// import has run (its marker exists; else the launch import runs the move
/// after it, see [`spawn_launch_import`]). Returns the notice to show.
pub fn migrate_stores_at_launch(
    home: &std::path::Path,
    settings: &SettingsStore,
    store: &Vault,
    sandbox_env: &SandboxEnvStore,
) -> Option<String> {
    let desktop = crate::persist::desktop_dir(home);
    if store.problem().is_some() || keychain_migrate::read_marker(&desktop).is_none() {
        return None;
    }
    store_migration_notice(crate::entry_migrate::migrate(
        home,
        settings,
        store,
        sandbox_env,
    ))
}

/// The secret store's state (paths, problem, last Keychain import).
#[tauri::command]
pub async fn secret_store_status(app: AppHandle) -> Result<SecretStoreStatus, ApiError> {
    blocking(move || Ok(status(&app))).await
}

/// Delete the vault and its key: every stored provider key and secret is
/// gone (they show as Missing). The UI asks first.
#[tauri::command]
pub async fn secret_store_reset(app: AppHandle) -> Result<SecretStoreStatus, ApiError> {
    blocking(move || {
        app.state::<Vault>().reset().map_err(conflict)?;
        Ok(status(&app))
    })
    .await
}

/// Import from the Keychain again (Settings' retry). Accounts the store
/// already holds are kept.
#[tauri::command]
pub async fn secret_store_import_keychain(app: AppHandle) -> Result<SecretStoreStatus, ApiError> {
    blocking(move || {
        let outcome = run_import(&app, &OsKeychain::new()).map_err(conflict)?;
        if !outcome.ok() {
            return Err(conflict(failure_text(&outcome)));
        }
        Ok(status(&app))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{process_env, KeyResolver, MemoryStore};

    #[test]
    fn store_migration_notice_names_a_failure_or_missing_values() {
        use crate::entry_migrate::MigrateReport;
        assert_eq!(store_migration_notice(Ok(MigrateReport::default())), None);
        let failed =
            store_migration_notice(Err("disk full. Your variables were moved".into())).unwrap();
        assert!(
            failed.ends_with(": disk full. Your variables were moved"),
            "{failed}"
        );
        let missing = MigrateReport {
            secrets: 3,
            missing: 2,
            ..MigrateReport::default()
        };
        let text = store_migration_notice(Ok(missing)).unwrap();
        assert!(text.starts_with("2 moved secrets"), "{text}");
        // Collisions with entries added by hand are told, not only logged.
        let clashed = MigrateReport {
            not_default: vec!["FOO".into()],
            renamed: 2,
            ..MigrateReport::default()
        };
        assert_eq!(
            store_migration_notice(Ok(clashed)).as_deref(),
            Some("1 moved app-wide variable (FOO) is not a default, since an entry you added is the default for it. 2 moved entries got a number because an entry you added has their name")
        );
    }

    #[test]
    fn the_move_runs_after_a_partial_keychain_import() {
        let tmp = tempfile::tempdir().unwrap();
        let settings = SettingsStore::open(crate::settings_store::settings_file(tmp.path()));
        let store = MemoryStore::default();
        let env = SandboxEnvStore::for_home(tmp.path());
        let dir = crate::persist::desktop_dir(tmp.path()).join(crate::env_vars::SANDBOX_ENV_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        // DB_PASS's value stayed in the Keychain (the import failed for it).
        std::fs::write(
            dir.join("a.json"),
            serde_json::to_vec(&serde_json::json!({
                "version": 1,
                "vars": [
                    { "name": "DB_URL", "value": "postgres://db", "secret": false },
                    { "name": "DB_PASS", "value": null, "secret": true }
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let partial = KeychainImport {
            ran: true,
            failed: vec!["sandbox:a:DB_PASS".into()],
            error: Some("keychain read: denied".into()),
            ..KeychainImport::default()
        };
        assert!(!partial.ok());
        let notices = after_launch_import(&partial, tmp.path(), &settings, &store, &env);
        assert!(crate::persist::desktop_dir(tmp.path())
            .join(crate::entry_migrate::MARKER_FILE)
            .exists());
        assert_eq!(notices.len(), 2, "{notices:?}");
        assert!(notices[0].starts_with("Could not import"), "{notices:?}");
        assert!(
            notices[1].starts_with("1 moved secret had no stored value"),
            "{notices:?}"
        );
        let s = settings.get();
        assert!(s.env.entries.iter().any(|e| e.variable == "DB_URL"));
        assert!(s.secrets.entries.iter().any(|e| e.variable == "DB_PASS"));
        assert_eq!(env.load("a").unwrap().picks.picked.len(), 2);
    }

    #[test]
    fn migration_waits_for_the_keychain_import() {
        let tmp = tempfile::tempdir().unwrap();
        let settings = SettingsStore::open(crate::settings_store::settings_file(tmp.path()));
        let store: Vault = Arc::new(VaultStore::for_home(tmp.path()));
        let env = SandboxEnvStore::for_home(tmp.path());
        let marker =
            crate::persist::desktop_dir(tmp.path()).join(crate::entry_migrate::MARKER_FILE);
        // No Keychain import marker: not now.
        assert_eq!(
            migrate_stores_at_launch(tmp.path(), &settings, &store, &env),
            None
        );
        assert!(!marker.exists());
        let desktop = crate::persist::desktop_dir(tmp.path());
        std::fs::create_dir_all(&desktop).unwrap();
        std::fs::write(desktop.join(keychain_migrate::MARKER_FILE), b"{}").unwrap();
        assert_eq!(
            migrate_stores_at_launch(tmp.path(), &settings, &store, &env),
            None
        );
        assert!(marker.exists());
    }

    #[test]
    fn known_accounts_cover_keys_app_secrets_and_sandbox_secrets() {
        let tmp = tempfile::tempdir().unwrap();
        let mem = MemoryStore::default();
        // App-wide variables of an earlier version (before the one-time
        // migration).
        let file = crate::settings_store::settings_file(tmp.path());
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            serde_json::to_vec(&serde_json::json!({
                "version": 1,
                "env": { "vars": [
                    { "name": "GH_TOKEN", "value": null, "secret": true },
                    { "name": "NODE_ENV", "value": "dev", "secret": false }
                ] }
            }))
            .unwrap(),
        )
        .unwrap();
        let settings = SettingsStore::open(file);
        let env = SandboxEnvStore::new(tmp.path().join("sandbox-env"));
        // A version 1 sandbox file (before the one-time migration).
        std::fs::create_dir_all(tmp.path().join("sandbox-env")).unwrap();
        std::fs::write(
            tmp.path().join("sandbox-env/claude-1.json"),
            serde_json::to_vec(&serde_json::json!({
                "version": 1,
                "vars": [
                    { "name": "DB_PASS", "value": null, "secret": true },
                    { "name": "NODE_ENV", "value": "dev", "secret": false }
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(tmp.path().join("sandbox-env/broken.json"), b"{").unwrap();

        let keys = Keys::new(KeyResolver::new(Box::new(process_env), Box::new(mem)));
        let all = known_accounts(&keys, &settings, &env);
        for want in [
            "ANTHROPIC_API_KEY",
            "env:GH_TOKEN",
            "sandbox:claude-1:DB_PASS",
        ] {
            assert!(all.iter().any(|a| a == want), "{want}");
        }
        assert!(
            !all.iter().any(|a| a.contains("NODE_ENV")),
            "plain values were never secret"
        );
    }

    #[test]
    fn notices_name_counts_never_values() {
        let ok = KeychainImport {
            ran: true,
            imported: vec!["A".into(), "B".into()],
            ..KeychainImport::default()
        };
        assert_eq!(
            outcome_notice(&ok).as_deref(),
            Some("Imported 2 secrets from the Keychain into the encrypted secret store")
        );
        let none = KeychainImport {
            ran: true,
            ..KeychainImport::default()
        };
        assert_eq!(outcome_notice(&none), None);
        let failed = KeychainImport {
            ran: true,
            imported: vec!["A".into()],
            failed: vec!["B".into()],
            error: Some("keychain read B: denied".into()),
            ..KeychainImport::default()
        };
        assert_eq!(
            outcome_notice(&failed).as_deref(),
            Some("Could not import 1 secret from the Keychain (keychain read B: denied); imported 1. Retry in Settings → Provider keys")
        );
    }
}

#[cfg(test)]
mod importing_tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn wait_idle_returns_at_once_when_no_import_runs() {
        assert!(KeychainImporting::default().wait_idle(Duration::from_millis(10)));
    }

    #[test]
    fn wait_idle_waits_for_a_running_import_to_end() {
        let flag = Arc::new(KeychainImporting::default());
        flag.0.store(true, Ordering::SeqCst);
        let ender = Arc::clone(&flag);
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            ender.0.store(false, Ordering::SeqCst);
        });
        assert!(flag.wait_idle(Duration::from_secs(5)));
        t.join().expect("ender thread");
    }

    #[test]
    fn wait_idle_gives_up_after_its_limit() {
        let flag = KeychainImporting::default();
        flag.0.store(true, Ordering::SeqCst);
        assert!(!flag.wait_idle(Duration::from_millis(60)));
    }
}
