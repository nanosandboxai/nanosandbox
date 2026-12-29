//! The Artifacts library: files the user keeps on this computer and gives to
//! sandboxes again and again.
//!
//! **Entries.** `settings.json` `artifacts.entries` holds one
//! [`ArtifactEntry`] per file: a stable random `id` (the generator of
//! [`crate::entry_store`]), a `name` unique in the library and checked by
//! [`crate::validation::artifact_name`] (it becomes the file's name in the
//! guest), its size and `content_hash` (lowercase hex sha256), who gets it
//! ([`Given`]) and `changed_ms` (raised when the content changes).
//!
//! **Content.** Each file lives in
//! `$NANOSB_HOME/desktop/artifacts/<id>/content`, copied through a temp file
//! and renamed. At most [`ARTIFACT_MAX`] bytes, the limit of an upload. A
//! link is never followed.
//!
//! **Rules.** A new sandbox starts with every file given to all sandboxes or
//! to its project, except those it excludes, plus the files it picks
//! ([`effective`]). What a sandbox has is recorded apart
//! ([`crate::sandbox_artifacts`]): changing or deleting a library file never
//! touches a sandbox.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

use crate::entry_store::{random_id, valid_id};
use crate::error::{ApiError, ApiErrorCode};
use crate::settings_store::{Settings, SettingsStore};

/// The largest file (bytes): what an upload carries.
pub const ARTIFACT_MAX: u64 = 100 * 1024 * 1024;

/// A stored file's name in its folder.
const CONTENT: &str = "content";

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

fn not_found() -> ApiError {
    ApiError::new(ApiErrorCode::NotFound, "The file is no longer in Artifacts")
}

/// Which new sandboxes start with a file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "to", rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum Given {
    /// Every new sandbox.
    All,
    /// New sandboxes of these projects (absolute paths).
    Projects { paths: Vec<String> },
    /// Only those that pick it.
    #[default]
    Picked,
}

/// A file as `settings.json` stores it (never its content).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ArtifactEntry {
    /// 16 lowercase hex characters, never changed.
    pub id: String,
    /// Unique in the library; the file's name in the guest.
    pub name: String,
    #[ts(type = "number")]
    pub size: u64,
    /// Lowercase hex sha256 of the content.
    pub content_hash: String,
    pub given: Given,
    /// When the content last changed (ms since the epoch).
    #[ts(type = "number")]
    pub changed_ms: u64,
    /// Fields this app does not know (a newer app wrote them): kept as they
    /// are and written back unchanged.
    #[serde(flatten)]
    #[ts(skip)]
    pub extra: Map<String, Value>,
}

/// What a new sandbox takes from the library, and files only for it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ArtifactPicks {
    /// Library files it picks (ids; ids no file has are ignored).
    pub picked: Vec<String>,
    /// Files it would start with but leaves out.
    pub excluded: Vec<String>,
    /// Files on this computer it alone gets (absolute paths).
    pub files: Vec<String>,
}

/// `$NANOSB_HOME/desktop/artifacts`.
pub fn dir(home: &Path) -> PathBuf {
    crate::persist::desktop_dir(home).join("artifacts")
}

/// `<dir>/<id>/content` (`id` must be checked with [`valid_id`] first).
pub fn content_file(home: &Path, id: &str) -> PathBuf {
    dir(home).join(id).join(CONTENT)
}

/// A name as the field checks it ([`crate::validation::artifact_name`]).
pub fn check_name(name: &str) -> Result<(), ApiError> {
    crate::validation::artifact_name(name).map_err(|m| conflict(format!("Name: {m}")))
}

pub(crate) fn epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn new_id(s: &Settings) -> Result<String, ApiError> {
    random_id(&|id| s.artifacts.entries.iter().any(|e| e.id == id))
}

fn entries_patch(list: &[ArtifactEntry]) -> Value {
    serde_json::json!({ "artifacts": { "entries": list } })
}

/// The files, in the order they were added.
pub fn list(settings: &SettingsStore) -> Vec<ArtifactEntry> {
    settings.get().artifacts.entries
}

/// File `id` (`NotFound`: the library has it no longer).
pub fn get(settings: &SettingsStore, id: &str) -> Result<ArtifactEntry, ApiError> {
    list(settings)
        .into_iter()
        .find(|e| e.id == id)
        .ok_or_else(not_found)
}

/// A file on this computer, opened for reading: a regular file (no link, no
/// folder) of at most [`ARTIFACT_MAX`] bytes; its name and size.
pub fn open(path: &Path) -> Result<(std::fs::File, String, u64), ApiError> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| conflict(format!("Unsupported file name: {}", path.display())))?
        .to_string();
    let failed = |e: std::io::Error| conflict(format!("{name} can't be read: {e}"));
    let kind = std::fs::symlink_metadata(path).map_err(failed)?;
    if kind.file_type().is_symlink() {
        return Err(conflict(format!("{name} is a link, not a file")));
    }
    if kind.is_dir() {
        return Err(conflict(format!("{name} is a folder; choose files")));
    }
    if !kind.is_file() {
        return Err(conflict(format!("{name} is not a regular file")));
    }
    let file = crate::commands::fs::open_nofollow(path).map_err(failed)?;
    let size = file.metadata().map_err(failed)?.len();
    if size > ARTIFACT_MAX {
        return Err(crate::commands::fs::too_large(&name, size));
    }
    Ok((file, name, size))
}

