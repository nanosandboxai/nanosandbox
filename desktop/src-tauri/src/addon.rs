//! Desktop add-ons: which one this app starts (`docs/desktop-addons.md`).
//!
//! An add-on is a folder with a signed `addon.json`. It runs as the user and
//! is not sandboxed, so the signature decides; everything here ends in "not
//! started" when a check fails. How it talks is in [`crate::addon_run`].

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use minisign_verify::{PublicKey, Signature};
use serde::de::{Error as _, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use sha2::{Digest, Sha256};

pub const MANIFEST: &str = "addon.json";
pub const SIGNATURE: &str = "addon.json.sig";
/// So that nothing else signed with the same key passes for an add-on.
const KIND: &str = "nanosandbox-desktop-addon";
pub const FORMAT: u64 = 1;

/// Written by the Finder on its own.
const IGNORED: &str = ".DS_Store";
const MAX_MANIFEST: u64 = 64 * 1024;
const MAX_FILES: usize = 200;
const MAX_DEPTH: usize = 8;

/// The highest release of each add-on this computer has run.
pub const SEEN_FILE: &str = "addon-seen.json";

/// The keys an add-on may be signed with, and the lowest release taken.
#[derive(Debug, Clone, Default)]
pub struct Trust {
    pub key: Option<String>,
    /// Only in a development build.
    pub test_key: Option<String>,
    pub min_release: u64,
}

impl Trust {
    /// What this app was built with (`build.rs`).
    pub fn built_in() -> Self {
        Self {
            key: option_env!("NSB_ADDON_PUBKEY").map(str::to_owned),
            test_key: option_env!("NSB_ADDON_TEST_PUBKEY").map(str::to_owned),
            min_release: min_release(option_env!("NSB_ADDON_MIN")),
        }
    }
}

/// A minimum nobody can read would let anything in: nothing passes then.
fn min_release(text: Option<&str>) -> u64 {
    text.map_or(0, |m| m.parse().unwrap_or(u64::MAX))
}

/// `addon.json`. A key given twice is an error.
#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    kind: String,
    format: u64,
    pub id: String,
    pub name: String,
    pub version: String,
    /// Only goes up.
    pub release: u64,
    system: String,
    program: String,
    /// The hosts whose pages it may open in the browser.
    #[serde(default)]
    pub pages: Vec<String>,
    #[serde(deserialize_with = "once")]
    files: BTreeMap<String, String>,
}

/// A map that names nothing twice.
fn once<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, String>, D::Error> {
    struct Once;
    impl<'de> Visitor<'de> for Once {
        type Value = BTreeMap<String, String>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("the files with their sha256")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = BTreeMap::new();
            while let Some((file, sum)) = map.next_entry()? {
                if out.insert(file, sum).is_some() {
                    return Err(A::Error::custom("a file is listed twice"));
                }
            }
            Ok(out)
        }
    }
    d.deserialize_map(Once)
}

/// An add-on that passed every check.
#[derive(Debug, Clone)]
pub struct AddOn {
    pub manifest: Manifest,
    pub program: PathBuf,
    /// Signed with the test key.
    pub test: bool,
}

impl AddOn {
    /// Its name in [`SEEN_FILE`].
    fn seen_as(&self) -> String {
        let key = if self.test { "test" } else { "release" };
        format!("{key}:{}", self.manifest.id)
    }
}

/// This computer as `addon.json` names it, such as `macos-arm64`.
pub fn system() -> String {
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        other => other,
    };
    format!("{}-{arch}", std::env::consts::OS)
}

