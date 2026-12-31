//! Drawer Files tab: list and preview guest files, and upload host files
//! (drag-drop or Upload…) with progress on `app://upload`.
//!
//! Uploads mirror the TUI's rules (`src/tui/upload.rs`): at most
//! [`MAX_UPLOAD_SIZE`] per file and no symlinks. A dropped folder is walked
//! without following symlinks (nested links are skipped and reported), and
//! each file is opened with `O_NOFOLLOW` and streamed by the desktop itself
//! over `fs_write_stream`, so the runtime never resolves a host path.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use nanosb_client::{Sandbox, SandboxClient};
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use ts_rs::TS;

use super::sandboxes::{blocking, connect, refuse_paused, require_cap};
use crate::error::{ApiError, ApiErrorCode};

/// The most a preview reads (1 MiB).
pub const FS_READ_MAX: u64 = 1024 * 1024;

/// Largest file an upload accepts (100 MiB, as the TUI's `MAX_UPLOAD_SIZE`).
pub const MAX_UPLOAD_SIZE: u64 = 100 * 1024 * 1024;

/// Most files one upload may carry (a dropped folder is walked).
pub const MAX_UPLOAD_FILES: usize = 10_000;
/// The helper capability uploads need: `fs_write_stream` relayed through the
/// helper (a 0.3.0 helper drops the client's `fs_data` frames, so uploads
/// through it hang). The UI disables Upload without it.
pub const UPLOAD_CAP: &str = "fs_write_relay";

/// Bytes per `fs_write_stream` frame.
const UPLOAD_CHUNK: usize = 256 * 1024;

/// Event carrying [`UploadProgress`].
pub const UPLOAD_EVENT: &str = "app://upload";

/// What a directory entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum FsKind {
    File,
    Dir,
    Symlink,
}

/// One entry of a guest directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct FsEntryDto {
    pub name: String,
    pub path: String,
    pub kind: FsKind,
    #[ts(type = "number")]
    pub size: u64,
    /// Not reported by `fs_list`; `null` until the runtime adds it.
    #[ts(type = "number | null")]
    pub mtime_ms: Option<u64>,
}

/// A file's first [`FS_READ_MAX`] bytes, for the preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct FsPreview {
    pub path: String,
    #[ts(type = "number")]
    pub size: u64,
    /// The file is larger than what was read.
    pub truncated: bool,
    /// The bytes contain NUL: `text` is empty.
    pub binary: bool,
    /// The bytes as UTF-8 (invalid sequences replaced).
    pub text: String,
}

/// Returned by `fs_upload`; matches [`UploadProgress::upload_id`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct UploadHandle {
    pub upload_id: u32,
}

/// Payload of [`UPLOAD_EVENT`]: progress, then one final `done` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct UploadProgress {
    pub upload_id: u32,
    pub sandbox: String,
    /// The guest path being written (the last one, when `done`).
    pub file: String,
    #[ts(type = "number")]
    pub sent: u64,
    #[ts(type = "number")]
    pub total: u64,
    pub done: bool,
    pub error: Option<String>,
    /// Entries of a dropped folder that were not uploaded (symlinks, …).
    pub skipped: Vec<String>,
}

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

