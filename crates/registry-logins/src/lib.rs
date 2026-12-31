//! The user's logins for private image registries. The desktop app writes them
//! (Images, *Registries*); every pull reads them, also those of the CLI and of
//! a sandbox that starts (`runtime::auth`), and they go before the logins of
//! `docker login`. The operating system's keychain is not used.
//!
//! **Files** (`$NANOSB_HOME/registry-logins/`, 0700), each 0600:
//!
//! - `logins.key`: 32 random bytes from the system, made on the first write.
//!   Never replaced while there is a vault.
//! - `logins.vault`: replaced whole on every change:
//!
//!   ```text
//!   "NSBLOGIN" (8) | version = 1 (1) | nonce (24) | ciphertext + tag (16)
//!   ```
//!
//!   XChaCha20-Poly1305 with a new random nonce per write, and the magic and
//!   version as associated data. The plaintext is JSON.
//! - `logins.lock`: locked around a change, so that no two interleave.
//!
//! **What this protects against**, as the desktop app's own secret store: a
//! vault alone (a backup, a synced folder, a copied file) can't be read without
//! the key file. Software that runs as the user can read both files.
//!
//! A vault that is damaged, or without its key, is an error and never an empty
//! list, so a later write can't replace the logins it has. No error has a
//! password in it.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use chacha20poly1305::aead::{Aead, Generate, KeyInit, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

/// The folder under `$NANOSB_HOME`.
pub const FOLDER: &str = "registry-logins";
const VAULT: &str = "logins.vault";
const KEY: &str = "logins.key";
const LOCK: &str = "logins.lock";

const MAGIC: &[u8; 8] = b"NSBLOGIN";
const VERSION: u8 = 1;
const HEADER_LEN: usize = MAGIC.len() + 1;
const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 24;
/// The longest user name, and password.
const MAX: usize = 4096;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// What was given is no login.
    #[error("{0}")]
    Invalid(&'static str),
    /// The logins that are there can't be read.
    #[error("{0}")]
    Unreadable(String),
    #[error("the registry logins could not be {what} ({path}): {source}")]
    Io {
        what: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Serialize, Deserialize)]
struct Login {
    username: String,
    password: String,
}

impl Drop for Login {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

/// The logins, by registry (`ghcr.io`, `registry.example.com:5000`; Docker Hub
/// is `docker.io`).
#[derive(Clone, Default)]
pub struct Logins(BTreeMap<String, Login>);

impl Logins {
    /// The user name and password for `registry`.
    pub fn get(&self, registry: &str) -> Option<(&str, &str)> {
        let login = self.0.get(registry)?;
        Some((&login.username, &login.password))
    }

