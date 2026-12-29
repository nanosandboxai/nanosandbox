//! A sandbox's file opened in the editor drawer, and saved back (design
//! `docs/superpowers/specs/2026-12-23-outputs-changes-editor-design.md`,
//! "Writing a file").
//!
//! [`opened`] says what the drawer gets: the text when it is UTF-8 and within
//! the file view's [`file_view::MAX_BYTES`], editable up to [`MAX_EDIT`] bytes
//! and [`MAX_EDIT_LINES`] lines, the sha256 of the bytes read, and what it is
//! compared with. Save sends that sha256 back: [`write_guarded`] writes a
//! temp file beside the target (`.nsb-save-<16 hex>`), hashes the target
//! again and renames the temp file over it only when it is still what was
//! opened; else nothing changes and the answer is a `Conflict`
//! ([`CHANGED`]). The short window between that check and the rename is
//! accepted. Every step goes from an open directory to a name in it and never
//! follows a link (`nanosb_platform::beneath::Dir`).
//!
//! Where a pane's file is, and what it is compared with: [`open_in`] and
//! [`save_in`] for a group of the pane's changes (a clone the app made, a
//! folder repository, a folder's other files); a sandbox with no project
//! goes through the guest ([`crate::guest_files`]).

use std::path::{Component, Path};

use nanosb_host::gitcmd::At;
use nanosb_platform::beneath::{Dir, Kind};
use serde::Serialize;
use ts_rs::TS;

use crate::error::{ApiError, ApiErrorCode};
use crate::file_view;
use crate::repos::{BranchTarget, FilesTarget, Group, Of};

/// The largest file that can be edited, in bytes and in lines; a larger one
/// opens read-only.
pub const MAX_EDIT: u64 = 1_048_576;
pub const MAX_EDIT_LINES: usize = 20_000;
/// The start of the name of the temp file a save writes beside its target.
pub const SAVE_PREFIX: &str = ".nsb-save-";
/// What a save of a file that changed since it was opened says.
pub const CHANGED: &str = "changed since you opened it";
/// Why a file of an earlier branch is read-only.
pub const EARLIER_BRANCH: &str = "It is on an earlier branch.";
/// Why the file of a sandbox with no project that is not running is read-only.
pub const START_TO_EDIT: &str = "Start the sandbox to edit its files.";
/// Why the file of a paused sandbox with no project is read-only.
pub const RESUME_TO_EDIT: &str = "Resume the sandbox to edit its files.";

/// Why the files of a sandbox with no project can't be edited now (its
/// guest is read and written): `None` while it runs.
pub fn guest_edit_off(running: bool, paused: bool) -> Option<&'static str> {
    match (running, paused) {
        (_, true) => Some(RESUME_TO_EDIT),
        (false, false) => Some(START_TO_EDIT),
        (true, false) => None,
    }
}
/// Why a file of a sandbox the app is removing is read-only.
pub const BEING_REMOVED: &str = "This sandbox is being removed.";
/// Why a file whose line breaks are not all one kind is read-only: the
/// editor keeps one kind (LF, or CRLF throughout), so a save would change
/// the others.
pub const MIXED_LINE_ENDINGS: &str = "This file mixes line endings; edit it in another editor.";

/// A file opened in the editor drawer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct OpenedFile {
    pub path: String,
    /// The text, when it is UTF-8 and within the view's 5 MiB limit.
    pub text: Option<String>,
    /// sha256 hex of the bytes read; Save sends it back.
    pub sha256: String,
    pub editable: bool,
    /// Why it is read-only (binary, Git LFS, too large to edit, mixed line endings, sandbox not running or being removed, earlier branch).
    pub why: Option<String>,
    /// What it is compared with in Changes mode: the base's text, `None` when new or none.
    pub base: Option<String>,
    /// File-type key for the editor's colours, from the extension: "ts", "rs", "md", … or "".
    pub language: String,
}

/// A file saved: the sha256 of what it holds now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SavedFile {
    pub sha256: String,
}

