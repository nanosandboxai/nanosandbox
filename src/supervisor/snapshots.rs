//! Disk-only snapshot store (Epic 1 WS6 / M5, decision: `docs/decisions/snapshots.md`).
//!
//! A snapshot captures a sandbox's **on-disk writable state** (its config plus
//! any persisted files/dirs under the sandbox directory) and a manifest, under
//! `$NANOSB_HOME/snapshots/<id>/`. Memory/process state is out of scope (the
//! disk-only fallback the epic's R3 permits). `restore`/`fork` materialise a
//! new, independent sandbox directory from a snapshot.

use std::path::{Path, PathBuf};

use nanosb_protocol::SnapshotInfo;
use sha2::{Digest, Sha256};

/// Root directory for snapshots: `$NANOSB_HOME/snapshots` (default
/// `~/.nanosandbox/snapshots`).
pub fn snapshots_root() -> PathBuf {
    nanosb_platform::sys::nanosb_home().join("snapshots")
}

/// Typed snapshot error, mapped to a protocol code at the verb boundary.
#[derive(Debug)]
pub enum SnapshotError {
    NotFound(String),
    AlreadyExists(String),
    Invalid(String),
    /// Not now: why.
    Busy(String),
    Io(std::io::Error),
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SnapshotError::NotFound(id) => write!(f, "snapshot '{id}' not found"),
            SnapshotError::AlreadyExists(id) => write!(f, "snapshot '{id}' already exists"),
            SnapshotError::Invalid(msg) => write!(f, "invalid snapshot: {msg}"),
            SnapshotError::Busy(why) => write!(f, "{why}"),
            SnapshotError::Io(e) => write!(f, "snapshot io error: {e}"),
        }
    }
}

impl std::error::Error for SnapshotError {}

impl SnapshotError {
    /// Map to the protocol error the verb boundary should emit.
    pub fn to_protocol(&self) -> nanosb_protocol::ProtocolError {
        match self {
            SnapshotError::NotFound(id) => {
                nanosb_protocol::ProtocolError::not_found(format!("snapshot '{id}' not found"))
            }
            SnapshotError::AlreadyExists(id) => nanosb_protocol::ProtocolError::invalid_state(
                format!("snapshot '{id}' already exists"),
            ),
            SnapshotError::Invalid(msg) => nanosb_protocol::ProtocolError::bad_request(msg.clone()),
            SnapshotError::Busy(why) => nanosb_protocol::ProtocolError::invalid_state(why.clone()),
            SnapshotError::Io(e) => nanosb_protocol::ProtocolError::io(e.to_string()),
        }
    }
}

/// Disk-only snapshot store under `$NANOSB_HOME/snapshots`.
pub struct SnapshotStore {
    root: PathBuf,
}

impl SnapshotStore {
    pub fn new() -> Self {
        Self::with_root(snapshots_root())
    }

