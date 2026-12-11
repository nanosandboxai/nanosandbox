//! One-time import of the secrets earlier versions kept in the OS keychain
//! (macOS Keychain / Linux Secret Service, service [`KEYCHAIN_SERVICE`])
//! into the app's own store ([`crate::vault`]).
//!
//! This module is the only user of the `keyring` crate: the app never
//! writes to the keychain any more and reads it only here, once.
//!
//! **When.** At launch, in the background, unless the marker
//! `$NANOSB_HOME/desktop/secrets.migrated` exists; and when the user asks
//! (Settings → Provider keys → Import from Keychain).
//!
//! **What.** The accounts the app knows about: every provider key name (the
//! catalog's and the added ones), `env:<NAME>` for every secret app-wide
//! variable in `settings.json`, and `sandbox:<sandbox>:<NAME>` for every
//! secret in `desktop/sandbox-env/*.json`. An account the store already
//! holds is left alone (the store's value is newer). Keychain entries are
//! not deleted.
//!
//! **Outcome.** The marker records the names imported and the names that
//! could not be read (never a value), so a failure is reported once (a
//! notice at launch) and not retried on every launch; Settings shows it and
//! offers the retry. A store that cannot be read stops the import before
//! anything is written, and no marker is written then.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::vault::VaultStore;

/// The keychain service every earlier version saved secrets under.
pub const KEYCHAIN_SERVICE: &str = "ai.nanosandbox.desktop";
/// The marker's file name under `$NANOSB_HOME/desktop/`.
pub const MARKER_FILE: &str = "secrets.migrated";

/// The legacy keychain, read-only. Errors never contain a value.
pub trait LegacyKeychain {
    fn get(&self, account: &str) -> Result<Option<String>, String>;
}

/// The real keychain (`keyring`). Tests use a fake: constructing this in a
/// test build panics, so no test can reach the user's keychain.
pub struct OsKeychain(());

impl OsKeychain {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        #[cfg(test)]
        panic!("tests must not touch the real keychain: use a fake LegacyKeychain");
        #[cfg(not(test))]
        Self(())
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl LegacyKeychain for OsKeychain {
    fn get(&self, account: &str) -> Result<Option<String>, String> {
        let entry = keyring::Entry::new(KEYCHAIN_SERVICE, account)
            .map_err(|e| format!("keychain entry {account}: {e}"))?;
        match entry.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(format!("keychain read {account}: {e}")),
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
impl LegacyKeychain for OsKeychain {
    fn get(&self, _account: &str) -> Result<Option<String>, String> {
        Ok(None)
    }
}

/// The last import (names only), as the marker file and Settings hold it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(default)]
pub struct KeychainImport {
    /// An import finished (successfully or not); `false` = never ran.
    pub ran: bool,
    /// When it finished (epoch ms).
    #[ts(type = "number")]
    pub at_ms: u64,
    /// Accounts copied into the store.
    pub imported: Vec<String>,
    /// Accounts the keychain could not read (each was tried).
    pub failed: Vec<String>,
    /// Why it failed as a whole, or the first per-account error.
    pub error: Option<String>,
}

impl KeychainImport {
    pub fn ok(&self) -> bool {
        self.failed.is_empty() && self.error.is_none()
    }
}

pub fn marker_path(desktop_dir: &Path) -> PathBuf {
    desktop_dir.join(MARKER_FILE)
}

/// The marker (`None` when the import never ran or the marker is unreadable,
/// which only means it runs again).
pub fn read_marker(desktop_dir: &Path) -> Option<KeychainImport> {
    let bytes = std::fs::read(marker_path(desktop_dir)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_marker(desktop_dir: &Path, outcome: &KeychainImport) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let path = marker_path(desktop_dir);
    let tmp = desktop_dir.join(format!(".{MARKER_FILE}.{}.tmp", std::process::id()));
    let json = serde_json::to_vec_pretty(outcome)
        .map_err(|e| format!("serialize the import marker: {e}"))?;
    let result = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(&json)?;
        f.sync_all()?;
        std::fs::rename(&tmp, &path)
    })();
    if result.is_err() {
        std::fs::remove_file(&tmp).ok();
    }
    result.map_err(|e| format!("could not save {}: {e}", path.display()))
}

fn epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Copy every `accounts` entry the keychain has (and the store has not)
/// into `store` in one write, then record the outcome in the marker. An
/// unreadable store is an error and nothing is written (no marker either).
pub fn import(
    store: &VaultStore,
    keychain: &dyn LegacyKeychain,
    accounts: &[String],
    desktop_dir: &Path,
) -> Result<KeychainImport, String> {
    let mut outcome = KeychainImport {
        ran: true,
        ..KeychainImport::default()
    };
    store.update(|map| {
        for account in accounts {
            if map.contains(account) {
                continue;
            }
            match keychain.get(account) {
                Ok(Some(value)) => {
                    // Wiped when dropped, once copied into the map.
                    let value = zeroize::Zeroizing::new(value);
                    if !value.is_empty() {
                        map.insert(account, &value);
                        outcome.imported.push(account.clone());
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    outcome.error.get_or_insert(e);
                    outcome.failed.push(account.clone());
                }
            }
        }
        ((), !outcome.imported.is_empty())
    })?;
    outcome.at_ms = epoch_ms();
    write_marker(desktop_dir, &outcome)?;
    Ok(outcome)
}

#[cfg(test)]
#[path = "keychain_migrate_tests.rs"]
mod tests;
