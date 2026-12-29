//! The files a sandbox was given: library files ([`crate::artifact_store`])
//! and files of this computer only it has.
//!
//! In the guest they are plain files of its user in [`DIR`] (the folder of
//! the TUI's `/upload`), so a sandbox works on without the app. The app
//! keeps `$NANOSB_HOME/desktop/sandbox-artifacts/<sandbox>.json`: each
//! file's name, size and change time in the guest when it was put there,
//! and for a library file its id and content hash. From that and a fresh
//! listing of [`DIR`] the panel tells what is there, what has a newer
//! version in the library and what the agent changed ([`view`]).
//!
//! A file is never put over another one: a name that is taken gets a number
//! ([`crate::artifact_store::free_name`]). A library update of a file the
//! agent changed is refused until the user agrees ([`ArtifactUpdate::Changed`]).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use nanosb_client::{Sandbox, SandboxClient};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::artifact_store::{self, ArtifactEntry};
use crate::commands::fs::PlannedFile;
use crate::error::{ApiError, ApiErrorCode};

/// Where files land in the guest: the TUI's `src/tui/upload.rs` `UPLOAD_DIR`
/// (the desktop does not link the CLI crate; a test keeps the two equal).
pub const DIR: &str = "/home/developer/.uploads";
/// The folder of the records, under `$NANOSB_HOME/desktop`.
const RECORDS: &str = "sandbox-artifacts";
/// The records' format.
const VERSION: u32 = 1;

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

/// One file as it was put into the guest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Put {
    /// Its name in [`DIR`].
    pub name: String,
    /// The library file it is a copy of, and that file's content hash then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    pub size: u64,
    /// When the guest says it was last changed, right after it was written.
    pub modified_ms: Option<u64>,
}

/// One sandbox's record.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Record {
    pub version: u32,
    pub files: Vec<Put>,
}

/// Serializes read-modify-write of the records.
static LOCK: Mutex<()> = Mutex::new(());

/// `$NANOSB_HOME/desktop/sandbox-artifacts/<sandbox>.json`; a name that is
/// not a plain file name is refused.
fn path(home: &Path, sandbox: &str) -> Result<PathBuf, ApiError> {
    // The skills record's rule for the same kind of file.
    let name = crate::sandbox_skills::path(home, sandbox)?
        .file_name()
        .map(PathBuf::from)
        .unwrap_or_default();
    Ok(crate::persist::desktop_dir(home).join(RECORDS).join(name))
}

/// `sandbox`'s record; none is an empty one, a damaged one is an error.
pub fn load(home: &Path, sandbox: &str) -> Result<Record, ApiError> {
    let file = path(home, sandbox)?;
    match std::fs::read_to_string(&file) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|e| conflict(format!("{} can't be read: {e}", file.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Record::default()),
        Err(e) => Err(conflict(format!("could not read {}: {e}", file.display()))),
    }
}

/// Change `sandbox`'s record.
fn update(home: &Path, sandbox: &str, change: impl FnOnce(&mut Record)) -> Result<(), ApiError> {
    let _g = LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut record = load(home, sandbox)?;
    change(&mut record);
    record.version = VERSION;
    let file = path(home, sandbox)?;
    let text = serde_json::to_vec_pretty(&record)
        .map_err(|e| ApiError::internal(format!("could not encode {sandbox}'s files: {e}")))?;
    crate::sandbox_skills::write_atomic(&file, &text)
        .map_err(|e| ApiError::internal(format!("could not save {}: {e}", file.display())))
}

/// Delete `sandbox`'s record (the sandbox is gone); none is fine.
pub fn forget(home: &Path, sandbox: &str) -> Result<(), ApiError> {
    let file = path(home, sandbox)?;
    let _g = LOCK.lock().unwrap_or_else(|p| p.into_inner());
    match std::fs::remove_file(&file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(ApiError::internal(format!(
            "could not delete {}: {e}",
            file.display()
        ))),
        _ => Ok(()),
    }
}

/// The sandboxes that have library file `id`, by name.
pub fn users(home: &Path, id: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(crate::persist::desktop_dir(home).join(RECORDS)) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.path().file_stem()?.to_str()?.to_string();
            let is = e.path().extension().is_some_and(|x| x == "json");
            (is && !name.starts_with('.')).then_some(name)
        })
        .filter(|name| {
            load(home, name).is_ok_and(|r| r.files.iter().any(|f| f.id.as_deref() == Some(id)))
        })
        .collect();
    out.sort();
    out
}

/// A file of a sandbox, as its panel lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SandboxArtifact {
    pub name: String,
    /// Its path in the guest.
    pub path: String,
    #[ts(type = "number")]
    pub size: u64,
    /// The library file it came from, while the library has it.
    pub library: Option<String>,
    /// The library has another version of it.
    pub newer: bool,
    /// It was changed in the sandbox since it was put there.
    pub changed: bool,
    /// It was put there and is there no longer.
    pub missing: bool,
}

