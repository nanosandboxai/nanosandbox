//! Volume registry: the named volumes under `$NANOSB_HOME/volumes`. A volume is a
//! folder, a disk image (`docs/decisions/volume-backings.md`) or a shared volume
//! (`docs/decisions/shared-volumes.md`). An error is a typed [`VolumeError`] that
//! the verb boundary maps to a protocol code — never a half-created volume.

use std::path::{Path, PathBuf};

use crate::shared_volumes::{self, SharedVolume};
use nanosb_protocol::{ProtocolError, Request, Response, VolumeInfo, VolumeSpec};

/// Default size of an owned raw disk-image volume when no quota is given.
const DEFAULT_DISK_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

/// A new owned raw image of `size` bytes (sparse).
///
/// Windows: an `ext4` volume is created formatted (an empty ext4 file system
/// from `nanosb-ext4`), since the host has no mkfs and the guest images may
/// not either; the guest mounts it as is (WIN-45). Other hosts and other
/// file systems get a blank image, as before.
fn create_owned_image(path: &Path, size: u64, fstype: Option<&str>) -> Result<(), VolumeError> {
    #[cfg(windows)]
    if fstype.is_some_and(|f| f.eq_ignore_ascii_case("ext4")) {
        return nanosb_ext4::create_writable_disk(path, size)
            .map_err(|e| VolumeError::Invalid(format!("format ext4 volume: {e}")));
    }
    let _ = fstype;
    let file = std::fs::File::create(path).map_err(VolumeError::Io)?;
    file.set_len(size).map_err(VolumeError::Io)?;
    Ok(())
}

/// Root directory for volumes: `$NANOSB_HOME/volumes` (default
/// `<user home>/.nanosandbox/volumes`; see [`nanosb_platform::sys::nanosb_home`]).
pub fn volumes_root() -> PathBuf {
    volumes_in(&nanosb_platform::sys::nanosb_home())
}

/// The volumes of the `$NANOSB_HOME` that is `home`.
pub fn volumes_in(home: &Path) -> PathBuf {
    home.join(nanosb_platform::sys::home_dirs::VOLUMES)
}

/// Typed volume error, mapped to a protocol `ErrorCode` at the verb boundary.
#[derive(Debug)]
pub enum VolumeError {
    NotFound(String),
    AlreadyExists(String),
    /// A marker directory without `volume.json` (a create that was cut
    /// short) holds the name.
    Incomplete(String),
    Invalid(String),
    Unsupported(String),
    Shared(shared_volumes::Error),
    /// The volume could not be copied into a shared one, and why.
    Copy(String, String),
    Io(std::io::Error),
}

impl From<shared_volumes::Error> for VolumeError {
    fn from(e: shared_volumes::Error) -> Self {
        VolumeError::Shared(e)
    }
}

impl std::fmt::Display for VolumeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VolumeError::NotFound(name) => write!(f, "volume '{name}' not found"),
            VolumeError::AlreadyExists(name) => write!(f, "volume '{name}' already exists"),
            VolumeError::Incomplete(name) => {
                write!(f, "an incomplete volume '{name}' exists; remove it")
            }
            VolumeError::Invalid(msg) => write!(f, "invalid volume: {msg}"),
            VolumeError::Unsupported(msg) => write!(f, "unsupported volume backing: {msg}"),
            VolumeError::Shared(e) => write!(f, "{e}"),
            VolumeError::Copy(name, why) => write!(f, "volume '{name}' is not copied: {why}"),
            VolumeError::Io(e) => write!(f, "volume io error: {e}"),
        }
    }
}

impl std::error::Error for VolumeError {}

impl VolumeError {
    /// Map to the protocol error the verb boundary should emit.
    pub fn to_protocol(&self) -> nanosb_protocol::ProtocolError {
        match self {
            VolumeError::NotFound(name) => {
                nanosb_protocol::ProtocolError::not_found(format!("volume '{name}' not found"))
            }
            VolumeError::AlreadyExists(name) => nanosb_protocol::ProtocolError::invalid_state(
                format!("volume '{name}' already exists"),
            ),
            VolumeError::Incomplete(name) => nanosb_protocol::ProtocolError::invalid_state(
                format!("an incomplete volume '{name}' exists; remove it"),
            ),
            VolumeError::Invalid(msg) => nanosb_protocol::ProtocolError::bad_request(msg.clone()),
            VolumeError::Unsupported(msg) => {
                nanosb_protocol::ProtocolError::unsupported(msg.clone())
            }
            VolumeError::Shared(e) => shared_error(e),
            VolumeError::Copy(..) => ProtocolError::io(self.to_string()),
            VolumeError::Io(e) => nanosb_protocol::ProtocolError::io(e.to_string()),
        }
    }
}