    /// Each registry with its user name.
    pub fn names(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0
            .iter()
            .map(|(r, l)| (r.as_str(), l.username.as_str()))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// (Never the passwords.)
impl std::fmt::Debug for Logins {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.names()).finish()
    }
}

/// The registry that `text` names, as an image's name has it.
pub fn registry_name(text: &str) -> Result<String> {
    let text = text.trim().to_lowercase();
    let name = text.strip_prefix("https://").unwrap_or(&text);
    let name = name.trim_end_matches('/');
    if matches!(
        name,
        "docker.io"
            | "index.docker.io"
            | "index.docker.io/v1"
            | "registry-1.docker.io"
            | "hub.docker.com"
    ) {
        return Ok("docker.io".to_string());
    }
    let (host, port) = name.split_once(':').unwrap_or((name, "443"));
    let label = |l: &str| {
        !l.is_empty()
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    // As in an image's name: a first part without a dot or a port is no registry.
    let is_registry = host.contains('.') || name.contains(':') || host == "localhost";
    if name.len() > 255
        || !is_registry
        || !host.split('.').all(label)
        || !port.parse::<u16>().is_ok_and(|p| p > 0)
    {
        return Err(Error::Invalid(
            "Name the registry only, such as ghcr.io or registry.example.com:5000",
        ));
    }
    Ok(name.to_string())
}

/// The logins under `home` (`$NANOSB_HOME`); none when none was ever added.
pub fn load(home: &Path) -> Result<Logins> {
    let dir = home.join(FOLDER);
    let path = dir.join(VAULT);
    let Some(bytes) = read(&path)? else {
        return Ok(Logins::default());
    };
    let bad = |why: &str| {
        Error::Unreadable(format!(
            "The registry logins can't be read: {} {why}. To start again, delete {}",
            path.display(),
            dir.display()
        ))
    };
    if bytes.len() < HEADER_LEN + NONCE_LEN || &bytes[..MAGIC.len()] != MAGIC {
        return Err(bad("is damaged"));
    }
    if bytes[MAGIC.len()] != VERSION {
        return Err(bad("was written by another version of Nanosandbox"));
    }
    let key = read_key(&dir)?.ok_or_else(|| bad("has lost its key file"))?;
    let (header, rest) = bytes.split_at(HEADER_LEN);
    let (nonce, msg) = rest.split_at(NONCE_LEN);
    let nonce = XNonce::try_from(nonce).map_err(|_| bad("is damaged"))?;
    let plain = cipher(&key).decrypt(&nonce, Payload { msg, aad: header });
    let plain = Zeroizing::new(plain.map_err(|_| bad("was changed, or its key file was"))?);
    // (Without serde's own words, which can quote what it read.)
    let logins = serde_json::from_slice(&plain).map_err(|_| bad("is damaged"))?;
    Ok(Logins(logins))
}

/// Add the login for `registry`, or change it; without a `password` the one it
/// has stays.
pub fn save(home: &Path, registry: &str, username: &str, password: Option<&str>) -> Result<Logins> {
    let registry = registry_name(registry)?;
    let username = username.trim();
    let bad = |s: &str| s.len() > MAX || s.chars().any(char::is_control);
    if username.is_empty() || bad(username) {
        return Err(Error::Invalid("Say who signs in"));
    }
    if username.contains(':') {
        return Err(Error::Invalid("A user name has no colon"));
    }
    let password = password.filter(|p| !p.is_empty());
    if password.is_some_and(bad) {
        return Err(Error::Invalid(
            "The password or token has a line break, or is too long",
        ));
    }
    change(home, |all| {
        let password = match (password, all.0.get(&registry)) {
            (Some(new), _) => new.to_string(),
            (None, Some(old)) => old.password.clone(),
            (None, None) => return Err(Error::Invalid("A login needs a password or token")),
        };
        let username = username.to_string();
        all.0.insert(registry, Login { username, password });
        Ok(true)
    })
}

/// Delete the login for `registry`.
pub fn remove(home: &Path, registry: &str) -> Result<Logins> {
    change(home, |all| Ok(all.0.remove(registry).is_some()))
}

/// One change of the logins, written when `f` says that there was one.
fn change(home: &Path, f: impl FnOnce(&mut Logins) -> Result<bool>) -> Result<Logins> {
    let dir = home.join(FOLDER);
    make_dir(&dir).map_err(|e| io("saved", &dir, e))?;
    let lock = dir.join(LOCK);
    let _lock = nanosb_platform::sys::lock_exclusive(&lock).map_err(|e| io("locked", &lock, e))?;
    let mut all = load(home)?;
    if f(&mut all)? {
        store(&dir, &all)?;
    }
    Ok(all)
}

fn store(dir: &Path, all: &Logins) -> Result<()> {
    let random = |_| Error::Unreadable("the system gave no random bytes".to_string());
    let key = match read_key(dir)? {
        Some(key) => key,
        None => {
            let key = Zeroizing::new(<[u8; KEY_LEN]>::try_generate().map_err(random)?);
            write(&dir.join(KEY), key.as_slice())?;
            key
        }
    };
    let nonce = XNonce::try_generate().map_err(random)?;
    let failed = || Error::Unreadable("the registry logins could not be encrypted".to_string());
    let plain = Zeroizing::new(serde_json::to_vec(&all.0).map_err(|_| failed())?);
    let mut out = [MAGIC.as_slice(), &[VERSION]].concat();
    let payload = Payload {
        msg: &plain,
        aad: &out,
    };
    let body = cipher(&key)
        .encrypt(&nonce, payload)
        .map_err(|_| failed())?;
    out.extend_from_slice(nonce.as_slice());
    out.extend_from_slice(&body);
    write(&dir.join(VAULT), &out)
}

fn cipher(key: &[u8; KEY_LEN]) -> XChaCha20Poly1305 {
    let mut key = Key::from(*key);
    let cipher = XChaCha20Poly1305::new(&key);
    key.as_mut_slice().zeroize();
    cipher
}

fn read_key(dir: &Path) -> Result<Option<Zeroizing<[u8; KEY_LEN]>>> {
    let path = dir.join(KEY);
    let Some(bytes) = read(&path)? else {
        return Ok(None);
    };
    let key = <[u8; KEY_LEN]>::try_from(bytes.as_slice()).map_err(|_| {
        Error::Unreadable(format!(
            "The registry logins can't be read: their key file {} is damaged. To start again, delete {}",
            path.display(),
            dir.display()
        ))
    })?;
    Ok(Some(Zeroizing::new(key)))
}

fn io(what: &'static str, path: &Path, source: std::io::Error) -> Error {
    let path = path.to_path_buf();
    Error::Io { what, path, source }
}

/// What is in the file, or `None` without one.
fn read(path: &Path) -> Result<Option<Zeroizing<Vec<u8>>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(Zeroizing::new(bytes))),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io("read", path, e)),
    }
}

