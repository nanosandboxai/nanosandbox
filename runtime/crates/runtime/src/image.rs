//! OCI image management
//!
//! Handles pulling images from OCI registries, caching layers,
//! and extracting them to create container rootfs.

use crate::auth::CredentialStore;
use crate::blob_download::{self, NoManifest};
use crate::config::{PullPolicy, RegistryConfig};
use crate::error::{Error, Result};
use flate2::read::GzDecoder;
use oci_client::client::{ClientConfig, ClientProtocol};
use oci_client::manifest::{ImageIndexEntry, OciDescriptor, OciImageManifest};
use oci_client::secrets::RegistryAuth;
use oci_client::{Client, Reference};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use tar::Archive;
use tracing::{debug, error, info, warn};

/// OCI opaque-directory whiteout: hides everything lower layers put in the
/// directory that holds it.
const WHITEOUT_OPAQUE: &str = ".wh..wh..opq";
/// OCI file whiteout prefix: `.wh.<name>` deletes `<name>` from lower layers.
const WHITEOUT_PREFIX: &str = ".wh.";

/// Format stamp of a rootfs cache entry (`extracted/<digest>/format`). An
/// entry without this exact stamp (older layouts, which kept whiteout files
/// in the tree, or a half-written entry) is rebuilt, never cloned.
/// A Linux entry also names where its owners are: in xattrs, with host modes
/// only the server can use, or on the files themselves. A host user of one
/// kind cannot use the other's entry, nor an unprivileged one that of format 2.
fn rootfs_cache_format() -> &'static str {
    #[cfg(target_os = "linux")]
    return if ownership_in_xattrs() {
        "nanosb-rootfs-cache 3 xattr-owners\n"
    } else {
        "nanosb-rootfs-cache 3 host-owners\n"
    };
    #[cfg(not(target_os = "linux"))]
    "nanosb-rootfs-cache 2\n"
}
/// Held (flock) by every publisher of a rootfs cache entry, so a valid entry
/// is never moved aside as stale by a racing create.
const ROOTFS_PUBLISH_LOCK: &str = ".publish.lock";
/// Held (flock) inside a `<digest>.tmp.<uuid>` dir while its build runs, so
/// `prune` never deletes a build in progress.
const ROOTFS_BUILD_LOCK: &str = ".building";

/// Read-ahead of one layer's decompressed stream: chunks of this size, at
/// most `LAYER_READ_AHEAD` of them buffered per layer.
const LAYER_CHUNK: usize = 1 << 20;
const LAYER_READ_AHEAD: usize = 4;

/// A layer path as plain relative components: `./usr/bin` -> `usr/bin`.
/// `None` for paths that leave the root (`..`) or carry a prefix; those
/// entries are skipped, as `tar` itself skips them.
fn layer_rel_path(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let mut rel = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(part) => rel.push(part),
            Component::CurDir | Component::RootDir => {}
            Component::ParentDir | Component::Prefix(_) => return None,
        }
    }
    Some(rel)
}

/// The name a `.wh.<name>` whiteout deletes: exactly one plain path
/// component. Empty, `.`, `..` or anything with a separator is malformed
/// (it would act on the wrong directory, or outside the rootfs) -> `None`.
fn whiteout_name(suffix: &str) -> Option<&str> {
    use std::path::Component;
    let mut comps = Path::new(suffix).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(n)), None) if n == suffix => Some(suffix),
        _ => None,
    }
}

/// True when `rel` (relative, normalized) names a path under `root` that is
/// reached without going through a symlink, so deleting it can never touch
/// anything outside the rootfs.
fn reachable_without_symlinks(root: &Path, rel: &Path) -> bool {
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        cur.push(comp);
        match fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_symlink() => return false,
            Ok(_) => {}
            // Missing: nothing below it to delete, nothing to escape through.
            Err(_) => return true,
        }
    }
    true
}

/// Delete `root/rel` as a lower-layer path, keeping whatever the current
/// layer already put there (`touched`: every path the layer extracted so far,
/// plus all their ancestors). An untouched path is removed whole; a touched
/// directory keeps its touched children and loses the rest.
fn remove_lower(root: &Path, rel: &Path, touched: &HashSet<PathBuf>) -> std::io::Result<()> {
    let path = root.join(rel);
    let meta = match fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if !touched.contains(rel) {
        return if meta.is_dir() {
            remove_tree(&path)
        } else {
            fs::remove_file(&path)
        };
    }
    if meta.is_dir() {
        clear_lower_children(root, rel, touched)?;
    }
    Ok(())
}

/// Opaque whiteout: drop every child of `root/rel` the current layer did not
/// put there (recursively through directories it did).
fn clear_lower_children(
    root: &Path,
    rel: &Path,
    touched: &HashSet<PathBuf>,
) -> std::io::Result<()> {
    let dir = root.join(rel);
    let entries = match fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        remove_lower(root, &rel.join(entry.file_name()), touched)?;
    }
    Ok(())
}

/// The guest's `uid:gid:mode` of an entry, read by libkrun's virtiofs servers.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) const OVERRIDE_STAT: &str = "user.containers.override_stat";

/// Whether image ownership goes into xattrs: on macOS always, on Linux when
/// the host user cannot chown. There the test is libkrun's own (its virtiofs
/// server's `virtual_owner`): no effective `CAP_SETUID`, whatever the uid.
#[cfg(target_os = "macos")]
pub(crate) fn ownership_in_xattrs() -> bool {
    true
}

#[cfg(target_os = "linux")]
pub(crate) fn ownership_in_xattrs() -> bool {
    static IN_XATTRS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *IN_XATTRS.get_or_init(|| {
        let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
        // SAFETY: geteuid has no preconditions and cannot fail.
        !has_cap_setuid(&status).unwrap_or_else(|| unsafe { libc::geteuid() } == 0)
    })
}

/// Whether `/proc/<pid>/status` shows an effective `CAP_SETUID` (bit 7).
#[cfg(any(target_os = "linux", test))]
fn has_cap_setuid(status: &str) -> Option<bool> {
    let caps = status.lines().find_map(|l| l.strip_prefix("CapEff:"))?;
    let caps = u64::from_str_radix(caps.trim(), 16).ok()?;
    Some(caps & (1 << 7) != 0)
}

/// After an entry is unpacked: keep the host owner able to read it (and to
/// enter and write a directory), so the tree can be cloned, copied and deleted
/// as the host user, and record its image ownership/mode for the guest
/// (macOS, and Linux as an unprivileged user).
///
/// There, libkrun's virtiofs passthrough reports the mode/uid/gid stored in
/// the [`OVERRIDE_STAT`] xattr, so the guest still sees the image's exact
/// mode; files also get owner write, which setting the xattr needs. On Linux
/// a file or folder with the xattr then has exactly the server's own access
/// on the host (0600 / 0700, no setuid, group or other bits), as the server
/// keeps what it makes on the root share. One the xattr could not be set on
/// keeps its mode. Extracted as root on Linux, a `0000` file becomes `0400`
/// and a `0555` directory `0755`, and nothing is recorded.
fn finish_entry(path: &Path, header: &tar::Header) {
    let kind = header.entry_type();
    let mode = header.mode().unwrap_or(0o644);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let xattrs = ownership_in_xattrs();
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let xattrs = false;
        let need = if kind.is_dir() {
            0o700
        } else if kind.is_file() || kind == tar::EntryType::Continuous {
            if xattrs {
                0o600
            } else {
                0o400
            }
        } else {
            0
        };
        if mode & need != need {
            let perms = fs::Permissions::from_mode((mode & 0o7777) | need);
            if let Err(e) = fs::set_permissions(path, perms) {
                warn!("Failed to make {} owner-accessible: {}", path.display(), e);
            }
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if ownership_in_xattrs() {
        let uid = header.uid().unwrap_or(0);
        let gid = header.gid().unwrap_or(0);
        let value = format!("{}:{}:{:o}", uid, gid, mode);
        // `xattr::set` does not follow symlinks (which take no `user.*`
        // xattr on Linux).
        match xattr::set(path, OVERRIDE_STAT, value.as_bytes()) {
            #[cfg(target_os = "linux")]
            Ok(()) => strict_host_mode(path),
            #[cfg(not(target_os = "linux"))]
            Ok(()) => {}
            // Without it a file or folder is root's in a Linux guest.
            Err(e) if kind.is_file() || kind.is_dir() => {
                warn!("Failed to record the owner of {}: {}", path.display(), e)
            }
            Err(e) => tracing::trace!("Failed to set xattr on {}: {}", path.display(), e),
        }
    }

    // Windows keeps the rootfs in an ext4 image, never as host files with
    // Unix modes, so there is nothing to adjust here.
    #[cfg(not(unix))]
    let _ = (path, kind, mode);
}

/// Leave a file or folder whose guest mode is in the xattr only the server's
/// own access on the host (see [`finish_entry`]).
#[cfg(target_os = "linux")]
fn strict_host_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    let host = if meta.is_dir() {
        0o700
    } else if meta.is_file() {
        0o600
    } else {
        return;
    };
    if meta.permissions().mode() & 0o7777 != host {
        if let Err(e) = fs::set_permissions(path, fs::Permissions::from_mode(host)) {
            warn!("Failed to restrict {}: {}", path.display(), e);
        }
    }
}

/// Upper bound on symlinks followed while resolving one entry's parents, as
/// Linux's `MAXSYMLINKS`; a cycle is refused once it is exceeded.
const MAX_SYMLINK_HOPS: usize = 40;

/// Resolve the existing file a hard-link entry at `rel` (from
/// [`layer_rel_path`]) would replace, or `None` when it must not be touched.
///
/// The `tar` crate does not unlink an existing destination before creating a
/// hard link, so OCI layers that replace a file with a hard link fail with
/// `EEXIST` (seen with Debian's `perl5.36.0`). The entry path
/// comes from the image and the unlink runs before `unpack_in`'s own path
/// checks, so it is confined by [`confined_entry_target`]; only a regular
/// file or a symlink (never a directory) is returned.
fn hardlink_unlink_target(dest: &Path, rel: &Path) -> Option<PathBuf> {
    let target = confined_entry_target(dest, rel)?;
    let meta = fs::symlink_metadata(&target).ok()?;
    if meta.is_dir() {
        return None;
    }
    Some(target)
}

/// Resolve the existing path under `dest` that a layer entry at `entry_path`
/// maps to, or `None` when it lies outside `dest`, does not exist, or is
/// `dest` itself (a root entry such as `./`).
///
/// The entry path is mapped by [`layer_rel_path`]. Its parents are then
/// resolved inside the image, so an entry written through an in-image
/// symlinked directory (merged-usr `bin -> usr/bin`) maps to the real file,
/// as `tar` wrote it. Each component is checked with `symlink_metadata`: a
/// directory is entered; a symlink is read with `read_link` and its target
/// resolved in its own directory, an absolute target rooted at `dest` (chroot
/// semantics, as the guest sees it). A `..` that would climb above `dest`, a
/// missing or non-directory parent, or more than [`MAX_SYMLINK_HOPS`] links
/// refuses the path. The leaf itself is not followed: it is returned as is
/// (it may be a symlink), and callers that act on it must not dereference it.
fn confined_entry_target(dest: &Path, entry_path: &Path) -> Option<PathBuf> {
    let rel = layer_rel_path(entry_path)?;
    let file_name = rel.file_name()?.to_os_string();
    let mut target = resolve_confined_dir(dest, rel.parent().unwrap_or(Path::new("")))?;
    target.push(file_name);

    fs::symlink_metadata(&target).ok()?;
    if target == dest || !target.starts_with(dest) {
        return None;
    }
    Some(target)
}

/// Resolve the directory `rel_dir` (relative to `dest`) inside the image,
/// following in-image symlinks while staying confined to `dest`. See
/// [`confined_entry_target`] for the rules.
pub(crate) fn resolve_confined_dir(dest: &Path, rel_dir: &Path) -> Option<PathBuf> {
    use std::collections::VecDeque;
    use std::ffi::OsString;
    use std::path::Component;

    enum Step {
        Down(OsString),
        Up,
    }

    let mut pending: VecDeque<Step> = rel_dir
        .components()
        .filter_map(|c| match c {
            Component::Normal(part) => Some(Step::Down(part.to_os_string())),
            _ => None,
        })
        .collect();
    let mut resolved = dest.to_path_buf();
    let mut depth = 0usize;
    let mut hops = 0usize;

    while let Some(step) = pending.pop_front() {
        let part = match step {
            Step::Up => {
                // Every resolved component is a real directory, so a lexical
                // pop is the physical parent. Refuse climbing above `dest`.
                depth = depth.checked_sub(1)?;
                resolved.pop();
                continue;
            }
            Step::Down(part) => part,
        };
        let candidate = resolved.join(&part);
        let meta = fs::symlink_metadata(&candidate).ok()?;
        if meta.is_dir() {
            resolved = candidate;
            depth += 1;
        } else if meta.file_type().is_symlink() {
            hops += 1;
            if hops > MAX_SYMLINK_HOPS {
                return None;
            }
            let link = fs::read_link(&candidate).ok()?;
            if link.has_root() {
                resolved = dest.to_path_buf();
                depth = 0;
            }
            for component in link.components().rev() {
                match component {
                    Component::Normal(p) => pending.push_front(Step::Down(p.to_os_string())),
                    Component::ParentDir => pending.push_front(Step::Up),
                    Component::RootDir | Component::Prefix(_) | Component::CurDir => {}
                }
            }
        } else {
            // A missing or non-directory parent: nothing in `dest` to act on.
            return None;
        }
    }
    Some(resolved)
}

/// Apply one image layer (an uncompressed tar stream) onto `dest`, which must
/// be canonical. One pass over the stream: entries are unpacked (directories
/// last, so a read-only directory never blocks its children), OCI whiteouts
/// are applied and never written, and per-entry ownership is recorded.
fn apply_layer<R: Read>(reader: R, dest: &Path) -> std::io::Result<()> {
    let mut archive = Archive::new(reader);
    archive.set_preserve_permissions(cfg!(unix));
    archive.set_preserve_ownerships(false);
    archive.set_overwrite(true);

    let mut touched: HashSet<PathBuf> = HashSet::new();
    let mut directories = Vec::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let Some(rel) = layer_rel_path(&entry.path()?) else {
            continue;
        };
        let name = rel.file_name().map(|n| n.to_string_lossy().into_owned());
        if let Some(name) = name.as_deref().filter(|n| n.starts_with(WHITEOUT_PREFIX)) {
            let parent = rel.parent().unwrap_or(Path::new(""));
            let target = if name == WHITEOUT_OPAQUE {
                parent.to_path_buf()
            } else {
                match whiteout_name(&name[WHITEOUT_PREFIX.len()..]) {
                    Some(target) => parent.join(target),
                    None => {
                        warn!("Ignoring malformed whiteout: {}", rel.display());
                        continue;
                    }
                }
            };
            if !reachable_without_symlinks(dest, &target) {
                warn!("Skipping whiteout through a symlink: {}", rel.display());
                continue;
            }
            if name == WHITEOUT_OPAQUE {
                clear_lower_children(dest, &target, &touched)?;
            } else {
                remove_lower(dest, &target, &touched)?;
            }
            continue;
        }

        for ancestor in rel.ancestors() {
            if ancestor.as_os_str().is_empty() || !touched.insert(ancestor.to_path_buf()) {
                break;
            }
        }
        if entry.header().entry_type().is_hard_link() {
            if let Some(existing) = hardlink_unlink_target(dest, &rel) {
                if let Err(e) = fs::remove_file(&existing) {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        return Err(e);
                    }
                }
            }
        }
        if entry.header().entry_type().is_dir() {
            // Create it now (its mode comes with the deferred unpack below),
            // so a later entry of this layer written through an in-image
            // symlink to it (merged-usr `bin -> usr/bin`) finds it. Only a
            // plain directory under a confined parent ([`resolve_confined_dir`]).
            if let (Some(parent), Some(name)) = (
                resolve_confined_dir(dest, rel.parent().unwrap_or(Path::new(""))),
                rel.file_name(),
            ) {
                let dir = parent.join(name);
                if fs::symlink_metadata(&dir).is_err() {
                    let _ = fs::create_dir(&dir);
                }
            }
            directories.push((rel, entry));
        } else if entry.unpack_in(dest)? {
            finish_entry(&dest.join(&rel), entry.header());
        }
    }

    // Deepest first, as `tar::Archive::unpack` does: a parent's restrictive
    // mode is applied only after its children exist.
    directories.sort_by(|a, b| b.0.cmp(&a.0));
    for (rel, mut dir) in directories {
        if rel.as_os_str().is_empty() {
            // A root entry (`./`) carries the image root's ownership: record
            // it only on a real directory, never through a symlink standing
            // in for `dest`.
            if fs::symlink_metadata(dest).is_ok_and(|m| m.is_dir()) && dir.unpack_in(dest)? {
                finish_entry(dest, dir.header());
            }
            continue;
        }
        if dir.unpack_in(dest)? {
            finish_entry(&dest.join(&rel), dir.header());
        }
    }
    Ok(())
}

/// A reader over chunks produced by another thread (see [`spawn_layer_reader`]).
struct ChunkReader {
    rx: std::sync::mpsc::Receiver<std::io::Result<Vec<u8>>>,
    chunk: Vec<u8>,
    pos: usize,
}