/// The protocol error for what went wrong with a shared volume.
pub fn shared_error(e: &shared_volumes::Error) -> ProtocolError {
    use shared_volumes::Error as E;
    let text = e.to_string();
    match e {
        E::NotFound(_) | E::NoCheckpoint { .. } => ProtocolError::not_found(text),
        E::NotShared(_) | E::Size(_) | E::NotLarger { .. } => ProtocolError::bad_request(text),
        E::InUse(_) | E::StopFirst(_) | E::NoVersion(_) | E::InCloud { .. } | E::Linked(_) => {
            ProtocolError::invalid_state(text)
        }
        E::Helper { .. } | E::Io(..) => ProtocolError::io(text),
    }
}

/// Registry of named volumes.
///
/// Layout under the root:
///
/// ```text
/// volumes/<name>/volume.json   # metadata: {"dir": "<backing dir>"}
/// volumes/<name>/data/         # backing dir when the spec did not pin one
/// ```
///
/// A volume pinned to an external host dir (`VolumeSpec.dir`) records that dir
/// in `volume.json`; `remove` deletes only the marker, never the external dir
/// (the registry does not own it).
pub struct VolumeRegistry {
    root: PathBuf,
}

impl VolumeRegistry {
    pub fn new() -> Self {
        Self::with_root(volumes_root())
    }

    pub fn with_root(root: PathBuf) -> Self {
        Self { root }
    }

    /// The registry root directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Create a volume: a folder, or a disk image if the spec names a format.
    /// An unknown format, and a new `qcow2` or `vmdk` image, return
    /// [`VolumeError::Unsupported`].
    ///
    /// The marker directory is claimed with a single `mkdir`, so two
    /// concurrent creates of the same name (the helper and a supervisor share
    /// this directory) cannot both succeed; a create that fails after claiming
    /// it removes the marker again, leaving no half-created volume behind.
    pub fn create(&self, spec: &VolumeSpec) -> Result<VolumeInfo, VolumeError> {
        let name = validate_name(&spec.name)?;
        let marker = self.claim(&name)?;
        let created = match &spec.disk_image {
            _ if spec.managed => self.create_shared(spec, &name, &marker),
            Some(format) => self.create_disk_image(spec, &name, &marker, format),
            None => self.create_dir_backed(spec, name, &marker),
        };
        if created.is_err() {
            give_up(&marker);
        }
        created
    }

