//! The app's own encrypted secret store: provider key values and the
//! Secrets store's values ([`crate::keys::SecretStore`] accounts: the key
//! name, `secret:<id>` per Secret entry). Before the one-time move into the
//! stores ([`crate::entry_migrate`]) it also held app-wide secret variables
//! (`env:<NAME>`) and each sandbox's own secrets (`sandbox:<sandbox>:<NAME>`);
//! the move deletes those accounts.
//!
//! **Files** (`$NANOSB_HOME/desktop/`, the directory kept at 0700):
//!
//! - `secrets.key`: 32 random bytes from the OS RNG, mode 0600, created on
//!   the first write. Never replaced while a vault exists.
//! - `secrets.vault`: mode 0600, rewritten atomically (tmp file, fsync,
//!   rename, fsync of the directory) on every change:
//!
//!   ```text
//!   "NSBVAULT" (8) | version = 1 (1) | nonce (24) | ciphertext + tag (16)
//!   ```
//!
//!   XChaCha20-Poly1305 with a fresh random nonce per write; the magic and
//!   version are the associated data, so a changed header fails like a
//!   changed body. The plaintext is the map, sorted by account:
//!   `count u32 LE`, then per entry `len u32 LE | account | len u32 LE | value`.
//! - `secrets.lock`: `flock`ed around every read and write, so two app
//!   processes never interleave a read-modify-write.
//!
//! **Failures are never an empty store.** A vault that is truncated,
//! changed, written by a newer app, or whose key file is missing or wrong
//! makes every read and write an error ([`VaultStore::problem`]) until the
//! user resets the store (Settings → Provider keys → Reset secret store),
//! so a later write can never replace the user's keys with an empty map.
//! A missing vault with or without a key file is an empty store.
//!
//! **Threat model.** This protects against accidental exposure: the vault
//! alone (a backup, a sync folder, a copied file) is unreadable without the
//! key file. It does not protect against software running as the user, which
//! can read both files, and deleting the key file makes the vault unreadable.
//!
//! Decrypted buffers and the map's strings are wiped (`zeroize`) when they
//! are dropped; values are never logged and no error message contains one.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use chacha20poly1305::aead::{Aead, Generate, KeyInit, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use zeroize::{Zeroize, Zeroizing};

use crate::keys::SecretStore;

/// The vault's file name under `$NANOSB_HOME/desktop/`.
pub const VAULT_FILE: &str = "secrets.vault";
/// The key file's name under `$NANOSB_HOME/desktop/`.
pub const KEY_FILE: &str = "secrets.key";
/// The lock file's name under `$NANOSB_HOME/desktop/`.
pub const LOCK_FILE: &str = "secrets.lock";
/// The vault's first bytes.
pub const MAGIC: &[u8; 8] = b"NSBVAULT";
/// The format this app writes (and the newest it reads).
pub const VERSION: u8 = 1;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const HEADER_LEN: usize = MAGIC.len() + 1;
const KEY_LEN: usize = 32;
/// What Settings calls the store ("saved to the encrypted secret store").
pub const LABEL: &str = "encrypted secret store";

/// Account → value, wiped when dropped.
#[derive(Default)]
pub struct SecretMap(BTreeMap<String, String>);

impl Drop for SecretMap {
    fn drop(&mut self) {
        for (mut k, mut v) in std::mem::take(&mut self.0) {
            k.zeroize();
            v.zeroize();
        }
    }
}

impl SecretMap {
    pub fn get(&self, account: &str) -> Option<&str> {
        self.0.get(account).map(String::as_str)
    }