/// Directories first, then by name.
fn sort_entries(entries: &mut [FsEntryDto]) {
    entries.sort_by(|a, b| {
        (a.kind != FsKind::Dir)
            .cmp(&(b.kind != FsKind::Dir))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// List `path` in `sandbox`.
pub fn list(
    client: &SandboxClient,
    capabilities: &[String],
    sandbox: &str,
    path: &str,
) -> Result<Vec<FsEntryDto>, ApiError> {
    require_cap(capabilities, "fs")?;
    let mut out: Vec<FsEntryDto> = client
        .sandbox(sandbox.to_string())
        .fs_list(path)?
        .into_iter()
        .map(|e| FsEntryDto {
            kind: if e.is_symlink {
                FsKind::Symlink
            } else if e.is_dir {
                FsKind::Dir
            } else {
                FsKind::File
            },
            name: e.name,
            path: e.path,
            size: e.size,
            mtime_ms: None,
        })
        .collect();
    sort_entries(&mut out);
    Ok(out)
}

/// Read at most `max_bytes` (capped at [`FS_READ_MAX`]) from the start of
/// `path` for the preview.
pub fn read(
    client: &SandboxClient,
    capabilities: &[String],
    sandbox: &str,
    path: &str,
    max_bytes: u64,
) -> Result<FsPreview, ApiError> {
    require_cap(capabilities, "fs")?;
    let sb = client.sandbox(sandbox.to_string());
    let stat = sb.fs_stat(path)?;
    if stat.is_dir {
        return Err(conflict(format!("{path} is a directory")));
    }
    let cap = max_bytes.min(FS_READ_MAX);
    let mut data = sb.fs_read_range(path, 0, cap)?;
    // A runtime that ignores `length` must not push more into the WebView.
    data.truncate(usize::try_from(cap).unwrap_or(usize::MAX));
    let binary = data.contains(&0);
    Ok(FsPreview {
        path: path.to_string(),
        size: stat.size,
        truncated: stat.size > data.len() as u64,
        binary,
        text: if binary {
            String::new()
        } else {
            String::from_utf8_lossy(&data).into_owned()
        },
    })
}

/// A normalised absolute guest directory: no `.`/`..` segments, no NUL.
pub fn guest_dest(dest: &str) -> Result<String, ApiError> {
    if !dest.starts_with('/') || dest.contains('\0') {
        return Err(conflict(format!(
            "upload destination must be an absolute guest path: {dest}"
        )));
    }
    let parts: Vec<&str> = dest.split('/').filter(|s| !s.is_empty()).collect();
    if parts.iter().any(|p| *p == "." || *p == "..") {
        return Err(conflict(format!(
            "upload destination must not contain . or ..: {dest}"
        )));
    }
    Ok(format!("/{}", parts.join("/")))
}

fn guest_join(dir: &str, name: &str) -> String {
    if dir == "/" {
        format!("/{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// The TUI's message for a file over the limit.
pub fn too_large(name: &str, size: u64) -> ApiError {
    conflict(format!(
        "File too large: {name} ({} MB, max {} MB)",
        size / (1024 * 1024),
        MAX_UPLOAD_SIZE / (1024 * 1024)
    ))
}

/// One host file to write at `guest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFile {
    pub host: PathBuf,
    pub guest: String,
    pub size: u64,
}

/// Everything an upload writes, checked before anything is sent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UploadPlan {
    /// Guest directories to create, parents first.
    pub dirs: Vec<String>,
    pub files: Vec<PlannedFile>,
    /// Host entries left out (nested symlinks, sockets, non-UTF-8 names).
    pub skipped: Vec<String>,
}

impl UploadPlan {
    pub fn total(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    fn add_file(&mut self, host: &Path, guest: String, size: u64) -> Result<(), ApiError> {
        if size > MAX_UPLOAD_SIZE {
            return Err(too_large(&host.display().to_string(), size));
        }
        if self.files.len() >= MAX_UPLOAD_FILES {
            return Err(conflict(format!(
                "Too many files: an upload carries at most {MAX_UPLOAD_FILES}"
            )));
        }
        self.files.push(PlannedFile {
            host: host.to_path_buf(),
            guest,
            size,
        });
        Ok(())
    }

    /// Walk a chosen folder without following symlinks.
    fn add_dir(&mut self, host: &Path, guest: &str) -> Result<(), ApiError> {
        let mut entries: Vec<_> = std::fs::read_dir(host)
            .map_err(|e| conflict(format!("Read {}: {e}", host.display())))?
            .collect::<Result<_, _>>()
            .map_err(|e| conflict(format!("Read {}: {e}", host.display())))?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                self.skipped
                    .push(format!("{} (name is not UTF-8)", path.display()));
                continue;
            };
            // `file_type` does not follow symlinks.
            let ft = entry
                .file_type()
                .map_err(|e| conflict(format!("Stat {}: {e}", path.display())))?;
            let target = guest_join(guest, &name);
            if ft.is_symlink() {
                self.skipped.push(format!("{} (symlink)", path.display()));
            } else if ft.is_dir() {
                self.dirs.push(target.clone());
                self.add_dir(&path, &target)?;
            } else if ft.is_file() {
                let size = entry
                    .metadata()
                    .map_err(|e| conflict(format!("Stat {}: {e}", path.display())))?
                    .len();
                self.add_file(&path, target, size)?;
            } else {
                self.skipped
                    .push(format!("{} (not a regular file)", path.display()));
            }
        }
        Ok(())
    }
}

/// Check `host_paths` and lay out where each file lands under `dest`. A
/// chosen path that is a symlink, a file over [`MAX_UPLOAD_SIZE`] or anything
/// unreadable fails the whole upload before a byte is sent.
pub fn plan_upload(host_paths: &[PathBuf], dest: &str) -> Result<UploadPlan, ApiError> {
    let dest = guest_dest(dest)?;
    if host_paths.is_empty() {
        return Err(conflict("Nothing to upload"));
    }
    let mut plan = UploadPlan::default();
    for path in host_paths {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| conflict(format!("Unsupported file name: {}", path.display())))?;
        let meta = std::fs::symlink_metadata(path)
            .map_err(|e| conflict(format!("Stat {}: {e}", path.display())))?;
        let target = guest_join(&dest, name);
        if meta.file_type().is_symlink() {
            return Err(conflict(format!("Symlink not allowed: {}", path.display())));
        } else if meta.is_dir() {
            plan.dirs.push(target.clone());
            plan.add_dir(path, &target)?;
        } else if meta.is_file() {
            plan.add_file(path, target, meta.len())?;
        } else {
            return Err(conflict(format!("Not a regular file: {}", path.display())));
        }
    }
    Ok(plan)
}

/// Open `path` for reading without following a symlink at its last component.
#[cfg(unix)]
pub(crate) fn open_nofollow(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

/// Open `path` for reading without following a link (symlink, junction) at
/// its last component (`nanosb_platform::fs::open_nofollow`).
#[cfg(windows)]
pub(crate) fn open_nofollow(path: &Path) -> std::io::Result<File> {
    nanosb_platform::fs::open_nofollow(path)
}

/// The home of the sandbox's user, from its `config.json`.
fn guest_home(sandbox_dir: &Path) -> PathBuf {
    std::fs::read(sandbox_dir.join("config.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get("home")?.as_str().map(PathBuf::from))
        .unwrap_or_else(|| sandbox::deploy::GUEST_HOME.into())
}

/// Write `plan` into `sb`, calling `on_progress(guest file, bytes so far)`
/// after every chunk. Re-checks each file once opened (it may have changed
/// since the plan). Returns the bytes written.
pub fn run_upload(
    sb: &Sandbox,
    plan: &UploadPlan,
    on_progress: &mut dyn FnMut(&str, u64),
) -> Result<u64, ApiError> {
    // The pane's agent must be able to edit what is uploaded to its home, also
    // in a Docker sandbox, where file requests are root's otherwise. Elsewhere
    // the user may not write, so there the sandbox's own identity stays.
    let home = guest_home(&nanosb_client::sandbox_dir(sb.name()));
    let as_user = sb.clone().files_as_workload_user();
    let by = |path: &str| {
        if Path::new(path).starts_with(&home) {
            &as_user
        } else {
            sb
        }
    };
    for dir in &plan.dirs {
        by(dir).fs_mkdir(dir, true)?;
    }
    let mut done = 0u64;
    for f in &plan.files {
        let file = open_nofollow(&f.host)
            .map_err(|e| conflict(format!("Open {}: {e}", f.host.display())))?;
        let meta = file
            .metadata()
            .map_err(|e| conflict(format!("Stat {}: {e}", f.host.display())))?;
        if !meta.is_file() {
            return Err(conflict(format!(
                "Not a regular file: {}",
                f.host.display()
            )));
        }
        if meta.len() > MAX_UPLOAD_SIZE {
            return Err(too_large(&f.host.display().to_string(), meta.len()));
        }
        let base = done;
        let written = by(&f.guest).fs_write_from_reader(
            &f.guest,
            file.take(MAX_UPLOAD_SIZE),
            UPLOAD_CHUNK,
            |n| on_progress(&f.guest, base + n),
        )?;
        done += written;
    }
    Ok(done)
}

static NEXT_UPLOAD: AtomicU32 = AtomicU32::new(0);

fn emit_progress(app: &AppHandle, p: &UploadProgress) {
    if let Err(e) = app.emit(UPLOAD_EVENT, p) {
        eprintln!("nanosb-desktop: failed to emit {UPLOAD_EVENT}: {e}");
    }
}

/// List a guest directory.
#[tauri::command]
pub async fn fs_list(
    app: AppHandle,
    sandbox: String,
    path: String,
) -> Result<Vec<FsEntryDto>, ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        refuse_paused(&client, &sandbox, "list its files")?;
        list(&client, &status.capabilities, &sandbox, &path)
    })
    .await
}

/// Preview a guest file (at most 1 MiB).
#[tauri::command]
pub async fn fs_read(
    app: AppHandle,
    sandbox: String,
    path: String,
    max_bytes: u64,
) -> Result<FsPreview, ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        refuse_paused(&client, &sandbox, "open its files")?;
        read(&client, &status.capabilities, &sandbox, &path, max_bytes)
    })
    .await
}