    /// Claim the folder of a new volume `name`.
    fn claim(&self, name: &str) -> Result<PathBuf, VolumeError> {
        let marker = self.root.join(name);
        std::fs::create_dir_all(&self.root).map_err(VolumeError::Io)?;
        match std::fs::create_dir(&marker) {
            Ok(()) => Ok(marker),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // No `volume.json` on a marker that is not fresh: left by a
                // create that was cut short (a fresh one is a create still
                // running, which a racing create must see as "exists").
                // Never listed, so say how to free the name.
                if is_incomplete(&marker) {
                    return Err(VolumeError::Incomplete(name.into()));
                }
                Err(VolumeError::AlreadyExists(name.into()))
            }
            Err(e) => Err(VolumeError::Io(e)),
        }
    }

    fn create_dir_backed(
        &self,
        spec: &VolumeSpec,
        name: String,
        marker: &Path,
    ) -> Result<VolumeInfo, VolumeError> {
        let backing = match &spec.dir {
            Some(dir) => {
                let p = PathBuf::from(dir);
                if p.exists() && !p.is_dir() {
                    return Err(VolumeError::Invalid(format!(
                        "backing path '{}' exists and is not a directory",
                        p.display()
                    )));
                }
                std::fs::create_dir_all(&p).map_err(VolumeError::Io)?;
                p
            }
            None => {
                let p = marker.join("data");
                std::fs::create_dir_all(&p).map_err(VolumeError::Io)?;
                p
            }
        };
        let meta = serde_json::json!({
            "dir": backing.to_string_lossy(),
            "quota_bytes": spec.quota_bytes,
        });
        std::fs::write(
            marker.join("volume.json"),
            serde_json::to_string_pretty(&meta).unwrap_or_default(),
        )
        .map_err(VolumeError::Io)?;
        Ok(VolumeInfo {
            name,
            dir: Some(backing.to_string_lossy().to_string()),
            disk_image: None,
            fstype: None,
            quota_bytes: spec.quota_bytes,
            used_bytes: dir_size(&backing),
            managed: false,
            home_of: None,
        })
    }

    fn create_shared(
        &self,
        spec: &VolumeSpec,
        name: &str,
        marker: &Path,
    ) -> Result<VolumeInfo, VolumeError> {
        if spec.dir.is_some() || spec.disk_image.is_some() || spec.fstype.is_some() {
            return Err(VolumeError::Invalid(
                "a shared volume takes only a name and quota_bytes".into(),
            ));
        }
        let bytes = spec.quota_bytes.ok_or_else(|| {
            VolumeError::Invalid("a shared volume needs quota_bytes, the size of its disk".into())
        })?;
        shared_volumes::check_size(bytes)?;
        let disk = marker.join(shared_volumes::DISK_FILE);
        nanosb_ext4::create_writable_disk(&disk, bytes)
            .map_err(|e| VolumeError::Invalid(format!("format the disk: {e}")))?;
        self.register_shared(name, &disk, bytes, None)
    }

    /// Write `volume.json` for the shared disk of `name`. An older runtime
    /// reads it as a disk volume.
    fn register_shared(
        &self,
        name: &str,
        disk: &Path,
        bytes: u64,
        home_of: Option<&str>,
    ) -> Result<VolumeInfo, VolumeError> {
        let mut meta = serde_json::json!({
            "disk_image": disk.to_string_lossy(),
            "format": "raw",
            "fstype": "ext4",
            "quota_bytes": bytes,
            "managed": true,
        });
        if let Some(project) = home_of {
            meta["home_of"] = project.into();
        }
        std::fs::write(
            self.root.join(name).join("volume.json"),
            serde_json::to_string_pretty(&meta).unwrap_or_default(),
        )
        .map_err(VolumeError::Io)?;
        self.get(name)
    }

    /// The shared volume `name`.
    pub fn shared(&self, name: &str) -> Result<SharedVolume, VolumeError> {
        Ok(SharedVolume::open(&self.root, &validate_name(name)?)?)
    }

    /// Make the shared volume `new_name` with the present content of `name`.
    /// `flush` as for [`SharedVolume::checkpoint`].
    pub fn copy(
        &self,
        name: &str,
        new_name: &str,
        flush: &dyn Fn() -> Option<String>,
    ) -> Result<VolumeInfo, VolumeError> {
        let source = self.shared(name)?;
        let new_name = validate_name(new_name)?;
        let marker = self.claim(&new_name)?;
        let disk = marker.join(shared_volumes::DISK_FILE);
        let made = source
            .copy_to(&disk, flush)
            .map_err(VolumeError::from)
            .and_then(|()| {
                let bytes = std::fs::metadata(&disk).map_err(VolumeError::Io)?.len();
                self.register_shared(&new_name, &disk, bytes, None)
            });
        if made.is_err() {
            give_up(&marker);
        }
        made
    }

    /// [`VolumeRegistry::copy`] of a volume that nobody uses, as `new_name`, or with a
    /// number behind it when that is taken.
    pub fn copy_with_free_name(
        &self,
        name: &str,
        new_name: &str,
    ) -> Result<VolumeInfo, VolumeError> {
        let mut n = 1;
        loop {
            let try_name = match n {
                1 => new_name.to_string(),
                n => format!("{new_name} {n}"),
            };
            match self.copy(name, &try_name, &|| None) {
                Err(VolumeError::AlreadyExists(_) | VolumeError::Incomplete(_)) => n += 1,
                made => return made,
            }
        }
    }

    /// Make the shared volume `name` from the file `disk`, on the same file system,
    /// which becomes its disk. `made` runs before anybody else can use it.
    pub fn adopt(
        &self,
        name: &str,
        disk: &Path,
        made: impl FnOnce(&SharedVolume) -> shared_volumes::Result<()>,
    ) -> Result<VolumeInfo, VolumeError> {
        let name = validate_name(name)?;
        let bytes = std::fs::metadata(disk).map_err(VolumeError::Io)?.len();
        shared_volumes::check_size(bytes)?;
        let marker = self.claim(&name)?;
        let own = marker.join(shared_volumes::DISK_FILE);
        let adopted = std::fs::rename(disk, &own)
            .map_err(VolumeError::Io)
            .and_then(|()| self.register_shared(&name, &own, bytes, None))
            .and_then(|info| {
                made(&self.shared(&name)?)?;
                Ok(info)
            });
        if adopted.is_err() {
            give_up(&marker);
        }
        adopted
    }

    /// Make the shared volume `name` of `bytes` as the home of the project folder
    /// `project` ([`VolumeInfo::home_of`]).
    pub fn create_home(
        &self,
        name: &str,
        project: &str,
        bytes: u64,
    ) -> Result<VolumeInfo, VolumeError> {
        let name = validate_name(name)?;
        shared_volumes::check_size(bytes)?;
        let marker = self.claim(&name)?;
        let disk = marker.join(shared_volumes::DISK_FILE);
        let made = nanosb_ext4::create_writable_disk(&disk, bytes)
            .map_err(|e| VolumeError::Invalid(format!("format the disk: {e}")))
            .and_then(|()| self.register_shared(&name, &disk, bytes, Some(project)));
        if made.is_err() {
            give_up(&marker);
        }
        made
    }

    /// [`VolumeRegistry::copy`] where the host cannot copy a disk that is being
    /// written: of the newest saved version then.
    pub fn copy_or_saved(
        &self,
        name: &str,
        new_name: &str,
        flush: &dyn Fn() -> Option<String>,
    ) -> Result<VolumeInfo, VolumeError> {
        match self.copy(name, new_name, flush) {
            Err(VolumeError::Shared(shared_volumes::Error::StopFirst(_))) => {}
            made => return made,
        }
        let source = self.shared(name)?;
        let new_name = validate_name(new_name)?;
        let marker = self.claim(&new_name)?;
        let disk = marker.join(shared_volumes::DISK_FILE);
        let made = source
            .reader_disk(&disk)
            .map_err(VolumeError::from)
            .and_then(|()| {
                let bytes = std::fs::metadata(&disk).map_err(VolumeError::Io)?.len();
                self.register_shared(&new_name, &disk, bytes, None)
            });
        if made.is_err() {
            give_up(&marker);
        }
        made
    }

    /// Make the shared volume `new_name` of `bytes` with what the volume `name`
    /// holds, a folder or a disk image of the user's, which stays as it is. `fill`
    /// makes the new disk from it at the path it gets, or says why not.
    pub fn copy_into_shared(
        &self,
        name: &str,
        new_name: &str,
        bytes: u64,
        fill: &dyn Fn(&VolumeInfo, &Path) -> Result<(), String>,
    ) -> Result<VolumeInfo, VolumeError> {
        let source = self.get(name)?;
        let new_name = validate_name(new_name)?;
        shared_volumes::check_size(bytes)?;
        let marker = self.claim(&new_name)?;
        let disk = marker.join(shared_volumes::DISK_FILE);
        let made = fill(&source, &disk)
            .map_err(|reason| VolumeError::Copy(source.name.clone(), reason))
            .and_then(|()| self.register_shared(&new_name, &disk, bytes, None));
        if made.is_err() {
            give_up(&marker);
        }
        made
    }

    fn create_disk_image(
        &self,
        spec: &VolumeSpec,
        name: &str,
        marker: &Path,
        format: &str,
    ) -> Result<VolumeInfo, VolumeError> {
        let format = format.to_ascii_lowercase();
        if !matches!(format.as_str(), "raw" | "qcow2" | "vmdk") {
            return Err(VolumeError::Unsupported(format!(
                "unknown disk-image format '{format}'"
            )));
        }
        let extension = match format.as_str() {
            "qcow2" => "qcow2",
            "vmdk" => "vmdk",
            _ => "raw",
        };
        let backing = match &spec.dir {
            Some(dir) => {
                let p = PathBuf::from(dir);
                if !p.is_file() {
                    return Err(VolumeError::Invalid(format!(
                        "disk-image backing '{}' must be an existing file",
                        p.display()
                    )));
                }
                p
            }
            None => {
                if format != "raw" {
                    return Err(VolumeError::Unsupported(format!(
                        "'{format}' volumes require a pre-built image (set VolumeSpec.dir)"
                    )));
                }
                let owned = marker.join(format!("disk.{extension}"));
                let size = spec.quota_bytes.unwrap_or(DEFAULT_DISK_IMAGE_BYTES);
                create_owned_image(&owned, size, spec.fstype.as_deref())?;
                owned
            }
        };
        let used_bytes = std::fs::metadata(&backing).map(|m| m.len()).unwrap_or(0);
        let quota = spec.quota_bytes.or(Some(used_bytes));
        let meta = serde_json::json!({
            "disk_image": backing.to_string_lossy(),
            "format": format,
            "fstype": spec.fstype,
            "quota_bytes": quota,
        });
        std::fs::write(
            marker.join("volume.json"),
            serde_json::to_string_pretty(&meta).unwrap_or_default(),
        )
        .map_err(VolumeError::Io)?;
        Ok(VolumeInfo {
            name: name.to_string(),
            dir: None,
            disk_image: Some(backing.to_string_lossy().to_string()),
            fstype: spec.fstype.clone(),
            quota_bytes: quota,
            used_bytes,
            managed: false,
            home_of: None,
        })
    }

    /// List all volumes, sorted by name.
    pub fn list(&self) -> Vec<VolumeInfo> {
        let mut out = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&self.root) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if let Ok(info) = self.get(&name) {
                    out.push(info);
                }
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// Get a volume by name.
    pub fn get(&self, name: &str) -> Result<VolumeInfo, VolumeError> {
        let name = validate_name(name)?;
        let marker = self.root.join(&name);
        let meta: serde_json::Value = std::fs::read_to_string(marker.join("volume.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .ok_or_else(|| VolumeError::NotFound(name.clone()))?;
        let quota_bytes = meta.get("quota_bytes").and_then(|v| v.as_u64());
        if let Some(img) = meta.get("disk_image").and_then(|v| v.as_str()) {
            return Ok(VolumeInfo {
                name,
                dir: None,
                disk_image: Some(img.to_string()),
                fstype: meta
                    .get("fstype")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                quota_bytes,
                // Allocated bytes: a sparse disk image is mostly unwritten.
                used_bytes: std::fs::metadata(img)
                    .map(|m| nanosb_platform::sys::file_usage_bytes(Path::new(img), &m))
                    .unwrap_or(0),
                managed: meta["managed"].as_bool() == Some(true),
                home_of: meta["home_of"].as_str().map(String::from),
            });
        }
        let dir = meta
            .get("dir")
            .and_then(|v| v.as_str())
            .map(String::from)
            .ok_or_else(|| VolumeError::NotFound(name.clone()))?;
        Ok(VolumeInfo {
            name,
            dir: Some(dir.clone()),
            disk_image: None,
            fstype: None,
            quota_bytes,
            used_bytes: dir_size(Path::new(&dir)),
            managed: false,
            home_of: None,
        })
    }

    /// The format of the disk image of the volume `name`: `raw`, `qcow2` or `vmdk`.
    pub fn image_format(&self, name: &str) -> Result<String, VolumeError> {
        let path = self.root.join(validate_name(name)?).join("volume.json");
        let text = std::fs::read(path).map_err(VolumeError::Io)?;
        serde_json::from_slice::<serde_json::Value>(&text)
            .ok()
            .and_then(|meta| meta["format"].as_str().map(String::from))
            .ok_or_else(|| VolumeError::Invalid(format!("volume '{name}' has no disk image")))
    }

    /// Resolve a volume name to its host backing directory.
    pub fn resolve(&self, name: &str) -> Result<PathBuf, VolumeError> {
        self.get(name)
            .map(|info| PathBuf::from(info.dir.unwrap_or_default()))
    }

    /// Remove a volume. External backing dirs (pinned via `spec.dir`) are not
    /// deleted — the registry only owns the marker under its root.
    pub fn remove(&self, name: &str) -> Result<(), VolumeError> {
        let name = validate_name(name)?;
        let marker = self.root.join(&name);
        if !marker.exists() {
            return Err(VolumeError::NotFound(name));
        }
        if let Ok(shared) = SharedVolume::open(&self.root, &name) {
            return Ok(shared.remove()?);
        }
        std::fs::remove_dir_all(&marker).map_err(VolumeError::Io)
    }
}

/// Remove what a create that failed has made.
fn give_up(marker: &Path) {
    if let Err(e) = std::fs::remove_dir_all(marker) {
        eprintln!(
            "nanosb: cannot remove half-created volume {}: {e}",
            marker.display()
        );
    }
}

/// Answer a volume verb (`volume_create` / `volume_list` / `volume_get` /
/// `volume_remove`) from `registry`, mapping a [`VolumeError`] with
/// [`VolumeError::to_protocol`]. Shared by a sandbox's supervisor and the
/// runtime helper (which serves the verbs without a sandbox name), so both
/// answer alike. The request's sandbox `name` is ignored: the registry is
/// host-wide. Any other verb is a `bad_request`.
pub fn respond(registry: &VolumeRegistry, req: &Request) -> Response {
    let result = match req {
        Request::VolumeCreate(s) => registry.create(&s.volume).map(Response::Volume),
        Request::VolumeList { .. } => Ok(Response::Volumes {
            volumes: registry.list(),
        }),
        Request::VolumeGet(r) => registry.get(&r.volume).map(Response::Volume),
        Request::VolumeRemove(r) => registry.remove(&r.volume).map(|()| Response::Ok {
            version: env!("CARGO_PKG_VERSION").to_string(),
        }),
        _ => return Response::Error(ProtocolError::bad_request("not a volume verb".to_string())),
    };
    result.unwrap_or_else(|e| Response::Error(e.to_protocol()))
}

impl Default for VolumeRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// How long a create may take before its marker without `volume.json` is
/// treated as cut short rather than in progress.
const INCOMPLETE_AFTER: std::time::Duration = std::time::Duration::from_secs(10);

/// `marker` has no `volume.json` and was last modified over
/// [`INCOMPLETE_AFTER`] ago.
fn is_incomplete(marker: &Path) -> bool {
    if marker.join("volume.json").exists() {
        return false;
    }
    std::fs::metadata(marker)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age > INCOMPLETE_AFTER)
}