impl Read for ChunkReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.pos == self.chunk.len() {
            match self.rx.recv() {
                Ok(Ok(chunk)) => {
                    self.chunk = chunk;
                    self.pos = 0;
                }
                Ok(Err(e)) => return Err(e),
                // Producer finished: end of stream.
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.chunk.len() - self.pos);
        buf[..n].copy_from_slice(&self.chunk[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// Open a layer's uncompressed tar stream: a decompressed `<digest>.tar` left
/// by older versions, else the blob itself (gzip-decoded when gzipped).
fn open_layer(blobs_dir: &Path, digest: &str) -> Result<Box<dyn Read + Send>> {
    let digest_short = digest.strip_prefix("sha256:").unwrap_or(digest);
    let tar_path = blobs_dir.join(format!("{}.tar", digest_short));
    if let Ok(file) = File::open(&tar_path) {
        return Ok(Box::new(file));
    }
    let blob_path = blobs_dir.join(digest_short);
    let mut file = File::open(&blob_path).map_err(|e| {
        error!("Layer blob not found during rootfs creation: {}", digest);
        Error::LayerExtractionFailed(format!("Open layer blob {}: {}", blob_path.display(), e))
    })?;
    let mut magic = [0u8; 2];
    let gzipped = file.read_exact(&mut magic).is_ok() && magic == [0x1f, 0x8b];
    drop(file);
    let file = File::open(&blob_path).map_err(|e| {
        Error::LayerExtractionFailed(format!("Open layer blob {}: {}", blob_path.display(), e))
    })?;
    let file = std::io::BufReader::with_capacity(LAYER_CHUNK, file);
    Ok(if gzipped {
        Box::new(GzDecoder::new(file))
    } else {
        Box::new(file)
    })
}

/// Read (and decompress) a layer on its own thread, `LAYER_READ_AHEAD`
/// chunks ahead of the extractor, so decompression overlaps file creation.
/// The thread stops when the returned reader is dropped.
fn spawn_layer_reader<'scope>(
    scope: &'scope std::thread::Scope<'scope, '_>,
    mut source: Box<dyn Read + Send>,
) -> ChunkReader {
    let (tx, rx) = std::sync::mpsc::sync_channel(LAYER_READ_AHEAD);
    scope.spawn(move || loop {
        let mut chunk = vec![0u8; LAYER_CHUNK];
        let mut filled = 0;
        while filled < chunk.len() {
            match source.read(&mut chunk[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => {
                    let _ = tx.send(Err(e));
                    return;
                }
            }
        }
        if filled == 0 {
            return;
        }
        chunk.truncate(filled);
        let last = filled < LAYER_CHUNK;
        if tx.send(Ok(chunk)).is_err() || last {
            return;
        }
    });
    ChunkReader {
        rx,
        chunk: Vec::new(),
        pos: 0,
    }
}

/// Extract `layers` (in order) into the empty directory `dest`, creating it.
fn extract_layers(blobs_dir: &Path, layers: &[String], dest: &Path) -> Result<()> {
    fs::create_dir_all(dest).map_err(|e| {
        error!("Failed to create rootfs dir {}: {}", dest.display(), e);
        Error::LayerExtractionFailed(format!("Create rootfs dir {}: {}", dest.display(), e))
    })?;
    let dest = dest.canonicalize().map_err(|e| {
        Error::LayerExtractionFailed(format!("Resolve rootfs dir {}: {}", dest.display(), e))
    })?;
    let sources = layers
        .iter()
        .map(|digest| open_layer(blobs_dir, digest))
        .collect::<Result<Vec<_>>>()?;
    let num_layers = layers.len();
    std::thread::scope(|scope| {
        let readers: Vec<ChunkReader> = sources
            .into_iter()
            .map(|source| spawn_layer_reader(scope, source))
            .collect();
        for (i, (reader, digest)) in readers.into_iter().zip(layers).enumerate() {
            let layer_start = Instant::now();
            apply_layer(reader, &dest).map_err(|e| {
                error!(
                    "Failed to unpack layer {}/{} {}: {}",
                    i + 1,
                    num_layers,
                    digest,
                    e
                );
                Error::LayerExtractionFailed(format!("Failed to unpack layer {}: {}", digest, e))
            })?;
            debug!(
                "Extracted layer {}/{} in {:?}",
                i + 1,
                num_layers,
                layer_start.elapsed()
            );
        }
        Ok(())
    })
}

/// Remove a directory tree, first giving the owner access to any directory
/// that blocks the removal (images ship `0555` directories).
fn remove_tree(path: &Path) -> std::io::Result<()> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(first) => {
            #[cfg(not(unix))]
            return Err(first);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                debug!("Retrying removal of {} ({})", path.display(), first);
                let mut stack = vec![path.to_path_buf()];
                while let Some(dir) = stack.pop() {
                    let Ok(meta) = fs::symlink_metadata(&dir) else {
                        continue;
                    };
                    if !meta.is_dir() {
                        continue;
                    }
                    let mode = meta.permissions().mode();
                    if mode & 0o700 != 0o700 {
                        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(mode | 0o700));
                    }
                    if let Ok(entries) = fs::read_dir(&dir) {
                        stack.extend(entries.flatten().map(|e| e.path()));
                    }
                }
                fs::remove_dir_all(path)
            }
        }
    }
}

/// Get the current platform (os/arch)
fn current_platform() -> (&'static str, &'static str) {
    // All platforms run Linux containers via libkrun
    let os = "linux";

    let arch = if cfg!(target_arch = "x86_64") {
        "amd64"
    } else if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "amd64"
    };

    (os, arch)
}

/// Type alias for platform resolver function
type PlatformResolver = Box<dyn Fn(&[ImageIndexEntry]) -> Option<String> + Send + Sync>;

/// Create a platform resolver function for OCI client
fn create_platform_resolver() -> PlatformResolver {
    Box::new(|entries: &[ImageIndexEntry]| {
        let (target_os, target_arch) = current_platform();
        debug!("Looking for platform: {}/{}", target_os, target_arch);

        // Find exact match only - no fallbacks
        for entry in entries {
            if let Some(ref platform) = entry.platform {
                if platform.os == target_os.into() && platform.architecture == target_arch.into() {
                    debug!("Found matching platform: {:?}", entry.digest);
                    return Some(entry.digest.clone());
                }
            }
        }

        None
    })
}

/// Progress of one blob (layer or config) during [`ImageManager::pull_with_progress`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerProgress {
    /// Blob digest (`sha256:…`).
    pub digest: String,
    /// Bytes received so far.
    pub current: u64,
    /// Expected size in bytes (0 when unknown).
    pub total: u64,
    /// The blob is complete (downloaded and verified, or already cached).
    pub done: bool,
}

/// Callback receiving [`LayerProgress`] events. Called from download tasks.
pub type PullProgressFn = Arc<dyn Fn(LayerProgress) + Send + Sync>;

/// Removes a temp download file when dropped unless disarmed — so a pull that
/// is cancelled (its future dropped) leaves no `.dl.` file behind.
struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// How long [`ImageManager::prune`] waits for its turn.
const PRUNE_WAIT: std::time::Duration =
    std::time::Duration::from_millis(if cfg!(test) { 200 } else { 10_000 });

/// Advisory-lock `path` (created if missing): exclusive or shared, optionally
/// non-blocking (`WouldBlock` when held). Released when the `File` drops.
///
/// Uses std's cross-platform file locks (`flock` on Unix, `LockFileEx` on
/// Windows), so the image cache is locked the same way on every host.
fn lock_cache(path: &Path, exclusive: bool, nonblocking: bool) -> std::io::Result<File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    match (exclusive, nonblocking) {
        (true, false) => f.lock()?,
        (false, false) => f.lock_shared()?,
        (true, true) => f.try_lock().map_err(try_lock_err)?,
        (false, true) => f.try_lock_shared().map_err(try_lock_err)?,
    }
    Ok(f)
}

/// Map a non-blocking lock failure to `io::Error`: a held lock is `WouldBlock`.
fn try_lock_err(e: fs::TryLockError) -> std::io::Error {
    match e {
        fs::TryLockError::WouldBlock => std::io::ErrorKind::WouldBlock.into(),
        fs::TryLockError::Error(e) => e,
    }
}

pub(crate) fn report(
    on_progress: &Option<PullProgressFn>,
    digest: &str,
    current: u64,
    total: u64,
    done: bool,
) {
    if let Some(cb) = on_progress {
        cb(LayerProgress {
            digest: digest.to_string(),
            current,
            total,
            done,
        });
    }
}

/// Image reference parsed from string
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageRef {
    /// Registry (e.g., "ghcr.io", "docker.io")
    pub registry: String,
    /// Repository (e.g., "nanosandboxai/dd-agents")
    pub repository: String,
    /// Tag (e.g., "latest")
    pub tag: String,
    /// Digest (optional, e.g., "sha256:abc123...")
    pub digest: Option<String>,
}

impl ImageRef {
    /// Parse an image reference string
    pub fn parse(image: &str) -> Result<Self> {
        // Handle library images (e.g., "alpine" -> "library/alpine")
        // Check if this is a simple image name without registry.
        // A simple name has no `/` or `.` in the part before the first `:`.
        // But we must not treat "localhost:5050/img" as simple - check if
        // the part before `:` looks like a hostname (contains `/` after the port).
        let image_name_part = image.split(':').next().unwrap_or(image);
        let has_registry = image_name_part.contains('/')
            || image_name_part.contains('.')
            || image.starts_with("localhost");
        let image = if !has_registry {
            format!("library/{}", image)
        } else {
            image.to_string()
        };

        // Parse registry and rest
        let (registry, rest) = if image.contains('/')
            && image
                .split('/')
                .next()
                .is_some_and(|s| s.contains('.') || s.contains(':') || s == "localhost")
        {
            let parts: Vec<&str> = image.splitn(2, '/').collect();
            (parts[0].to_string(), parts[1].to_string())
        } else {
            ("docker.io".to_string(), image)
        };

        // Parse digest
        let (repo_tag, digest) = if rest.contains('@') {
            let parts: Vec<&str> = rest.splitn(2, '@').collect();
            (parts[0].to_string(), Some(parts[1].to_string()))
        } else {
            (rest, None)
        };

        // Parse tag
        let (repository, tag) = if repo_tag.contains(':') {
            let parts: Vec<&str> = repo_tag.splitn(2, ':').collect();
            (parts[0].to_string(), parts[1].to_string())
        } else {
            (repo_tag, "latest".to_string())
        };

        Ok(Self {
            registry,
            repository,
            tag,
            digest,
        })
    }

    /// Get the full image reference string for OCI
    pub fn full_ref(&self) -> String {
        if let Some(ref digest) = self.digest {
            format!("{}/{}@{}", self.registry, self.repository, digest)
        } else {
            format!("{}/{}:{}", self.registry, self.repository, self.tag)
        }
    }

    /// Convert to oci_client Reference
    pub fn to_reference(&self) -> Result<Reference> {
        let ref_str = self.full_ref();
        Reference::try_from(ref_str.as_str()).map_err(|e| {
            error!("Invalid image reference {}: {}", self.full_ref(), e);
            Error::InvalidImageRef(format!("{}: {}", self.full_ref(), e))
        })
    }
}

/// Information about a cached image
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageInfo {
    /// Image reference
    pub reference: ImageRef,
    /// Size in bytes
    pub size: u64,
    /// When the image was pulled
    pub pulled_at: chrono::DateTime<chrono::Utc>,
    /// Layer digests
    pub layers: Vec<String>,
    /// Config digest
    pub config_digest: String,
    /// Digest of the OCI image config blob (its `Env`, ...). Lets a cached
    /// image start without the registry. Absent in records from older pulls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_config_digest: Option<String>,
}

/// Message for a pull task that did not finish. This is the one place the
/// failure is logged (callers do not log it again); a panic is reported in
/// plain words, never as the raw panic string.
pub fn pull_task_error(e: &tokio::task::JoinError) -> String {
    if e.is_panic() {
        error!("Image pull task crashed: {e}");
        "the download stopped on an internal error in the runtime (details in the runtime log)"
            .to_string()
    } else {
        warn!("Image pull task was cancelled: {e}");
        "the download was cancelled".to_string()
    }
}

/// Download the blob `what` of `reference` into `blobs_dir`, whole and checked
/// or not at all ([`blob_download`]).
async fn fetch_blob(
    client: &Client,
    reference: &Reference,
    what: &OciDescriptor,
    blobs_dir: &Path,
    on_progress: &Option<PullProgressFn>,
) -> Result<()> {
    let digest = &what.digest;
    let short = digest.strip_prefix("sha256:").unwrap_or(digest);
    let failed = |why: String| {
        error!("Failed to download {short} of {reference}: {why}");
        Error::ImagePullFailed(format!("{reference}: {why}"))
    };
    debug!("Downloading {} ({} bytes)...", short, what.size);
    // It may have been cleaned since the manager was made.
    tokio::fs::create_dir_all(blobs_dir)
        .await
        .map_err(|e| failed(format!("Create blobs dir: {e}")))?;
    let blob_path = blobs_dir.join(short);
    let temp_path = blobs_dir.join(format!("{}.dl.{}", short, uuid::Uuid::new_v4()));
    let mut guard = TempFileGuard::new(temp_path.clone());
    let received = blob_download::download(client, reference, what, &temp_path, on_progress)
        .await
        .map_err(failed)?;
    // Another pull may have brought it meanwhile.
    if !blob_path.exists() {
        tokio::fs::rename(&temp_path, &blob_path)
            .await
            .map_err(|e| failed(format!("Rename blob {short}: {e}")))?;
        guard.disarm();
    }
    let total = what.size.max(0) as u64;
    report(on_progress, digest, received.max(total), total, true);
    Ok(())
}

/// Starts loading the registry TLS roots in the background (see
/// `tls_roots`), so the first pull does not wait on the OS trust store.
pub fn warm_registry_roots() {
    crate::tls_roots::warm_registry_roots();
}

/// The root certificates (DER) that connections of this program trust (see `tls_roots`).
pub fn trusted_roots() -> Vec<Vec<u8>> {
    let roots = crate::tls_roots::registry_roots().into_iter();
    roots.map(|root| root.data).collect()
}

/// Builds an OCI client that verifies registries against the explicit trust
/// store of [`crate::tls_roots`] (`tls_certs_only`) and that gives up on a
/// silent connection ([`blob_download::with_timeouts`]), so `reqwest` never builds
/// its platform verifier. A config that cannot be built is an error, never
/// `oci-client`'s silent fallback to a default client.
fn build_client(config: ClientConfig) -> Result<Client> {
    let config = with_explicit_roots(blob_download::with_timeouts(config));
    Client::try_from(config)
        .map_err(|e| Error::OciRegistry(format!("Could not set up the registry client: {e}")))
}

/// `config` trusting only the explicit roots. A non-empty `tls_certs_only` is
/// what makes `reqwest` (0.13, rustls) use the WebPKI verifier instead of the
/// platform one.
///
/// Depends on (re-check when bumping either crate):
/// - oci-client 0.18 `impl TryFrom<ClientConfig> for Client` (client.rs):
///   calls `ClientBuilder::tls_certs_only` only when `tls_certs_only` is
///   non-empty; `Client::new` falls back to a default client on error.
/// - reqwest 0.13.5 `ClientBuilder::build` (async_impl/client.rs, rustls
///   branch): `!config.tls_certs_only` → `rustls_platform_verifier::Verifier`;
///   otherwise `with_root_certificates(rustls_store(root_certs))` (WebPKI).
fn with_explicit_roots(mut config: ClientConfig) -> ClientConfig {
    config.tls_certs_only = crate::tls_roots::registry_roots();
    config
}

/// A client for the registry that `config` describes (default: HTTPS), which picks this
/// computer's platform of a multi-arch image.
fn registry_client(config: Option<&RegistryConfig>) -> Result<Client> {
    build_client(ClientConfig {
        protocol: match config.is_some_and(|c| c.insecure) {
            true => ClientProtocol::Http,
            false => ClientProtocol::Https,
        },
        platform_resolver: Some(create_platform_resolver()),
        accept_invalid_certificates: config.is_some_and(|c| c.skip_tls_verify),
        ..Default::default()
    })
}

/// The one at `host` on this computer, which needs no TLS.
fn local_registry(host: String) -> RegistryConfig {
    RegistryConfig {
        host,
        insecure: true,
        skip_tls_verify: false,
    }
}

/// Manages OCI images
#[allow(dead_code)]
pub struct ImageManager {
    /// Base cache directory (~/.nanosandbox)
    cache_dir: PathBuf,
    /// Default OCI distribution client (HTTPS)
    default_client: Client,
    /// Per-registry clients (for insecure registries)
    registry_clients: HashMap<String, Client>,
    /// Credential store for authenticated pulls
    credentials: Arc<CredentialStore>,
    /// Per-registry configurations (stored for future use)
    registry_configs: Vec<RegistryConfig>,
    /// What the user has to know of a start with an older image than the registry has.
    older: std::sync::Mutex<Option<String>>,
    /// Per-image pull coordination: serializes concurrent pulls of the same image
    /// so only the first caller downloads while others wait and use cached blobs.
    inflight: Arc<tokio::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
}

/// The image cache root (images, extracted layers, bundles): the runtime state
/// root, [`nanosb_platform::sys::nanosb_home`] (`$NANOSB_HOME`, else
/// `~/.nanosandbox`).
pub fn default_cache_dir() -> PathBuf {
    nanosb_platform::sys::nanosb_home()
}

impl ImageManager {
    /// Create a new image manager with specified cache directory
    pub fn new(cache_dir: PathBuf) -> Result<Self> {
        Self::with_options(cache_dir, None, Vec::new())
    }

    /// Create a new image manager with credentials and registry configs
    pub fn with_options(
        cache_dir: PathBuf,
        credentials: Option<CredentialStore>,
        registry_configs: Vec<RegistryConfig>,
    ) -> Result<Self> {
        // Create cache subdirectories
        let blobs_dir = cache_dir.join("blobs").join("sha256");
        let extracted_dir = cache_dir.join("extracted");
        let manifests_dir = cache_dir.join("manifests");

        fs::create_dir_all(&blobs_dir)?;
        fs::create_dir_all(&extracted_dir)?;
        fs::create_dir_all(&manifests_dir)?;

        let default_client = registry_client(None)?;

        // Create per-registry clients for special configurations
        let mut registry_clients = HashMap::new();
        for reg_config in &registry_configs {
            registry_clients.insert(reg_config.host.clone(), registry_client(Some(reg_config))?);
        }

        // Auto-configure HTTP for localhost registries (common dev pattern)
        for port in &["5000", "5050", "5001"] {
            let host = format!("localhost:{}", port);
            if let std::collections::hash_map::Entry::Vacant(slot) =
                registry_clients.entry(host.clone())
            {
                slot.insert(registry_client(Some(&local_registry(host)))?);
            }
        }

        // Load credentials or use provided
        let credentials = Arc::new(credentials.unwrap_or_else(|| {
            CredentialStore::load().unwrap_or_else(|_| CredentialStore::empty())
        }));

        Ok(Self {
            cache_dir,
            default_client,
            registry_clients,
            credentials,
            registry_configs,
            older: Default::default(),
            inflight: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
        })
    }