/// What a listing of [`DIR`] says of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct There {
    pub name: String,
    pub size: u64,
    pub modified_ms: Option<u64>,
}

/// Whether the guest's file is still what was put there. (An older guest
/// agent tells no change time: then the size decides.)
fn same(put: &Put, there: &There) -> bool {
    put.size == there.size
        && match (put.modified_ms, there.modified_ms) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
}

/// The files of a sandbox: what was put there, then what else is in the
/// folder. `there` is `None` when the guest can't be asked (it doesn't
/// run): then the record alone.
pub fn view(
    record: &Record,
    there: Option<&[There]>,
    library: &[ArtifactEntry],
) -> Vec<SandboxArtifact> {
    let row = |name: &str, size: u64| SandboxArtifact {
        name: name.to_string(),
        path: guest_path(name),
        size,
        library: None,
        newer: false,
        changed: false,
        missing: false,
    };
    let mut out: Vec<SandboxArtifact> = record
        .files
        .iter()
        .filter_map(|put| {
            let entry = library.iter().find(|e| Some(&e.id) == put.id.as_ref());
            let now = there.map(|t| t.iter().find(|x| x.name == put.name));
            let missing = now == Some(None);
            // Gone, and the library can't bring it back: nothing to show.
            if missing && entry.is_none() {
                return None;
            }
            let now = now.flatten();
            Some(SandboxArtifact {
                library: entry.map(|e| e.id.clone()),
                newer: entry.is_some_and(|e| Some(&e.content_hash) != put.hash.as_ref()),
                changed: now.is_some_and(|t| !same(put, t)),
                missing,
                ..row(&put.name, now.map_or(put.size, |t| t.size))
            })
        })
        .collect();
    for t in there.unwrap_or_default() {
        if !record.files.iter().any(|f| f.name == t.name) {
            out.push(row(&t.name, t.size));
        }
    }
    out
}

/// `name`'s path in the guest.
pub fn guest_path(name: &str) -> String {
    format!("{DIR}/{name}")
}

/// The regular files in [`DIR`], with their change times for the names in
/// `ask` (one request each). No folder yet is none.
pub fn there(sb: &Sandbox, ask: &Record) -> Result<Vec<There>, ApiError> {
    let sb = sb.clone().files_as_workload_user();
    let entries = match sb.fs_list(DIR) {
        Ok(e) => e,
        Err(e) => {
            let e = ApiError::from(e);
            // The folder is made by the first upload.
            return match sb.fs_stat(DIR) {
                Ok(_) => Err(e),
                Err(_) if e.code == ApiErrorCode::RuntimeUnavailable => Err(e),
                Err(_) => Ok(Vec::new()),
            };
        }
    };
    Ok(entries
        .into_iter()
        .filter(|e| !e.is_dir && !e.is_symlink)
        .map(|e| {
            let name = e.name;
            let known = ask.files.iter().any(|f| f.name == name);
            There {
                modified_ms: known
                    .then(|| sb.fs_stat(&guest_path(&name)).ok()?.modified_ms)
                    .flatten(),
                size: e.size,
                name,
            }
        })
        .collect())
}

/// A file to put into a sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Give {
    /// Where its content is on this computer.
    pub host: PathBuf,
    pub name: String,
    pub size: u64,
    /// The library file it is: id and content hash.
    pub from: Option<(String, String)>,
}

impl Give {
    /// Library file `e`.
    pub fn library(home: &Path, e: &ArtifactEntry) -> Self {
        Self {
            host: artifact_store::content_file(home, &e.id),
            name: e.name.clone(),
            size: e.size,
            from: Some((e.id.clone(), e.content_hash.clone())),
        }
    }

    /// A file of this computer, checked ([`artifact_store::open`]).
    pub fn local(path: &Path) -> Result<Self, ApiError> {
        let (_, name, size) = artifact_store::open(path)?;
        artifact_store::check_name(&name)?;
        Ok(Self {
            host: path.to_path_buf(),
            name,
            size,
            from: None,
        })
    }
}

/// Whether the guest still has `give` from an earlier time: that library
/// file, or this computer's file of that name.
pub fn has(record: &Record, there: &[There], give: &Give) -> bool {
    record.files.iter().any(|f| {
        let is = match &give.from {
            Some((id, _)) => f.id.as_ref() == Some(id),
            None => f.id.is_none() && f.name == give.name,
        };
        is && there.iter().any(|t| t.name == f.name)
    })
}

/// Give each file a name no other one in the guest has, in order.
pub fn number(gives: &mut [Give], taken: &[There]) {
    let mut names: std::collections::BTreeSet<String> =
        taken.iter().map(|t| t.name.clone()).collect();
    for g in gives {
        g.name = artifact_store::free_name(&g.name, &|n| names.contains(n));
        names.insert(g.name.clone());
    }
}

