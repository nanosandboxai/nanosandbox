//! Disk-image root filesystems (WIN-29, WIN-30).
//!
//! In disk mode an OCI image boots from ext4 disk images instead of an
//! extracted directory. Windows always uses it (a Linux root cannot live as
//! files on NTFS); macOS and Linux use it for OCI sandboxes too, so the disk
//! quota is a hard limit (the writable disk's size) and snapshots copy one
//! file:
//!
//! - **base** (WIN-29): one read-only ext4 image per OCI image config digest,
//!   built in user space from the cached layer blobs with `nanosb-ext4` and
//!   shared by every sandbox of that image
//!   (`<nanosb home>/ext4/<digest>.ext4`);
//! - **writable disk** (WIN-30): one sparse ext4 file per sandbox; the guest
//!   stacks it over the base with overlayfs (`exec-agent boot`), so writes
//!   never touch the base. Deleting it resets the sandbox root
//!   (`fresh_rootfs`). It has a journal: the VM process can go at any
//!   moment (Kill, a crash, a host power loss) with the guest's writes half
//!   way out, and only a journal makes the next mount see all or nothing of
//!   each change. One made before that is rebuilt with one at its next start
//!   ([`add_journal`]).
//!
//! Images are built with `nanosb-ext4`, in user space on every host OS.

use std::path::{Path, PathBuf};

/// Directory of the cached base images under the nanosb home.
pub const EXT4_DIR: &str = "ext4";

/// Smallest base image: room for an empty image's metadata plus slack.
const MIN_BASE_BYTES: u64 = 256 << 20;

/// Default size of a sandbox's writable disk when no disk quota is set.
/// The file is sparse: only written blocks use host disk space.
pub const DEFAULT_WRITABLE_DISK_MB: u64 = 16 * 1024;

/// Smallest writable disk accepted (the ext4 metadata alone needs a few MiB).
pub const MIN_WRITABLE_DISK_MB: u64 = 64;