    pub fn contains(&self, account: &str) -> bool {
        self.0.contains_key(account)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Set `account`; the old value (if any) is wiped.
    pub fn insert(&mut self, account: &str, value: &str) {
        if let Some(mut old) = self.0.insert(account.to_string(), value.to_string()) {
            old.zeroize();
        }
    }

    /// `true` when there was an entry; its value is wiped.
    pub fn remove(&mut self, account: &str) -> bool {
        match self.0.remove_entry(account) {
            Some((mut k, mut v)) => {
                k.zeroize();
                v.zeroize();
                true
            }
            None => false,
        }
    }

    /// The plaintext, sized exactly up front (no reallocation leaves a copy).
    fn encode(&self) -> Result<Zeroizing<Vec<u8>>, String> {
        let len32 =
            |n: usize| u32::try_from(n).map_err(|_| "the secret store is too large".to_string());
        let size = 4 + self
            .0
            .iter()
            .map(|(k, v)| 8 + k.len() + v.len())
            .sum::<usize>();
        let mut out = Zeroizing::new(Vec::with_capacity(size));
        out.extend_from_slice(&len32(self.0.len())?.to_le_bytes());
        for (k, v) in &self.0 {
            out.extend_from_slice(&len32(k.len())?.to_le_bytes());
            out.extend_from_slice(k.as_bytes());
            out.extend_from_slice(&len32(v.len())?.to_le_bytes());
            out.extend_from_slice(v.as_bytes());
        }
        Ok(out)
    }

    fn decode(bytes: &[u8]) -> Result<Self, String> {
        const BAD: &str = "the secret store's contents are not valid";
        let mut map = SecretMap::default();
        let mut at = 0usize;
        let mut take = |n: usize| -> Result<&[u8], String> {
            let end = at.checked_add(n).filter(|e| *e <= bytes.len()).ok_or(BAD)?;
            let s = &bytes[at..end];
            at = end;
            Ok(s)
        };
        let u32_at = |s: &[u8]| -> Result<usize, String> {
            let arr: [u8; 4] = s.try_into().map_err(|_| BAD.to_string())?;
            usize::try_from(u32::from_le_bytes(arr)).map_err(|_| BAD.to_string())
        };
        let count = u32_at(take(4)?)?;
        for _ in 0..count {
            let klen = u32_at(take(4)?)?;
            let k = std::str::from_utf8(take(klen)?).map_err(|_| BAD.to_string())?;
            let vlen = u32_at(take(4)?)?;
            let v = std::str::from_utf8(take(vlen)?).map_err(|_| BAD.to_string())?;
            // A duplicate account (never written by this app) replaces the
            // earlier value, which is wiped.
            map.insert(k, v);
        }
        if at != bytes.len() {
            return Err(BAD.into());
        }
        Ok(map)
    }
}

/// The store (managed state, shared with the key resolver).
pub struct VaultStore {
    dir: PathBuf,
    lock: Mutex<()>,
    /// Tests: stop a write after the tmp file is synced, before the rename
    /// (what a crash at that point leaves behind).
    #[cfg(test)]
    pub crash_before_rename: std::sync::atomic::AtomicBool,
}

/// The `flock` held for one operation (released when dropped).
#[cfg(unix)]
struct FileLock(File);

#[cfg(unix)]
impl Drop for FileLock {
    fn drop(&mut self) {
        use std::os::unix::io::AsRawFd;
        // SAFETY: plain syscall on an fd this guard owns.
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

/// The lock file, held for one operation (`nanosb_platform::sys::
/// lock_exclusive`: `LockFileEx`, released when the handle closes).
#[cfg(windows)]
struct FileLock(#[allow(dead_code)] File);

/// Open `path` (0600 when created) and take its exclusive lock, blocking
/// until another process's operation ends.
#[cfg(unix)]
fn lock_file(path: &Path) -> Result<FileLock, String> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::io::AsRawFd;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| io_err("open", path, e))?;
    // SAFETY: plain syscall on an fd we own; blocks until the other
    // process's operation ends.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(io_err("lock", path, std::io::Error::last_os_error()));
    }
    Ok(FileLock(file))
}

/// Open `path` and take its exclusive lock, blocking until another
/// process's operation ends.
#[cfg(windows)]
fn lock_file(path: &Path) -> Result<FileLock, String> {
    nanosb_platform::sys::lock_exclusive(path)
        .map(FileLock)
        .map_err(|e| io_err("lock", path, e))
}

fn io_err(what: &str, path: &Path, e: std::io::Error) -> String {
    format!("could not {what} {}: {e}", path.display())
}

/// Narrow `path`'s mode to `mode` when it allows more (a file copied in or
/// restored from a backup with looser permissions).
#[cfg(unix)]
fn tighten(path: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::metadata(path).map_err(|e| io_err("read", path, e))?;
    if meta.permissions().mode() & 0o777 & !mode != 0 {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .map_err(|e| io_err("set the permissions of", path, e))?;
    }
    Ok(())
}

/// Windows: no modes. The folder and the files the store creates are
/// restricted to the user when created (`restrict_to_user`); a file copied in
/// keeps the ACL it inherits (inside the profile: the user's own).
#[cfg(windows)]
fn tighten(_path: &Path, _mode: u32) -> Result<(), String> {
    Ok(())
}

impl VaultStore {
    /// The store in `dir` (`$NANOSB_HOME/desktop`). Nothing is created until
    /// the first write.
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            lock: Mutex::new(()),
            #[cfg(test)]
            crash_before_rename: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// The app's store under `home` (`$NANOSB_HOME`).
    pub fn for_home(home: &Path) -> Self {
        Self::new(crate::persist::desktop_dir(home))
    }