/// The file-type key of `path`: its extension in lower case, or `""`.
pub fn language(path: &str) -> String {
    Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

fn is_lfs_pointer(bytes: &[u8]) -> bool {
    bytes.starts_with(b"version https://git-lfs.github.com/spec/v1")
}

/// What the drawer gets of `path`, read as `bytes` (`None`: larger than is
/// read) of `size`. `base`: what it is compared with; `why_off`: why it is
/// read-only whatever it holds.
pub fn opened(
    path: &str,
    bytes: Option<&[u8]>,
    size: u64,
    base: Option<String>,
    why_off: Option<String>,
) -> OpenedFile {
    let mut out = OpenedFile {
        path: path.to_string(),
        text: None,
        sha256: String::new(),
        editable: false,
        why: None,
        base: None,
        language: language(path),
    };
    let Some(bytes) = bytes.filter(|_| size <= file_view::MAX_BYTES) else {
        out.why = Some(format!(
            "It is too large to show ({} MB).",
            size.div_ceil(1 << 20)
        ));
        return out;
    };
    out.sha256 = crate::skill_store::sha256_hex(bytes);
    let text = match std::str::from_utf8(bytes) {
        Ok(t) if !bytes.contains(&0) && file_view::picture_type(bytes).is_none() => t,
        _ => {
            out.why = Some("It is a binary file.".to_string());
            return out;
        }
    };
    out.text = Some(text.to_string());
    if size > MAX_EDIT || text.lines().count() > MAX_EDIT_LINES {
        out.why = Some(format!(
            "It is too large to edit (over {} MiB or {} lines).",
            MAX_EDIT >> 20,
            "20,000"
        ));
        return out;
    }
    if is_lfs_pointer(bytes) {
        out.why = Some("It is a Git LFS pointer: the file itself is not here.".to_string());
        return out;
    }
    if mixes_line_endings(text) {
        out.why = Some(MIXED_LINE_ENDINGS.to_string());
        return out;
    }
    match why_off {
        Some(why) => out.why = Some(why),
        // (Only an editable file is compared with its base: a read-only one,
        // whatever the reason, is shown as it is.)
        None => (out.editable, out.base) = (true, base),
    }
    out
}

/// Whether `text`'s line breaks are not all one kind: a lone CR, or CRLF
/// beside a bare LF.
fn mixes_line_endings(text: &str) -> bool {
    let b = text.as_bytes();
    let (mut crlf, mut lf) = (false, false);
    for (i, c) in b.iter().enumerate() {
        match c {
            b'\r' if b.get(i + 1) != Some(&b'\n') => return true,
            b'\n' if i > 0 && b[i - 1] == b'\r' => crlf = true,
            b'\n' => lf = true,
            _ => {}
        }
    }
    crlf && lf
}

/// `Conflict` ([`BEING_REMOVED`]) while the app removes the sandbox.
pub fn refuse_removing(removing: bool) -> Result<(), ApiError> {
    match removing {
        true => Err(ApiError::new(ApiErrorCode::Conflict, BEING_REMOVED)),
        false => Ok(()),
    }
}

/// `o` as it opens while the app removes its sandbox (`removing`):
/// read-only, saying so, unless it is read-only already.
pub fn while_removing(mut o: OpenedFile, removing: bool) -> OpenedFile {
    if removing && o.editable {
        o.editable = false;
        o.base = None;
        o.why = Some(BEING_REMOVED.to_string());
    }
    o
}

/// What a save of text that can't be edited says.
pub const TOO_LARGE_TO_EDIT: &str = "This file is too large to edit here.";
/// What a save over a file that can't be edited says.
pub const CANT_EDIT: &str = "This file can't be edited here.";

/// `text` is within what can be edited ([`MAX_EDIT`], [`MAX_EDIT_LINES`]).
pub fn check_text(text: &str) -> Result<(), ApiError> {
    match text.len() as u64 > MAX_EDIT || text.lines().count() > MAX_EDIT_LINES {
        true => Err(ApiError::new(ApiErrorCode::InvalidInput, TOO_LARGE_TO_EDIT)),
        false => Ok(()),
    }
}

/// The file a save would replace, as it is now (`bytes`: `None` when larger
/// than read), is one that can be edited: text, no Git LFS pointer, within
/// the limits. `force` does not change this.
pub fn check_current(bytes: Option<&[u8]>, size: u64) -> Result<(), ApiError> {
    match opened("", bytes, size, None, None).editable {
        true => Ok(()),
        false => Err(ApiError::new(ApiErrorCode::InvalidInput, CANT_EDIT)),
    }
}

/// A file that could not be read, read-only, and why.
pub fn unread(path: &str, why: &str) -> OpenedFile {
    OpenedFile {
        path: path.to_string(),
        text: None,
        sha256: String::new(),
        editable: false,
        why: Some(why.to_string()),
        base: None,
        language: language(path),
    }
}

fn not_here(rel: &str, why: impl std::fmt::Display) -> ApiError {
    ApiError::new(ApiErrorCode::NotFound, format!("{rel}: {why}"))
}

/// Whether Windows would read `name` as something other than the plain
/// name it is: a stream (`a.txt:x`), a name it trims (`.git.`, `.git `), a
/// short 8.3 name (`GIT~1`), a device (`CON`, `nul.txt`, `COM1`), or a
/// character a Windows name can't hold. Refused on Windows only
/// ([`checked`], `branch_changes::path_in`); a pure function so every
/// platform tests it.
pub fn windows_name_refused(name: &str) -> bool {
    const DEVICES: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
    if name.ends_with('.') || name.ends_with(' ') {
        return true;
    }
    if name
        .chars()
        .any(|c| c < ' ' || matches!(c, ':' | '<' | '>' | '"' | '|' | '?' | '*' | '\\'))
    {
        return true;
    }
    // A short name: `~` and a digit (GIT~1, PROGRA~2.TXT).
    let b = name.as_bytes();
    if b.windows(2).any(|w| w[0] == b'~' && w[1].is_ascii_digit()) {
        return true;
    }
    // A device, also with an extension (`nul.txt`) or trailing spaces before it.
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    let upper = stem.to_ascii_uppercase();
    if DEVICES.contains(&upper.as_str()) {
        return true;
    }
    let mut chars = upper.chars();
    let head: String = chars.by_ref().take(3).collect();
    let rest: String = chars.collect();
    (head == "COM" || head == "LPT")
        && matches!(
            rest.as_str(),
            "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
        )
}

/// `rel` as a path in a project: relative, plain names only, none of them
/// `.git` (git's own files are never opened or written); on Windows also no
/// name Windows reads as another ([`windows_name_refused`]).
pub fn checked(rel: &str) -> Result<&Path, ApiError> {
    let path = Path::new(rel);
    let plain = !rel.is_empty()
        && !rel.contains('\\')
        && rel.split('/').all(|p| {
            !p.is_empty() && p != "." && p != ".." && !(cfg!(windows) && windows_name_refused(p))
        })
        && path.components().all(|c| match c {
            Component::Normal(n) => !n.eq_ignore_ascii_case(".git"),
            _ => false,
        });
    match plain {
        true => Ok(path),
        false => Err(not_here(rel, "not a file of the project")),
    }
}

/// The sha256 of the regular file `name` in `dir`, `""` when there is none.
fn hash_of(dir: &Dir, name: &std::ffi::OsStr) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut file = match dir.kind(name) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(e),
        Ok(Kind::File { .. }) => dir.file(name)?,
        Ok(_) => return Err(std::io::Error::other("it is not a regular file")),
    };
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 << 10];
    loop {
        match std::io::Read::read(&mut file, &mut buf) {
            Ok(0) => break,
            Ok(n) => h.update(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// A new name for a temp file (made with `O_EXCL`: one that is there is
/// never used).
fn temp_name() -> String {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let seed = format!("{}:{nanos}:{n}", std::process::id());
    let hash = crate::skill_store::sha256_hex(seed.as_bytes());
    format!("{SAVE_PREFIX}{}", &hash[..16])
}

/// Write `bytes` as the file `rel` below `root` (made when it is not there),
/// only when it still holds what has the sha256 `expect` (`""`: it was not
/// there; `None`: whatever it holds). The new sha256. A link on the way, or as
/// the file, is refused; a file that changed is a `Conflict` ([`CHANGED`]).
/// `git_runs` is asked whether the file is an executable one where the folder
/// can't say it.
pub fn write_guarded(
    root: &Path,
    rel: &str,
    bytes: &[u8],
    expect: Option<&str>,
    git_runs: &dyn Fn() -> Option<bool>,
) -> Result<String, ApiError> {
    let path = checked(rel)?;
    check_text(
        std::str::from_utf8(bytes)
            .map_err(|_| ApiError::new(ApiErrorCode::InvalidInput, CANT_EDIT))?,
    )?;
    let failed = |e: std::io::Error| match nanosb_platform::beneath::is_refusal(&e) {
        true => not_here(rel, format!("refused: {e}")),
        false => ApiError::new(ApiErrorCode::Conflict, format!("{rel} can't be saved: {e}")),
    };
    let top = Dir::open(root).map_err(failed)?;
    let (dir, name) = top.parent(path).map_err(failed)?;
    let mode = match dir.kind(name) {
        Ok(Kind::File { .. }) => {
            let mut now = dir.file(name).map_err(failed)?;
            let meta = now.metadata().map_err(failed)?;
            let mut held = Vec::new();
            std::io::Read::read_to_end(
                &mut std::io::Read::take(&mut now, file_view::MAX_BYTES + 1),
                &mut held,
            )
            .map_err(failed)?;
            let read = (held.len() as u64 <= file_view::MAX_BYTES).then_some(&held[..]);
            check_current(read, meta.len())?;
            Some(meta)
        }
        Ok(Kind::Link) => return Err(not_here(rel, "refused: it is a link")),
        Ok(_) => return Err(not_here(rel, "not a regular file")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(failed(e)),
    }
    .map(|m| m.permissions());
    let mut tmp = temp_name();
    let mut tries = 0;
    loop {
        match dir.create(&tmp, bytes) {
            Ok(()) => break,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 8 => {
                tries += 1;
                tmp = temp_name();
            }
            // (Not ours: left alone.)
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(failed(e)),
            // A file that was made but not written whole goes.
            Err(e) => {
                let _ = dir.remove(&tmp);
                return Err(failed(e));
            }
        }
    }
    let done = (|| -> Result<(), ApiError> {
        let written = dir.file(&tmp).map_err(failed)?;
        if let Some(mode) = mode {
            #[cfg(unix)]
            written.set_permissions(mode).map_err(failed)?;
            #[cfg(not(unix))]
            let _ = mode;
            // What its guest may run, which the file's own mode does not say on
            // macOS and Windows.
            let was = dir.executable(name);
            let known = was.is_ok();
            if let Some(runs) = runs(was, git_runs) {
                if dir.executable(&tmp).ok().flatten() != Some(runs) {
                    let kept = dir.set_executable(&tmp, runs);
                    // Only a mode that is known to be lost is a reason not to save.
                    kept.or_else(|e| if known { Err(failed(e)) } else { Ok(()) })?;
                }
            }
        }
        // (Not every system syncs a file opened only to read: best effort.)
        let _ = written.sync_all();
        if let Some(expect) = expect {
            if hash_of(&dir, name).map_err(failed)? != expect {
                return Err(ApiError::new(ApiErrorCode::Conflict, CHANGED));
            }
        }
        dir.rename(&tmp, name).map_err(failed)
    })();
    if done.is_err() {
        let _ = dir.remove(&tmp);
    }
    done.map(|()| crate::skill_store::sha256_hex(bytes))
}

/// The file `rel` below `root`, read as the drawer opens it.
fn read_below(
    root: &Path,
    rel: &str,
    base: Option<String>,
    why_off: Option<String>,
) -> Result<OpenedFile, ApiError> {
    let (size, bytes) = file_view::read_file(root, rel, file_view::MAX_BYTES)?;
    Ok(opened(rel, bytes.as_deref(), size, base, why_off))
}

/// The blob `rev:path` through `at`, as text, when it is there and within
/// what is shown.
fn blob(at: At<'_>, rev: &str, path: &str) -> Option<String> {
    if rev.is_empty() || rev.starts_with('-') {
        return None;
    }
    let done = at
        .git()
        .args(["cat-file", "blob", &format!("{rev}:{path}")])
        .first(file_view::MAX_BYTES)
        .ok()?;
    (done.status.success() && !done.cut)
        .then(|| String::from_utf8(done.stdout).ok())
        .flatten()
}

impl BranchTarget {
    /// The commit its changes are compared with ([`BranchTarget::read`]).
    fn start(&self) -> Result<String, ApiError> {
        Ok(match &self.of {
            Of::Clone { base, .. } => base.clone(),
            Of::Folder(f) => f.checked_out()?.base,
        })
    }

    /// `path` at its start, read through the host's view of the repository
    /// (the agent writes its `.git`); `None` when it was not there.
    fn base_text(&self, path: &str) -> Result<Option<String>, ApiError> {
        let start = self.start()?;
        let git = crate::commands::workspace::open_clone(&self.place)?;
        Ok(blob(At::Clone(&git), &start, path))
    }

    /// `path` of an earlier branch `reference`, read-only (shown as it is
    /// there: its diff is the file view's).
    fn earlier(&self, path: &str, reference: &str) -> Result<OpenedFile, ApiError> {
        let source = self.source()?;
        let (_, files) =
            crate::branch_changes::earlier_files(source, reference, &self.base_name())?;
        file_view::listed(&files, path)?;
        let at = At::Own(source);
        let text = blob(at, reference, path);
        let size = text.as_ref().map_or(0, |t| t.len() as u64);
        let mut out = opened(
            path,
            text.as_deref().map(str::as_bytes),
            size,
            None,
            Some(EARLIER_BRANCH.to_string()),
        );
        if text.is_none() {
            out.why = Some(EARLIER_BRANCH.to_string());
        }
        Ok(out)
    }
}

impl FilesTarget {
    /// `path` is one of this group's, not of a repository beside it.
    pub(crate) fn has(&self, path: &str) -> Result<(), ApiError> {
        let top = path.split_once('/').map(|(top, _)| top);
        match top.is_some_and(|top| self.skip.iter().any(|s| s == top)) {
            true => Err(not_here(path, format!("not one of {}", self.name))),
            false => Ok(()),
        }
    }
}

/// The folder a group's files are in, where the drawer reads and writes.
pub fn root_of(group: &Group) -> &Path {
    match group {
        Group::Repo(t) => &t.place.tree,
        Group::Files(f) => &f.folder,
    }
}

/// `path` of `group` as the drawer opens it; with `reference`, of an
/// earlier branch, read-only.
pub fn open_in(group: &Group, path: &str, reference: Option<&str>) -> Result<OpenedFile, ApiError> {
    checked(path)?;
    match (group, reference) {
        (Group::Repo(t), Some(reference)) => t.earlier(path, reference),
        (Group::Files(_), Some(_)) => Err(ApiError::new(
            ApiErrorCode::NotFound,
            "these files have no branch",
        )),
        (Group::Repo(t), None) => read_below(&t.place.tree, path, t.base_text(path)?, None),
        (Group::Files(f), None) => {
            f.has(path)?;
            read_below(&f.folder, path, f.earlier_copy(path), None)
        }
    }
}

/// Whether a file that is written anew is one the guest may run: as it `was`, or,
/// where that can't be read, as git has it (a commit does the same). `None`:
/// nobody says, so its mode is left alone.
fn runs(was: std::io::Result<Option<bool>>, git_runs: &dyn Fn() -> Option<bool>) -> Option<bool> {
    was.unwrap_or_else(|_| git_runs())
}

/// Whether `path` of `group` is an executable file in its last commit; `None` when
/// it is not there.
fn git_runs(group: &Group, path: &str) -> Option<bool> {
    let Group::Repo(target) = group else {
        return None;
    };
    let git = crate::commands::workspace::open_clone(&target.place).ok()?;
    let listed = At::Clone(&git)
        .git()
        .args(["ls-tree", "HEAD", "--", path])
        .output()
        .ok()?;
    let mode = listed.stdout.split(|b| *b == b' ').next()?;
    (!mode.is_empty()).then_some(mode == b"100755")
}

/// Save `text` as `path` of `group` ([`write_guarded`]).
pub fn save_in(
    group: &Group,
    path: &str,
    text: &str,
    expect: Option<&str>,
) -> Result<SavedFile, ApiError> {
    check_text(text)?;
    if let Group::Files(f) = group {
        f.has(path)?;
    }
    let sha256 = write_guarded(root_of(group), path, text.as_bytes(), expect, &|| {
        git_runs(group, path)
    })?;
    Ok(SavedFile { sha256 })
}

#[cfg(test)]
#[path = "edit_file_tests.rs"]
mod tests;