    /// Create with the default cache directory ([`default_cache_dir`]).
    pub fn with_default_cache() -> Result<Self> {
        Self::new(default_cache_dir())
    }

    /// Create with default cache and loaded credentials
    pub fn with_default_cache_and_auth() -> Result<Self> {
        let cache_dir = default_cache_dir();
        let credentials = CredentialStore::load().ok();
        Self::with_options(cache_dir, credentials, Vec::new())
    }

    /// Get the client for a specific registry
    fn get_client(&self, registry: &str) -> &Client {
        self.registry_clients
            .get(registry)
            .unwrap_or(&self.default_client)
    }

    /// Whether the registry is asked without TLS.
    fn is_http(&self, registry: &str) -> bool {
        match self.registry_configs.iter().rfind(|c| c.host == registry) {
            Some(own) => own.insecure,
            None => self.registry_clients.contains_key(registry),
        }
    }

    /// [`Self::get_client`], a new one that has no sign-in.
    fn stranger(&self, registry: &str) -> Result<Client> {
        let own = self.registry_configs.iter().rfind(|c| c.host == registry);
        let local = self.registry_clients.contains_key(registry);
        match (own, local) {
            (None, true) => registry_client(Some(&local_registry(registry.to_string()))),
            (own, _) => registry_client(own),
        }
    }

    /// Get authentication for a registry
    async fn get_auth(&self, registry: &str) -> RegistryAuth {
        // It may ask a program.
        let (credentials, registry) = (self.credentials.clone(), registry.to_string());
        tokio::task::spawn_blocking(move || credentials.get_auth(&registry))
            .await
            .unwrap_or(RegistryAuth::Anonymous)
    }

    /// What the user has to know of the sign-ins that the pulls used
    /// ([`CredentialStore::notice`]).
    pub fn sign_in_notice(&self) -> Option<String> {
        self.credentials.notice()
    }