/// Write `gives` into `sb` (their names checked with [`number`]) and record
/// each once it is there. `on_progress(guest file, bytes so far)`.
pub fn put(
    home: &Path,
    sb: &Sandbox,
    gives: &[Give],
    on_progress: &mut dyn FnMut(&str, u64),
) -> Result<u64, ApiError> {
    let user = sb.clone().files_as_workload_user();
    user.fs_mkdir(DIR, true).map_err(|e| {
        let e = ApiError::from(e);
        ApiError::new(e.code, format!("cannot create {DIR}: {}", e.message))
    })?;
    let mut done = 0;
    for g in gives {
        let file = PlannedFile {
            host: g.host.clone(),
            guest: guest_path(&g.name),
            size: g.size,
        };
        let plan = crate::commands::fs::UploadPlan {
            files: vec![file],
            ..Default::default()
        };
        let base = done;
        let size =
            crate::commands::fs::run_upload(sb, &plan, &mut |f, n| on_progress(f, base + n))?;
        done += size;
        let put = Put {
            name: g.name.clone(),
            id: g.from.as_ref().map(|f| f.0.clone()),
            hash: g.from.as_ref().map(|f| f.1.clone()),
            size,
            modified_ms: user
                .fs_stat(&guest_path(&g.name))
                .ok()
                .and_then(|s| s.modified_ms),
        };
        update(home, sb.name(), |r| {
            r.files.retain(|f| f.name != put.name);
            r.files.push(put);
        })?;
    }
    Ok(done)
}

/// What an update from the library did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum ArtifactUpdate {
    /// The sandbox has the library's version.
    Done,
    /// Nothing: the file was changed in the sandbox, so the user is asked.
    Changed,
}

/// Put the library's version of file `name` into the sandbox again. One
/// that was changed there is replaced only with `force`.
pub fn refresh(
    home: &Path,
    sb: &Sandbox,
    library: &[ArtifactEntry],
    name: &str,
    force: bool,
) -> Result<ArtifactUpdate, ApiError> {
    let record = load(home, sb.name())?;
    let put_then = record
        .files
        .iter()
        .find(|f| f.name == name)
        .ok_or_else(|| ApiError::new(ApiErrorCode::NotFound, format!("{name} is not there")))?;
    let entry = library
        .iter()
        .find(|e| Some(&e.id) == put_then.id.as_ref())
        .ok_or_else(|| {
            ApiError::new(
                ApiErrorCode::NotFound,
                format!("{name} is no longer in Artifacts"),
            )
        })?;
    let now = there(sb, &record)?;
    if !force
        && now
            .iter()
            .any(|t| t.name == put_then.name && !same(put_then, t))
    {
        return Ok(ArtifactUpdate::Changed);
    }
    let give = Give {
        name: name.to_string(),
        ..Give::library(home, entry)
    };
    put(home, sb, &[give], &mut |_, _| {})?;
    Ok(ArtifactUpdate::Done)
}

/// Delete file `name` in the sandbox and forget it.
pub fn remove(
    home: &Path,
    client: &SandboxClient,
    sandbox: &str,
    name: &str,
) -> Result<(), ApiError> {
    if name.is_empty() || name.contains(['/', '\0']) || name == "." || name == ".." {
        return Err(conflict(format!("'{name}' is not a file here")));
    }
    crate::guest_files::remove(client, sandbox, &guest_path(name))?;
    update(home, sandbox, |r| r.files.retain(|f| f.name != name))
}

/// The file at guest `path` was kept in the library as `entry`: it is that
/// file's copy from now on. Files outside [`DIR`] are not given ones.
pub fn adopt(
    home: &Path,
    sandbox: &str,
    path: &str,
    entry: &ArtifactEntry,
) -> Result<(), ApiError> {
    let name = path.strip_prefix(DIR).and_then(|p| p.strip_prefix('/'));
    let Some(name) = name.filter(|n| !n.contains('/')) else {
        return Ok(());
    };
    update(home, sandbox, |r| {
        let put = Put {
            name: name.to_string(),
            id: Some(entry.id.clone()),
            hash: Some(entry.content_hash.clone()),
            size: entry.size,
            modified_ms: None,
        };
        r.files.retain(|f| f.name != name);
        r.files.push(put);
    })
}

/// The bytes of guest file `path`, for [`artifact_store::add`]: whole, a
/// regular file of at most [`artifact_store::ARTIFACT_MAX`].
pub fn read(sb: &Sandbox, path: &str) -> Result<Vec<u8>, ApiError> {
    let sb = sb.clone().files_as_workload_user();
    let name = path.rsplit('/').next().unwrap_or(path);
    let stat = sb.fs_stat(path)?;
    if stat.is_dir || stat.is_symlink {
        return Err(conflict(format!("{name} is not a file")));
    }
    if stat.size > artifact_store::ARTIFACT_MAX {
        return Err(crate::commands::fs::too_large(name, stat.size));
    }
    let data = sb.fs_read_range(path, 0, stat.size)?;
    if data.len() as u64 != stat.size {
        return Err(conflict(format!(
            "The sandbox did not send {name} whole. Restart it, then try again."
        )));
    }
    Ok(data)
}

#[cfg(test)]
#[path = "sandbox_artifacts_tests.rs"]
mod tests;