/// The hex part of a `sha256:<hex>` digest (or the input, if it has no
/// algorithm prefix). Rejects anything that is not plain lowercase hex, so
/// the value is safe as a file name.
pub fn digest_hex(digest: &str) -> Option<&str> {
    let hex = digest.split_once(':').map_or(digest, |(_, h)| h);
    (!hex.is_empty()
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    .then_some(hex)
}

/// Path of the base image for the OCI image config `digest`.
pub fn base_image_path(cache_dir: &Path, digest: &str) -> Option<PathBuf> {
    digest_hex(digest).map(|h| cache_dir.join(EXT4_DIR).join(format!("{h}.ext4")))
}

/// First size to try for a base image built from layer blobs totalling
/// `compressed_bytes`: layers compress about 3:1, so 6x leaves room for the
/// file system's metadata; sparse, so unused space costs nothing. Rounded up
/// to whole MiB.
pub fn initial_base_size(compressed_bytes: u64) -> u64 {
    let want = compressed_bytes
        .saturating_mul(6)
        .saturating_add(64 << 20)
        .max(MIN_BASE_BYTES);
    want.div_ceil(1 << 20) << 20
}

/// Size in bytes of a sandbox's writable disk for a disk quota of
/// `quota_mb` (0 = no quota: [`DEFAULT_WRITABLE_DISK_MB`]).
pub fn writable_disk_bytes(quota_mb: u64) -> u64 {
    let mb = if quota_mb == 0 {
        DEFAULT_WRITABLE_DISK_MB
    } else {
        quota_mb.max(MIN_WRITABLE_DISK_MB)
    };
    mb << 20
}

pub use build::{
    add_journal, build_base_image, create_boot_disk, create_writable_disk,
    make_spare_writable_disk, take_spare_writable_disk,
};

/// The spare empty writable disk of `bytes` kept in `dir`. Every empty
/// writable disk of a size is the same file, and building one costs about
/// 16 ms per GiB (a 16 GiB disk: ~0.3 s), so one is built ahead of time
/// and a sandbox start renames it into place.
pub fn spare_writable_disk_path(dir: &Path, bytes: u64) -> PathBuf {
    dir.join(format!("spare-rw-{}m.ext4", bytes >> 20))
}

/// Where a writable disk that can't be read any more is kept, beside it.
pub const DAMAGED_DISK: &str = "rw-damaged.ext4";

/// Copy a sandbox disk, keeping it sparse (snapshots, WIN-31).
pub use nanosb_ext4::copy_sparse as copy_disk;

/// The allocated ranges of a sandbox disk (snapshot hashing, WIN-31).
pub use nanosb_ext4::data_ranges as disk_data_ranges;

mod build {
    use super::*;
    use crate::error::{Error, Result};
    use nanosb_ext4::{ImageBuilder, ImageOptions, Metadata};
    use tracing::{debug, info, warn};

    fn ext4_err(what: &str, e: nanosb_ext4::Error) -> Error {
        Error::LayerExtractionFailed(format!("{what}: {e}"))
    }

    /// The base image for `config_digest`, built from `layers` (digests of
    /// the layer blobs in `blobs_dir`, in order) on first use. Concurrent
    /// callers wait for one build (a lock file next to the image).
    pub fn build_base_image(
        cache_dir: &Path,
        blobs_dir: &Path,
        layers: &[String],
        config_digest: &str,
    ) -> Result<PathBuf> {
        let out = base_image_path(cache_dir, config_digest).ok_or_else(|| {
            Error::InvalidConfig(format!("bad image config digest {config_digest:?}"))
        })?;
        if out.is_file() {
            debug!("ext4 base image cache hit: {}", out.display());
            return Ok(out);
        }
        let dir = out.parent().expect("base image path has a parent");
        std::fs::create_dir_all(dir)?;
        let _lock = nanosb_platform::sys::lock_exclusive(&out.with_extension("lock"))?;
        if out.is_file() {
            return Ok(out);
        }
        let mut paths = Vec::with_capacity(layers.len());
        let mut compressed = 0u64;
        for l in layers {
            let hex = digest_hex(l)
                .ok_or_else(|| Error::InvalidConfig(format!("bad layer digest {l:?}")))?;
            let p = blobs_dir.join(hex);
            let len = std::fs::metadata(&p)
                .map_err(|e| {
                    Error::LayerExtractionFailed(format!("layer blob {}: {e}", p.display()))
                })?
                .len();
            compressed += len;
            paths.push(p);
        }
        let started = std::time::Instant::now();
        let tmp = out.with_extension(format!("ext4.tmp.{}", std::process::id()));
        let mut size = initial_base_size(compressed);
        let mut attempt = 0;
        let stats = loop {
            attempt += 1;
            let mut opts = ImageOptions::new(size);
            opts.label = b"nanosb-base".to_vec();
            match nanosb_ext4::build_image(&paths, &tmp, opts, Some(dir)) {
                Ok(stats) => break stats,
                Err(
                    e @ (nanosb_ext4::Error::NoSpace { .. } | nanosb_ext4::Error::NoInodes { .. }),
                ) if attempt < 4 => {
                    warn!("ext4 base image of {size} bytes too small ({e}); retrying larger");
                    let _ = std::fs::remove_file(&tmp);
                    size *= 2;
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(ext4_err("build ext4 base image", e));
                }
            }
        };
        std::fs::rename(&tmp, &out).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })?;
        info!(
            "built ext4 base image {} from {} layers in {} ms ({} of {} blocks free)",
            out.display(),
            layers.len(),
            started.elapsed().as_millis(),
            stats.free_blocks,
            stats.blocks_count
        );
        Ok(out)
    }

    /// A writable disk of `bytes`: with a journal, whatever kills its VM.
    fn writable_options(bytes: u64) -> ImageOptions {
        let mut opts = ImageOptions::new(bytes);
        opts.label = b"nanosb-rw".to_vec();
        opts.journal = true;
        opts
    }

    /// Host disk space to leave free when a disk is rebuilt.
    const REBUILD_SPARE_BYTES: u64 = 512 << 20;

    /// Give the writable disk at `path` a journal if it was made without
    /// one, by copying its files into a new disk of the same size: earlier
    /// kills may have left it inconsistent, so nothing but its directory tree
    /// is trusted. Files that tree can no longer read are dropped (and
    /// logged). A disk with nothing left to read is set aside
    /// ([`DAMAGED_DISK`]) and the start fails, saying so: the next one begins
    /// with a new disk. With no room for the copy the old disk stays as it is.
    pub fn add_journal(id: &str, path: &Path) -> Result<()> {
        let damaged = |why: String| {
            let aside = path.with_file_name(DAMAGED_DISK);
            if let Err(e) = std::fs::rename(path, &aside) {
                return Error::from(e);
            }
            Error::SandboxCreationFailed(format!(
                "the disk of sandbox '{id}' is damaged and can't be read ({why}); it was kept as {}. Start the sandbox again to begin with a new disk: its project and agent state are not on it.",
                aside.display()
            ))
        };
        match nanosb_ext4::has_journal(path) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(nanosb_ext4::Error::Corrupt(why)) => return Err(damaged(why)),
            Err(e) => return Err(ext4_err("writable disk", e)),
        }
        let bytes = std::fs::metadata(path)?.len();
        let used = nanosb_platform::sparse::data_bytes(path)?;
        let free = nanosb_platform::sys::disk_free_bytes(path.parent().unwrap_or(path));
        if free.is_some_and(|f| f < used + REBUILD_SPARE_BYTES) {
            warn!(
                "sandbox '{id}': no room to rebuild its disk with a journal ({} MiB needed); a kill may still damage it",
                (used + REBUILD_SPARE_BYTES) >> 20
            );
            return Ok(());
        }
        let started = std::time::Instant::now();
        let tmp = path.with_extension("rebuild.ext4");
        let _ = std::fs::remove_file(&tmp);
        let report = match nanosb_ext4::rebuild_image(path, &tmp, writable_options(bytes)) {
            Ok(r) => r,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                if let nanosb_ext4::Error::Corrupt(why) = e {
                    return Err(damaged(why));
                }
                warn!("sandbox '{id}': its disk was not rebuilt with a journal: {e}");
                return Ok(());
            }
        };
        // The sandbox's own files are all under `upper`: keep the old disk
        // rather than start without any of them.
        if report.lost.iter().any(|p| p == b"/upper") {
            let _ = std::fs::remove_file(&tmp);
            return Err(damaged("its files are gone".into()));
        }
        std::fs::rename(&tmp, path)?;
        if !report.lost.is_empty() {
            let names: Vec<_> = report
                .lost
                .iter()
                .take(20)
                .map(|p| String::from_utf8_lossy(p).into_owned())
                .collect();
            warn!(
                "sandbox '{id}': its disk was damaged when its VM was killed; {} files could not be read and were dropped: {}",
                report.lost.len(),
                names.join(", ")
            );
        }
        info!(
            "sandbox '{id}': disk rebuilt with a journal ({} entries, {} ms)",
            report.copied,
            started.elapsed().as_millis()
        );
        Ok(())
    }

    /// An empty ext4 file system of `bytes` (sparse, with a journal) at `path`.
    pub fn create_writable_disk(path: &Path, bytes: u64) -> Result<()> {
        let tmp = path.with_extension("tmp");
        let b = ImageBuilder::create(&tmp, writable_options(bytes))
            .map_err(|e| ext4_err("create disk", e))?;
        b.finish().map_err(|e| ext4_err("create disk", e))?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Move the spare empty writable disk of `bytes` from `spare_dir` to
    /// `path`. False when there is none (or it is not on `path`'s volume):
    /// the caller builds the disk itself.
    pub fn take_spare_writable_disk(spare_dir: &Path, bytes: u64, path: &Path) -> bool {
        let spare = super::spare_writable_disk_path(spare_dir, bytes);
        if !std::fs::metadata(&spare).is_ok_and(|m| m.len() == bytes) {
            return false;
        }
        if !nanosb_ext4::has_journal(&spare).unwrap_or(false) {
            // Made by an earlier version.
            let _ = std::fs::remove_file(&spare);
            return false;
        }
        std::fs::rename(&spare, path).is_ok()
    }

    /// Build the spare empty writable disk of `bytes` in `spare_dir` if
    /// there is none. Built under a unique name and renamed when complete,
    /// so a killed build never leaves a partial spare; leftovers of such
    /// builds older than ten minutes are removed.
    pub fn make_spare_writable_disk(spare_dir: &Path, bytes: u64) -> Result<()> {
        let spare = super::spare_writable_disk_path(spare_dir, bytes);
        if spare.exists() {
            return Ok(());
        }
        std::fs::create_dir_all(spare_dir)?;
        if let Ok(entries) = std::fs::read_dir(spare_dir) {
            for e in entries.flatten() {
                let stale = e.file_name().to_string_lossy().contains(".partial-")
                    && e.metadata()
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age.as_secs() > 600);
                if stale {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = spare.with_extension(format!("partial-{}-{n}", std::process::id()));
        let built = ImageBuilder::create(&tmp, writable_options(bytes))
            .and_then(|b| b.finish())
            .map_err(|e| ext4_err("spare disk", e));
        if let Err(e) = built {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        std::fs::rename(&tmp, &spare).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })?;
        Ok(())
    }

    /// Size of the per-boot disk: the agent plus metadata.
    const BOOT_DISK_BYTES: u64 = 32 << 20;

    /// The per-boot root disk: the exec agent at `/.nanosb/exec-agent`
    /// (mode 0755, so no host exec bit is needed) and the mount points the
    /// guest init and `exec-agent boot` use. Replaced on every boot, so the
    /// agent always matches the host.
    pub fn create_boot_disk(path: &Path, agent: &Path) -> Result<()> {
        let mut src = std::fs::File::open(agent).map_err(|e| {
            Error::SandboxCreationFailed(format!("exec agent {}: {e}", agent.display()))
        })?;
        let tmp = path.with_extension("tmp");
        let mut opts = ImageOptions::new(BOOT_DISK_BYTES);
        opts.label = b"nanosb-boot".to_vec();
        let mut b = ImageBuilder::create(&tmp, opts).map_err(|e| ext4_err("boot disk", e))?;
        let dir = Metadata::with_mode(0o755);
        for d in [
            "/.nanosb",
            "/.nanosb/lower",
            "/.nanosb/rw",
            "/.nanosb/root",
            "/dev",
            "/proc",
            "/sys",
            "/tmp",
            "/etc",
            "/run",
            "/root",
        ] {
            b.add_dir(d, &dir).map_err(|e| ext4_err("boot disk", e))?;
        }
        b.add_file("/.nanosb/exec-agent", &Metadata::with_mode(0o755), &mut src)
            .map_err(|e| ext4_err("boot disk", e))?;
        b.finish().map_err(|e| ext4_err("boot disk", e))?;
        // Replacing an existing file: the previous boot's disk is closed by now.
        let _ = std::fs::remove_file(path);
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_hex_accepts_sha256_and_rejects_paths() {
        assert_eq!(digest_hex("sha256:abc123"), Some("abc123"));
        assert_eq!(digest_hex("abc123"), Some("abc123"));
        assert_eq!(digest_hex("sha256:"), None);
        assert_eq!(digest_hex("sha256:../x"), None);
        assert_eq!(digest_hex("sha256:ABC"), None);
        assert_eq!(digest_hex(r"sha256:a\b"), None);
    }

    #[test]
    fn base_image_path_is_under_the_ext4_dir() {
        let p = base_image_path(Path::new("home"), "sha256:00ff").unwrap();
        assert_eq!(p, Path::new("home").join("ext4").join("00ff.ext4"));
        assert!(base_image_path(Path::new("home"), "sha256:..").is_none());
    }

    #[test]
    fn base_size_has_a_floor_and_grows_with_the_layers() {
        assert_eq!(initial_base_size(0), MIN_BASE_BYTES);
        let big = initial_base_size(1 << 30);
        assert!(big >= 6 << 30);
        assert_eq!(big % (1 << 20), 0);
    }

    #[test]
    fn the_spare_writable_disk_is_named_by_its_size() {
        let p = spare_writable_disk_path(Path::new("/h/ext4"), 16 << 30);
        assert_eq!(p, Path::new("/h/ext4/spare-rw-16384m.ext4"));
    }

    #[test]
    fn writable_disk_follows_the_quota() {
        assert_eq!(writable_disk_bytes(0), DEFAULT_WRITABLE_DISK_MB << 20);
        assert_eq!(writable_disk_bytes(2048), 2048 << 20);
        assert_eq!(writable_disk_bytes(1), MIN_WRITABLE_DISK_MB << 20);
    }
}
