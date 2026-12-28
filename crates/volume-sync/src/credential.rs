//! The credential of this device, in the key store of the system: the Keychain on
//! macOS, the Credential Manager on Windows, the Secret Service on Linux. It is never
//! in a file under `$NANOSB_HOME`, so a copy or a backup of that folder does not hold
//! it (decision V10 of nanosandboxai/cloud#117).

use uuid::Uuid;

use crate::error::{Error, Result};
use crate::secret::Secret;

/// Where the credential of a device is kept.
pub trait Credentials: Send + Sync {
    /// `None` when there is none for this device.
    fn get(&self, device: Uuid) -> Result<Option<Secret>>;
    fn set(&self, device: Uuid, credential: &Secret) -> Result<()>;
}

/// The name of the entries in the key store.
const SERVICE: &str = "ai.nanosandbox.cloud";

/// The key store of the system.
pub struct SystemKeyStore;

fn entry(device: Uuid) -> Result<keyring::Entry> {
    // (An entry says only that there is no store. This says why.)
    if let Err(e) = keyring::Entry::store_status() {
        return Err(Error::KeyStore(e.to_string()));
    }
    keyring::Entry::new(SERVICE, &device.to_string()).map_err(|e| Error::KeyStore(e.to_string()))
}

impl Credentials for SystemKeyStore {
    fn get(&self, device: Uuid) -> Result<Option<Secret>> {
        match entry(device)?.get_password() {
            Ok(text) => Ok(Some(Secret::new(text))),
            Err(keyring::Error::NoEntry) => Ok(None),
            // (`BadEncoding` holds the bytes, and does not print them.)
            Err(e) => Err(Error::KeyStore(e.to_string())),
        }
    }

    fn set(&self, device: Uuid, credential: &Secret) -> Result<()> {
        entry(device)?
            .set_password(credential.reveal())
            .map_err(|e| Error::KeyStore(e.to_string()))
    }
}