    pub fn with_root(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Capture `sandbox_dir` into a new snapshot. `dest` names it explicitly;
    /// otherwise the id is `<sandbox>-<created_at_ms>`.
    pub fn create(
        &self,
        sandbox_dir: &Path,
        sandbox: &str,
        image: Option<String>,
        dest: Option<String>,
    ) -> Result<SnapshotInfo, SnapshotError> {
        std::fs::create_dir_all(&self.root).map_err(SnapshotError::Io)?;
        let created_at_ms = now_ms();
        let id = match dest {
            Some(d) => validate_id(&d)?,
            None => format!("{}-{}", validate_id(sandbox)?, created_at_ms),
        };
        let dir = self.root.join(&id);
        let hold = hold(sandbox_dir)?;
        // Also one of this name that a helper left unfinished.
        self.sweep_partial(sandbox);
        if dir.exists() {
            return Err(SnapshotError::AlreadyExists(id));
        }
        // Disk mode: the sandbox's writes live on its disk; flush the guest's
        // page cache first (best effort; a stopped or paused one can't).
        let exec = sandbox_dir.join("exec.sock");
        let mut notice = None;
        if exec.exists() && !vm_paused(sandbox_dir) {
            // The sandbox goes on, so nothing is held.
            let flushed = runtime::exec::flush_guest(&exec, false, runtime::exec::FLUSH_WITHIN);
            notice = flushed
                .err()
                .map(|e| runtime::exec::flush_notice("snapshot", &e));
            if let Some(n) = &notice {
                tracing::warn!("{n}");
            }
        }
        std::fs::create_dir_all(&dir).map_err(SnapshotError::Io)?;
        std::fs::write(dir.join(PARTIAL_FILE), sandbox).map_err(SnapshotError::Io)?;

        let state = dir.join("state");
        let copied = Frozen::new(sandbox_dir, &dir.join(".clone-probe")).and_then(|frozen| {
            copy_tree(sandbox_dir, &state, &|| frozen.check())?;
            copy_size(sandbox_dir, &state).map_err(SnapshotError::Io)?;
            frozen.check()
        });
        drop(hold);
        if let Err(e) = copied {
            // Never kept: it may be no state its disks ever had.
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e);
        }

        // Hashed once: a sandbox disk is large, the state never changes.
        let hash = hash_dir(&dir);
        let manifest = serde_json::json!({
            "id": id,
            "sandbox": sandbox,
            "image": image,
            "created_at_ms": created_at_ms,
            "includes_memory": false,
            "hash": hash,
            "notice": notice,
        });
        std::fs::write(
            dir.join("manifest.json"),
            serde_json::to_string_pretty(&manifest).unwrap_or_default(),
        )
        .map_err(SnapshotError::Io)?;
        let _ = std::fs::remove_file(dir.join(PARTIAL_FILE));

        Ok(SnapshotInfo {
            id,
            sandbox: sandbox.to_string(),
            image,
            path: Some(dir.to_string_lossy().to_string()),
            hash: Some(hash),
            created_at_ms,
            includes_memory: false,
            notice,
        })
    }