    /// The notice of a start that goes on with the image that is here, as the newer one
    /// of the registry did not come whole.
    pub fn older_notice(&self) -> Option<String> {
        self.older.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Get the cache directory
    pub fn cache_dir(&self) -> &PathBuf {
        &self.cache_dir
    }

    /// Get the blobs directory
    pub fn blobs_dir(&self) -> PathBuf {
        self.cache_dir.join("blobs").join("sha256")
    }

    /// Read the OCI image config's `Env` entries (e.g. the image's `PATH`) as
    /// `(key, value)` pairs. Empty if the config blob is missing or malformed.
    pub fn read_image_env(&self, config_digest: &str) -> HashMap<String, String> {
        let short = config_digest
            .strip_prefix("sha256:")
            .unwrap_or(config_digest);
        let Ok(data) = std::fs::read_to_string(self.blobs_dir().join(short)) else {
            return HashMap::new();
        };
        let Ok(json) = serde_json::from_str::<serde_json::Value>(&data) else {
            return HashMap::new();
        };
        json.get("config")
            .and_then(|c| c.get("Env"))
            .and_then(|e| e.as_array())
            .map(|env| {
                env.iter()
                    .filter_map(|v| v.as_str())
                    .filter_map(|s| s.split_once('='))
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The advisory lock file guarding the cache's blobs and manifests:
    /// pulls hold it shared, removal holds it exclusive.
    pub fn cache_lock_path(&self) -> PathBuf {
        self.cache_dir.join("images.lock")
    }

    /// Take the cache lock exclusively for a removal, waiting at most
    /// `timeout` for running pulls. `Ok(None)` when it stayed busy.
    pub fn try_lock_cache_exclusive(
        &self,
        timeout: std::time::Duration,
    ) -> std::io::Result<Option<File>> {
        let deadline = Instant::now() + timeout;
        loop {
            match lock_cache(&self.cache_lock_path(), true, true) {
                Ok(f) => return Ok(Some(f)),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return Ok(None);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Take the cache lock shared (what a pull holds), blocking.
    pub fn lock_cache_shared(&self) -> std::io::Result<File> {
        lock_cache(&self.cache_lock_path(), false, false)
    }

    /// [`Self::lock_cache_shared`] for async code: until it is dropped, no removal takes
    /// what is in the cache.
    pub async fn hold_cache(&self) -> Result<File> {
        let path = self.cache_lock_path();
        tokio::task::spawn_blocking(move || lock_cache(&path, false, false))
            .await
            .map_err(|e| Error::ImagePullFailed(format!("cache lock task: {e}")))?
            .map_err(|e| Error::ImagePullFailed(format!("lock image cache: {e}")))
    }

    /// Get the extracted layers directory
    pub fn extracted_dir(&self) -> PathBuf {
        self.cache_dir.join("extracted")
    }

    /// Directory of the cached ext4 base images (one per image config digest).
    pub fn ext4_dir(&self) -> PathBuf {
        self.cache_dir.join(crate::disk_image::EXT4_DIR)
    }

    /// The read-only ext4 base image of a pulled image, built from its cached
    /// layer blobs on first use and shared by every sandbox of that image
    /// (WIN-29). Used by disk mode (every OCI image on Windows; next-mode
    /// OCI images on macOS and Linux).
    pub fn ext4_base_image(&self, pulled: &PulledImage) -> Result<PathBuf> {
        crate::disk_image::build_base_image(
            &self.cache_dir,
            &self.blobs_dir(),
            &pulled.layers,
            &pulled.config_digest,
        )
    }

    /// Persist image metadata to the manifests cache.
    ///
    /// `manifests/{registry}/{repo}` for `r` ('/' in a component becomes
    /// '_'; on Windows ':' too, as in a registry port).
    fn manifest_dir(&self, r: &ImageRef) -> PathBuf {
        fn component(s: &str) -> String {
            let s = s.replace('/', "_");
            if cfg!(windows) {
                s.replace(':', "_")
            } else {
                s
            }
        }
        self.cache_dir
            .join("manifests")
            .join(component(&r.registry))
            .join(component(&r.repository))
    }

    /// Writes an `ImageInfo` JSON file to `manifests/{registry}/{repo}/{tag}`.
    /// Uses atomic temp+rename for crash safety.
    fn save_manifest(&self, pulled: &PulledImage) -> Result<()> {
        let ref_ = &pulled.reference;
        let manifest_dir = self.manifest_dir(ref_);

        fs::create_dir_all(&manifest_dir)?;

        let info = ImageInfo {
            reference: ref_.clone(),
            size: pulled.size,
            pulled_at: chrono::Utc::now(),
            layers: pulled.layers.clone(),
            config_digest: pulled.config_digest.clone(),
            image_config_digest: pulled.image_config_digest.clone(),
        };

        let content = serde_json::to_string_pretty(&info)?;
        let final_path = manifest_dir.join(&ref_.tag);
        let temp_path = manifest_dir.join(format!("{}.tmp.{}", ref_.tag, uuid::Uuid::new_v4()));

        fs::write(&temp_path, &content)?;
        fs::rename(&temp_path, &final_path)?;

        debug!("Saved manifest metadata: {}", ref_.full_ref());
        Ok(())
    }

    /// Verify that a file's SHA256 matches the expected digest.
    ///
    /// `expected_digest` should be in the form "sha256:hex..." or just "hex...".
    pub(crate) fn verify_blob_sha256(path: &Path, expected_digest: &str) -> Result<()> {
        let expected_hex = expected_digest
            .strip_prefix("sha256:")
            .unwrap_or(expected_digest);

        let mut file = File::open(path).map_err(|e| {
            error!("Failed to open blob for verification {:?}: {}", path, e);
            Error::ImagePullFailed(format!("Open blob for verification: {}", e))
        })?;

        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buf).map_err(|e| {
                error!("Failed to hash blob {:?}: {}", path, e);
                Error::ImagePullFailed(format!("Hash blob: {}", e))
            })?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }

        let actual_hex: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{:02x}", b))
            .collect();
        if actual_hex != expected_hex {
            error!(
                "Blob integrity check failed: expected sha256:{}, got sha256:{}",
                expected_hex, actual_hex
            );
            return Err(Error::ImagePullFailed(format!(
                "Blob integrity check failed: expected sha256:{}, got sha256:{}",
                expected_hex, actual_hex
            )));
        }

        Ok(())
    }

    /// Pull an image from a registry using manifest-first selective download.
    ///
    /// This optimized implementation:
    /// 1. Fetches the manifest (fast metadata operation)
    /// 2. Checks which layers are already cached locally
    /// 3. Downloads only missing layers in parallel
    /// 4. Downloads config blob if not cached
    ///
    /// For fully cached images this reduces pull time from minutes to seconds.
    pub async fn pull(&self, image: &str) -> Result<PulledImage> {
        self.pull_with_progress(image, None).await
    }

    /// [`Self::pull`], reporting per-blob [`LayerProgress`] to `on_progress`.
    ///
    /// Cancel-safe: dropping the returned future (and the tokio runtime that
    /// drives its download tasks) removes in-flight temp files, and the
    /// image's manifest — what marks it as cached — is written only after
    /// every blob is downloaded and verified.
    pub async fn pull_with_progress(
        &self,
        image: &str,
        on_progress: Option<PullProgressFn>,
    ) -> Result<PulledImage> {
        self.pull_as(image, on_progress, false).await
    }

    /// [`Self::pull_with_progress`]; `for_start`: an image that is here already waits
    /// [`blob_download::ASK`] for the registry, and is used as it is then.
    async fn pull_as(
        &self,
        image: &str,
        on_progress: Option<PullProgressFn>,
        for_start: bool,
    ) -> Result<PulledImage> {
        let image_ref = ImageRef::parse(image)?;

        // Acquire per-image lock to serialize concurrent pulls of the same image.
        // If another task is already pulling this image, we wait until it finishes,
        // then proceed — the layer cache check below will find everything cached.
        let image_key = image_ref.full_ref();
        let per_image_lock = {
            let mut inflight = self.inflight.lock().await;
            inflight
                .entry(image_key.clone())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        let _pull_guard = per_image_lock.lock().await;

        // Hold the cache lock shared from the cached-layer check through the
        // manifest write, so `image_remove`/`image_prune` (exclusive) can never
        // delete a blob this pull counted as cached. Shared, because concurrent
        // pulls are already safe with each other (atomic temp+rename per blob).
        let _cache_lock = self.hold_cache().await?;

        let reference = image_ref.to_reference()?;
        let start = Instant::now();

        info!("Pulling image: {}", image_ref.full_ref());

        // Step 1: Pull manifest only (fast metadata operation)
        // This also handles multi-arch image index resolution via platform_resolver
        let manifest_start = Instant::now();
        let mut client = self.get_client(&image_ref.registry).clone();
        let auth = self.get_auth(&image_ref.registry).await;
        let got = if for_start && self.whole(&image_ref).is_some() {
            let limit = blob_download::ASK;
            let http = self.is_http(&image_ref.registry);
            let reached = blob_download::reachable(&reference, http, limit);
            let ask = self.manifest(&mut client, &image_ref, &auth, 1);
            let ask = tokio::time::timeout(limit, ask);
            tokio::pin!(reached, ask);
            let mut there = false;
            // (Both have the same limit, and the answer ends it.)
            let got = tokio::select! {
                got = &mut ask => got,
                is = &mut reached => {
                    there = is;
                    ask.await
                }
            };
            got.unwrap_or_else(|_| {
                Err(NoManifest {
                    why: format!("no answer within {} s", limit.as_secs()),
                    nobody: !there,
                })
            })
        } else {
            let tries = blob_download::TRIES;
            self.manifest(&mut client, &image_ref, &auth, tries).await
        };
        let client = &client;
        let (manifest, manifest_digest) = match got {
            Ok(got) => got,
            Err(NoManifest { why, nobody }) => {
                let msg = match self.sign_in_notice() {
                    Some(notice) => format!("{why}. {notice}"),
                    None => why.clone(),
                };
                // Registry unreachable or the reference is gone: an image that is
                // whole here can still start.
                if let Some(cached) = self.whole(&image_ref) {
                    let confirmed = self.confirmed(&image_ref);
                    let age = confirmed.and_then(|at| at.elapsed().ok());
                    let lately = age.is_some_and(|age| age < blob_download::OFFLINE);
                    if for_start && !(nobody && lately) {
                        let day = confirmed.map(chrono::DateTime::<chrono::Utc>::from);
                        let day = day.map(|at| at.format("%Y-%m-%d").to_string());
                        self.goes_on_with_the_older(format!(
                            "The registry could not be asked for a newer {image} ({why}). The sandbox started with \
                             the one that is here, which the registry last confirmed on {}. `nanosb pull {image}` \
                             gets a newer one.",
                            day.as_deref().unwrap_or("an unknown day")
                        ));
                    }
                    warn!(
                        "Registry unavailable for {} ({}); using the cached image",
                        image_ref.full_ref(),
                        msg
                    );
                    return Ok(cached);
                }
                error!(
                    "Failed to fetch manifest for {}: {}",
                    image_ref.full_ref(),
                    msg
                );
                return Err(Error::ImagePullFailed(format!(
                    "{}: {}",
                    image_ref.full_ref(),
                    msg
                )));
            }
        };
        debug!("Manifest fetched in {:?}", manifest_start.elapsed());

        // A start can go on with what is here when the newer image does not come.
        let here = for_start.then(|| self.whole(&image_ref)).flatten();
        let instead = |why: Error| {
            let Some(here) = here.clone() else {
                return Err(why);
            };
            let notice = format!(
                "The registry has a newer {}, which could not be pulled whole. The sandbox \
                 started with the older one that is here. {why}",
                image_ref.full_ref()
            );
            warn!("{notice}");
            self.goes_on_with_the_older(notice);
            Ok(here)
        };

        // Step 2: Check which layers are already cached locally
        let mut missing_layers = Vec::new();
        let mut layer_digests = Vec::new();
        let mut cached_count = 0;

        for layer_desc in &manifest.layers {
            let digest = &layer_desc.digest;
            let digest_short = digest.strip_prefix("sha256:").unwrap_or(digest);
            layer_digests.push(digest.clone());

            let blob_path = self.blobs_dir().join(digest_short);
            if blob_path.exists() {
                debug!(
                    "Layer {} already cached ({} bytes)",
                    digest_short, layer_desc.size
                );
                let size = layer_desc.size.max(0) as u64;
                report(&on_progress, digest, size, size, true);
                cached_count += 1;
            } else {
                missing_layers.push(layer_desc.clone());
            }
        }

        info!(
            "{}/{} layers cached, {} to download",
            cached_count,
            manifest.layers.len(),
            missing_layers.len()
        );

        // Step 3: Download missing layers in parallel
        if !missing_layers.is_empty() {
            let download_start = Instant::now();
            info!("Downloading {} layers in parallel...", missing_layers.len());

            let mut handles = Vec::new();
            for layer_desc in missing_layers {
                let client_clone = client.clone();
                let reference_clone = reference.clone();
                let blobs_dir = self.blobs_dir();
                let on_progress = on_progress.clone();

                handles.push(tokio::spawn(async move {
                    fetch_blob(
                        &client_clone,
                        &reference_clone,
                        &layer_desc,
                        &blobs_dir,
                        &on_progress,
                    )
                    .await
                }));
            }

            // Await all of them, also when one fails: the next pull goes on
            // with those that came.
            let mut failed = None;
            for handle in handles {
                let done = handle
                    .await
                    .unwrap_or_else(|e| Err(Error::ImagePullFailed(pull_task_error(&e))));
                failed = failed.or(done.err());
            }
            if let Some(e) = failed {
                return instead(e);
            }

            info!("All layers downloaded in {:?}", download_start.elapsed());
        }

        // Step 4: Save config blob if not cached (atomic temp+rename)
        let config_digest = manifest.config.digest.clone();
        let config_digest_short = config_digest
            .strip_prefix("sha256:")
            .unwrap_or(&config_digest);
        let config_path = self.blobs_dir().join(config_digest_short);

        if !config_path.exists() {
            debug!("Downloading config blob: {}", config_digest_short);
            let config = &manifest.config;
            let got = fetch_blob(client, &reference, config, &self.blobs_dir(), &None).await;
            if let Err(e) = got {
                return instead(e);
            }
        }

        let total_size: u64 = manifest.layers.iter().map(|l| l.size as u64).sum();

        info!(
            "Image ready: {} layers ({} bytes), completed in {:?}",
            layer_digests.len(),
            total_size,
            start.elapsed()
        );

        // Step 5: Persist manifest metadata so exists()/list() work
        let pulled = PulledImage {
            reference: image_ref,
            layers: layer_digests,
            config_digest: manifest_digest,
            size: total_size,
            env: self.read_image_env(&config_digest),
            image_config_digest: Some(config_digest.clone()),
        };

        if let Err(e) = self.save_manifest(&pulled) {
            warn!("Failed to save manifest metadata: {}", e);
        }

        Ok(pulled)
    }

    fn goes_on_with_the_older(&self, notice: String) {
        *self.older.lock().unwrap_or_else(|e| e.into_inner()) = Some(notice);
    }

    /// When the registry last confirmed the image that is here: each pull writes its
    /// record, also one that finds nothing newer.
    fn confirmed(&self, image_ref: &ImageRef) -> Option<std::time::SystemTime> {
        let record = self.manifest_dir(image_ref).join(&image_ref.tag);
        fs::metadata(record).ok()?.modified().ok()
    }

    /// What the registry has for `image_ref`, asked with the user's sign-in for it
    /// ([`blob_download::manifest`]).
    async fn manifest(
        &self,
        client: &mut Client,
        image_ref: &ImageRef,
        auth: &RegistryAuth,
        tries: u32,
    ) -> std::result::Result<(OciImageManifest, String), NoManifest> {
        let registry = &image_ref.registry;
        let reference = image_ref.to_reference().map_err(|e| e.to_string())?;
        match auth {
            RegistryAuth::Anonymous => debug!("Using anonymous auth for {registry}"),
            RegistryAuth::Basic(user, _) => {
                debug!("Using authenticated pull as {user} for {registry}")
            }
            RegistryAuth::Bearer(_) => debug!("Using bearer token auth for {registry}"),
        }
        let stranger = || self.stranger(registry).map_err(|e| e.to_string());
        blob_download::manifest(client, stranger, &reference, auth, tries).await
    }

    /// The image for a sandbox start: the cached copy when the registry
    /// confirmed its tag less than [`cached_tag_max_age`] ago (every
    /// successful [`Self::pull`] rewrites the record), otherwise
    /// [`Self::pull`], which does not wait long for the registry when the image is
    /// here. Saves the registry round trip (about 1 s) on
    /// repeated starts; `nanosb pull` always asks the registry.
    ///
    /// `policy` [`PullPolicy::Missing`] asks the registry only when the image is not
    /// whole here, and [`PullPolicy::Never`] refuses such an image.
    pub async fn pull_for_start(&self, image: &str, policy: PullPolicy) -> Result<PulledImage> {
        self.pull_for_start_with_progress(image, policy, None).await
    }

    /// [`Self::pull_for_start`], reporting per-blob [`LayerProgress`] to
    /// `on_progress` when it pulls (a confirmed cached copy reports nothing).
    pub async fn pull_for_start_with_progress(
        &self,
        image: &str,
        policy: PullPolicy,
        on_progress: Option<PullProgressFn>,
    ) -> Result<PulledImage> {
        let image_ref = ImageRef::parse(image)?;
        // A removal is either over, or comes after this.
        let _cache_lock = self.hold_cache().await?;
        match policy {
            PullPolicy::Always => {}
            PullPolicy::Never => return self.only_here(image),
            PullPolicy::Missing => {
                // (A record of an earlier version names no config, which has the image's
                // PATH: that one is pulled.)
                let here = self.whole(&image_ref);
                if let Some(here) = here.filter(|i| i.image_config_digest.is_some()) {
                    info!("Image {} is here; using it", image_ref.full_ref());
                    return Ok(here);
                }
                return self.pull_as(image, on_progress, true).await;
            }
        }
        let max_age = cached_tag_max_age();
        if let Some(cached) = self.confirmed_cached_pull(&image_ref, max_age) {
            info!(
                "Image {} confirmed by the registry less than {} s ago; using the cached copy",
                image_ref.full_ref(),
                max_age.as_secs()
            );
            return Ok(cached);
        }
        self.pull_as(image, on_progress, true).await
    }

    /// The image as it is here, whole; for [`PullPolicy::Never`], which pulls nothing.
    pub fn only_here(&self, image: &str) -> Result<PulledImage> {
        let image_ref = ImageRef::parse(image)?;
        self.whole(&image_ref).ok_or_else(|| {
            let image = image_ref.full_ref();
            Error::ImageNotFound(format!(
                "{image} is not here, or not whole, and the pull policy is 'never'. \
                 Pull it first: nanosb pull {image}"
            ))
        })
    }

    /// [`Self::cached_pull`] with the image's config, which has its environment.
    fn whole(&self, image_ref: &ImageRef) -> Option<PulledImage> {
        let here = self.cached_pull(image_ref)?;
        let config = here.image_config_digest.as_ref();
        config.is_none_or(|d| self.layer_exists(d)).then_some(here)
    }

    /// [`Self::whole`], when the registry confirmed the tag less than
    /// `max_age` ago (the record's modification time).
    fn confirmed_cached_pull(
        &self,
        image_ref: &ImageRef,
        max_age: std::time::Duration,
    ) -> Option<PulledImage> {
        if self.confirmed(image_ref)?.elapsed().ok()? >= max_age {
            return None;
        }
        self.whole(image_ref)
    }

    /// The cached image for `image_ref`, if its manifest record and every
    /// layer blob are in the cache ([`Self::whole`] asks for its config too).
    fn cached_pull(&self, image_ref: &ImageRef) -> Option<PulledImage> {
        // Same path `save_manifest` writes (a registry port's ':' is mapped
        // on Windows).
        let manifest_path = self.manifest_dir(image_ref).join(&image_ref.tag);
        let info: ImageInfo =
            serde_json::from_str(&fs::read_to_string(manifest_path).ok()?).ok()?;
        if info.layers.is_empty() || !info.layers.iter().all(|d| self.layer_exists(d)) {
            return None;
        }
        let env = match &info.image_config_digest {
            Some(digest) => self.read_image_env(digest),
            None => {
                warn!(
                    "Cached record for {} predates config tracking; starting without the image env",
                    image_ref.full_ref()
                );
                HashMap::new()
            }
        };
        Some(PulledImage {
            reference: info.reference,
            layers: info.layers,
            config_digest: info.config_digest,
            size: info.size,
            env,
            image_config_digest: info.image_config_digest,
        })
    }

    /// Check if an image exists locally (all layers cached)
    pub async fn exists(&self, image: &str) -> Result<bool> {
        let image_ref = ImageRef::parse(image)?;
        let manifest_path = self.manifest_dir(&image_ref).join(&image_ref.tag);

        Ok(manifest_path.exists())
    }

    /// Check if a layer blob exists in cache
    pub fn layer_exists(&self, digest: &str) -> bool {
        let digest_short = digest.strip_prefix("sha256:").unwrap_or(digest);
        self.blobs_dir().join(digest_short).exists()
    }

    /// Extract a layer to a destination directory (applying its whiteouts).
    pub fn extract_layer(&self, digest: &str, dest: &Path) -> Result<()> {
        let digest_short = digest.strip_prefix("sha256:").unwrap_or(digest);
        debug!("Extracting layer {} to {:?}", digest_short, dest);
        let source = open_layer(&self.blobs_dir(), digest)?;
        fs::create_dir_all(dest)?;
        let dest = dest.canonicalize()?;
        apply_layer(source, &dest).map_err(|e| {
            error!("Failed to unpack layer {}: {}", digest_short, e);
            Error::LayerExtractionFailed(format!("Failed to unpack layer {}: {}", digest, e))
        })
    }

    /// The rootfs cache entry for an image config digest:
    /// `extracted/<digest>/{rootfs/, format}`.
    fn rootfs_cache_entry(&self, digest: &str) -> PathBuf {
        let digest_short = digest.strip_prefix("sha256:").unwrap_or(digest);
        self.extracted_dir().join(digest_short)
    }

    /// Create a rootfs at `dest` from `layers` (applied in order, whiteouts
    /// included).
    ///
    /// With a `manifest_digest` (the image config digest) the result comes
    /// from the rootfs cache, `extracted/<digest>/rootfs`:
    /// 1. Cache hit: the cached tree is cloned to `dest` — APFS `clonefile`
    ///    on macOS (copy-on-write, well under a second), a file copy on Linux
    ///    (`copy_file_range`, which reflinks on btrfs/XFS).
    /// 2. Miss: the layers are extracted into a temp dir next to the cache,
    ///    which is stamped and renamed into place (atomic: a failed build
    ///    leaves nothing behind), then cloned as on a hit. The cache is thus
    ///    always a pristine extraction, never a sandbox's modified rootfs.
    ///    If the cache cannot be saved, the fresh tree is moved to `dest`.
    ///
    /// Without a digest the layers are extracted straight into `dest`.
    pub fn create_rootfs(
        &self,
        layers: &[String],
        dest: &Path,
        manifest_digest: Option<&str>,
    ) -> Result<()> {
        let start = Instant::now();
        info!("Creating rootfs at {:?} from {} layers", dest, layers.len());
        let blobs_dir = self.blobs_dir();

        let Some(digest) = manifest_digest else {
            extract_layers(&blobs_dir, layers, dest)?;
            info!("Rootfs extracted in {:?}", start.elapsed());
            return Ok(());
        };
        let digest_short = digest.strip_prefix("sha256:").unwrap_or(digest);
        let label = &digest_short[..12.min(digest_short.len())];
        let entry = self.rootfs_cache_entry(digest);

        if !rootfs_cache_valid(&entry) {
            let temp =
                self.extracted_dir()
                    .join(format!("{}.tmp.{}", digest_short, uuid::Uuid::new_v4()));
            let temp_rootfs = temp.join("rootfs");
            // Keeps `prune` off this build until the lock drops (end of block).
            let _building =
                lock_cache(&temp.join(ROOTFS_BUILD_LOCK), true, false).map_err(|e| {
                    Error::LayerExtractionFailed(format!("Lock {}: {}", temp.display(), e))
                })?;
            if let Err(e) = extract_layers(&blobs_dir, layers, &temp_rootfs) {
                if let Err(rm) = remove_tree(&temp) {
                    warn!("Failed to remove {}: {}", temp.display(), rm);
                }
                return Err(e);
            }
            info!("Rootfs extracted in {:?}", start.elapsed());

            if let Err(e) = publish_rootfs_cache(&temp, &entry, &self.extracted_dir()) {
                warn!("Rootfs cache for {} not saved: {}", label, e);
                // The extraction is complete and pristine: hand it over.
                let moved = remove_tree(dest)
                    .and_then(|()| fs::rename(&temp_rootfs, dest))
                    .map_err(|e| {
                        Error::LayerExtractionFailed(format!(
                            "Move rootfs to {}: {}",
                            dest.display(),
                            e
                        ))
                    });
                if let Err(rm) = remove_tree(&temp) {
                    warn!("Failed to remove {}: {}", temp.display(), rm);
                }
                moved?;
                info!("Rootfs ready in {:?}", start.elapsed());
                return Ok(());
            }
            info!("Cached rootfs for {}", label);
        } else {
            info!(
                "Using cached rootfs for {} ({} layers)",
                label,
                layers.len()
            );
        }

        match clone_tree(&entry.join("rootfs"), dest) {
            Ok(()) => {
                info!("Rootfs ready in {:?}", start.elapsed());
                Ok(())
            }
            Err(e) => {
                warn!(
                    "Rootfs clone from cache {} failed ({}); extracting",
                    label, e
                );
                remove_tree(dest).map_err(|e| {
                    Error::LayerExtractionFailed(format!("Clear {}: {}", dest.display(), e))
                })?;
                extract_layers(&blobs_dir, layers, dest)?;
                info!("Rootfs ready in {:?}", start.elapsed());
                Ok(())
            }
        }
    }
}

/// A cache entry is usable only with the current format stamp (written last,
/// before the atomic rename) and a rootfs directory.
fn rootfs_cache_valid(entry: &Path) -> bool {
    fs::read_to_string(entry.join("format")).is_ok_and(|f| f == rootfs_cache_format())
        && entry.join("rootfs").is_dir()
}

/// A `.tmp.` dir younger than this is never pruned: a create makes the dir
/// and then takes its build lock, and prune must not slip in between.
const ROOTFS_BUILD_GRACE: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// True while the `.tmp.` dir `dir` may still be a create's build: its build
/// lock is held, or it is younger than [`ROOTFS_BUILD_GRACE`].
fn rootfs_build_running(dir: &Path) -> bool {
    let Ok(meta) = fs::metadata(dir) else {
        return false;
    };
    if !meta.is_dir() {
        return false;
    }
    let young = meta
        .modified()
        .ok()
        .and_then(|m| m.elapsed().ok())
        .is_none_or(|age| age < ROOTFS_BUILD_GRACE);
    if young {
        return true;
    }
    match lock_cache(&dir.join(ROOTFS_BUILD_LOCK), true, true) {
        Ok(_free) => false,
        Err(e) => e.kind() == std::io::ErrorKind::WouldBlock,
    }
}

/// Stamp the finished build in `temp` and rename it to `entry`. A stale entry
/// (older format) is moved aside and deleted first; if another create won the
/// race with a valid entry, ours is discarded.
fn publish_rootfs_cache(temp: &Path, entry: &Path, extracted_dir: &Path) -> std::io::Result<()> {
    fs::write(temp.join("format"), rootfs_cache_format())?;
    let stale = {
        let _publishing = lock_cache(&extracted_dir.join(ROOTFS_PUBLISH_LOCK), true, false)?;
        // Entries change only under this lock (or are deleted), so an entry
        // seen as invalid here cannot become valid before it is moved aside.
        let stale = if fs::symlink_metadata(entry).is_ok() {
            if rootfs_cache_valid(entry) {
                return remove_tree(temp);
            }
            let name = entry.file_name().unwrap_or(entry.as_os_str());
            let stale = extracted_dir.join(format!(
                "{}.tmp.stale-{}",
                name.to_string_lossy(),
                uuid::Uuid::new_v4()
            ));
            info!("Replacing stale rootfs cache {}", entry.display());
            fs::rename(entry, &stale)?;
            Some(stale)
        } else {
            None
        };
        fs::rename(temp, entry)?;
        stale
    };
    if let Err(e) = fs::remove_file(entry.join(ROOTFS_BUILD_LOCK)) {
        debug!("Failed to remove build lock in {}: {}", entry.display(), e);
    }
    if let Some(stale) = stale {
        if let Err(e) = remove_tree(&stale) {
            warn!(
                "Failed to remove stale rootfs cache {}: {}",
                stale.display(),
                e
            );
        }
    }
    Ok(())
}

/// Clone a cached rootfs to a per-sandbox rootfs directory (replacing it).
///
/// On macOS: APFS clonefile (instant CoW), falling back to a recursive copy.
/// clonefile turns hard links into separate CoW clones (same content, own
/// inodes); the copy fallback keeps them as links.
/// On Linux: recursive copy (`fs::copy` uses `copy_file_range`, which
/// reflinks on filesystems that support it).
fn clone_tree(src: &Path, dest: &Path) -> Result<()> {
    remove_tree(dest).map_err(|e| {
        Error::LayerExtractionFailed(format!(
            "Failed to remove dest before clone {}: {}",
            dest.display(),
            e
        ))
    })?;

    #[cfg(target_os = "macos")]
    {
        if try_clonefile(src, dest) {
            return Ok(());
        }
    }

    copy_dir_recursive(src, dest)
}

/// Attempt macOS APFS clonefile(2). Returns true on success.
#[cfg(target_os = "macos")]
fn try_clonefile(src: &Path, dest: &Path) -> bool {
    use std::ffi::CString;

    let src_c = match CString::new(src.to_string_lossy().as_bytes()) {
        Ok(c) => c,
        Err(_) => return false,
    };
    let dst_c = match CString::new(dest.to_string_lossy().as_bytes()) {
        Ok(c) => c,
        Err(_) => return false,
    };

    // clonefile(2) clones an entire directory tree with APFS CoW.
    // int clonefile(const char *src, const char *dst, int flags);
    extern "C" {
        fn clonefile(
            src: *const libc::c_char,
            dst: *const libc::c_char,
            flags: libc::c_int,
        ) -> libc::c_int;
    }

    let ret = unsafe { clonefile(src_c.as_ptr(), dst_c.as_ptr(), 0) };
    if ret == 0 {
        debug!(
            "clonefile succeeded: {} -> {}",
            src.display(),
            dest.display()
        );
        true
    } else {
        let err = std::io::Error::last_os_error();
        warn!("clonefile failed ({}), falling back to recursive copy", err);
        // A failed clonefile can leave a partial tree behind.
        let _ = remove_tree(dest);
        false
    }
}

/// Recursive directory copy (the clone fallback, and the clone on Linux).
///
/// Keeps modes, symlinks, hard links within the tree (one copy, then links),
/// and fifos (recreated, never opened: reading one would hang the create);
/// sockets and device nodes are skipped with a note. On macOS and Linux the
/// `override_stat` ownership xattr is carried to every entry that has one. A directory's
/// mode is applied after its children are copied, so a read-only directory
/// does not block them.
pub(crate) fn copy_dir_recursive(src: &Path, dest: &Path) -> Result<()> {
    let mut links = HashMap::new();
    copy_tree(src, dest, &mut links)
}

fn copy_err(what: &str, path: &Path, e: std::io::Error) -> Error {
    Error::LayerExtractionFailed(format!("{} {}: {}", what, path.display(), e))
}

/// macOS and Linux: copy the guest ownership xattr (see [`finish_entry`])
/// without following symlinks.
fn copy_override_stat(src: &Path, dest: &Path) {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        match xattr::get(src, OVERRIDE_STAT) {
            Ok(Some(value)) => {
                if let Err(e) = xattr::set(dest, OVERRIDE_STAT, &value) {
                    tracing::trace!("Failed to set xattr on {}: {}", dest.display(), e);
                }
            }
            Ok(None) => {}
            Err(e) => tracing::trace!("Failed to read xattr of {}: {}", src.display(), e),
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = (src, dest);
}

// `links` (hard links already copied) is only filled on Unix: std has no
// stable file index on Windows, so there each link is copied as its own file.
#[cfg_attr(not(unix), allow(clippy::only_used_in_recursion))]
fn copy_tree(src: &Path, dest: &Path, links: &mut HashMap<(u64, u64), PathBuf>) -> Result<()> {
    fs::create_dir_all(dest).map_err(|e| copy_err("Create dir", dest, e))?;

    for entry in fs::read_dir(src).map_err(|e| copy_err("Read dir", src, e))? {
        let entry = entry.map_err(|e| copy_err("Read entry in", src, e))?;
        let src_path = entry.path();
        let dest_path = dest.join(entry.file_name());
        let meta = fs::symlink_metadata(&src_path).map_err(|e| copy_err("Stat", &src_path, e))?;
        let file_type = meta.file_type();

        if file_type.is_dir() {
            copy_tree(&src_path, &dest_path, links)?;
            continue;
        }
        if file_type.is_symlink() {
            let target =
                fs::read_link(&src_path).map_err(|e| copy_err("Read symlink", &src_path, e))?;
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&target, &dest_path)
                    .map_err(|e| copy_err("Create symlink", &dest_path, e))?;
                copy_override_stat(&src_path, &dest_path);
                continue;
            }
            #[cfg(not(unix))]
            return Err(Error::UnsupportedPlatform {
                platform: format!(
                    "windows (rootfs symlink {} -> {})",
                    dest_path.display(),
                    target.display()
                ),
            });
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
            if file_type.is_fifo() {
                let c_path = std::ffi::CString::new(dest_path.as_os_str().as_encoded_bytes())
                    .map_err(|e| copy_err("Create fifo", &dest_path, std::io::Error::other(e)))?;
                let mode = (meta.permissions().mode() & 0o7777) as libc::mode_t;
                if unsafe { libc::mkfifo(c_path.as_ptr(), mode) } != 0 {
                    return Err(copy_err(
                        "Create fifo",
                        &dest_path,
                        std::io::Error::last_os_error(),
                    ));
                }
                copy_override_stat(&src_path, &dest_path);
                continue;
            }
            if file_type.is_socket() || file_type.is_char_device() || file_type.is_block_device() {
                info!("Not copying special file {}", src_path.display());
                continue;
            }
            if meta.nlink() > 1 {
                let key = (meta.dev(), meta.ino());
                if let Some(first) = links.get(&key) {
                    fs::hard_link(first, &dest_path)
                        .map_err(|e| copy_err("Hard link", &dest_path, e))?;
                    continue;
                }
                links.insert(key, dest_path.clone());
            }
        }

        fs::copy(&src_path, &dest_path).map_err(|e| copy_err("Copy", &src_path, e))?;
        copy_override_stat(&src_path, &dest_path);
    }

    let meta = fs::metadata(src).map_err(|e| copy_err("Stat", src, e))?;
    copy_override_stat(src, dest);
    fs::set_permissions(dest, meta.permissions()).map_err(|e| copy_err("Set mode on", dest, e))?;
    Ok(())
}

impl ImageManager {
    /// List cached images
    pub async fn list(&self) -> Result<Vec<ImageInfo>> {
        let manifests_dir = self.cache_dir.join("manifests");
        let mut images = Vec::new();

        if !manifests_dir.exists() {
            return Ok(images);
        }

        // Walk the manifests directory
        for registry_entry in fs::read_dir(&manifests_dir)? {
            let registry_entry = registry_entry?;
            if !registry_entry.file_type()?.is_dir() {
                continue;
            }

            for repo_entry in fs::read_dir(registry_entry.path())? {
                let repo_entry = repo_entry?;
                if !repo_entry.file_type()?.is_dir() {
                    continue;
                }

                for tag_entry in fs::read_dir(repo_entry.path())? {
                    let tag_entry = tag_entry?;
                    let manifest_path = tag_entry.path();

                    if let Ok(content) = fs::read_to_string(&manifest_path) {
                        if let Ok(info) = serde_json::from_str::<ImageInfo>(&content) {
                            images.push(info);
                        }
                    }
                }
            }
        }

        Ok(images)
    }

    /// Remove a cached image
    pub async fn remove(&self, image: &str) -> Result<()> {
        let image_ref = ImageRef::parse(image)?;

        // Remove manifest
        let manifest_path = self.manifest_dir(&image_ref).join(&image_ref.tag);

        if manifest_path.exists() {
            fs::remove_file(&manifest_path)?;
        }

        // Note: We don't remove blobs as they may be shared by other images.
        // Use `nanosb cache prune --all` to garbage-collect orphaned blobs.

        info!("Removed image: {}", image_ref.full_ref());
        Ok(())
    }

    /// Prune cached data to reclaim disk space.
    ///
    /// Default (`all=false`): removes orphaned bundles, decompressed `.tar` files,
    /// and stale temp files. Compressed blobs are kept for fast re-extraction.
    ///
    /// With `all=true`: also removes all blobs and manifests, and the disks made of the
    /// images but those that a sandbox has as its root, from its start on.
    ///
    /// Waits for pulls and for starts that read an image, and is an error when they do
    /// not end within [`PRUNE_WAIT`].
    pub fn prune(&self, all: bool) -> Result<PruneResult> {
        let Some(_alone) = self.try_lock_cache_exclusive(PRUNE_WAIT)? else {
            return Err(Error::ImageCacheBusy);
        };
        let mut result = PruneResult::default();

        // 1. Remove the bundles of sandboxes that are over
        let bundles = self
            .cache_dir
            .join(nanosb_platform::sys::home_dirs::BUNDLES);
        let hour = std::time::Duration::from_secs(3600);
        let sandboxes = self.cache_dir.join("sandboxes");
        for bundle in orphaned_bundles(&bundles, &sandboxes, hour, &a_vm_runs) {
            let size = dir_size(&bundle);
            if let Err(e) = fs::remove_dir_all(&bundle) {
                warn!("Failed to remove {}: {}", bundle.display(), e);
                continue;
            }
            #[cfg(windows)]
            crate::runtime::net_dir::forget(
                &std::env::temp_dir(),
                &bundle.file_name().unwrap_or_default().to_string_lossy(),
            );
            result.orphaned_bundles += 1;
            result.orphaned_bundles_bytes += size;
        }

        // 2. Remove decompressed .tar files and stale temp files
        let blobs_dir = self.blobs_dir();
        if blobs_dir.exists() {
            if let Ok(entries) = fs::read_dir(&blobs_dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    let size = entry.metadata().map(|m| m.len()).unwrap_or(0);

                    if name.ends_with(".tar") {
                        debug!("Removing decompressed tar: {}", name);
                        if fs::remove_file(entry.path()).is_ok() {
                            result.decompressed_tars += 1;
                            result.decompressed_tars_bytes += size;
                        }
                    } else if name.contains(".dl.") || name.contains(".tar.tmp.") {
                        debug!("Removing stale temp file: {}", name);
                        if fs::remove_file(entry.path()).is_ok() {
                            result.stale_temps += 1;
                            result.stale_temps_bytes += size;
                        }
                    }
                }
            }
        }

        // 3. Remove stale golden rootfs temp dirs; if --all, remove all golden rootfs
        let extracted_dir = self.extracted_dir();
        if extracted_dir.exists() {
            if let Ok(entries) = fs::read_dir(&extracted_dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    let is_temp = name.contains(".tmp.");
                    if is_temp && rootfs_build_running(&entry.path()) {
                        debug!("Keeping rootfs cache build in progress: {}", name);
                        continue;
                    }
                    if is_temp || all {
                        let size = dir_size(&entry.path());
                        if fs::remove_dir_all(entry.path()).is_ok() {
                            result.golden_rootfs += 1;
                            result.golden_rootfs_bytes += size;
                            if is_temp {
                                debug!("Removed stale golden rootfs temp: {}", name);
                            } else {
                                debug!("Removed golden rootfs cache: {}", name);
                            }
                        }
                    }
                }
            }
        }

        // 4. If --all, remove all blobs, manifests and ext4 base images
        if all {
            let ext4_dir = self.ext4_dir();
            if let Ok(entries) = fs::read_dir(&ext4_dir) {
                let in_use = crate::oci::root_disks_in_use(&bundles);
                for entry in entries.flatten() {
                    if in_use.contains(&entry.file_name()) {
                        continue;
                    }
                    let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                    if fs::remove_file(entry.path()).is_ok() {
                        result.golden_rootfs += 1;
                        result.golden_rootfs_bytes += size;
                    }
                }
            }

            if blobs_dir.exists() {
                if let Ok(entries) = fs::read_dir(&blobs_dir) {
                    for entry in entries.flatten() {
                        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                        if fs::remove_file(entry.path()).is_ok() {
                            result.blobs += 1;
                            result.blobs_bytes += size;
                        }
                    }
                }
            }

            let manifests_dir = self.cache_dir.join("manifests");
            if manifests_dir.exists() {
                result.manifests = count_files_recursive(&manifests_dir);
                let _ = fs::remove_dir_all(&manifests_dir);
                let _ = fs::create_dir_all(&manifests_dir);
            }
        }

        result.total_bytes = result.orphaned_bundles_bytes
            + result.decompressed_tars_bytes
            + result.stale_temps_bytes
            + result.golden_rootfs_bytes
            + result.blobs_bytes;

        info!(
            "Cache prune complete: reclaimed {} bytes",
            result.total_bytes
        );
        Ok(result)
    }
}

/// The bundles in `bundles` that no sandbox has any more, older than `age` (a new one
/// is marked a moment after it is made). The sandbox's process keeps its bundle
/// locked. One without a lock file is of an earlier version, or its file system has
/// no locks: it is an orphan only when no sandbox in `sandboxes` may be running, and
/// `a_vm_runs` says no. (With v0.3.0 it was the root of a running sandbox, whose
/// folder is in another place when the user has a `NANOSB_HOME`.)
fn orphaned_bundles(
    bundles: &Path,
    sandboxes: &Path,
    age: std::time::Duration,
    a_vm_runs: &dyn Fn() -> bool,
) -> Vec<PathBuf> {
    let old = |e: &fs::DirEntry| {
        let made = e.metadata().and_then(|m| m.modified()).ok();
        made.and_then(|t| t.elapsed().ok()).is_some_and(|t| t > age)
    };
    let mut any_runs = None;
    let mut unused = |bundle: &Path| {
        let lock = bundle.join(crate::oci::IN_USE_FILE);
        match lock.try_exists() {
            Ok(true) => nanosb_platform::sys::is_locked(&lock).is_ok_and(|held| !held),
            Ok(false) => !*any_runs.get_or_insert_with(|| may_run(sandboxes) || a_vm_runs()),
            Err(_) => false,
        }
    };
    let entries = fs::read_dir(bundles).into_iter().flatten().flatten();
    entries
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) && old(e))
        .map(|e| e.path())
        .filter(|bundle| unused(bundle))
        .collect()
}

/// Whether a sandbox in the folder `sandboxes` may be running: its VM holds
/// `vm.lock`, or a process that its state names is there. (A state says `running` for
/// ever when the supervisor was killed.) What can't be read counts.
fn may_run(sandboxes: &Path) -> bool {
    let there = |pid: &serde_json::Value| {
        let pid = pid.as_i64().and_then(|p| i32::try_from(p).ok());
        pid.filter(|p| *p > 0).is_some_and(|pid| {
            let open = nanosb_platform::process::ProcessHandle::open(pid);
            !matches!(open, Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        })
    };
    let runs = |dir: PathBuf| {
        let state = match fs::read(dir.join("state.json")) {
            Ok(text) => serde_json::from_slice::<serde_json::Value>(&text).ok(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(serde_json::Value::Null),
            Err(_) => None,
        };
        let over = state.is_some_and(|s| {
            let ended = s["state"] == "stopped" || s["state"] == "error";
            ended || !(there(&s["supervisor_pid"]) || there(&s["pid"]))
        });
        !over || nanosb_platform::sys::is_locked(&dir.join("vm.lock")).unwrap_or(true)
    };
    match fs::read_dir(sandboxes) {
        Ok(entries) => entries.into_iter().any(|e| match e {
            Ok(e) => e.path().is_dir() && runs(e.path()),
            Err(_) => true,
        }),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// Whether the process of any sandbox's VM is there, wherever the sandbox's files
/// are. Yes where that can't be asked.
#[cfg(unix)]
fn a_vm_runs() -> bool {
    let ps = std::process::Command::new("ps")
        .args(["-ax", "-ww", "-o", "command="])
        .output();
    ps.map_or(true, |out| !out.status.success() || lists_a_vm(&out.stdout))
}

/// Every version had its bundles beside its sandboxes there.
#[cfg(not(unix))]
fn a_vm_runs() -> bool {
    false
}

/// `<path>/nanosb internal-boot-vm`, or the helper's, or a supervisor, in a list of
/// commands.
#[cfg(unix)]
fn lists_a_vm(commands: &[u8]) -> bool {
    let commands = String::from_utf8_lossy(commands);
    let mut lines = commands.lines();
    // (A supervisor that is starting its VM anew has none for a moment.)
    lines.any(|line| {
        line.trim_end().ends_with(" internal-boot-vm")
            || line.contains("/nanosb __supervise ")
            || line.contains("/nanosb-runtime __supervise ")
    })
}

/// Result of a cache prune operation
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PruneResult {
    pub orphaned_bundles: usize,
    pub orphaned_bundles_bytes: u64,
    pub decompressed_tars: usize,
    pub decompressed_tars_bytes: u64,
    pub stale_temps: usize,
    pub stale_temps_bytes: u64,
    pub golden_rootfs: usize,
    pub golden_rootfs_bytes: u64,
    pub blobs: usize,
    pub blobs_bytes: u64,
    pub manifests: usize,
    pub total_bytes: u64,
}

/// Calculate total size of a directory recursively. (What a link leads to is not in
/// it.)
fn dir_size(path: &Path) -> u64 {
    fs::read_dir(path)
        .ok()
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .map(|e| {
                    if e.file_type().is_ok_and(|t| t.is_dir()) {
                        dir_size(&e.path())
                    } else {
                        e.metadata().map(|m| m.len()).unwrap_or(0)
                    }
                })
                .sum()
        })
        .unwrap_or(0)
}

/// Count files recursively in a directory
fn count_files_recursive(path: &Path) -> usize {
    fs::read_dir(path)
        .ok()
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .map(|e| {
                    if e.path().is_dir() {
                        count_files_recursive(&e.path())
                    } else {
                        1
                    }
                })
                .sum()
        })
        .unwrap_or(0)
}

/// Result of pulling an image
#[derive(Debug, Clone)]
pub struct PulledImage {
    /// Image reference
    pub reference: ImageRef,
    /// Layer digests in order
    pub layers: Vec<String>,
    /// Config digest
    pub config_digest: String,
    /// Total size in bytes
    pub size: u64,
    /// Environment from the image config (`Env`), e.g. `PATH`.
    pub env: HashMap<String, String>,
    /// Digest of the OCI image config blob, when known.
    pub image_config_digest: Option<String>,
}

/// How long a sandbox start trusts a cached image tag without asking the
/// registry: `NANOSB_IMAGE_MAX_AGE_SECS` (0 = always ask), default one hour.
pub fn cached_tag_max_age() -> std::time::Duration {
    let secs = std::env::var("NANOSB_IMAGE_MAX_AGE_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(3600);
    std::time::Duration::from_secs(secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_crashed_pull_task_is_a_plain_error() {
        let crashed = tokio::spawn(async { panic!("Attempted to create a NULL object.") })
            .await
            .unwrap_err();
        let msg = pull_task_error(&crashed);
        assert!(!msg.contains("panicked") && !msg.contains("NULL"), "{msg}");
        assert!(msg.contains("internal error"), "{msg}");

        let aborted = tokio::spawn(std::future::pending::<()>());
        aborted.abort();
        let msg = pull_task_error(&aborted.await.unwrap_err());
        assert_eq!(msg, "the download was cancelled");
    }

    #[test]
    fn pull_clients_trust_only_the_explicit_roots() {
        for config in [
            ClientConfig::default(),
            ClientConfig {
                protocol: ClientProtocol::Http,
                ..Default::default()
            },
            ClientConfig {
                accept_invalid_certificates: true,
                ..Default::default()
            },
        ] {
            let config = with_explicit_roots(config);
            // Non-empty `tls_certs_only` keeps reqwest off its platform verifier.
            assert!(!config.tls_certs_only.is_empty());
            assert!(config.extra_root_certificates.is_empty());
            build_client(config).expect("pull client builds");
        }
    }

    #[test]
    fn image_manager_builds_every_registry_client() {
        let dir = tempfile::tempdir().unwrap();
        let registries = vec![
            RegistryConfig {
                host: "registry.example:5443".into(),
                insecure: false,
                skip_tls_verify: true,
            },
            RegistryConfig {
                host: "plain.example".into(),
                insecure: true,
                skip_tls_verify: false,
            },
        ];
        let mgr = ImageManager::with_options(
            dir.path().to_path_buf(),
            Some(CredentialStore::empty()),
            registries,
        )
        .expect("image manager builds");
        assert!(mgr.registry_clients.contains_key("registry.example:5443"));
        assert!(mgr.registry_clients.contains_key("localhost:5000"));
    }

    #[test]
    fn cache_dir_is_the_state_root() {
        // NANOSB_HOME / home-dir resolution lives in nanosb-platform (and is
        // tested there); the image cache must follow it exactly.
        assert_eq!(default_cache_dir(), nanosb_platform::sys::nanosb_home());
    }

    #[test]
    fn apply_layer_overwrites_existing_hardlink_destination() {
        use std::io::Cursor;

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("b"), b"stale").unwrap();

        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(5);
        header.set_mode(0o644);
        header.set_entry_type(tar::EntryType::Regular);
        builder
            .append_data(&mut header, "a", &b"hello"[..])
            .unwrap();

        let mut link = tar::Header::new_gnu();
        link.set_size(0);
        link.set_mode(0o644);
        link.set_entry_type(tar::EntryType::Link);
        builder.append_link(&mut link, "b", "a").unwrap();
        let bytes = builder.into_inner().unwrap();

        apply_layer(Cursor::new(bytes), &dir.path().canonicalize().unwrap()).unwrap();

        assert_eq!(std::fs::read(dir.path().join("a")).unwrap(), b"hello");
        assert_eq!(std::fs::read(dir.path().join("b")).unwrap(), b"hello");

        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let a = std::fs::metadata(dir.path().join("a")).unwrap();
            let b = std::fs::metadata(dir.path().join("b")).unwrap();
            assert_eq!(a.ino(), b.ino(), "expected a hard link");
        }
    }

    /// Build a tar holding regular file `a`, then `extra` entries, where each
    /// extra is `(entry type, raw path bytes, link target)`. Raw header bytes
    /// are written directly so unusual paths (absolute, `..`) the builder would
    /// refuse can be crafted.
    fn unusual_tar(extra: &[(tar::EntryType, &[u8], &str)]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(5);
        header.set_mode(0o644);
        header.set_entry_type(tar::EntryType::Regular);
        builder
            .append_data(&mut header, "a", &b"hello"[..])
            .unwrap();
        for (kind, path, target) in extra {
            let mut h = tar::Header::new_gnu();
            h.set_size(0);
            h.set_mode(0o777);
            h.set_entry_type(*kind);
            h.set_link_name(target).unwrap();
            let name = &mut h.as_old_mut().name;
            assert!(path.len() < name.len());
            name.fill(0);
            name[..path.len()].copy_from_slice(path);
            h.set_cksum();
            builder.append(&h, std::io::empty()).unwrap();
        }
        builder.into_inner().unwrap()
    }

    fn unpack_unusual(bytes: Vec<u8>, dest: &Path) {
        // The result does not matter: what matters is that nothing outside
        // `dest` was touched.
        // Canonical parent (tempdirs sit under the `/var` symlink on macOS);
        // `dest` itself is kept as given, even when it is a symlink.
        let dest = match (dest.parent().map(Path::canonicalize), dest.file_name()) {
            (Some(Ok(parent)), Some(name)) => parent.join(name),
            _ => dest.to_path_buf(),
        };
        let _ = apply_layer(std::io::Cursor::new(bytes), &dest);
    }

    #[test]
    fn apply_layer_hardlink_absolute_path_does_not_delete_host_file() {
        let outside = tempfile::tempdir().unwrap();
        let sentinel = outside.path().join("sentinel");
        std::fs::write(&sentinel, b"keep").unwrap();
        let dest = tempfile::tempdir().unwrap();

        let abs = sentinel.to_str().unwrap().as_bytes().to_vec();
        unpack_unusual(
            unusual_tar(&[(tar::EntryType::Link, &abs, "a")]),
            dest.path(),
        );

        assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep");
    }

    #[test]
    fn apply_layer_hardlink_parent_dir_path_does_not_delete_host_file() {
        let root = tempfile::tempdir().unwrap();
        let sentinel = root.path().join("sentinel");
        std::fs::write(&sentinel, b"keep").unwrap();
        let dest = root.path().join("dest");
        std::fs::create_dir(&dest).unwrap();

        unpack_unusual(
            unusual_tar(&[(tar::EntryType::Link, b"../sentinel", "a")]),
            &dest,
        );

        assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep");
    }

    #[test]
    fn apply_layer_hardlink_through_symlinked_parent_does_not_delete_host_file() {
        let outside = tempfile::tempdir().unwrap();
        let sentinel = outside.path().join("sentinel");
        std::fs::write(&sentinel, b"keep").unwrap();
        let dest = tempfile::tempdir().unwrap();

        unpack_unusual(
            unusual_tar(&[
                (
                    tar::EntryType::Symlink,
                    b"out",
                    outside.path().to_str().unwrap(),
                ),
                (tar::EntryType::Link, b"out/sentinel", "a"),
            ]),
            dest.path(),
        );

        assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep");
    }

    #[test]
    fn apply_layer_hardlink_replaces_nested_file_inside_dest() {
        let dest = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dest.path().join("usr/bin")).unwrap();
        std::fs::write(dest.path().join("usr/bin/perl"), b"stale").unwrap();

        unpack_unusual(
            unusual_tar(&[(tar::EntryType::Link, b"./usr/bin/perl", "a")]),
            dest.path(),
        );

        assert_eq!(
            std::fs::read(dest.path().join("usr/bin/perl")).unwrap(),
            b"hello"
        );
    }