/// Upload host files/folders into `dest` in the guest. Checks everything
/// first (errors return here); the copy then runs in the background with
/// progress on [`UPLOAD_EVENT`].
#[tauri::command]
pub async fn fs_upload(
    app: AppHandle,
    sandbox: String,
    host_paths: Vec<String>,
    dest: String,
) -> Result<UploadHandle, ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        require_cap(&status.capabilities, "fs")?;
        // A helper without the relay fix hangs every upload (0.3.0).
        require_cap(&status.capabilities, UPLOAD_CAP)?;
        refuse_paused(&client, &sandbox, "upload into it")?;
        let paths: Vec<PathBuf> = host_paths.into_iter().map(PathBuf::from).collect();
        let plan = plan_upload(&paths, &dest)?;
        spawn_upload(&app, client, sandbox, plan)
    })
    .await
}

/// Copy `plan` into `sandbox` on a background thread, with progress on
/// [`UPLOAD_EVENT`]. Everything was checked before this is called.
pub(crate) fn spawn_upload(
    app: &AppHandle,
    client: SandboxClient,
    sandbox: String,
    plan: UploadPlan,
) -> Result<UploadHandle, ApiError> {
    let sb = client.sandbox(sandbox.clone());
    progress_thread(
        app,
        sandbox,
        plan.total(),
        plan.skipped.clone(),
        move |tell| run_upload(&sb, &plan, tell),
    )
}