    /// Delete what a helper that died left of its snapshot of `sandbox`. The
    /// caller has the sandbox's [`hold`]: nobody else is taking one.
    fn sweep_partial(&self, sandbox: &str) {
        for entry in std::fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
        {
            let of = std::fs::read_to_string(entry.path().join(PARTIAL_FILE));
            if of.is_ok_and(|s| s == sandbox) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }

    /// List all snapshots, sorted by id.
    pub fn list(&self) -> Vec<SnapshotInfo> {
        let mut out = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&self.root) {
            for entry in entries.flatten() {
                let id = entry.file_name().to_string_lossy().to_string();
                if let Ok(info) = self.get(&id) {
                    out.push(info);
                }
            }
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    /// Get a snapshot by id.
    pub fn get(&self, id: &str) -> Result<SnapshotInfo, SnapshotError> {
        let id = validate_id(id)?;
        let dir = self.root.join(&id);
        let manifest: serde_json::Value = std::fs::read_to_string(dir.join("manifest.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .ok_or_else(|| SnapshotError::NotFound(id.clone()))?;
        Ok(SnapshotInfo {
            id,
            sandbox: manifest
                .get("sandbox")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            image: manifest
                .get("image")
                .and_then(|v| v.as_str())
                .map(String::from),
            path: Some(dir.to_string_lossy().to_string()),
            hash: Some(
                manifest
                    .get("hash")
                    .and_then(|v| v.as_str())
                    .map(String::from)
                    .unwrap_or_else(|| hash_dir(&dir)),
            ),
            created_at_ms: manifest
                .get("created_at_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
            includes_memory: false,
            notice: manifest
                .get("notice")
                .and_then(|v| v.as_str())
                .map(String::from),
        })
    }

    /// Remove a snapshot.
    pub fn remove(&self, id: &str) -> Result<(), SnapshotError> {
        let id = validate_id(id)?;
        let dir = self.root.join(&id);
        if !dir.exists() {
            return Err(SnapshotError::NotFound(id));
        }
        std::fs::remove_dir_all(&dir).map_err(SnapshotError::Io)
    }

    /// Materialise a new, independent sandbox directory from a snapshot. The
    /// captured state is copied into `new_sandbox_dir`, and its `config.json`
    /// (when present) is rewritten to `new_sandbox`.
    pub fn materialize(
        &self,
        id: &str,
        new_sandbox: &str,
        new_sandbox_dir: &Path,
    ) -> Result<SnapshotInfo, SnapshotError> {
        let src = self.get(id)?;
        let src_state = self.root.join(&src.id).join("state");
        let _ = new_sandbox; // name rewrite handled by the caller's deploy path
        if src_state.join(DISK).exists() {
            // What is noted there is of the disk that this one replaces, and a snapshot of
            // an earlier version brings no note of its own.
            OwnDisk::forget(new_sandbox_dir).map_err(SnapshotError::Io)?;
        }
        copy_tree(&src_state, new_sandbox_dir, &|| Ok(()))?;
        Ok(src)
    }
}

impl Default for SnapshotStore {
    fn default() -> Self {
        Self::new()
    }
}

fn validate_id(id: &str) -> Result<String, SnapshotError> {
    if id.trim().is_empty() {
        return Err(SnapshotError::Invalid(
            "snapshot id is required".to_string(),
        ));
    }
    if !nanosb_protocol::is_plain_name(id) {
        return Err(SnapshotError::Invalid(format!(
            "invalid snapshot id {id:?}"
        )));
    }
    Ok(id.to_string())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// In a snapshot's folder until it is complete: the sandbox it is of.
const PARTIAL_FILE: &str = ".partial";

use nanosb_host::supervisor::disk_swap::is_aside;
use nanosb_host::supervisor::vm::LOCK_FILE as VM_LOCK;
use runtime::config::own_disk::{OwnDisk, DISK};

/// The file in a sandbox's folder that is locked while a snapshot of it is
/// taken. The lock ends with its holder, however that ends.
const HOLD_FILE: &str = "snapshot.lock";

/// How long a request waits for the hold: Pause and Resume take it for an
/// instant each, a snapshot for its whole copy.
const HOLD_WAIT: std::time::Duration = std::time::Duration::from_millis(300);

/// The sandbox's snapshot hold ([`hold`]), until dropped.
pub struct Hold(#[allow(dead_code)] std::fs::File);

/// Take the snapshot hold of the sandbox in `dir`: nobody else suspends or
/// resumes its VM meanwhile. [`SnapshotError::Busy`] while a snapshot has it.
pub fn hold(dir: &Path) -> Result<Hold, SnapshotError> {
    let deadline = std::time::Instant::now() + HOLD_WAIT;
    loop {
        match nanosb_platform::sys::try_lock_exclusive(&dir.join(HOLD_FILE)) {
            Ok(Some(f)) => return Ok(Hold(f)),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Ok(None) => {
                return Err(SnapshotError::Busy(format!(
                    "a snapshot of '{}' is being taken. Try again when it is done",
                    dir.file_name().unwrap_or_default().to_string_lossy()
                )))
            }
            Err(e) => return Err(SnapshotError::Io(e)),
        }
    }
}

/// Whether a snapshot of the sandbox in `dir` is being taken.
///
/// It asks by taking a shared lock for a moment. A process forked in that
/// moment holds a copy of it (flock locks belong to the open file, which a
/// fork shares) until it runs its program, whose start closes the descriptor
/// (opened close-on-exec, as every file std opens): microseconds, or as long
/// as a test's bare fork lives. [`hold`] waits [`HOLD_WAIT`] for such a
/// lock, so a Pause, Resume or snapshot at most waits that moment.
pub fn being_taken(dir: &Path) -> bool {
    // One that can't be locked could not be taken either.
    nanosb_platform::sys::is_locked(&dir.join(HOLD_FILE)).unwrap_or(false)
}

/// What must not change while a sandbox's disks are copied.
enum Still {
    /// The host clones a file in one step: the guest may go on.
    Cloned,
    /// Nothing runs: `state.json` as it was (a start writes it).
    Stopped(Option<String>),
    /// Its VM is suspended; `resume`d afterwards unless the user had paused it.
    Suspended {
        pid: i32,
        run: Option<String>,
        resume: bool,
    },
}

/// The sandbox, held still for a copy; it runs on when this is dropped.
struct Frozen<'a> {
    dir: &'a Path,
    still: Still,
}

/// How long a VM may take to stand still.
const SUSPEND_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

impl<'a> Frozen<'a> {
    /// `probe`: a path beside the copy, to try a clone at. The caller has the
    /// [`hold`].
    fn new(dir: &'a Path, probe: &Path) -> Result<Self, SnapshotError> {
        let supervisor = nanosb_host::supervisor::client::SupervisorClient::at(dir.to_path_buf());
        let state = supervisor.read_state();
        let live = state
            .as_ref()
            .filter(|s| s.state.is_active() && supervisor.is_running());
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        let still = match live {
            None => Still::Stopped(run_of(dir)),
            Some(s) if s.state == crate::supervisor::SandboxState::Starting => {
                return Err(SnapshotError::Busy(format!(
                    "sandbox '{name}' is still starting. Take the snapshot once it runs"
                )))
            }
            _ if nanosb_platform::sparse::clones(&dir.join("state.json"), probe) => Still::Cloned,
            Some(s) => suspended(s.pid.unwrap_or(0), run_of(dir))
                .ok_or_else(|| SnapshotError::Busy(format!(
                    "the VM of '{name}' could not be suspended for the copy, so no snapshot was taken"
                )))?,
        };
        Ok(Self { dir, still })
    }

    /// Whether nothing has written to the sandbox's disks since: a Stop, a
    /// Kill, a restart or a start goes ahead at any time, and ends the copy.
    fn check(&self) -> Result<(), SnapshotError> {
        let same = match &self.still {
            Still::Cloned => true,
            Still::Stopped(run) => run_of(self.dir) == *run,
            Still::Suspended { pid, run, .. } => {
                run_of(self.dir) == *run
                    && nanosb_platform::process::is_suspended(*pid).unwrap_or(false)
            }
        };
        if same {
            return Ok(());
        }
        Err(SnapshotError::Busy(
            "the sandbox was stopped, restarted or started while it was copied, so the snapshot was discarded"
                .into(),
        ))
    }
}

/// Suspend VM `pid`; `None` when it did not stand still in time (it goes on).
fn suspended(pid: i32, run: Option<String>) -> Option<Still> {
    use nanosb_platform::process::{is_suspended, resume, suspend};
    if pid <= 0 {
        return None;
    }
    if is_suspended(pid).ok()? {
        // The user paused it.
        return Some(Still::Suspended {
            pid,
            run,
            resume: false,
        });
    }
    suspend(pid).ok()?;
    let deadline = std::time::Instant::now() + SUSPEND_WAIT;
    // The signal is delivered asynchronously.
    while !is_suspended(pid).unwrap_or(false) {
        if std::time::Instant::now() >= deadline {
            let _ = resume(pid);
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Some(Still::Suspended {
        pid,
        run,
        resume: true,
    })
}

/// The run and state `state.json` names: another once it is started, stopped
/// or restarted.
fn run_of(dir: &Path) -> Option<String> {
    nanosb_host::supervisor::client::SupervisorClient::at(dir.to_path_buf())
        .read_state()
        .map(|s| format!("{:?} {:?} {}", s.state, s.pid, s.started_at))
}

impl Drop for Frozen<'_> {
    fn drop(&mut self) {
        if let Still::Suspended {
            pid, resume: true, ..
        } = &self.still
        {
            let _ = nanosb_platform::process::resume(*pid);
        }
    }
}

fn vm_paused(dir: &Path) -> bool {
    nanosb_host::supervisor::client::SupervisorClient::at(dir.to_path_buf())
        .read_state()
        .filter(|s| s.state.is_active())
        .and_then(|s| s.pid)
        .is_some_and(|p| nanosb_platform::process::is_suspended(p).unwrap_or(false))
}

/// Whether `path` is a disk a guest writes to.
fn is_disk(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "ext4" || e == "img")
}

/// Copy one file of a sandbox. A disk-mode sandbox's writable disk
/// (`rw.ext4`, sparse, sized to the disk quota) copies its data ranges only
/// (an APFS clone on macOS), and stays sparse.
fn copy_file(src: &Path, dst: &Path) -> Result<(), SnapshotError> {
    if src.extension().is_some_and(|e| e == "ext4") {
        return runtime::disk_image::copy_disk(src, dst)
            .map(|_| ())
            .map_err(SnapshotError::Io);
    }
    std::fs::copy(src, dst)
        .map(|_| ())
        .map_err(SnapshotError::Io)
}

/// Local IPC endpoints a sandbox dir may hold; never part of a snapshot.
const ENDPOINT_FILES: [&str; 2] = ["control.sock", "exec.sock"];

/// Recursively copy `src` into `dst`, skipping IPC endpoints (`control.sock`,
/// `exec.sock`), symlinks and the per-boot staged `agent/` mount. Only regular
/// files and directories are copied, so any other special file is skipped too.
/// `check` runs before and after each disk ([`is_disk`]), and ends the copy.
fn copy_tree(
    src: &Path,
    dst: &Path,
    check: &dyn Fn() -> Result<(), SnapshotError>,
) -> Result<(), SnapshotError> {
    if !src.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(dst).map_err(SnapshotError::Io)?;
    let entries = match std::fs::read_dir(src) {
        Ok(e) => e,
        Err(_) => return Ok(()),
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name == "agent"
            || name == HOLD_FILE
            || name == nanosb_host::starting::LOCK_FILE
            || name == nanosb_host::starting::CLONE_FILE
            || name == nanosb_host::starting::SAVES_FILE
            || name == VM_LOCK
            || is_aside(&name.to_string_lossy())
            || ENDPOINT_FILES.iter().any(|e| name == *e)
        {
            continue;
        }
        let path = entry.path();
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        if ft.is_symlink() {
            continue;
        }
        let target = dst.join(&name);
        if ft.is_dir() {
            copy_tree(&path, &target, check)?;
        } else if ft.is_file() {
            let disk = is_disk(&path);
            if disk {
                check()?;
            }
            copy_file(&path, &target)?;
            if disk {
                check()?;
            }
        }
    }
    Ok(())
}

/// The copy of a disk has the size that is noted of it, whatever its file system says; a note
/// that is of another disk is not copied.
fn copy_size(from: &Path, to: &Path) -> std::io::Result<()> {
    OwnDisk::forget(to)?;
    match OwnDisk::of_disk(from, nanosb_platform::fs::lasting_id) {
        Some(own) => OwnDisk { file: None, ..own }.write(to),
        None => Ok(()),
    }
}

/// Deterministic content hash of a snapshot directory (relative path + bytes).
fn hash_dir(dir: &Path) -> String {
    let mut hasher = Sha256::new();
    let mut files: Vec<PathBuf> = Vec::new();
    collect_files(dir, &mut files);
    files.sort();
    files.retain(|f| *f != dir.join(PARTIAL_FILE));
    for f in files {
        if let Ok(rel) = f.strip_prefix(dir) {
            hasher.update(rel.to_string_lossy().as_bytes());
        }
        if f == dir.join("manifest.json") {
            continue; // the hash describes the captured state, not the manifest
        }
        hash_file(&mut hasher, &f);
    }
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
}

/// Feed a file's content to `hasher`, streaming. A disk image (`*.ext4`,
/// sparse) contributes its size and data ranges only, so hashing a 16 GiB
/// disk reads just its data.
fn hash_file(hasher: &mut Sha256, f: &Path) {
    if f.extension().is_some_and(|e| e == "ext4") {
        use std::io::{Read, Seek, SeekFrom};
        let (Ok(ranges), Ok(mut file)) = (
            runtime::disk_image::disk_data_ranges(f),
            std::fs::File::open(f),
        ) else {
            return;
        };
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        hasher.update(len.to_le_bytes());
        for (offset, length) in ranges {
            hasher.update(offset.to_le_bytes());
            if file.seek(SeekFrom::Start(offset)).is_ok() {
                feed(hasher, &mut (&mut file).take(length));
            }
        }
        return;
    }
    if let Ok(mut file) = std::fs::File::open(f) {
        feed(hasher, &mut file);
    }
}

fn feed(hasher: &mut Sha256, r: &mut impl std::io::Read) {
    let mut buf = vec![0u8; 1 << 16];
    while let Ok(n) = r.read(&mut buf) {
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                collect_files(&p, out);
            } else {
                out.push(p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox_dir() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let sb = tmp.path().join("sandbox");
        std::fs::create_dir_all(sb.join("data")).unwrap();
        std::fs::write(sb.join("config.json"), r#"{"name":"t","image":"alpine"}"#).unwrap();
        std::fs::write(sb.join("data").join("file.txt"), b"hello").unwrap();
        std::fs::write(sb.join("exec.sock"), b"").unwrap(); // endpoint name: skipped even as a plain file
        (tmp, sb)
    }

    fn store() -> (tempfile::TempDir, SnapshotStore) {
        let tmp = tempfile::tempdir().unwrap();
        let s = SnapshotStore::with_root(tmp.path().join("snapshots"));
        (tmp, s)
    }

    fn sandbox_with_marker() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let sb = tmp.path().join("sandbox");
        std::fs::create_dir_all(sb.join("data")).unwrap();
        std::fs::write(sb.join("config.json"), r#"{"name":"t","image":"alpine"}"#).unwrap();
        std::fs::write(sb.join("data").join("marker.txt"), b"payload-123").unwrap();
        (tmp, sb)
    }

    #[test]
    fn create_captures_state_and_manifest() {
        let (_t, sb) = sandbox_dir();
        let (_s, store) = store();
        let info = store
            .create(&sb, "box", Some("alpine:latest".into()), None)
            .unwrap();
        assert_eq!(info.sandbox, "box");
        assert!(!info.includes_memory);
        assert!(info.hash.is_some());
        let dir = PathBuf::from(info.path.clone().unwrap());
        assert!(dir.join("manifest.json").is_file());
        assert!(dir.join("state").join("config.json").is_file());
        assert!(dir.join("state").join("data").join("file.txt").is_file());
        assert!(!dir.join("state").join("exec.sock").exists());
    }

    #[test]
    fn explicit_dest_is_used() {
        let (_t, sb) = sandbox_dir();
        let (_s, store) = store();
        let info = store
            .create(&sb, "box", None, Some("my-snap".into()))
            .unwrap();
        assert_eq!(info.id, "my-snap");
        assert!(store.get("my-snap").is_ok());
    }

    #[test]
    fn list_sorts_and_remove_roundtrip() {
        let (_t, sb) = sandbox_dir();
        let (_s, store) = store();
        store.create(&sb, "box", None, Some("b".into())).unwrap();
        store.create(&sb, "box", None, Some("a".into())).unwrap();
        let ids: Vec<String> = store.list().iter().map(|s| s.id.clone()).collect();
        assert_eq!(ids, vec!["a", "b"]);
        store.remove("a").unwrap();
        assert!(matches!(store.get("a"), Err(SnapshotError::NotFound(_))));
        assert!(matches!(store.remove("a"), Err(SnapshotError::NotFound(_))));
        assert_eq!(store.list().len(), 1);
    }

    #[test]
    fn duplicate_create_is_already_exists() {
        let (_t, sb) = sandbox_dir();
        let (_s, store) = store();
        store.create(&sb, "box", None, Some("dup".into())).unwrap();
        let err = store
            .create(&sb, "box", None, Some("dup".into()))
            .unwrap_err();
        assert!(matches!(err, SnapshotError::AlreadyExists(_)), "{err}");
    }

    #[test]
    fn materialize_copies_state_to_a_new_dir() {
        let (_t, sb) = sandbox_dir();
        let (_s, store) = store();
        let info = store.create(&sb, "box", None, Some("snap".into())).unwrap();
        let restore_tmp = tempfile::tempdir().unwrap();
        let new_dir = restore_tmp.path().join("box-restored");
        store
            .materialize(&info.id, "box-restored", &new_dir)
            .unwrap();
        assert!(new_dir.join("config.json").is_file());
        assert!(new_dir.join("data").join("file.txt").is_file());
    }

    #[test]
    fn restore_preserves_captured_content() {
        let (_t, sb) = sandbox_with_marker();
        let (_s, store) = store();
        let info = store
            .create(&sb, "box", Some("alpine".into()), None)
            .unwrap();
        let restore_tmp = tempfile::tempdir().unwrap();
        let restore_dir = restore_tmp.path().join("box-restored");
        store
            .materialize(&info.id, "box-restored", &restore_dir)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(restore_dir.join("data").join("marker.txt")).unwrap(),
            "payload-123"
        );
        assert!(restore_dir.join("config.json").is_file());
    }

    /// The note of the disk's size goes with the disk: that of the one there before says
    /// nothing about the restored one, whose file may be shorter than the disk is.
    #[test]
    fn a_restored_disk_has_no_note_of_another_one() {
        let (_t, sb) = sandbox_with_marker();
        std::fs::write(sb.join(DISK), "disk").unwrap();
        let (_s, store) = store();
        let own = |bytes| OwnDisk {
            bytes,
            ..Default::default()
        };
        let there = tempfile::tempdir().unwrap();
        let there = there.path();
        // (Named: two of them in one millisecond would have the same id.)
        for (name, noted) in [("a", None), ("b", Some(own(5)))] {
            if let Some(noted) = noted {
                noted.write(&sb).unwrap();
            }
            let info = store.create(&sb, "box", None, Some(name.into())).unwrap();
            own(9).write(there).unwrap();
            store.materialize(&info.id, "box", there).unwrap();
            assert_eq!(OwnDisk::read(there), noted);
        }
        // The copy is another file, and it is noted of that one; what is noted of a disk that
        // is no longer there is not.
        let id = nanosb_platform::fs::lasting_id(&sb.join(DISK));
        for (name, file, noted) in [("c", id, Some(own(7))), ("d", Some(([1; 16], None)), None)] {
            OwnDisk { file, ..own(7) }.write(&sb).unwrap();
            let info = store.create(&sb, "box", None, Some(name.into())).unwrap();
            store.materialize(&info.id, "box", there).unwrap();
            assert_eq!(OwnDisk::read(there), noted);
        }
    }

    #[test]
    fn restore_is_independent() {
        let (_t, sb) = sandbox_with_marker();
        let (_s, store) = store();
        let info = store
            .create(&sb, "box", Some("alpine".into()), None)
            .unwrap();
        let restore_tmp = tempfile::tempdir().unwrap();
        let restore_dir = restore_tmp.path().join("box-restored");
        store
            .materialize(&info.id, "box-restored", &restore_dir)
            .unwrap();

        std::fs::write(restore_dir.join("data").join("marker.txt"), b"mutated").unwrap();

        let snap_copy = store
            .root()
            .join(&info.id)
            .join("state")
            .join("data")
            .join("marker.txt");
        assert_eq!(std::fs::read_to_string(&snap_copy).unwrap(), "payload-123");
        assert!(!info.includes_memory);
    }

    /// A `sleep` standing in for a VM whose supervisor answers.
    #[cfg(unix)]
    struct FakeVm {
        dir: tempfile::TempDir,
        child: std::process::Child,
        _socket: nanosb_platform::local::LocalListener,
    }

    #[cfg(unix)]
    impl FakeVm {
        fn new() -> Self {
            let dir = tempfile::Builder::new().prefix("nsb").tempdir().unwrap();
            let child = std::process::Command::new("sleep")
                .arg("60")
                .spawn()
                .unwrap();
            let socket =
                nanosb_platform::local::LocalListener::bind(&dir.path().join("control.sock"))
                    .unwrap();
            let vm = Self {
                dir,
                child,
                _socket: socket,
            };
            vm.state("running", "t1");
            std::fs::write(vm.dir.path().join("rw.ext4"), "disk").unwrap();
            vm
        }
        fn state(&self, state: &str, started: &str) {
            let pid = self.pid();
            let me = std::process::id();
            let json = format!(
                r#"{{"sandbox_name":"s","state":"{state}","pid":{pid},"exit_code":null,"started_at":"{started}","config_hash":"","supervisor_pid":{me}}}"#
            );
            std::fs::write(self.dir.path().join("state.json"), json).unwrap();
        }
        fn pid(&self) -> i32 {
            self.child.id() as i32
        }
        fn suspended(&self) -> bool {
            nanosb_platform::process::is_suspended(self.pid()).unwrap()
        }
        fn settles(&self, want: bool) -> bool {
            (0..200).any(|_| {
                std::thread::sleep(std::time::Duration::from_millis(5));
                self.suspended() == want
            })
        }
        /// Held still as on a host that can't clone (`/dev/null` takes none).
        fn freeze(&self) -> Result<Frozen<'_>, SnapshotError> {
            Frozen::new(self.dir.path(), Path::new("/dev/null/x"))
        }
    }

    #[cfg(unix)]
    impl Drop for FakeVm {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// The VM stands still while its disks are copied; one the user had
    /// paused stays paused; a sandbox still starting has no snapshot.
    #[cfg(unix)]
    #[test]
    fn a_vm_is_suspended_only_for_the_copy() {
        let vm = FakeVm::new();
        let frozen = vm.freeze().unwrap();
        assert!(vm.suspended());
        frozen.check().unwrap();
        drop(frozen);
        assert!(vm.settles(false));
        nanosb_platform::process::suspend(vm.pid()).unwrap();
        assert!(vm.settles(true));
        let frozen = vm.freeze().unwrap();
        frozen.check().unwrap();
        drop(frozen);
        assert!(!vm.settles(false), "the user's Pause was lost");
        vm.state("starting", "t1");
        let e = vm.freeze().err().unwrap().to_string();
        assert!(e.contains("still starting"), "{e}");
    }

    /// Whatever may have written to the disks meanwhile ends the copy.
    #[cfg(unix)]
    #[test]
    fn a_change_during_the_copy_discards_it() {
        // Resumed (a Stop does that), killed, restarted.
        let vm = FakeVm::new();
        let frozen = vm.freeze().unwrap();
        nanosb_platform::process::resume(vm.pid()).unwrap();
        assert!(vm.settles(false) && frozen.check().is_err());
        drop(frozen);
        let frozen = vm.freeze().unwrap();
        vm.state("running", "t2");
        assert!(frozen.check().is_err());
        drop(frozen);
        let mut vm = FakeVm::new();
        let pid = vm.pid();
        let dir = vm.dir.path().to_path_buf();
        let still = suspended(pid, run_of(&dir)).unwrap();
        let frozen = Frozen { dir: &dir, still };
        vm.child.kill().unwrap();
        vm.child.wait().unwrap();
        assert!(frozen.check().is_err());
        drop(frozen);
        // Started while it was copied.
        vm.state("stopped", "t2");
        let frozen = Frozen::new(&dir, Path::new("/dev/null/x")).unwrap();
        frozen.check().unwrap();
        vm.state("starting", "t3");
        assert!(frozen.check().is_err());
    }

    /// A second snapshot, a Pause and a Resume are refused while one is taken;
    /// the failed one leaves nothing behind.
    #[test]
    fn a_held_sandbox_is_busy() {
        let (_t, sb) = sandbox_dir();
        let (_s, store) = store();
        assert!(!being_taken(&sb));
        let held = hold(&sb).unwrap();
        assert!(being_taken(&sb));
        let e = store.create(&sb, "box", None, None).unwrap_err();
        assert!(e.to_string().contains("is being taken"), "{e}");
        assert!(store.list().is_empty());
        drop(held);
        // A process another test forks meanwhile holds a copy of the lock
        // until it has started its program: a moment.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while being_taken(&sb) && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!being_taken(&sb));
        // What a helper that died left behind goes with the next one.
        let left = store.root().join("mine");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::write(left.join(PARTIAL_FILE), "box").unwrap();
        let info = store.create(&sb, "box", None, Some("mine".into())).unwrap();
        assert!(left.join("manifest.json").exists());
        let copied = store.root().join(&info.id).join("state").join(HOLD_FILE);
        assert!(!copied.exists());
    }

    #[test]
    fn invalid_ids_rejected() {
        let (_t, sb) = sandbox_dir();
        let (_s, store) = store();
        for bad in ["", "..", ".", "a/b", "a\\b", "a\0b"] {
            assert!(matches!(
                store.create(&sb, "box", None, Some(bad.into())),
                Err(SnapshotError::Invalid(_))
            ));
        }
    }

    #[test]
    fn not_found_maps_to_not_found_code() {
        let (_s, store) = store();
        let err = store.get("nope").unwrap_err();
        assert_eq!(err.to_protocol().code, nanosb_protocol::ErrorCode::NotFound);
    }
}