    #[test]
    fn apply_layer_hardlink_does_not_remove_existing_directory() {
        let dest = tempfile::tempdir().unwrap();
        std::fs::create_dir(dest.path().join("d")).unwrap();
        std::fs::write(dest.path().join("d").join("inner"), b"keep").unwrap();

        unpack_unusual(
            unusual_tar(&[(tar::EntryType::Link, b"d", "a")]),
            dest.path(),
        );

        assert_eq!(
            std::fs::read(dest.path().join("d").join("inner")).unwrap(),
            b"keep"
        );
    }

    /// Apply `bytes` onto `dest` (errors ignored): `apply_layer` records
    /// each entry's ownership xattr as it unpacks it.
    #[cfg(target_os = "macos")]
    fn unpack_and_xattr_unusual(bytes: Vec<u8>, dest: &Path) {
        unpack_unusual(bytes, dest);
    }

    #[cfg(target_os = "macos")]
    fn has_override_stat(path: &Path) -> bool {
        xattr::get(path, OVERRIDE_STAT).unwrap().is_some()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn layer_ownership_xattr_absolute_path_does_not_touch_host_file() {
        let outside = tempfile::tempdir().unwrap();
        let sentinel = outside.path().join("sentinel");
        std::fs::write(&sentinel, b"keep").unwrap();
        let dest = tempfile::tempdir().unwrap();

        let abs = sentinel.to_str().unwrap().as_bytes().to_vec();
        unpack_and_xattr_unusual(
            unusual_tar(&[(tar::EntryType::Regular, &abs, "a")]),
            dest.path(),
        );

        assert!(!has_override_stat(&sentinel));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn layer_ownership_xattr_parent_dir_path_does_not_touch_host_file() {
        let root = tempfile::tempdir().unwrap();
        let sentinel = root.path().join("sentinel");
        std::fs::write(&sentinel, b"keep").unwrap();
        let dest = root.path().join("dest");
        std::fs::create_dir(&dest).unwrap();

        unpack_and_xattr_unusual(
            unusual_tar(&[(tar::EntryType::Regular, b"../sentinel", "a")]),
            &dest,
        );

        assert!(!has_override_stat(&sentinel));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn layer_ownership_xattr_through_symlinked_parent_does_not_touch_host_file() {
        let outside = tempfile::tempdir().unwrap();
        let sentinel = outside.path().join("sentinel");
        std::fs::write(&sentinel, b"keep").unwrap();
        let dest = tempfile::tempdir().unwrap();

        unpack_and_xattr_unusual(
            unusual_tar(&[
                (
                    tar::EntryType::Symlink,
                    b"out",
                    outside.path().to_str().unwrap(),
                ),
                (tar::EntryType::Regular, b"out/sentinel", "a"),
            ]),
            dest.path(),
        );

        assert!(!has_override_stat(&sentinel));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn layer_ownership_xattr_symlink_leaf_marks_link_not_target() {
        let outside = tempfile::tempdir().unwrap();
        let sentinel = outside.path().join("sentinel");
        std::fs::write(&sentinel, b"keep").unwrap();
        let dest = tempfile::tempdir().unwrap();

        unpack_and_xattr_unusual(
            unusual_tar(&[(tar::EntryType::Symlink, b"link", sentinel.to_str().unwrap())]),
            dest.path(),
        );

        assert!(!has_override_stat(&sentinel));
        // The in-image symlink carries its own ownership metadata.
        let link = dest.path().join("link");
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert!(has_override_stat(&link));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn layer_ownership_xattr_marks_entries_inside_dest() {
        let dest = tempfile::tempdir().unwrap();
        let mut builder = tar::Builder::new(Vec::new());
        let mut dir = tar::Header::new_gnu();
        dir.set_entry_type(tar::EntryType::Directory);
        dir.set_size(0);
        dir.set_mode(0o755);
        dir.set_uid(0);
        dir.set_gid(0);
        builder
            .append_data(&mut dir, "./usr/", std::io::empty())
            .unwrap();
        let mut file = tar::Header::new_gnu();
        file.set_size(5);
        file.set_mode(0o4755);
        file.set_uid(1000);
        file.set_gid(50);
        builder
            .append_data(&mut file, "./usr/tool", &b"hello"[..])
            .unwrap();
        let bytes = builder.into_inner().unwrap();

        unpack_and_xattr_unusual(bytes, dest.path());

        assert_eq!(
            xattr::get(dest.path().join("usr/tool"), OVERRIDE_STAT)
                .unwrap()
                .unwrap(),
            b"1000:50:4755"
        );
        assert_eq!(
            xattr::get(dest.path().join("usr"), OVERRIDE_STAT)
                .unwrap()
                .unwrap(),
            b"0:0:755"
        );
    }

    #[cfg(unix)]
    fn symlink(target: &str, link: &Path) {
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn confined_entry_target_follows_relative_in_image_symlinked_parent() {
        let dest = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dest.path().join("usr/bin")).unwrap();
        std::fs::write(dest.path().join("usr/bin/foo"), b"x").unwrap();
        symlink("usr/bin", &dest.path().join("bin"));

        assert_eq!(
            confined_entry_target(dest.path(), Path::new("./bin/foo")),
            Some(dest.path().join("usr/bin/foo"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn confined_entry_target_roots_absolute_in_image_symlink_at_dest() {
        let dest = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dest.path().join("usr/lib")).unwrap();
        std::fs::write(dest.path().join("usr/lib/libfoo.so"), b"x").unwrap();
        symlink("/usr/lib", &dest.path().join("lib"));

        assert_eq!(
            confined_entry_target(dest.path(), Path::new("lib/libfoo.so")),
            Some(dest.path().join("usr/lib/libfoo.so"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn confined_entry_target_follows_symlink_chain_inside_dest() {
        let dest = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dest.path().join("usr/lib/x")).unwrap();
        std::fs::write(dest.path().join("usr/lib/x/f"), b"x").unwrap();
        // lib -> usr/../usr/lib2, usr/lib2 -> lib: a chain with an in-image `..`.
        symlink("usr/../usr/lib2", &dest.path().join("lib"));
        symlink("lib", &dest.path().join("usr/lib2"));

        assert_eq!(
            confined_entry_target(dest.path(), Path::new("lib/x/f")),
            Some(dest.path().join("usr/lib/x/f"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn confined_entry_target_refuses_symlink_chain_escaping_via_parent_dir() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("sentinel"), b"keep").unwrap();
        let dest = root.path().join("dest");
        std::fs::create_dir_all(dest.join("sub")).unwrap();
        // up -> sub/hop, sub/hop -> ../.. : resolves one level above `dest`.
        symlink("sub/hop", &dest.join("up"));
        symlink("../..", &dest.join("sub/hop"));

        assert_eq!(confined_entry_target(&dest, Path::new("up/sentinel")), None);
    }

    #[cfg(unix)]
    #[test]
    fn confined_entry_target_refuses_symlink_cycle() {
        let dest = tempfile::tempdir().unwrap();
        symlink("self", &dest.path().join("self"));
        symlink("b", &dest.path().join("a"));
        symlink("a", &dest.path().join("b"));

        assert_eq!(
            confined_entry_target(dest.path(), Path::new("self/x")),
            None
        );
        assert_eq!(confined_entry_target(dest.path(), Path::new("a/x")), None);
    }

    #[cfg(unix)]
    #[test]
    fn confined_entry_target_never_returns_dest_itself() {
        let dest = tempfile::tempdir().unwrap();
        for p in ["./", "/", ".", ""] {
            assert_eq!(confined_entry_target(dest.path(), Path::new(p)), None);
        }
    }

    #[cfg(unix)]
    #[test]
    fn apply_layer_hardlink_root_entry_does_not_unlink_symlinked_dest() {
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let dest = root.path().join("dest");
        symlink(real.to_str().unwrap(), &dest);

        unpack_unusual(unusual_tar(&[(tar::EntryType::Link, b"./", "a")]), &dest);

        assert!(std::fs::symlink_metadata(&dest)
            .unwrap()
            .file_type()
            .is_symlink());
    }

    #[cfg(unix)]
    #[test]
    fn apply_layer_hardlink_through_merged_usr_symlink_replaces_file() {
        let dest = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dest.path().join("usr/bin")).unwrap();
        std::fs::write(dest.path().join("usr/bin/perl"), b"stale").unwrap();
        symlink("usr/bin", &dest.path().join("bin"));

        apply_layer(
            std::io::Cursor::new(unusual_tar(&[(tar::EntryType::Link, b"bin/perl", "a")])),
            &dest.path().canonicalize().unwrap(),
        )
        .unwrap();

        assert_eq!(
            std::fs::read(dest.path().join("usr/bin/perl")).unwrap(),
            b"hello"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn layer_ownership_xattr_marks_file_written_through_merged_usr_symlink() {
        let dest = tempfile::tempdir().unwrap();
        let mut builder = tar::Builder::new(Vec::new());
        for dir_path in ["./usr/", "./usr/bin/"] {
            let mut dir = tar::Header::new_gnu();
            dir.set_entry_type(tar::EntryType::Directory);
            dir.set_size(0);
            dir.set_mode(0o755);
            builder
                .append_data(&mut dir, dir_path, std::io::empty())
                .unwrap();
        }
        let mut link = tar::Header::new_gnu();
        link.set_entry_type(tar::EntryType::Symlink);
        link.set_size(0);
        link.set_mode(0o777);
        builder.append_link(&mut link, "./bin", "usr/bin").unwrap();
        let mut file = tar::Header::new_gnu();
        file.set_size(5);
        file.set_mode(0o4755);
        file.set_uid(1000);
        file.set_gid(50);
        builder
            .append_data(&mut file, "./bin/foo", &b"hello"[..])
            .unwrap();
        let bytes = builder.into_inner().unwrap();

        unpack_and_xattr_unusual(bytes, dest.path());

        assert_eq!(
            std::fs::read(dest.path().join("usr/bin/foo")).unwrap(),
            b"hello"
        );
        assert_eq!(
            xattr::get(dest.path().join("usr/bin/foo"), OVERRIDE_STAT)
                .unwrap()
                .unwrap(),
            b"1000:50:4755"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn layer_ownership_xattr_symlink_chain_escape_does_not_touch_host_file() {
        let root = tempfile::tempdir().unwrap();
        let sentinel = root.path().join("sentinel");
        std::fs::write(&sentinel, b"keep").unwrap();
        let dest = root.path().join("dest");
        std::fs::create_dir_all(dest.join("sub")).unwrap();
        symlink("sub/hop", &dest.join("up"));
        symlink("../..", &dest.join("sub/hop"));

        unpack_and_xattr_unusual(
            unusual_tar(&[(tar::EntryType::Regular, b"up/sentinel", "a")]),
            &dest,
        );

        assert!(!has_override_stat(&sentinel));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn layer_ownership_xattr_marks_root_entry_on_real_dest_dir() {
        let dest = tempfile::tempdir().unwrap();
        let mut builder = tar::Builder::new(Vec::new());
        let mut dir = tar::Header::new_gnu();
        dir.set_entry_type(tar::EntryType::Directory);
        dir.set_size(0);
        dir.set_mode(0o755);
        builder
            .append_data(&mut dir, "./", std::io::empty())
            .unwrap();
        let bytes = builder.into_inner().unwrap();

        unpack_and_xattr_unusual(bytes, dest.path());

        assert_eq!(
            xattr::get(dest.path(), OVERRIDE_STAT).unwrap().unwrap(),
            b"0:0:755"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn layer_ownership_xattr_root_entry_skips_symlinked_dest() {
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let dest = root.path().join("dest");
        symlink(real.to_str().unwrap(), &dest);
        let mut builder = tar::Builder::new(Vec::new());
        let mut dir = tar::Header::new_gnu();
        dir.set_entry_type(tar::EntryType::Directory);
        dir.set_size(0);
        dir.set_mode(0o755);
        builder
            .append_data(&mut dir, "./", std::io::empty())
            .unwrap();
        let bytes = builder.into_inner().unwrap();

        unpack_and_xattr_unusual(bytes, &dest);

        assert!(std::fs::symlink_metadata(&dest)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(!has_override_stat(&dest));
        assert!(!has_override_stat(&real));
    }

    #[test]
    fn test_image_ref_parse() {
        let ref1 = ImageRef::parse("alpine").unwrap();
        assert_eq!(ref1.registry, "docker.io");
        assert_eq!(ref1.repository, "library/alpine");
        assert_eq!(ref1.tag, "latest");

        let ref2 = ImageRef::parse("ghcr.io/nanosandboxai/nanosandbox/claude:v1.0").unwrap();
        assert_eq!(ref2.registry, "ghcr.io");
        assert_eq!(ref2.repository, "nanosandboxai/nanosandbox/claude");
        assert_eq!(ref2.tag, "v1.0");

        let ref3 = ImageRef::parse("python:3.12-slim").unwrap();
        assert_eq!(ref3.registry, "docker.io");
        assert_eq!(ref3.repository, "library/python");
        assert_eq!(ref3.tag, "3.12-slim");

        let ref4 = ImageRef::parse("nginx").unwrap();
        assert_eq!(ref4.repository, "library/nginx");
    }

    #[test]
    fn test_image_ref_full_ref() {
        let image_ref = ImageRef::parse("alpine:3.19").unwrap();
        assert_eq!(image_ref.full_ref(), "docker.io/library/alpine:3.19");
    }

    #[test]
    fn cached_pull_needs_the_record_and_every_layer() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let manager = ImageManager::new(temp_dir.path().to_path_buf()).unwrap();
        let image_ref = ImageRef::parse("localhost:5050/test/offline:v1").unwrap();
        assert!(manager.cached_pull(&image_ref).is_none(), "no record yet");

        std::fs::create_dir_all(manager.blobs_dir()).unwrap();
        std::fs::write(manager.blobs_dir().join("aaa"), b"layer").unwrap();
        std::fs::write(
            manager.blobs_dir().join("cfg"),
            br#"{"config":{"Env":["PATH=/usr/bin"]}}"#,
        )
        .unwrap();
        let pulled = PulledImage {
            reference: image_ref.clone(),
            layers: vec!["sha256:aaa".to_string(), "sha256:bbb".to_string()],
            config_digest: "sha256:manifest".to_string(),
            size: 5,
            env: Default::default(),
            image_config_digest: Some("sha256:cfg".to_string()),
        };
        manager.save_manifest(&pulled).unwrap();
        assert!(
            manager.cached_pull(&image_ref).is_none(),
            "a missing layer blob means it is not fully cached"
        );

        std::fs::write(manager.blobs_dir().join("bbb"), b"layer").unwrap();
        let cached = manager.cached_pull(&image_ref).expect("fully cached");
        assert_eq!(cached.layers, pulled.layers);
        assert_eq!(cached.config_digest, "sha256:manifest");
        assert_eq!(cached.env.get("PATH").map(String::as_str), Some("/usr/bin"));
    }

    #[test]
    fn a_start_trusts_a_cached_tag_only_while_it_is_freshly_confirmed() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let manager = ImageManager::new(temp_dir.path().to_path_buf()).unwrap();
        let image_ref = ImageRef::parse("localhost:5050/test/fresh:v1").unwrap();
        let hour = std::time::Duration::from_secs(3600);
        assert!(
            manager.confirmed_cached_pull(&image_ref, hour).is_none(),
            "no record"
        );
        std::fs::create_dir_all(manager.blobs_dir()).unwrap();
        std::fs::write(manager.blobs_dir().join("aaa"), b"layer").unwrap();
        let pulled = PulledImage {
            reference: image_ref.clone(),
            layers: vec!["sha256:aaa".to_string()],
            config_digest: "sha256:manifest".to_string(),
            size: 5,
            env: Default::default(),
            image_config_digest: None,
        };
        manager.save_manifest(&pulled).unwrap();
        let got = manager
            .confirmed_cached_pull(&image_ref, hour)
            .expect("just confirmed");
        assert_eq!(got.config_digest, "sha256:manifest");
        assert!(
            manager
                .confirmed_cached_pull(&image_ref, std::time::Duration::ZERO)
                .is_none(),
            "max age 0 always asks the registry"
        );
    }

    #[tokio::test]
    async fn test_save_manifest_roundtrip() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let manager = ImageManager::new(temp_dir.path().to_path_buf()).unwrap();

        let pulled = PulledImage {
            reference: ImageRef::parse("localhost:5050/test/image:v1").unwrap(),
            layers: vec!["sha256:abc123".to_string(), "sha256:def456".to_string()],
            config_digest: "sha256:config789".to_string(),
            size: 1024,
            env: Default::default(),
            image_config_digest: None,
        };

        manager.save_manifest(&pulled).unwrap();

        // exists() should now return true
        assert!(manager
            .exists("localhost:5050/test/image:v1")
            .await
            .unwrap());

        // list() should return the image
        let images = manager.list().await.unwrap();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].reference.repository, "test/image");
        assert_eq!(images[0].reference.tag, "v1");
        assert_eq!(images[0].size, 1024);
        assert_eq!(images[0].layers.len(), 2);
    }

    #[test]
    fn temp_file_guard_removes_an_unfinished_download() {
        let dir = tempfile::TempDir::new().unwrap();
        let partial = dir.path().join("abc.dl.1");
        let kept = dir.path().join("def.dl.2");
        std::fs::write(&partial, "x").unwrap();
        std::fs::write(&kept, "y").unwrap();
        drop(TempFileGuard::new(partial.clone()));
        let mut g = TempFileGuard::new(kept.clone());
        g.disarm();
        drop(g);
        assert!(
            !partial.exists(),
            "a cancelled download must not leave its temp file"
        );
        assert!(kept.exists());
    }

    #[test]
    fn removal_waits_for_a_pull_holding_the_cache_lock() {
        let dir = tempfile::TempDir::new().unwrap();
        let manager = ImageManager::new(dir.path().to_path_buf()).unwrap();
        let pull = manager.lock_cache_shared().unwrap();
        // Another pull may share it...
        drop(manager.lock_cache_shared().unwrap());
        // ...but a removal may not while the pull runs.
        let busy = manager
            .try_lock_cache_exclusive(std::time::Duration::from_millis(100))
            .unwrap();
        assert!(busy.is_none(), "removal must wait for the pull");
        drop(pull);
        let held = manager
            .try_lock_cache_exclusive(std::time::Duration::from_millis(100))
            .unwrap();
        assert!(held.is_some());
    }

    #[test]
    fn test_verify_blob_sha256_valid() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let blob_path = temp_dir.path().join("testblob");

        let content = b"hello world";
        std::fs::write(&blob_path, content).unwrap();

        // SHA256 of "hello world"
        let expected = "sha256:b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9";
        ImageManager::verify_blob_sha256(&blob_path, expected).unwrap();
    }

    #[test]
    fn test_verify_blob_sha256_invalid() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let blob_path = temp_dir.path().join("testblob");

        std::fs::write(&blob_path, b"hello world").unwrap();

        let wrong_digest =
            "sha256:0000000000000000000000000000000000000000000000000000000000000000";
        let result = ImageManager::verify_blob_sha256(&blob_path, wrong_digest);
        assert!(result.is_err());
        let err_msg = format!("{}", result.unwrap_err());
        assert!(err_msg.contains("integrity check failed"));
    }

    /// One tar entry of a test layer.
    enum T<'a> {
        Dir(&'a str, u32),
        File(&'a str, &'a str, u32),
        Link(&'a str, &'a str),
    }

    /// Store a gzipped test layer as a blob; returns its digest.
    fn put_layer(manager: &ImageManager, name: &str, entries: &[T]) -> String {
        let mut builder = tar::Builder::new(Vec::new());
        for e in entries {
            let mut h = tar::Header::new_gnu();
            match e {
                T::Dir(path, mode) => {
                    h.set_entry_type(tar::EntryType::Directory);
                    h.set_mode(*mode);
                    h.set_size(0);
                    builder.append_data(&mut h, path, std::io::empty()).unwrap();
                }
                T::File(path, body, mode) => {
                    h.set_entry_type(tar::EntryType::Regular);
                    h.set_mode(*mode);
                    h.set_size(body.len() as u64);
                    builder.append_data(&mut h, path, body.as_bytes()).unwrap();
                }
                T::Link(path, target) => {
                    h.set_entry_type(tar::EntryType::Symlink);
                    h.set_size(0);
                    builder.append_link(&mut h, path, target).unwrap();
                }
            }
        }
        let tar = builder.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut gz, &tar).unwrap();
        fs::write(manager.blobs_dir().join(name), gz.finish().unwrap()).unwrap();
        format!("sha256:{name}")
    }

    /// Every path under `root` whose name starts with `.wh.`.
    fn whiteout_files(root: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for e in fs::read_dir(&dir).unwrap().flatten() {
                if e.file_name().to_string_lossy().starts_with(".wh.") {
                    found.push(e.path());
                }
                if e.file_type().unwrap().is_dir() {
                    stack.push(e.path());
                }
            }
        }
        found
    }

    fn lower_and_upper(manager: &ImageManager) -> Vec<String> {
        vec![
            put_layer(
                manager,
                "lower",
                &[
                    T::Dir("a", 0o755),
                    T::File("a/keep", "k", 0o644),
                    T::File("a/gone", "g", 0o644),
                    T::Dir("b", 0o755),
                    T::File("b/x", "x", 0o644),
                    T::Dir("var/lib/apt/lists/auxfiles", 0o755),
                    T::File("ro/inside", "i", 0o644),
                    T::Dir("ro", 0o555),
                ],
            ),
            put_layer(
                manager,
                "upper",
                &[
                    // Whiteouts as Docker writes them: mode 0, unreadable.
                    T::File("a/.wh.gone", "", 0o000),
                    T::File(".wh.b", "", 0o000),
                    T::File("var/lib/apt/lists/.wh.auxfiles", "", 0o000),
                    T::File("ro/added", "a", 0o644),
                    T::File("secret", "s", 0o000),
                ],
            ),
        ]
    }

    #[test]
    fn file_whiteouts_delete_lower_paths_and_are_never_written() {
        let tmp = tempfile::TempDir::new().unwrap();
        let manager = ImageManager::new(tmp.path().join("cache")).unwrap();
        let layers = lower_and_upper(&manager);
        let dest = tmp.path().join("rootfs");
        manager.create_rootfs(&layers, &dest, None).unwrap();

        assert_eq!(fs::read_to_string(dest.join("a/keep")).unwrap(), "k");
        assert!(!dest.join("a/gone").exists(), "file whiteout");
        assert!(!dest.join("b").exists(), "directory whiteout");
        assert!(!dest.join("var/lib/apt/lists/auxfiles").exists());
        assert!(dest.join("var/lib/apt/lists").is_dir());
        assert_eq!(whiteout_files(&dest), Vec::<PathBuf>::new());
        // A later layer writes into a read-only directory of a lower one.
        assert_eq!(fs::read_to_string(dest.join("ro/added")).unwrap(), "a");
        // A mode-0 file stays readable by the host owner.
        assert_eq!(fs::read_to_string(dest.join("secret")).unwrap(), "s");
    }

    #[test]
    fn opaque_whiteout_hides_lower_children_but_keeps_its_own_layer() {
        let tmp = tempfile::TempDir::new().unwrap();
        let manager = ImageManager::new(tmp.path().join("cache")).unwrap();
        let layers = vec![
            put_layer(
                &manager,
                "lower",
                &[
                    T::Dir("d", 0o755),
                    T::File("d/old", "o", 0o644),
                    T::Dir("d/sub", 0o755),
                    T::File("d/sub/old2", "o", 0o644),
                    T::File("other", "x", 0o644),
                ],
            ),
            put_layer(
                &manager,
                "upper",
                &[
                    T::File("d/sub/new", "n", 0o644),
                    T::File("d/.wh..wh..opq", "", 0o000),
                    T::File("d/later", "l", 0o644),
                ],
            ),
        ];
        let dest = tmp.path().join("rootfs");
        manager.create_rootfs(&layers, &dest, None).unwrap();

        assert!(!dest.join("d/old").exists());
        assert!(!dest.join("d/sub/old2").exists());
        assert_eq!(fs::read_to_string(dest.join("d/sub/new")).unwrap(), "n");
        assert_eq!(fs::read_to_string(dest.join("d/later")).unwrap(), "l");
        assert!(dest.join("other").exists());
        assert_eq!(whiteout_files(&dest), Vec::<PathBuf>::new());
    }

    #[test]
    fn malformed_whiteouts_never_delete_outside_their_directory() {
        let tmp = tempfile::TempDir::new().unwrap();
        let bundle = tmp.path().join("bundle");
        fs::create_dir_all(&bundle).unwrap();
        fs::write(bundle.join("sentinel"), "s").unwrap();
        fs::write(tmp.path().join("sentinel"), "s").unwrap();
        let manager = ImageManager::new(tmp.path().join("cache")).unwrap();
        let layers = vec![
            put_layer(
                &manager,
                "lower",
                &[
                    T::File("top", "t", 0o644),
                    T::Dir("d", 0o755),
                    T::File("d/keep", "k", 0o644),
                ],
            ),
            put_layer(
                &manager,
                "upper",
                &[
                    T::File(".wh...", "", 0o000),
                    T::File(".wh..", "", 0o000),
                    T::File(".wh.", "", 0o000),
                    T::File("d/.wh...", "", 0o000),
                    T::File("d/.wh..", "", 0o000),
                    T::File("d/.wh.", "", 0o000),
                    // A whiteout of something no lower layer has: a no-op.
                    T::File("d/.wh.nothing", "", 0o000),
                ],
            ),
        ];
        let dest = bundle.join("rootfs");
        manager.create_rootfs(&layers, &dest, None).unwrap();

        assert_eq!(fs::read_to_string(bundle.join("sentinel")).unwrap(), "s");
        assert_eq!(
            fs::read_to_string(tmp.path().join("sentinel")).unwrap(),
            "s"
        );
        assert_eq!(fs::read_to_string(dest.join("top")).unwrap(), "t");
        assert_eq!(fs::read_to_string(dest.join("d/keep")).unwrap(), "k");
        assert!(!dest.join(".wh..").exists() && !dest.join("d/.wh.").exists());
        assert!(!dest.join("d/nothing").exists() && !dest.join("d/.wh.nothing").exists());
    }

    #[test]
    fn whiteout_names_are_one_plain_component() {
        assert_eq!(whiteout_name("gone"), Some("gone"));
        assert_eq!(whiteout_name(".hidden"), Some(".hidden"));
        for bad in ["", ".", "..", "a/b", "a/", "/a", "../a"] {
            assert_eq!(whiteout_name(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_ownership_kind_follows_cap_setuid_not_the_uid() {
        let status = |caps: &str| format!("Uid:\t0\t0\t0\t0\nCapEff:\t{caps}\n");
        assert_eq!(has_cap_setuid(&status("000001ffffffffff")), Some(true));
        assert_eq!(has_cap_setuid(&status("0000000000000000")), Some(false));
        assert_eq!(has_cap_setuid(&status("00000000a80425db")), Some(true));
        assert_eq!(has_cap_setuid(&status("00000000a804255b")), Some(false));
        assert_eq!(has_cap_setuid("Name:\tx\n"), None);
    }

    /// Linux, unprivileged: image ownership goes into the xattr libkrun's
    /// virtiofs server reads, the host keeps only the server's own access,
    /// and a rootfs copy keeps both.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_unprivileged_keeps_image_ownership_in_xattrs() {
        use std::os::unix::fs::PermissionsExt;
        if !ownership_in_xattrs() {
            eprintln!("SKIPPED: running as root, which records nothing");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        if xattr::set(dir.path(), "user.probe", b"1").is_err() {
            eprintln!("SKIPPED: no user xattrs on this file system");
            return;
        }
        let mut b = tar::Builder::new(Vec::new());
        for (path, kind, mode, uid, gid) in [
            ("etc/", tar::EntryType::Directory, 0o555, 0, 0),
            ("etc/shadow", tar::EntryType::Regular, 0o040, 0, 42),
            ("usr/bin/su", tar::EntryType::Regular, 0o4755, 0, 0),
        ] {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(kind);
            h.set_path(path).unwrap();
            h.set_size(u64::from(kind.is_file()));
            h.set_mode(mode);
            h.set_uid(uid);
            h.set_gid(gid);
            h.set_cksum();
            let body: &[u8] = if kind.is_file() { b"x" } else { b"" };
            b.append(&h, body).unwrap();
        }
        let root = dir.path().canonicalize().unwrap().join("r");
        fs::create_dir(&root).unwrap();
        apply_layer(std::io::Cursor::new(b.into_inner().unwrap()), &root).unwrap();
        let copy = root.with_file_name("copy");
        copy_dir_recursive(&root, &copy).unwrap();
        for tree in [&root, &copy] {
            for (path, value, host) in [
                ("etc", &b"0:0:555"[..], 0o700),
                ("etc/shadow", b"0:42:40", 0o600),
                ("usr/bin/su", b"0:0:4755", 0o600),
            ] {
                let p = tree.join(path);
                let got = xattr::get(&p, OVERRIDE_STAT).unwrap();
                assert_eq!(got.as_deref(), Some(value), "{}", p.display());
                let mode = fs::metadata(&p).unwrap().permissions().mode() & 0o7777;
                assert_eq!(mode, host, "{}", p.display());
            }
        }
    }

    // Fifos, Unix modes and symlinks without privileges exist only on Unix;
    // the Windows variant is below.
    #[cfg(unix)]
    #[test]
    fn the_copy_fallback_keeps_fifos_hard_links_and_ownership() {
        use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
        let tmp = tempfile::TempDir::new().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("ro")).unwrap();
        fs::write(src.join("a"), "x").unwrap();
        fs::hard_link(src.join("a"), src.join("ro/b")).unwrap();
        let fifo = std::ffi::CString::new(src.join("pipe").to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o640) }, 0);
        std::os::unix::fs::symlink("/etc/passwd", src.join("link")).unwrap();
        #[cfg(target_os = "macos")]
        {
            let key = "user.containers.override_stat";
            xattr::set(src.join("link"), key, b"0:0:777").unwrap();
            xattr::set(src.join("ro"), key, b"0:0:555").unwrap();
        }
        fs::set_permissions(src.join("ro"), fs::Permissions::from_mode(0o555)).unwrap();

        // Would hang on the fifo if it were opened.
        let dest = tmp.path().join("dest");
        copy_dir_recursive(&src, &dest).unwrap();

        assert!(fs::symlink_metadata(dest.join("pipe"))
            .unwrap()
            .file_type()
            .is_fifo());
        let a = fs::metadata(dest.join("a")).unwrap();
        let b = fs::metadata(dest.join("ro/b")).unwrap();
        assert_eq!((a.ino(), a.nlink()), (b.ino(), 2), "hard link kept");
        assert_eq!(
            fs::read_link(dest.join("link")).unwrap(),
            Path::new("/etc/passwd")
        );
        assert_eq!(fs::metadata(dest.join("ro")).unwrap().mode() & 0o777, 0o555);
        #[cfg(target_os = "macos")]
        {
            let key = "user.containers.override_stat";
            assert_eq!(
                xattr::get(dest.join("link"), key).unwrap().unwrap(),
                b"0:0:777"
            );
            assert_eq!(
                xattr::get(dest.join("ro"), key).unwrap().unwrap(),
                b"0:0:555"
            );
        }
        fs::set_permissions(dest.join("ro"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(src.join("ro"), fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn the_copy_fallback_copies_files_dirs_links_and_read_only_on_windows() {
        let tmp = tempfile::TempDir::new().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("sub/deeper")).unwrap();
        fs::write(src.join("a"), "x").unwrap();
        fs::write(src.join("sub/deeper/c"), "c").unwrap();
        // A hard link is copied as its own file with the same content.
        fs::hard_link(src.join("a"), src.join("sub/b")).unwrap();
        fs::write(src.join("ro"), "r").unwrap();
        let mut ro = fs::metadata(src.join("ro")).unwrap().permissions();
        ro.set_readonly(true);
        fs::set_permissions(src.join("ro"), ro).unwrap();

        let dest = tmp.path().join("dest");
        copy_dir_recursive(&src, &dest).unwrap();

        assert_eq!(fs::read_to_string(dest.join("a")).unwrap(), "x");
        assert_eq!(fs::read_to_string(dest.join("sub/b")).unwrap(), "x");
        assert_eq!(fs::read_to_string(dest.join("sub/deeper/c")).unwrap(), "c");
        assert!(fs::metadata(dest.join("ro"))
            .unwrap()
            .permissions()
            .readonly());
        fs::write(dest.join("sub/b"), "changed").unwrap();
        assert_eq!(fs::read_to_string(dest.join("a")).unwrap(), "x");

        for root in [&src, &dest] {
            let mut rw = fs::metadata(root.join("ro")).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            rw.set_readonly(false);
            fs::set_permissions(root.join("ro"), rw).unwrap();
        }
    }

    /// What `extracted/` holds, without the publishers' lock file.
    fn cache_names(manager: &ImageManager) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(manager.extracted_dir())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n != ROOTFS_PUBLISH_LOCK)
            .collect();
        names.sort();
        names
    }

    /// A finished build dir as `create_rootfs` leaves it before publishing.
    fn fake_build(extracted: &Path, tag: &str) -> PathBuf {
        let temp = extracted.join(format!("cfg.tmp.{tag}"));
        fs::create_dir_all(temp.join("rootfs")).unwrap();
        fs::write(temp.join("rootfs/who"), tag).unwrap();
        temp
    }

    #[test]
    fn racing_publishers_never_move_a_valid_entry_aside() {
        let tmp = tempfile::TempDir::new().unwrap();
        let manager = ImageManager::new(tmp.path().join("cache")).unwrap();
        let extracted = manager.extracted_dir();
        let entry = extracted.join("cfg");
        // A stale (unstamped) entry from an older version.
        fs::create_dir_all(entry.join("usr")).unwrap();

        publish_rootfs_cache(&fake_build(&extracted, "a"), &entry, &extracted).unwrap();
        publish_rootfs_cache(&fake_build(&extracted, "b"), &entry, &extracted).unwrap();
        assert_eq!(fs::read_to_string(entry.join("rootfs/who")).unwrap(), "a");

        // Many publishers at once over a stale entry: exactly one wins and
        // its entry stays in place.
        remove_tree(&entry).unwrap();
        fs::create_dir_all(entry.join("usr")).unwrap();
        let builds: Vec<_> = (0..8)
            .map(|i| fake_build(&extracted, &i.to_string()))
            .collect();
        std::thread::scope(|scope| {
            for build in &builds {
                let (entry, extracted) = (&entry, &extracted);
                scope.spawn(move || publish_rootfs_cache(build, entry, extracted).unwrap());
            }
        });
        assert!(rootfs_cache_valid(&entry));
        assert!(!entry.join("usr").exists());
        let mut left: Vec<_> = fs::read_dir(&extracted)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            vec![ROOTFS_PUBLISH_LOCK.to_string(), "cfg".to_string()]
        );
        assert!(!entry.join(ROOTFS_BUILD_LOCK).exists());
    }

    #[test]
    fn lock_cache_works_on_every_host_with_shared_exclusive_and_try_modes() {
        let dir = tempfile::TempDir::new().unwrap();
        // The parent directory is created when missing.
        let path = dir.path().join("nested").join("cache.lock");
        let would_block = |r: std::io::Result<File>| {
            r.err().map(|e| e.kind()) == Some(std::io::ErrorKind::WouldBlock)
        };

        let shared = lock_cache(&path, false, false).unwrap();
        // Shared locks coexist (blocking and non-blocking)...
        drop(lock_cache(&path, false, true).unwrap());
        // ...but an exclusive try fails with WouldBlock while one is held.
        assert!(would_block(lock_cache(&path, true, true)));
        drop(shared);

        let exclusive = lock_cache(&path, true, false).unwrap();
        assert!(would_block(lock_cache(&path, false, true)));
        assert!(would_block(lock_cache(&path, true, true)));
        drop(exclusive);
        // Released on drop.
        drop(lock_cache(&path, true, true).unwrap());
    }

    #[test]
    fn prune_keeps_a_rootfs_build_in_progress() {
        let tmp = tempfile::TempDir::new().unwrap();
        let manager = ImageManager::new(tmp.path().join("cache")).unwrap();
        let build = fake_build(&manager.extracted_dir(), "live");
        let lock = lock_cache(&build.join(ROOTFS_BUILD_LOCK), true, false).unwrap();
        manager.prune(true).unwrap();
        assert!(build.join("rootfs/who").exists(), "running build kept");
        drop(lock);
        // Not locked yet but young (a create between mkdir and its lock).
        manager.prune(false).unwrap();
        assert!(build.join("rootfs/who").exists(), "young build kept");
        // Old and unlocked: abandoned.
        let old = filetime::FileTime::from_unix_time(1_000_000_000, 0);
        filetime::set_file_times(&build, old, old).unwrap();
        manager.prune(false).unwrap();
        assert!(!build.exists(), "abandoned build removed");
    }

    /// Where symlinks can be made (Unix; Windows elevated or in Developer
    /// Mode) the symlink is unpacked and the whiteouts skip it; where they
    /// can't (Windows otherwise; a rootfs there is an ext4 image) the layer
    /// is refused. Either way the outside file is untouched.
    #[test]
    fn whiteouts_never_reach_through_a_symlink() {
        let tmp = tempfile::TempDir::new().unwrap();
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("victim"), "v").unwrap();
        let manager = ImageManager::new(tmp.path().join("cache")).unwrap();
        let layers = vec![
            put_layer(
                &manager,
                "lower",
                &[T::Link("esc", outside.to_str().unwrap())],
            ),
            put_layer(
                &manager,
                "upper",
                &[
                    T::File("esc/.wh.victim", "", 0o000),
                    T::File("esc/.wh..wh..opq", "", 0o000),
                ],
            ),
        ];
        let dest = tmp.path().join("rootfs");
        let made = manager.create_rootfs(&layers, &dest, None);
        // Where this process may make symlinks (Unix; Windows elevated or in
        // Developer Mode, as CI runners are) the link is unpacked and the
        // whiteouts through it are skipped; elsewhere on Windows the link
        // itself can't be made and the unpack fails. Either way nothing
        // outside the root is touched.
        if can_make_symlinks(tmp.path()) {
            made.unwrap();
            let esc = fs::symlink_metadata(dest.join("esc")).unwrap();
            assert!(esc.file_type().is_symlink(), "the link was unpacked");
        } else {
            assert!(
                matches!(made, Err(Error::LayerExtractionFailed(_))),
                "{made:?}"
            );
        }
        assert_eq!(fs::read_to_string(outside.join("victim")).unwrap(), "v");
    }

    /// Whether this process may create a symlink (always on Unix; on Windows
    /// only elevated or with Developer Mode on).
    fn can_make_symlinks(scratch: &Path) -> bool {
        let link = scratch.join("symlink-probe");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(scratch, &link);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir(scratch, &link);
        let ok = made.is_ok();
        let _ = fs::remove_dir(&link).or_else(|_| fs::remove_file(&link));
        ok
    }

    // The golden-rootfs cache serves directory rootfs boots, which Windows
    // never makes (it always boots an ext4 disk image: `sandbox.rs`); the
    // build lock held inside the build dir also blocks its rename there.
    #[cfg(unix)]
    #[test]
    fn rootfs_cache_is_built_once_then_cloned() {
        let tmp = tempfile::TempDir::new().unwrap();
        let manager = ImageManager::new(tmp.path().join("cache")).unwrap();
        let layers = lower_and_upper(&manager);
        let digest = "sha256:cfgdigest";

        let first = tmp.path().join("one");
        manager
            .create_rootfs(&layers, &first, Some(digest))
            .unwrap();
        let entry = manager.extracted_dir().join("cfgdigest");
        assert!(rootfs_cache_valid(&entry));
        assert_eq!(whiteout_files(&entry.join("rootfs")), Vec::<PathBuf>::new());
        // Only the entry: no temp dir left over.
        assert_eq!(cache_names(&manager), vec!["cfgdigest".to_string()]);

        // The sandbox changes its rootfs: the cache stays pristine.
        fs::write(first.join("a/keep"), "changed").unwrap();
        fs::write(first.join("new-file"), "n").unwrap();

        // With the layer blobs gone, only the clone path can succeed.
        for layer in &layers {
            fs::remove_file(
                manager
                    .blobs_dir()
                    .join(layer.trim_start_matches("sha256:")),
            )
            .unwrap();
        }
        let second = tmp.path().join("two");
        fs::create_dir_all(&second).unwrap();
        manager
            .create_rootfs(&layers, &second, Some(digest))
            .unwrap();
        assert_eq!(fs::read_to_string(second.join("a/keep")).unwrap(), "k");
        assert!(!second.join("new-file").exists());
        assert!(!second.join("a/gone").exists());
        assert_eq!(fs::read_to_string(second.join("secret")).unwrap(), "s");

        #[cfg(target_os = "macos")]
        {
            let stat = xattr::get(second.join("secret"), "user.containers.override_stat")
                .unwrap()
                .unwrap();
            assert_eq!(stat, b"0:0:0", "the guest still sees mode 0");
        }
    }

    // Unix only, as `rootfs_cache_is_built_once_then_cloned`.
    #[cfg(unix)]
    #[test]
    fn a_stale_rootfs_cache_entry_is_rebuilt() {
        let tmp = tempfile::TempDir::new().unwrap();
        let manager = ImageManager::new(tmp.path().join("cache")).unwrap();
        let layers = lower_and_upper(&manager);
        // The old layout: the tree itself at extracted/<digest>, whiteouts kept.
        let entry = manager.extracted_dir().join("cfgdigest");
        fs::create_dir_all(entry.join("a")).unwrap();
        fs::write(entry.join("a/.wh.gone"), "").unwrap();

        let dest = tmp.path().join("rootfs");
        manager
            .create_rootfs(&layers, &dest, Some("sha256:cfgdigest"))
            .unwrap();
        assert!(rootfs_cache_valid(&entry));
        assert!(!entry.join("a").exists(), "old layout replaced");
        assert_eq!(fs::read_to_string(dest.join("a/keep")).unwrap(), "k");
        assert_eq!(whiteout_files(&dest), Vec::<PathBuf>::new());
        assert_eq!(cache_names(&manager), vec!["cfgdigest".to_string()]);
    }

    #[test]
    fn a_failed_rootfs_cache_build_leaves_nothing_behind() {
        let tmp = tempfile::TempDir::new().unwrap();
        let manager = ImageManager::new(tmp.path().join("cache")).unwrap();
        let mut layers = lower_and_upper(&manager);
        // A corrupt layer after the good ones: extraction fails mid-way.
        let mut corrupt = vec![0x1f, 0x8b];
        corrupt.extend_from_slice(&[0xff; 64]);
        fs::write(manager.blobs_dir().join("corrupt"), corrupt).unwrap();
        layers.push("sha256:corrupt".to_string());

        let dest = tmp.path().join("rootfs");
        let err = manager
            .create_rootfs(&layers, &dest, Some("sha256:cfgdigest"))
            .unwrap_err();
        assert!(err.to_string().contains("corrupt"), "{err}");
        assert_eq!(cache_names(&manager), Vec::<String>::new());

        // A missing blob fails before anything is written.
        layers.pop();
        layers.push("sha256:missing".to_string());
        assert!(manager
            .create_rootfs(&layers, &dest, Some("sha256:cfgdigest"))
            .is_err());
        assert_eq!(cache_names(&manager), Vec::<String>::new());
    }

    /// Root filesystem timing (manual): first create (extract + build the
    /// rootfs cache) and second create (clone from the cache) of one image,
    /// with the image cache in `NANOSB_TIMING_CACHE` (a scratch dir, never
    /// `~/.nanosandbox`).
    ///
    /// ```bash
    /// NANOSB_TIMING_CACHE=/tmp/x NANOSB_TIMING_IMAGE=python:3.12-slim \
    ///   cargo test --release -p runtime --lib rootfs_timing -- --ignored --nocapture
    /// ```
    #[tokio::test]
    #[ignore = "manual timing: needs NANOSB_TIMING_CACHE and the network"]
    async fn rootfs_timing() {
        let cache =
            PathBuf::from(std::env::var("NANOSB_TIMING_CACHE").expect("NANOSB_TIMING_CACHE"));
        let image =
            std::env::var("NANOSB_TIMING_IMAGE").unwrap_or_else(|_| "alpine:3.19".to_string());
        let manager = ImageManager::new(cache.clone()).unwrap();
        let start = Instant::now();
        let pulled = manager.pull(&image).await.unwrap();
        println!(
            "pull {image}: {:?} ({} layers, {} bytes)",
            start.elapsed(),
            pulled.layers.len(),
            pulled.size
        );
        for run in 1..=2 {
            let dest = cache.join(format!("timing-rootfs-{run}"));
            let start = Instant::now();
            manager
                .create_rootfs(&pulled.layers, &dest, Some(&pulled.config_digest))
                .unwrap();
            println!("create {run}: {:?}", start.elapsed());
            let mut whiteouts = 0;
            let mut stack = vec![dest.clone()];
            while let Some(dir) = stack.pop() {
                for e in fs::read_dir(&dir).unwrap().flatten() {
                    if e.file_name().to_string_lossy().starts_with(".wh.") {
                        whiteouts += 1;
                    }
                    if e.file_type().unwrap().is_dir() {
                        stack.push(e.path());
                    }
                }
            }
            println!("create {run}: {whiteouts} whiteout files left");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_vm_is_known_in_a_list_of_commands() {
        let vm = b"/sbin/launchd\n/My Home/bin/nanosb internal-boot-vm\nps -ax\n";
        assert!(lists_a_vm(vm));
        assert!(lists_a_vm(b"/h/bin/nanosb-runtime internal-boot-vm  \n"));
        assert!(lists_a_vm(b"/My Home/bin/nanosb __supervise web {}\n"));
        assert!(lists_a_vm(b"/h/bin/nanosb-runtime __supervise web {}\n"));
        assert!(!lists_a_vm(b"/sbin/launchd\ngrep internal-boot-vm x\n"));
    }

    /// `prune` keeps the bundle of a sandbox that runs, however old it is, and one
    /// it can't tell about.
    #[test]
    fn only_a_bundle_whose_sandbox_is_over_is_an_orphan() {
        let home = tempfile::TempDir::new().unwrap();
        let manager = ImageManager::new(home.path().to_path_buf()).unwrap();
        let bundles = home.path().join("bundles");
        let sandbox = home.path().join("sandboxes/web");
        std::fs::create_dir_all(&sandbox).unwrap();
        let state = |state: &str, supervisor: u32| {
            let state = format!(r#"{{"state":"{state}","supervisor_pid":{supervisor}}}"#);
            std::fs::write(sandbox.join("state.json"), state).unwrap();
        };
        let elsewhere = std::cell::Cell::new(false);
        let orphans = || {
            let now = std::time::Duration::ZERO;
            let sandboxes = sandbox.parent().unwrap();
            let mut names: Vec<String> =
                orphaned_bundles(&bundles, sandboxes, now, &|| elsewhere.get())
                    .iter()
                    .map(|b| b.file_name().unwrap().to_string_lossy().into_owned())
                    .collect();
            names.sort();
            names
        };
        let runs = crate::oci::OciBundle::create(&bundles, "runs").unwrap();
        let over = crate::oci::OciBundle::create(&bundles, "over").unwrap();
        std::fs::write(over.path.join("file"), "12345").unwrap();
        drop(over);
        std::fs::create_dir(bundles.join("earlier")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));

        state("running", std::process::id());
        assert_eq!(orphans(), ["over"]);
        // It was killed.
        state("running", i32::MAX as u32);
        assert_eq!(orphans(), ["earlier", "over"]);
        std::fs::write(sandbox.join("state.json"), "{").unwrap();
        assert_eq!(orphans(), ["over"]);
        state("stopped", 0);
        let vm = nanosb_platform::sys::lock_exclusive(&sandbox.join("vm.lock")).unwrap();
        assert_eq!(orphans(), ["over"]);
        drop(vm);
        assert_eq!(orphans(), ["earlier", "over"]);
        // A sandbox runs whose folder is not here.
        elsewhere.set(true);
        assert_eq!(orphans(), ["over"]);
        elsewhere.set(false);
        // They are young.
        manager.prune(true).unwrap();
        assert!(bundles.join("over").exists());
        #[cfg(unix)]
        {
            let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
            for name in ["runs", "over", "earlier"] {
                let dir = std::fs::File::open(bundles.join(name)).unwrap();
                dir.set_modified(old).unwrap();
            }
            // (Another VM of this computer keeps the earlier one.)
            let pruned = manager.prune(false).unwrap();
            assert!([1, 2].contains(&pruned.orphaned_bundles));
            assert_eq!(pruned.orphaned_bundles_bytes, 5);
            assert!(!bundles.join("over").exists() && runs.path.exists());
        }
        let path = runs.path.clone();
        runs.remove().unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn test_prune_removes_tars_and_temps() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let manager = ImageManager::new(temp_dir.path().to_path_buf()).unwrap();
        let blobs_dir = manager.blobs_dir();

        // Create mock files
        std::fs::write(blobs_dir.join("abc123.tar"), "decompressed").unwrap();
        std::fs::write(blobs_dir.join("def456.tar"), "decompressed2").unwrap();
        std::fs::write(blobs_dir.join("abc123.dl.12345"), "partial download").unwrap();
        std::fs::write(blobs_dir.join("abc123"), "compressed blob").unwrap();

        let result = manager.prune(false).unwrap();

        assert_eq!(result.decompressed_tars, 2);
        assert_eq!(result.stale_temps, 1);
        // Compressed blob should still exist
        assert!(blobs_dir.join("abc123").exists());
        // Tars and temps should be gone
        assert!(!blobs_dir.join("abc123.tar").exists());
        assert!(!blobs_dir.join("def456.tar").exists());
        assert!(!blobs_dir.join("abc123.dl.12345").exists());
    }

    #[test]
    fn test_prune_preserves_blobs_by_default() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let manager = ImageManager::new(temp_dir.path().to_path_buf()).unwrap();
        let blobs_dir = manager.blobs_dir();

        std::fs::write(blobs_dir.join("abc123"), "compressed blob").unwrap();

        let result = manager.prune(false).unwrap();

        assert_eq!(result.blobs, 0);
        assert!(blobs_dir.join("abc123").exists());
    }

    /// A sandbox has its root's path before its VM opens the disk, and a restart in place
    /// opens it again: `--all` leaves it until the sandbox is over.
    #[test]
    fn prune_all_keeps_the_root_disk_of_a_sandbox() {
        let home = tempfile::TempDir::new().unwrap();
        let manager = ImageManager::new(home.path().to_path_buf()).unwrap();
        std::fs::create_dir_all(manager.ext4_dir()).unwrap();
        let disk = |name: &str| {
            let disk = manager.ext4_dir().join(name);
            std::fs::write(&disk, "disk").unwrap();
            disk
        };
        let (mine, other) = (disk("mine.ext4"), disk("other.ext4"));
        let bundles = home.path().join("bundles");
        let bundle = crate::oci::OciBundle::create(&bundles, "web").unwrap();
        bundle.has_root_disk(&mine).unwrap();
        manager.prune(true).unwrap();
        assert!(mine.exists() && !other.exists());
        // Its process was killed: the bundle stays for an hour, the disk does not.
        drop(bundle);
        manager.prune(true).unwrap();
        assert!(!mine.exists() && bundles.join("web").exists());
    }

    #[test]
    fn test_prune_all_clears_everything() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let manager = ImageManager::new(temp_dir.path().to_path_buf()).unwrap();
        let blobs_dir = manager.blobs_dir();

        // Create blob + tar + manifest
        std::fs::write(blobs_dir.join("abc123"), "compressed blob").unwrap();
        std::fs::write(blobs_dir.join("abc123.tar"), "decompressed").unwrap();

        let pulled = PulledImage {
            reference: ImageRef::parse("test:latest").unwrap(),
            layers: vec!["sha256:abc123".to_string()],
            config_digest: "sha256:cfg".to_string(),
            size: 100,
            env: Default::default(),
            image_config_digest: None,
        };
        manager.save_manifest(&pulled).unwrap();

        let result = manager.prune(true).unwrap();

        // Everything should be removed
        assert!(result.blobs > 0);
        assert!(result.decompressed_tars > 0);
        assert!(result.manifests > 0);
        assert!(!blobs_dir.join("abc123").exists());
        assert!(!blobs_dir.join("abc123.tar").exists());
    }
}