/// Replace `path` whole, for the user only: a failure leaves it as it was.
fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let done = (|| {
        // (One that a crash left.)
        match std::fs::remove_file(&tmp) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut file = create_new(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        nanosb_platform::fs::replace_file(&tmp, path)
    })();
    done.map_err(|e| {
        // Best effort: the first error is what matters.
        std::fs::remove_file(&tmp).ok();
        io("saved", path, e)
    })
}

#[cfg(unix)]
fn create_new(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = File::options();
    options.write(true).create_new(true).mode(0o600).open(path)
}

#[cfg(windows)]
fn create_new(path: &Path) -> std::io::Result<File> {
    let file = File::options().write(true).create_new(true).open(path)?;
    nanosb_platform::sys::restrict_to_user(path, false)?;
    Ok(file)
}

#[cfg(unix)]
fn make_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

#[cfg(windows)]
fn make_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    nanosb_platform::sys::restrict_to_user(dir, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(all: &Logins) -> Vec<(&str, &str)> {
        all.names().collect()
    }

    #[test]
    fn a_login_is_kept_changed_and_deleted() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        assert!(load(home).unwrap().is_empty());
        assert!(!home.join(FOLDER).exists(), "reading makes nothing");
        save(home, "https://GHCR.io/", " dana ", Some("pw-1")).unwrap();
        let all = save(home, "index.docker.io/v1/", "dana", Some("pw-2")).unwrap();
        assert_eq!(names(&all), [("docker.io", "dana"), ("ghcr.io", "dana")]);
        // Without a password, the one it has stays.
        save(home, "ghcr.io", "robot", None).unwrap();
        let all = load(home).unwrap();
        assert_eq!(all.get("ghcr.io"), Some(("robot", "pw-1")));
        assert_eq!(all.get("ghcr.io.evil.test"), None);
        assert_eq!(names(&remove(home, "docker.io").unwrap()).len(), 1);
        remove(home, "docker.io").unwrap();
        assert_eq!(names(&load(home).unwrap()), [("ghcr.io", "robot")]);
    }

    #[test]
    fn nothing_readable_is_on_the_disk() {
        let home = tempfile::tempdir().unwrap();
        let all = save(home.path(), "ghcr.io", "dana-user", Some("hush-hush")).unwrap();
        assert!(!format!("{all:?}").contains("hush"));
        let dir = home.path().join(FOLDER);
        let once = std::fs::read(dir.join(VAULT)).unwrap();
        for word in ["hush-hush", "dana-user", "ghcr.io"] {
            let found = once.windows(word.len()).any(|w| w == word.as_bytes());
            assert!(!found, "{word}");
        }
        // The same logins again are other bytes.
        save(home.path(), "ghcr.io", "dana-user", Some("hush-hush")).unwrap();
        assert_ne!(std::fs::read(dir.join(VAULT)).unwrap(), once);
        // The key, the vault and the lock, and no file in between.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_the_files() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        save(home.path(), "ghcr.io", "dana", Some("pw")).unwrap();
        let dir = home.path().join(FOLDER);
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join(KEY)), 0o600);
        assert_eq!(mode(&dir.join(VAULT)), 0o600);
    }

    #[test]
    fn what_is_no_login_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let pw = Some("pw");
        for registry in [
            "",
            "ghcr",
            "ghcr.io/acme",
            "http://ghcr.io",
            "a b.io",
            "x.io:0",
            "-a.io",
        ] {
            assert!(save(home, registry, "dana", pw).is_err(), "{registry}");
        }
        assert!(save(home, "localhost:5000", "dana", pw).is_ok());
        assert!(save(home, "ghcr.io", "", pw).is_err());
        assert!(save(home, "ghcr.io", "a:b", pw).is_err());
        assert!(save(home, "ghcr.io", "dana", None).is_err());
        assert!(save(home, "ghcr.io", "dana", Some("a\nb")).is_err());
    }

    #[test]
    fn what_cant_be_read_is_never_replaced() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        save(home, "ghcr.io", "dana", Some("pw")).unwrap();
        let (vault, key) = (home.join(FOLDER).join(VAULT), home.join(FOLDER).join(KEY));
        let whole = std::fs::read(&vault).unwrap();
        let right = std::fs::read(&key).unwrap();
        let refused = |why: &str| {
            let before = std::fs::read(&vault).unwrap();
            assert!(load(home).is_err(), "{why}");
            assert!(
                save(home, "docker.io", "dana", Some("pw")).is_err(),
                "{why}"
            );
            assert_eq!(std::fs::read(&vault).unwrap(), before, "{why}");
        };
        // Any byte that changed: the header, the nonce, the text, its tag.
        for at in [
            0,
            MAGIC.len(),
            HEADER_LEN,
            HEADER_LEN + NONCE_LEN,
            whole.len() - 1,
        ] {
            let mut bytes = whole.clone();
            bytes[at] ^= 1;
            std::fs::write(&vault, bytes).unwrap();
            refused(&format!("byte {at}"));
        }
        std::fs::write(&vault, &whole[..20]).unwrap();
        refused("cut");
        std::fs::write(&vault, &whole).unwrap();
        std::fs::write(&key, [0; KEY_LEN]).unwrap();
        refused("another key");
        std::fs::write(&key, b"short").unwrap();
        refused("a damaged key");
        std::fs::remove_file(&key).unwrap();
        refused("no key");
        assert!(!key.exists(), "no new key for an old vault");
        std::fs::write(&key, right).unwrap();
        assert_eq!(load(home).unwrap().get("ghcr.io"), Some(("dana", "pw")));
    }

    #[test]
    fn two_at_once_both_stay() {
        let home = tempfile::tempdir().unwrap();
        std::thread::scope(|s| {
            for i in 0..8 {
                let home = home.path();
                s.spawn(move || save(home, &format!("r{i}.io"), "dana", Some("pw")).unwrap());
            }
        });
        assert_eq!(names(&load(home.path()).unwrap()).len(), 8);
    }
}