/// Letters, digits, `-` and `_`, starting with a letter or digit.
pub fn is_id(id: &str) -> bool {
    id.len() <= 64
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// A path that names the same file on every system: relative, `/` between its
/// parts, nothing a system reads in another way.
fn is_plain(path: &str) -> bool {
    path.split('/').all(|part| {
        !part.is_empty()
            && part != ".."
            && !part.ends_with(['.', ' '])
            && part.chars().all(|c| c.is_ascii_graphic() || c == ' ')
            && !part.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
    })
}

fn read_small(file: &Path) -> Result<Vec<u8>, String> {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let meta = std::fs::symlink_metadata(file).map_err(|e| format!("{name}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{name} is not a file"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .and_then(|f| f.take(MAX_MANIFEST + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("{name}: {e}"))?;
    if bytes.len() as u64 > MAX_MANIFEST {
        return Err(format!("{name} is too large"));
    }
    Ok(bytes)
}

fn signed_with(key: &str, bytes: &[u8], signature: &Signature) -> bool {
    PublicKey::from_base64(key).is_ok_and(|k| k.verify(bytes, signature, false).is_ok())
}

fn sha256(file: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(file)?;
    let mut hash = Sha256::new();
    let mut part = vec![0; 256 * 1024];
    loop {
        match file.read(&mut part)? {
            0 => break,
            n => hash.update(&part[..n]),
        }
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// An error when another user of this computer could change `path`.
#[cfg(unix)]
fn only_ours(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    // SAFETY: takes nothing and cannot fail.
    let us = unsafe { libc::geteuid() };
    if meta.uid() != us && meta.uid() != 0 || meta.mode() & 0o022 != 0 {
        return Err(format!("{} can be changed by others", path.display()));
    }
    Ok(())
}

/// (The profile folder and the installed app are the user's alone.)
#[cfg(not(unix))]
fn only_ours(_path: &Path) -> Result<(), String> {
    Ok(())
}

/// Every file below `dir`, as `addon.json` writes its path; `left` counts files
/// and folders.
fn files_in(
    dir: &Path,
    at: &str,
    depth: usize,
    left: &mut usize,
    out: &mut BTreeSet<String>,
) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err("its folders are too deep".into());
    }
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{at}: {e}"))?;
    for entry in entries {
        *left = left.checked_sub(1).ok_or("it has too many files")?;
        let entry = entry.map_err(|e| format!("{at}: {e}"))?;
        let name = entry.file_name();
        let name = name.to_str().ok_or("a file's name is not readable")?;
        let path = if at.is_empty() {
            name.to_owned()
        } else {
            format!("{at}/{name}")
        };
        // (Not followed: a link is neither a file nor a folder here.)
        let kind = entry.file_type().map_err(|e| format!("{path}: {e}"))?;
        if !kind.is_dir() && !kind.is_file() {
            return Err(format!("{path} is a link or not a file"));
        }
        only_ours(&entry.path())?;
        if kind.is_dir() {
            files_in(&entry.path(), &path, depth + 1, left, out)?;
        } else if name != IGNORED {
            out.insert(path);
        }
    }
    Ok(())
}

/// Check the add-on in `dir`; the error says why it is not started. `Ok(None)`
/// when there is none.
pub fn check(dir: &Path, trust: &Trust, system: &str) -> Result<Option<AddOn>, String> {
    match std::fs::symlink_metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
        Ok(m) if !m.is_dir() => return Err("its folder is a link or a file".into()),
        Ok(_) => {}
    }
    // (`$NANOSB_HOME` or `desktop` may be a link: what counts is where it leads.)
    let dir = &dir.canonicalize().map_err(|e| e.to_string())?;
    // Its folder and the two above: `$NANOSB_HOME/desktop`, or the app's own.
    for folder in dir.ancestors().take(3) {
        only_ours(folder)?;
    }
    // The bytes checked are the bytes read below.
    let bytes = read_small(&dir.join(MANIFEST))?;
    let signature = String::from_utf8(read_small(&dir.join(SIGNATURE))?)
        .ok()
        .and_then(|s| Signature::decode(&s).ok())
        .ok_or("its signature is not readable")?;
    let by = |key: &Option<String>| {
        key.as_deref()
            .is_some_and(|k| signed_with(k, &bytes, &signature))
    };
    let test = match (by(&trust.key), by(&trust.test_key)) {
        (true, _) => false,
        (false, true) => true,
        (false, false) => return Err("its signature is not one this app takes".into()),
    };
    let manifest: Manifest =
        serde_json::from_slice(&bytes).map_err(|e| format!("{MANIFEST}: {e}"))?;
    if manifest.kind != KIND || manifest.format != FORMAT {
        return Err("it is of a kind or format this app does not read".into());
    }
    if manifest.system != system {
        return Err(format!("it is for {}", manifest.system));
    }
    if !is_id(&manifest.id) {
        return Err("its id is not valid".into());
    }
    if manifest.release < trust.min_release {
        return Err(format!("release {} is too old", manifest.release));
    }
    let mut spelled = BTreeSet::new();
    for file in manifest.files.keys() {
        if !is_plain(file) || !spelled.insert(file.to_ascii_lowercase()) {
            return Err(format!("{file} is not a plain path"));
        }
    }
    if !manifest.files.contains_key(&manifest.program) {
        return Err("its program is not one of its files".into());
    }
    let mut there = BTreeSet::new();
    files_in(dir, "", 0, &mut { MAX_FILES }, &mut there)?;
    there.remove(MANIFEST);
    there.remove(SIGNATURE);
    if let Some(extra) = there.iter().find(|f| !manifest.files.contains_key(*f)) {
        return Err(format!("{extra} is not listed"));
    }
    for (file, want) in &manifest.files {
        let got = sha256(&dir.join(file)).map_err(|e| format!("{file}: {e}"))?;
        if got != *want {
            return Err(format!("{file} was changed"));
        }
    }
    Ok(Some(AddOn {
        program: dir.join(&manifest.program),
        manifest,
        test,
    }))
}

fn read_seen(file: &Path) -> BTreeMap<String, u64> {
    std::fs::read(file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// The add-on to start: of those that pass in `dirs`, the highest release.
/// Each one refused is told to `refused`.
pub fn newest(
    dirs: &[PathBuf],
    trust: &Trust,
    system: &str,
    seen: &Path,
    mut refused: impl FnMut(&Path, &str),
) -> Option<AddOn> {
    if trust.key.is_none() && trust.test_key.is_none() {
        return None;
    }
    let seen = read_seen(seen);
    let mut best: Option<AddOn> = None;
    for dir in dirs {
        let found = check(dir, trust, system).and_then(|found| match found {
            Some(a)
                if seen
                    .get(&a.seen_as())
                    .is_some_and(|s| a.manifest.release < *s) =>
            {
                Err(format!(
                    "release {} is older than one run before",
                    a.manifest.release
                ))
            }
            found => Ok(found),
        });
        match found {
            Ok(Some(a))
                if best
                    .as_ref()
                    .is_none_or(|b| a.manifest.release > b.manifest.release) =>
            {
                best = Some(a);
            }
            Ok(_) => {}
            Err(why) => refused(dir, &why),
        }
    }
    best
}

/// Note that `addon` runs, so that an older one is not taken again.
pub fn note_seen(file: &Path, addon: &AddOn) -> std::io::Result<()> {
    let mut seen = read_seen(file);
    let key = addon.seen_as();
    if seen.get(&key).is_some_and(|s| *s >= addon.manifest.release) {
        return Ok(());
    }
    seen.insert(key, addon.manifest.release);
    crate::sandbox_skills::write_atomic(file, &serde_json::to_vec(&seen)?)
}

/// The address to open for `page`, if the add-on may: `https` to one of its own
/// hosts, on the usual port, naming no user. The test key also opens pages of
/// this computer. Only the address returned is the one checked.
pub fn may_open(addon: &AddOn, page: &str) -> Option<url::Url> {
    // (The parser drops line ends and tabs, and reads `\` as `/`.)
    let odd = |c: char| c.is_control() || c.is_whitespace() || c == '\\';
    if page.len() > 4096 || page.contains(odd) {
        return None;
    }
    let url = url::Url::parse(page).ok()?;
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let own = match (url.scheme(), url.host_str()) {
        ("https", Some(host)) => {
            url.port().is_none() && addon.manifest.pages.iter().any(|p| p == host)
        }
        ("http", Some("127.0.0.1")) => addon.test,
        _ => false,
    };
    own.then_some(url)
}

#[cfg(test)]
#[path = "addon_tests.rs"]
pub(crate) mod tests;