    pub fn vault_path(&self) -> PathBuf {
        self.dir.join(VAULT_FILE)
    }

    pub fn key_path(&self) -> PathBuf {
        self.dir.join(KEY_FILE)
    }

    /// The directory (0700) and both locks: this process's and the file's.
    fn locked(&self) -> Result<(MutexGuard<'_, ()>, FileLock), String> {
        let guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        // A folder replaced by a link (a junction) is refused before
        // anything is created in it or restricted through it.
        crate::persist::check_desktop_dir(&self.dir).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&self.dir).map_err(|e| io_err("create", &self.dir, e))?;
        // Windows: every time, like `tighten` on Unix (a folder settings or
        // the workspace created first keeps its inherited ACL otherwise).
        if cfg!(windows) {
            crate::fsio::make_private_dir(&self.dir)
                .map_err(|e| io_err("restrict", &self.dir, e))?;
            // A junction planted between the check and the restriction:
            // refused now, before anything is kept through it.
            crate::persist::check_desktop_dir(&self.dir).map_err(|e| e.to_string())?;
        }
        tighten(&self.dir, 0o700)?;
        let file = lock_file(&self.dir.join(LOCK_FILE))?;
        Ok((guard, file))
    }

    /// The key file's 32 bytes; `None` when there is none.
    fn read_key(&self) -> Result<Option<Zeroizing<[u8; KEY_LEN]>>, String> {
        let path = self.key_path();
        let mut file = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_err("read", &path, e)),
        };
        tighten(&path, 0o600)?;
        let mut buf = Zeroizing::new(Vec::with_capacity(KEY_LEN + 1));
        Read::by_ref(&mut file)
            .take(KEY_LEN as u64 + 1)
            .read_to_end(&mut buf)
            .map_err(|e| io_err("read", &path, e))?;
        if buf.len() != KEY_LEN {
            return Err(format!(
                "the secret store's key file {} is damaged (it must hold {KEY_LEN} bytes)",
                path.display()
            ));
        }
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        key.copy_from_slice(&buf);
        Ok(Some(key))
    }

    /// A new key file (only when there is neither a key nor a vault).
    fn create_key(&self) -> Result<Zeroizing<[u8; KEY_LEN]>, String> {
        let key = Zeroizing::new(<[u8; KEY_LEN]>::try_generate().map_err(|e| {
            format!("could not get random bytes from the system for the secret store's key: {e}")
        })?);
        self.write_atomic(&self.key_path(), key.as_slice())?;
        Ok(key)
    }

    fn cipher(key: &[u8; KEY_LEN]) -> XChaCha20Poly1305 {
        let mut k = Key::from(*key);
        let cipher = XChaCha20Poly1305::new(&k);
        k.as_mut_slice().zeroize();
        cipher
    }

    /// The map on disk (empty without a vault). Call with the locks held.
    fn load(&self) -> Result<SecretMap, String> {
        let path = self.vault_path();
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                // No vault: empty, but a damaged key file is reported now
                // (with Reset) rather than failing the first write.
                self.read_key()?;
                return Ok(SecretMap::default());
            }
            Err(e) => return Err(io_err("read", &path, e)),
        };
        tighten(&path, 0o600)?;
        if bytes.len() < HEADER_LEN || &bytes[..MAGIC.len()] != MAGIC {
            return Err(format!(
                "{} is not a Nanosandbox secret store",
                path.display()
            ));
        }
        let version = bytes[MAGIC.len()];
        if version > VERSION {
            return Err(format!(
                "{} was written by a newer Nanosandbox (format {version}); this app reads format {VERSION}",
                path.display()
            ));
        }
        if version == 0 {
            return Err(format!("{} is damaged (unknown format 0)", path.display()));
        }
        if bytes.len() < HEADER_LEN + NONCE_LEN + TAG_LEN {
            return Err(format!("{} is damaged (it is too short)", path.display()));
        }
        let Some(key) = self.read_key()? else {
            return Err(format!(
                "the secret store's key file {} is missing, so {} cannot be read",
                self.key_path().display(),
                path.display()
            ));
        };
        let (header, rest) = bytes.split_at(HEADER_LEN);
        let (nonce, body) = rest.split_at(NONCE_LEN);
        let nonce = XNonce::try_from(nonce)
            .map_err(|_| "the secret store's nonce is damaged".to_string())?;
        let plain = Zeroizing::new(
            Self::cipher(&key)
                .decrypt(
                    &nonce,
                    Payload {
                        msg: body,
                        aad: header,
                    },
                )
                .map_err(|_| {
                    format!(
                        "{} could not be decrypted: it was changed, or {} is not its key",
                        path.display(),
                        self.key_path().display()
                    )
                })?,
        );
        SecretMap::decode(&plain)
    }

    /// Encrypt `map` with the key (created when there is none yet) and
    /// replace the vault. Call with the locks held, after a successful
    /// [`Self::load`] (so an unreadable vault is never overwritten).
    fn store(&self, map: &SecretMap) -> Result<(), String> {
        let key = match self.read_key()? {
            Some(k) => k,
            None => self.create_key()?,
        };
        let nonce = XNonce::try_generate().map_err(|e| {
            format!("could not get random bytes from the system for the secret store: {e}")
        })?;
        let plain = map.encode()?;
        let header = [MAGIC.as_slice(), &[VERSION]].concat();
        let body = Self::cipher(&key)
            .encrypt(
                &nonce,
                Payload {
                    msg: &plain,
                    aad: &header,
                },
            )
            .map_err(|_| "could not encrypt the secret store".to_string())?;
        let mut out = Vec::with_capacity(HEADER_LEN + NONCE_LEN + body.len());
        out.extend_from_slice(&header);
        out.extend_from_slice(nonce.as_slice());
        out.extend_from_slice(&body);
        self.write_atomic(&self.vault_path(), &out)
    }

    /// Write `bytes` to `file` atomically: tmp file (0600, fsync), rename,
    /// fsync of the directory. A failure leaves `file` as it was.
    fn write_atomic(&self, file: &Path, bytes: &[u8]) -> Result<(), String> {
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| format!("{} is not a file path", file.display()))?;
        let tmp = self.dir.join(format!(".{name}.{}.tmp", std::process::id()));
        let result = (|| -> Result<(), String> {
            // A stale tmp (a crash, a reused pid) goes first; then a new
            // file only (O_EXCL), never through a symlink (O_NOFOLLOW).
            match std::fs::remove_file(&tmp) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                // A link to a folder (a Windows junction) is not a file:
                // removed as a folder, which takes the link only.
                Err(e)
                    if std::fs::symlink_metadata(&tmp)
                        .is_ok_and(|m| m.file_type().is_symlink()) =>
                {
                    std::fs::remove_dir(&tmp).map_err(|_| io_err("remove the stale", &tmp, e))?
                }
                Err(e) => return Err(io_err("remove the stale", &tmp, e)),
            }
            let mut f =
                crate::fsio::create_new(&tmp, 0o600).map_err(|e| io_err("create", &tmp, e))?;
            f.write_all(bytes).map_err(|e| io_err("write", &tmp, e))?;
            f.sync_all().map_err(|e| io_err("sync", &tmp, e))?;
            #[cfg(test)]
            if self
                .crash_before_rename
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err("simulated crash before rename".into());
            }
            crate::fsio::rename_into_place(&tmp, file).map_err(|e| io_err("replace", file, e))?;
            crate::fsio::sync_dir(&self.dir).map_err(|e| io_err("sync", &self.dir, e))
        })();
        #[cfg(test)]
        if self
            .crash_before_rename
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            // A crash leaves the tmp file behind.
            return result;
        }
        if result.is_err() {
            // Best effort: the original error is what matters.
            std::fs::remove_file(&tmp).ok();
        }
        result
    }

    /// Why the store cannot be read (`None` when it can).
    pub fn problem(&self) -> Option<String> {
        self.locked().and_then(|_l| self.load().map(|_| ())).err()
    }

    /// How many entries the store holds.
    pub fn count(&self) -> Result<usize, String> {
        let _l = self.locked()?;
        Ok(self.load()?.len())
    }

    /// Read the map once, under the locks (one decryption for many lookups).
    pub fn with_map<T>(&self, f: impl FnOnce(&SecretMap) -> T) -> Result<T, String> {
        let _l = self.locked()?;
        let map = self.load()?;
        Ok(f(&map))
    }

    /// One read-modify-write: `f` changes the map; it is saved when `f`
    /// returns `true`. An unreadable vault fails before `f` runs.
    pub fn update<T>(&self, f: impl FnOnce(&mut SecretMap) -> (T, bool)) -> Result<T, String> {
        let _l = self.locked()?;
        let mut map = self.load()?;
        let (out, changed) = f(&mut map);
        if changed {
            self.store(&map)?;
        }
        Ok(out)
    }

    /// Delete the vault and its key (Settings → Reset secret store): every
    /// stored value is gone; the next write starts a new store.
    pub fn reset(&self) -> Result<(), String> {
        let _l = self.locked()?;
        for path in [self.vault_path(), self.key_path()] {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(io_err("delete", &path, e)),
            }
        }
        crate::fsio::sync_dir(&self.dir).map_err(|e| io_err("sync", &self.dir, e))
    }
}

impl SecretStore for VaultStore {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        self.with_map(|m| m.get(key).map(str::to_string))
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.update(|m| {
            m.insert(key, value);
            ((), true)
        })
    }

    fn remove(&self, key: &str) -> Result<bool, String> {
        self.update(|m| {
            let had = m.remove(key);
            (had, had)
        })
    }

    fn label(&self) -> &'static str {
        LABEL
    }

    fn present(&self, keys: &[String]) -> Result<std::collections::HashSet<String>, String> {
        self.with_map(|m| {
            keys.iter()
                .filter(|k| m.get(k).is_some_and(|v| !v.is_empty()))
                .cloned()
                .collect()
        })
    }
}

#[cfg(test)]
#[path = "vault_tests.rs"]
mod tests;