/// New content, written beside where it goes and not yet in place.
struct Staged {
    tmp: PathBuf,
    size: u64,
    hash: String,
}

impl Drop for Staged {
    fn drop(&mut self) {
        // (Gone already once it was moved into place.)
        let _ = std::fs::remove_file(&self.tmp);
    }
}

/// Copy `from` into a temp file of [`dir`], hashed on the way.
fn stage(home: &Path, from: &mut dyn Read) -> Result<Staged, ApiError> {
    use sha2::{Digest, Sha256};
    let dir = dir(home);
    let failed = |e: std::io::Error| ApiError::internal(format!("could not save the file: {e}"));
    crate::persist::refuse_linked_desktop(&dir).map_err(failed)?;
    std::fs::create_dir_all(&dir).map_err(failed)?;
    let tmp = dir.join(format!(".{}.tmp", random_id(&|_| false)?));
    let mut file = crate::fsio::create_new(&tmp, 0o600).map_err(failed)?;
    let mut staged = Staged {
        tmp,
        size: 0,
        hash: String::new(),
    };
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = from.read(&mut buf).map_err(failed)?;
        if n == 0 {
            break;
        }
        staged.size += n as u64;
        if staged.size > ARTIFACT_MAX {
            return Err(conflict(format!(
                "The file is larger than {} MB",
                ARTIFACT_MAX >> 20
            )));
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(failed)?;
    }
    file.sync_all().map_err(failed)?;
    staged.hash = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(staged)
}

/// Move `staged` to where file `id` lives.
fn place(home: &Path, id: &str, staged: &Staged) -> Result<(), ApiError> {
    let to = content_file(home, id);
    let failed =
        |e: std::io::Error| ApiError::internal(format!("could not save {}: {e}", to.display()));
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir).map_err(failed)?;
    }
    crate::fsio::rename_into_place(&staged.tmp, &to).map_err(failed)
}

/// Paths of [`Given::Projects`] as they are kept: absolute, once each; none
/// left is refused.
fn tidy(given: Given) -> Result<Given, ApiError> {
    let Given::Projects { paths } = given else {
        return Ok(given);
    };
    let paths: Vec<String> = paths
        .iter()
        .map(|p| project_key(p))
        .filter(|p| Path::new(p).is_absolute())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if paths.is_empty() {
        return Err(conflict("Given to: choose at least one project"));
    }
    Ok(Given::Projects { paths })
}

/// A project path without the separators at its end.
fn project_key(path: &str) -> String {
    let short = path.trim_end_matches(['/', '\\']);
    if short.is_empty() { path } else { short }.to_string()
}

/// Add `content` as `name`. A name the library has is refused, or with
/// `replace` gets the new content (its id, and so every sandbox's reference,
/// stays).
pub fn add(
    settings: &SettingsStore,
    home: &Path,
    name: &str,
    content: &mut dyn Read,
    given: Given,
    replace: bool,
) -> Result<ArtifactEntry, ApiError> {
    check_name(name)?;
    let given = tidy(given)?;
    let known = |s: &Settings| s.artifacts.entries.iter().any(|e| e.name == name);
    if !replace && known(&settings.get()) {
        return Err(conflict(format!("{name} is in Artifacts already")));
    }
    let staged = stage(home, content)?;
    let mut saved = None;
    settings.update_with(|cur| {
        let mut list = cur.artifacts.entries.clone();
        let entry = match list.iter_mut().find(|e| e.name == name) {
            Some(_) if !replace => {
                return Err(conflict(format!("{name} is in Artifacts already")));
            }
            Some(e) => {
                update_content(e, &staged);
                e.given = given.clone();
                e.clone()
            }
            None => {
                let e = ArtifactEntry {
                    id: new_id(cur)?,
                    name: name.to_string(),
                    size: staged.size,
                    content_hash: staged.hash.clone(),
                    given: given.clone(),
                    changed_ms: epoch_ms(),
                    extra: Map::new(),
                };
                list.push(e.clone());
                e
            }
        };
        place(home, &entry.id, &staged)?;
        saved = Some(entry);
        Ok(entries_patch(&list))
    })?;
    saved.ok_or_else(|| ApiError::internal("the file was not saved"))
}

fn update_content(e: &mut ArtifactEntry, staged: &Staged) {
    if e.content_hash != staged.hash {
        e.changed_ms = epoch_ms().max(e.changed_ms + 1);
    }
    e.size = staged.size;
    e.content_hash = staged.hash.clone();
}

