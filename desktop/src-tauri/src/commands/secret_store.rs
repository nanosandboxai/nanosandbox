//! Settings → Provider keys → Secret store over IPC: the store's state and
//! its Reset. Names and paths only; no value ever crosses IPC.

use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, Manager};
use ts_rs::TS;

use super::sandboxes::blocking;
use crate::env_vars::SandboxEnvStore;
use crate::error::{ApiError, ApiErrorCode};
use crate::settings_store::SettingsStore;
use crate::vault::{self, VaultStore};

/// The store as managed state (the key resolver holds the same one).
pub type Vault = Arc<VaultStore>;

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
}

fn conflict(msg: String) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

pub fn status(app: &AppHandle) -> SecretStoreStatus {
    let store = app.state::<Vault>();
    let (count, problem) = match store.count() {
        Ok(n) => (Some(u32::try_from(n).unwrap_or(u32::MAX)), None),
        Err(e) => (None, Some(e)),
    };
    SecretStoreStatus {
        label: vault::LABEL.to_string(),
        vault: store.vault_path().display().to_string(),
        key_file: store.key_path().display().to_string(),
        count,
        problem,
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

/// At launch: say so when the secret store can't be read (Reset is in
/// Settings → Provider keys).
pub fn report_store_problem(app: &AppHandle) {
    if let Some(problem) = app.state::<Vault>().problem() {
        super::app::notify(
            app,
            format!(
                "The secret store can't be read: {problem}. Reset it in Settings → Provider keys"
            ),
        );
    }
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
/// it can run now: the secret store can be read. Returns the notice to
/// show. (A secret an earlier version kept only in the OS keychain is moved
/// without its value and shows as "Value missing": set it again on the
/// Secrets page.)
pub fn migrate_stores_at_launch(
    home: &std::path::Path,
    settings: &SettingsStore,
    store: &Vault,
    sandbox_env: &SandboxEnvStore,
) -> Option<String> {
    if store.problem().is_some() {
        return None;
    }
    store_migration_notice(crate::entry_migrate::migrate(
        home,
        settings,
        store,
        sandbox_env,
    ))
}

/// The secret store's state (paths, problem).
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn migration_runs_at_launch_once_the_store_reads() {
        let tmp = tempfile::tempdir().unwrap();
        let settings = SettingsStore::open(crate::settings_store::settings_file(tmp.path()));
        let store: Vault = Arc::new(VaultStore::for_home(tmp.path()));
        let env = SandboxEnvStore::for_home(tmp.path());
        let marker =
            crate::persist::desktop_dir(tmp.path()).join(crate::entry_migrate::MARKER_FILE);
        assert_eq!(
            migrate_stores_at_launch(tmp.path(), &settings, &store, &env),
            None
        );
        assert!(marker.exists());
    }
}