/// Run `copy` on a background thread. What it tells (`(guest file, bytes so
/// far)`) and its outcome go out as [`UPLOAD_EVENT`]s of the returned id.
pub(crate) fn progress_thread(
    app: &AppHandle,
    sandbox: String,
    total: u64,
    skipped: Vec<String>,
    copy: impl FnOnce(&mut dyn FnMut(&str, u64)) -> Result<u64, ApiError> + Send + 'static,
) -> Result<UploadHandle, ApiError> {
    let upload_id = NEXT_UPLOAD.fetch_add(1, Ordering::Relaxed) + 1;
    let handle = app.clone();
    std::thread::Builder::new()
        .name(format!("upload-{upload_id}"))
        .spawn(move || {
            let mut progress = UploadProgress {
                upload_id,
                sandbox,
                file: String::new(),
                sent: 0,
                total,
                done: false,
                error: None,
                skipped,
            };
            let result = copy(&mut |file, sent| {
                progress.file = file.to_string();
                progress.sent = sent;
                emit_progress(&handle, &progress);
            });
            progress.done = true;
            match result {
                Ok(sent) => progress.sent = sent,
                Err(e) => progress.error = Some(e.message),
            }
            emit_progress(&handle, &progress);
        })
        .map_err(|e| ApiError::internal(format!("spawn upload: {e}")))?;
    Ok(UploadHandle { upload_id })
}

#[cfg(test)]
mod tests {
    use nanosb_client::protocol::{FsEntry, FsStat, Response};
    use nanosb_client::testserver::FakeHelper;

    use super::*;

    fn caps() -> Vec<String> {
        vec!["lifecycle".into(), "fs".into()]
    }