fn validate_name(name: &str) -> Result<String, VolumeError> {
    if name.trim().is_empty() {
        return Err(VolumeError::Invalid("volume name is required".to_string()));
    }
    if !nanosb_protocol::is_plain_name(name) {
        return Err(VolumeError::Invalid(format!(
            "invalid volume name {name:?}"
        )));
    }
    Ok(name.to_string())
}

fn dir_size(path: &Path) -> u64 {
    let mut total = 0;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let p = entry.path();
            if let Ok(meta) = entry.metadata() {
                if meta.is_dir() {
                    total += dir_size(&p);
                } else {
                    total += meta.len();
                }
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Backdate `dir`'s mtime past [`INCOMPLETE_AFTER`].
    fn age(dir: &Path) {
        let old = std::time::SystemTime::now() - INCOMPLETE_AFTER * 2;
        // `filetime` opens a directory on Windows too (`File::open` cannot).
        filetime::set_file_mtime(dir, filetime::FileTime::from_system_time(old)).unwrap();
    }

    fn temp_registry() -> (tempfile::TempDir, VolumeRegistry) {
        let dir = tempfile::tempdir().unwrap();
        let reg = VolumeRegistry::with_root(dir.path().join("volumes"));
        (dir, reg)
    }

    fn spec(name: &str) -> VolumeSpec {
        VolumeSpec {
            name: name.to_string(),
            dir: None,
            disk_image: None,
            fstype: None,
            quota_bytes: None,
            managed: false,
        }
    }

    #[test]
    fn create_dir_backed_volume_materializes_data_dir() {
        let (_tmp, reg) = temp_registry();
        let info = reg.create(&spec("data")).unwrap();
        assert_eq!(info.name, "data");
        assert_eq!(info.disk_image, None);
        let dir = PathBuf::from(info.dir.unwrap());
        assert!(dir.is_dir());
        assert!(reg.root().join("data").join("volume.json").is_file());
    }

    #[test]
    fn create_with_external_dir_records_backing() {
        let (_tmp, reg) = temp_registry();
        let external = std::env::temp_dir().join(format!("nsb-vol-ext-{}", std::process::id()));
        let mut s = spec("ext");
        s.dir = Some(external.to_string_lossy().to_string());
        let info = reg.create(&s).unwrap();
        assert_eq!(
            info.dir.as_deref(),
            Some(external.to_string_lossy().as_ref())
        );
        assert!(external.is_dir());
        // get() resolves the same backing
        assert_eq!(
            reg.get("ext").unwrap().dir.as_deref(),
            Some(external.to_string_lossy().as_ref())
        );
        let _ = std::fs::remove_dir_all(&external);
    }

    #[test]
    fn create_disk_image_is_unsupported() {
        let (_tmp, reg) = temp_registry();
        let mut s = spec("img");
        s.disk_image = Some("qcow2".to_string());
        let err = reg.create(&s).unwrap_err();
        assert!(matches!(err, VolumeError::Unsupported(_)), "{err}");
        assert_eq!(
            err.to_protocol().code,
            nanosb_protocol::ErrorCode::Unsupported
        );
    }

    #[test]
    fn create_with_quota_is_recorded() {
        let (_tmp, reg) = temp_registry();
        let mut s = spec("quota");
        s.quota_bytes = Some(1024 * 1024);
        let info = reg.create(&s).unwrap();
        assert_eq!(info.quota_bytes, Some(1024 * 1024));
        assert_eq!(reg.get("quota").unwrap().quota_bytes, Some(1024 * 1024));
    }

    #[test]
    fn create_raw_disk_image_volume_allocates_quota_sized_file() {
        let (_tmp, reg) = temp_registry();
        let mut s = spec("img");
        s.disk_image = Some("raw".to_string());
        s.fstype = Some("ext4".to_string());
        s.quota_bytes = Some(4 * 1024 * 1024);
        let info = reg.create(&s).unwrap();
        assert_eq!(reg.image_format("img").unwrap(), "raw");
        assert!(reg.image_format("none").is_err());
        assert_eq!(info.fstype.as_deref(), Some("ext4"));
        assert_eq!(info.quota_bytes, Some(4 * 1024 * 1024));
        let path = PathBuf::from(info.disk_image.unwrap());
        assert!(path.is_file());
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 4 * 1024 * 1024);
        reg.remove("img").unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn create_qcow2_without_prebuilt_image_is_unsupported() {
        let (_tmp, reg) = temp_registry();
        let mut s = spec("qcow");
        s.disk_image = Some("qcow2".to_string());
        assert!(matches!(reg.create(&s), Err(VolumeError::Unsupported(_))));
    }

    #[test]
    fn duplicate_create_is_already_exists() {
        let (_tmp, reg) = temp_registry();
        reg.create(&spec("dup")).unwrap();
        let err = reg.create(&spec("dup")).unwrap_err();
        assert!(matches!(err, VolumeError::AlreadyExists(_)), "{err}");
    }

    /// Two creates of one name racing (helper + supervisor share the root):
    /// exactly one wins, the other is `AlreadyExists`.
    #[test]
    fn concurrent_creates_of_one_name_have_one_winner() {
        for round in 0..20 {
            let (_tmp, reg) = temp_registry();
            let reg = std::sync::Arc::new(reg);
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
            let handles: Vec<_> = (0..2)
                .map(|_| {
                    let reg = std::sync::Arc::clone(&reg);
                    let barrier = std::sync::Arc::clone(&barrier);
                    std::thread::spawn(move || {
                        barrier.wait();
                        reg.create(&spec("race"))
                    })
                })
                .collect();
            let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
            let ok = results.iter().filter(|r| r.is_ok()).count();
            assert_eq!(ok, 1, "round {round}: {results:?}");
            assert!(results
                .iter()
                .any(|r| matches!(r, Err(VolumeError::AlreadyExists(_)))));
        }
    }

    /// A create refused after the marker was claimed leaves nothing behind,
    /// so the name stays free.
    #[test]
    fn failed_create_leaves_no_marker() {
        let (_tmp, reg) = temp_registry();
        let mut s = spec("img");
        s.disk_image = Some("qcow2".to_string());
        assert!(matches!(reg.create(&s), Err(VolumeError::Unsupported(_))));
        assert!(!reg.root().join("img").exists(), "orphan marker left");

        let mut s = spec("img");
        s.disk_image = Some("raw".to_string());
        s.dir = Some(reg.root().join("missing.raw").to_string_lossy().to_string());
        assert!(matches!(reg.create(&s), Err(VolumeError::Invalid(_))));
        assert!(!reg.root().join("img").exists(), "orphan marker left");

        let file = reg.root().join("not-a-dir");
        std::fs::write(&file, b"x").unwrap();
        let mut s = spec("ext");
        s.dir = Some(file.to_string_lossy().to_string());
        assert!(matches!(reg.create(&s), Err(VolumeError::Invalid(_))));
        assert!(!reg.root().join("ext").exists(), "orphan marker left");

        reg.create(&spec("img")).unwrap();
    }

    /// A marker without `volume.json` (cut-short create): create says it is
    /// incomplete, the list hides it, and remove frees the name.
    #[test]
    fn incomplete_volume_is_reported_and_removable() {
        let (_tmp, reg) = temp_registry();
        let marker = reg.root().join("half");
        std::fs::create_dir_all(&marker).unwrap();
        // Fresh: a create still in progress, so another create sees "exists".
        assert!(matches!(
            reg.create(&spec("half")),
            Err(VolumeError::AlreadyExists(_))
        ));
        age(&marker);
        let err = reg.create(&spec("half")).unwrap_err();
        assert!(matches!(err, VolumeError::Incomplete(_)), "{err}");
        let p = err.to_protocol();
        assert_eq!(p.code, nanosb_protocol::ErrorCode::InvalidState);
        assert_eq!(p.message, "an incomplete volume 'half' exists; remove it");
        assert!(reg.list().is_empty());
        reg.remove("half").unwrap();
        reg.create(&spec("half")).unwrap();
    }

    #[test]
    fn get_missing_is_not_found() {
        let (_tmp, reg) = temp_registry();
        let err = reg.get("nope").unwrap_err();
        assert!(matches!(err, VolumeError::NotFound(_)), "{err}");
        assert_eq!(err.to_protocol().code, nanosb_protocol::ErrorCode::NotFound);
    }

    #[test]
    fn list_sorts_and_remove_roundtrip() {
        let (_tmp, reg) = temp_registry();
        reg.create(&spec("b")).unwrap();
        reg.create(&spec("a")).unwrap();
        let names: Vec<String> = reg.list().iter().map(|v| v.name.clone()).collect();
        assert_eq!(names, vec!["a".to_string(), "b".to_string()]);
        reg.remove("a").unwrap();
        assert!(matches!(reg.get("a"), Err(VolumeError::NotFound(_))));
        assert_eq!(reg.list().len(), 1);
        assert!(matches!(reg.remove("a"), Err(VolumeError::NotFound(_))));
    }

    #[test]
    fn remove_external_backing_keeps_external_dir() {
        let (_tmp, reg) = temp_registry();
        let external = std::env::temp_dir().join(format!("nsb-vol-ext2-{}", std::process::id()));
        let mut s = spec("ext");
        s.dir = Some(external.to_string_lossy().to_string());
        reg.create(&s).unwrap();
        reg.remove("ext").unwrap();
        assert!(external.is_dir(), "external backing must not be deleted");
        let _ = std::fs::remove_dir_all(&external);
    }

    #[test]
    fn invalid_names_rejected() {
        let (_tmp, reg) = temp_registry();
        for bad in ["", "..", ".", "a/b", "a\\b", "a\0b"] {
            let err = reg.create(&spec(bad)).unwrap_err();
            assert!(
                matches!(err, VolumeError::Invalid(_)),
                "name '{bad}': {err}"
            );
        }
    }

    #[test]
    fn used_bytes_counts_backing_contents() {
        let (_tmp, reg) = temp_registry();
        let info = reg.create(&spec("data")).unwrap();
        let dir = PathBuf::from(info.dir.unwrap());
        std::fs::write(dir.join("f.bin"), vec![0u8; 4096]).unwrap();
        assert_eq!(reg.get("data").unwrap().used_bytes, 4096);
    }

    fn shared_spec(name: &str, bytes: Option<u64>) -> VolumeSpec {
        VolumeSpec {
            quota_bytes: bytes,
            managed: true,
            ..spec(name)
        }
    }

    #[test]
    fn a_shared_volume_is_a_formatted_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let reg = VolumeRegistry::with_root(tmp.path().join("volumes"));
        let made = reg.create(&shared_spec("home", Some(64 << 20))).unwrap();
        assert!(made.managed);
        assert_eq!(made.fstype.as_deref(), Some("ext4"));
        assert_eq!(made.quota_bytes, Some(64 << 20));
        let disk = PathBuf::from(made.disk_image.as_deref().unwrap());
        assert_eq!(std::fs::metadata(&disk).unwrap().len(), 64 << 20);
        // The mark of ext4, in its superblock.
        let head = std::fs::read(&disk).unwrap();
        assert_eq!(head[1024 + 0x38..1024 + 0x3a], [0x53, 0xef]);
        assert_eq!(reg.list(), vec![reg.get("home").unwrap()]);

        for bad in [None, Some(1 << 20), Some((64 << 20) + 1)] {
            assert!(reg.create(&shared_spec("bad", bad)).is_err(), "{bad:?}");
        }
        let mut both = shared_spec("bad", Some(64 << 20));
        both.dir = Some("/tmp".into());
        assert!(matches!(reg.create(&both), Err(VolumeError::Invalid(_))));
        assert!(!tmp.path().join("volumes/bad").exists());
    }

    #[test]
    fn an_old_volume_is_copied_into_a_shared_one() {
        let (_tmp, reg) = temp_registry();
        let from = reg.create(&spec("old")).unwrap();
        let copy = |to: &str, bytes, fill: &dyn Fn(&VolumeInfo, &Path) -> Result<(), String>| {
            reg.copy_into_shared("old", to, bytes, fill)
        };
        let never = |_: &VolumeInfo, _: &Path| -> Result<(), String> { panic!("copied") };
        assert!(copy("new", 1 << 20, &never).is_err());
        assert!(copy("old", 64 << 20, &never).is_err());
        assert!(copy("../new", 64 << 20, &never).is_err());
        let e = copy("new", 64 << 20, &|_, disk| {
            std::fs::write(disk, "half").unwrap();
            Err("no".into())
        });
        assert_eq!(e.unwrap_err().to_string(), "volume 'old' is not copied: no");
        assert!(!reg.root().join("new").exists());
        let made = copy("new", 64 << 20, &|source, disk| {
            assert_eq!(source, &from);
            nanosb_ext4::create_writable_disk(disk, 64 << 20).map_err(|e| e.to_string())
        })
        .unwrap();
        assert!(made.managed);
        assert_eq!(made.quota_bytes, Some(64 << 20));
        reg.get("old").unwrap();
    }

    #[test]
    fn a_shared_volume_is_copied_and_only_removed_when_free() {
        let tmp = tempfile::tempdir().unwrap();
        let reg = VolumeRegistry::with_root(tmp.path().join("volumes"));
        reg.create(&shared_spec("a", Some(64 << 20))).unwrap();
        reg.create(&spec("old")).unwrap();
        let copy = reg.copy("a", "b", &|| None).unwrap();
        assert!(copy.managed);
        let disk = tmp.path().join("volumes").join("b").join("disk.raw");
        assert_eq!(PathBuf::from(copy.disk_image.unwrap()), disk);
        for (from, to) in [("a", "b"), ("old", "c"), ("none", "c"), ("a", "../c")] {
            assert!(reg.copy(from, to, &|| None).is_err(), "{from} {to}");
        }
        assert!(!tmp.path().join("volumes/c").exists());

        let lock = tmp.path().join("volumes/a").join(shared_volumes::LOCK_FILE);
        let vm = nanosb_platform::sys::try_lock_exclusive(&lock).unwrap();
        let refused = reg.remove("a").unwrap_err().to_protocol();
        assert_eq!(refused.code, nanosb_protocol::ErrorCode::InvalidState);
        drop(vm);
        reg.remove("a").unwrap();
        reg.get("b").unwrap();
    }
}