/// Change file `id`'s name and who gets it, and with `content` what is in
/// it. A name another file has is refused.
pub fn edit(
    settings: &SettingsStore,
    home: &Path,
    id: &str,
    name: &str,
    given: Given,
    content: Option<&mut dyn Read>,
) -> Result<ArtifactEntry, ApiError> {
    check_name(name)?;
    let given = tidy(given)?;
    get(settings, id)?;
    let staged = content.map(|c| stage(home, c)).transpose()?;
    let mut saved = None;
    settings.update_with(|cur| {
        let mut list = cur.artifacts.entries.clone();
        if list.iter().any(|e| e.name == name && e.id != id) {
            return Err(conflict(format!("{name} is in Artifacts already")));
        }
        let e = list.iter_mut().find(|e| e.id == id).ok_or_else(not_found)?;
        e.name = name.to_string();
        e.given = given.clone();
        if let Some(staged) = &staged {
            update_content(e, staged);
            place(home, id, staged)?;
        }
        saved = Some(e.clone());
        Ok(entries_patch(&list))
    })?;
    saved.ok_or_else(|| ApiError::internal("the file was not saved"))
}

/// Delete file `id`: `settings.json` first, then its folder. Sandboxes keep
/// the copies they have.
pub fn delete(settings: &SettingsStore, home: &Path, id: &str) -> Result<(), ApiError> {
    if !valid_id(id) {
        return Err(not_found());
    }
    settings.update_with(|cur| {
        let list = &cur.artifacts.entries;
        if !list.iter().any(|e| e.id == id) {
            return Err(not_found());
        }
        let keep: Vec<ArtifactEntry> = list.iter().filter(|e| e.id != id).cloned().collect();
        Ok(entries_patch(&keep))
    })?;
    let dir = dir(home).join(id);
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(conflict(format!(
            "Deleted, but its folder {} was not: {e}",
            dir.display()
        ))),
    }
}

/// `name`, or `name-2.ext`, `name-3.ext` … for one that is `taken`.
pub fn free_name(name: &str, taken: &dyn Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_string();
    }
    // (A leading dot is part of the name: `.env` has no extension.)
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    };
    (2..)
        .map(|n| format!("{stem}-{n}{ext}"))
        .find(|n| !taken(n))
        .unwrap_or_else(|| name.to_string())
}

/// Copy file `id` into `folder` on this computer under its name (a name that
/// is there gets a number). Returns where it is.
pub fn export(
    settings: &SettingsStore,
    home: &Path,
    id: &str,
    folder: &Path,
) -> Result<PathBuf, ApiError> {
    let entry = get(settings, id)?;
    if let Some(why) = crate::save_out::unfit(&entry.name) {
        return Err(conflict(format!(
            "{} can't be a file here: {why}.",
            entry.name
        )));
    }
    let failed = |e: std::io::Error| conflict(format!("Can't write in {}: {e}", folder.display()));
    let mut from = std::fs::File::open(content_file(home, id)).map_err(|e| {
        ApiError::new(
            ApiErrorCode::NotFound,
            format!("{} can't be read: {e}", entry.name),
        )
    })?;
    let name = free_name(&entry.name, &|n| {
        std::fs::symlink_metadata(folder.join(n)).is_ok()
    });
    let to = folder.join(name);
    // `create_new`: never over a file made meanwhile.
    let mut out = crate::fsio::create_new(&to, 0o644).map_err(failed)?;
    if let Err(e) = std::io::copy(&mut from, &mut out).and_then(|_| out.sync_all()) {
        drop(out);
        let _ = std::fs::remove_file(&to);
        return Err(failed(e));
    }
    Ok(to)
}

/// Whether a new sandbox of `project` starts with a file `given` so.
pub fn starts_with(given: &Given, project: Option<&str>) -> bool {
    match given {
        Given::All => true,
        Given::Projects { paths } => {
            project.is_some_and(|p| paths.iter().any(|x| project_key(x) == project_key(p)))
        }
        Given::Picked => false,
    }
}

/// The library files a new sandbox of `project` with `picks` gets, in
/// library order.
pub fn effective<'a>(
    entries: &'a [ArtifactEntry],
    picks: &ArtifactPicks,
    project: Option<&str>,
) -> Vec<&'a ArtifactEntry> {
    entries
        .iter()
        .filter(|e| {
            picks.picked.contains(&e.id)
                || (starts_with(&e.given, project) && !picks.excluded.contains(&e.id))
        })
        .collect()
}

/// Drop entries a hand-edited or damaged `settings.json` holds
/// ([`crate::settings_store::Settings::sanitize`]): one message each.
pub fn sanitize(entries: &mut Vec<ArtifactEntry>) -> Vec<String> {
    let mut out = Vec::new();
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    entries.retain(|e| {
        let problem = if !valid_id(&e.id) {
            Some(format!("'{}' has no valid id", e.name))
        } else if let Err(why) = check_name(&e.name) {
            Some(format!("'{}': {}", e.name, why.message))
        } else if !ids.insert(e.id.clone()) {
            Some(format!("the id of {} is listed twice", e.name))
        } else if !names.insert(e.name.clone()) {
            Some(format!("{} is listed twice", e.name))
        } else {
            None
        };
        if let Some(why) = &problem {
            out.push(format!("artifacts.entries: {why}; the entry is ignored"));
        }
        problem.is_none()
    });
    out
}

#[cfg(test)]
#[path = "artifact_store_tests.rs"]
mod tests;