    fn ok(h: &FakeHelper) {
        h.push_script(r#"{"type":"ok","version":"1"}"#);
    }

    #[test]
    fn fs_read_caps_at_1mib() {
        let h = FakeHelper::start();
        h.push_response(&Response::FsStat(FsStat {
            path: "/var/log/big".into(),
            is_dir: false,
            is_symlink: false,
            size: 5 * FS_READ_MAX,
            mode: None,
            modified_ms: None,
        }));
        // A runtime that ignores `length` and sends more than asked.
        let data = vec![b'a'; FS_READ_MAX as usize + 10];
        h.push_response(&Response::FsData {
            data_base64: nanosb_client::protocol::base64_encode(&data),
            eof: false,
        });
        let client = SandboxClient::connect(h.path()).unwrap();
        let p = read(&client, &caps(), "box", "/var/log/big", 10 * FS_READ_MAX).unwrap();
        assert_eq!(p.text.len() as u64, FS_READ_MAX);
        assert!(p.truncated);
        assert!(!p.binary);
        assert_eq!(p.size, 5 * FS_READ_MAX);
        let req = &h.requests()[1];
        assert!(req.contains(r#""length":1048576"#), "{req}");
        assert!(req.contains(r#""offset":0"#), "{req}");
    }

    #[test]
    fn fs_read_flags_binary_and_refuses_dirs() {
        let h = FakeHelper::start();
        let stat = |is_dir| {
            Response::FsStat(FsStat {
                path: "/x".into(),
                is_dir,
                is_symlink: false,
                size: 3,
                mode: None,
                modified_ms: None,
            })
        };
        h.push_response(&stat(false));
        h.push_response(&Response::FsData {
            data_base64: nanosb_client::protocol::base64_encode(b"a\0b"),
            eof: true,
        });
        h.push_response(&stat(true));
        let client = SandboxClient::connect(h.path()).unwrap();
        let p = read(&client, &caps(), "box", "/x", 64).unwrap();
        assert!(p.binary && p.text.is_empty() && !p.truncated);
        let dir = read(&client, &caps(), "box", "/x", 64).unwrap_err();
        assert_eq!(dir.code, ApiErrorCode::Conflict);
    }

    #[test]
    fn fs_list_puts_directories_first() {
        let h = FakeHelper::start();
        let e = |name: &str, is_dir, is_symlink| FsEntry {
            name: name.into(),
            path: format!("/w/{name}"),
            is_dir,
            is_symlink,
            size: 1,
            mode: None,
        };
        h.push_response(&Response::FsEntries {
            entries: vec![
                e("b.txt", false, false),
                e("src", true, false),
                e("a", false, true),
            ],
        });
        let client = SandboxClient::connect(h.path()).unwrap();
        let got = list(&client, &caps(), "box", "/w").unwrap();
        let names: Vec<(&str, FsKind)> = got.iter().map(|e| (e.name.as_str(), e.kind)).collect();
        assert_eq!(
            names,
            vec![
                ("src", FsKind::Dir),
                ("a", FsKind::Symlink),
                ("b.txt", FsKind::File)
            ]
        );
    }

    #[test]
    fn guest_dest_must_be_absolute_and_plain() {
        assert_eq!(guest_dest("/home/dev/").unwrap(), "/home/dev");
        assert_eq!(guest_dest("/").unwrap(), "/");
        assert!(guest_dest("home").is_err());
        assert!(guest_dest("/home/../etc").is_err());
        assert!(guest_dest("/a/./b").is_err());
    }

    #[test]
    fn upload_cap_matches_the_ui() {
        let ui = include_str!("../../../src/drawer.ts");
        assert!(
            ui.contains(&format!("export const UPLOAD_CAP = \"{UPLOAD_CAP}\";")),
            "desktop/src/drawer.ts UPLOAD_CAP differs from {UPLOAD_CAP}"
        );
        assert_eq!(
            UPLOAD_CAP,
            nanosb_protocol::Capability::FsWriteRelay.as_str()
        );
    }

    #[test]
    fn upload_refuses_files_over_the_tui_limit() {
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big.bin");
        // Sparse: reports MAX + 1 bytes without writing them.
        File::create(&big)
            .unwrap()
            .set_len(MAX_UPLOAD_SIZE + 1)
            .unwrap();
        let err = plan_upload(std::slice::from_ref(&big), "/up").unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert!(err.message.contains("File too large"), "{}", err.message);
        assert!(err.message.contains("max 100 MB"), "{}", err.message);
        // Inside a dropped folder too.
        let folder = dir.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        std::fs::rename(&big, folder.join("big.bin")).unwrap();
        assert!(plan_upload(&[folder], "/up").is_err());
        // Exactly at the limit is fine.
        let ok = dir.path().join("ok.bin");
        File::create(&ok).unwrap().set_len(MAX_UPLOAD_SIZE).unwrap();
        let plan = plan_upload(&[ok], "/up").unwrap();
        assert_eq!(plan.total(), MAX_UPLOAD_SIZE);
    }

    #[cfg(unix)]
    #[test]
    fn upload_never_follows_symlinks() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), "s3cret").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("proj");
        std::fs::create_dir_all(folder.join("src")).unwrap();
        std::fs::write(folder.join("src/main.rs"), "fn main() {}").unwrap();
        std::os::unix::fs::symlink(outside.path(), folder.join("escape")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret"), folder.join("src/key")).unwrap();

        // A chosen path that is a symlink is refused outright.
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(outside.path().join("secret"), &link).unwrap();
        let err = plan_upload(&[link], "/up").unwrap_err();
        assert!(
            err.message.contains("Symlink not allowed"),
            "{}",
            err.message
        );

        // Links inside a dropped folder are skipped, never followed.
        let plan = plan_upload(&[folder], "/up").unwrap();
        assert_eq!(plan.dirs, vec!["/up/proj", "/up/proj/src"]);
        let files: Vec<&str> = plan.files.iter().map(|f| f.guest.as_str()).collect();
        assert_eq!(files, vec!["/up/proj/src/main.rs"]);
        assert_eq!(plan.skipped.len(), 2, "{:?}", plan.skipped);
        assert!(plan.skipped.iter().all(|s| s.ends_with("(symlink)")));
    }

    #[cfg(unix)]
    #[test]
    fn upload_opens_with_nofollow() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("t");
        std::fs::write(&target, "x").unwrap();
        let link = dir.path().join("l");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        // Swapped for a link after planning: the open fails instead of
        // reading the link's target.
        assert!(open_nofollow(&link).is_err());
        assert!(open_nofollow(&target).is_ok());
    }

    /// Windows: a junction (folder link) or a file symlink is never
    /// followed, whether chosen or found inside a dropped folder.
    #[cfg(windows)]
    #[test]
    fn upload_never_follows_links_on_windows() {
        use crate::test_links::{file_link, junction};
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), "s3cret").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("proj é");
        std::fs::create_dir_all(folder.join("src")).unwrap();
        std::fs::write(folder.join("src").join("main.rs"), "fn main() {}").unwrap();
        junction(outside.path(), &folder.join("escape"));
        let file_links = file_link(
            &outside.path().join("secret"),
            &folder.join("src").join("key"),
        );

        // A chosen path that is a junction is refused outright.
        let chosen = dir.path().join("chosen");
        junction(outside.path(), &chosen);
        let err = plan_upload(&[chosen], "/up").unwrap_err();
        assert!(
            err.message.contains("Symlink not allowed"),
            "{}",
            err.message
        );

        let plan = plan_upload(&[folder], "/up").unwrap();
        assert_eq!(plan.dirs, vec!["/up/proj é", "/up/proj é/src"]);
        let files: Vec<&str> = plan.files.iter().map(|f| f.guest.as_str()).collect();
        assert_eq!(files, vec!["/up/proj é/src/main.rs"]);
        let links = if file_links { 2 } else { 1 };
        assert_eq!(plan.skipped.len(), links, "{:?}", plan.skipped);
        assert!(plan.skipped.iter().all(|s| s.ends_with("(symlink)")));
    }

    /// Windows: swapped for a link after planning, the open fails instead
    /// of reading the link's target (`nanosb_platform::fs::open_nofollow`).
    #[cfg(windows)]
    #[test]
    fn upload_opens_without_following_links_on_windows() {
        use crate::test_links::{file_link, junction};
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("t");
        std::fs::write(&target, "x").unwrap();
        let folder = dir.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        let j = dir.path().join("j");
        junction(&folder, &j);
        assert!(open_nofollow(&j).is_err());
        let link = dir.path().join("l");
        if file_link(&target, &link) {
            assert!(open_nofollow(&link).is_err());
        }
        assert!(open_nofollow(&target).is_ok());
    }

    #[test]
    fn run_upload_streams_files_with_progress() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("d");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("a.txt"), "hello").unwrap();
        let plan = plan_upload(&[folder], "/up").unwrap();

        let h = FakeHelper::start();
        ok(&h); // mkdir /up/d
        ok(&h); // fs_write_stream ack
        ok(&h); // the single (eof) chunk
        let client = SandboxClient::connect(h.path()).unwrap();
        let mut seen = Vec::new();
        let n = run_upload(&client.sandbox("box"), &plan, &mut |f, s| {
            seen.push((f.to_string(), s))
        })
        .unwrap();
        assert_eq!(n, 5);
        assert_eq!(seen, vec![("/up/d/a.txt".to_string(), 5)]);
        let reqs = h.requests();
        assert!(reqs[0].contains(r#""type":"fs_mkdir""#), "{reqs:?}");
        assert!(reqs[1].contains(r#""path":"/up/d/a.txt""#), "{reqs:?}");
        // Outside the user's home, where it may not write.
        for r in &reqs[..2] {
            assert!(!r.contains("workload_user"), "{reqs:?}");
        }
    }
}
