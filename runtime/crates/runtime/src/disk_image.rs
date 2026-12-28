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
//!   moment (Kill, a crash) with the guest's writes half way out, and only a
//!   journal makes the next mount see all or nothing of each change.
//!
//! The host writes these images. Of one a guest has written it reads only fixed
//! fields of the superblock, the size (`OwnDisk::size`, up to a limit) and the
//! UUID: the content is the guest's to choose. A damaged disk is the guest
//! kernel's to find; it fails the start.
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
    build_base_image, create_boot_disk, create_marked_disk, create_writable_disk,
    make_spare_writable_disk, take_spare_writable_disk,
};

/// The spare empty writable disk of `bytes` kept in `dir`. Every empty
/// writable disk of a size is the same file, and building one costs about
/// 16 ms per GiB (a 16 GiB disk: ~0.3 s), so one is built ahead of time
/// and a sandbox start renames it into place.
pub fn spare_writable_disk_path(dir: &Path, bytes: u64) -> PathBuf {
    dir.join(format!("spare-rw-{}m.ext4", bytes >> 20))
}

/// Copy a sandbox disk, keeping it sparse (snapshots, WIN-31).
pub use nanosb_ext4::copy_sparse as copy_disk;

/// The UUID of the disk's file system ([`create_marked_disk`]).
pub use nanosb_ext4::uuid as disk_uuid;

/// The allocated ranges of a sandbox disk (snapshot hashing, WIN-31).
pub use nanosb_ext4::data_ranges as disk_data_ranges;

mod build {
    use super::*;
    use crate::config::{RootfsPatchConfig, PATCH_STAGE_DIR};
    use crate::error::{Error, Result};
    use nanosb_ext4::{ImageBuilder, ImageOptions, Metadata};
    use nanosb_platform::beneath::{Dir, Kind};
    use std::ffi::OsStr;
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

    /// An empty ext4 file system of `bytes` (sparse, with a journal) at `path`.
    pub fn create_writable_disk(path: &Path, bytes: u64) -> Result<()> {
        create_disk(path, writable_options(bytes))
    }

    /// [`create_writable_disk`] with the UUID `uuid`.
    pub fn create_marked_disk(path: &Path, bytes: u64, uuid: [u8; 16]) -> Result<()> {
        let mut opts = writable_options(bytes);
        opts.uuid = uuid;
        create_disk(path, opts)
    }

    fn create_disk(path: &Path, opts: ImageOptions) -> Result<()> {
        let tmp = path.with_extension("tmp");
        let b = ImageBuilder::create(&tmp, opts).map_err(|e| ext4_err("create disk", e))?;
        b.finish().map_err(|e| ext4_err("create disk", e))?;
        std::fs::rename(&tmp, path).map_err(|e| {
            Error::SandboxCreationFailed(format!(
                "put the new disk {} in place: {e}",
                path.display()
            ))
        })?;
        Ok(())
    }

    /// Move the spare empty writable disk of `bytes` from `spare_dir` to
    /// `path`. False when there is none (or it is not on `path`'s volume, or
    /// another start takes it): the caller builds the disk itself.
    pub fn take_spare_writable_disk(spare_dir: &Path, bytes: u64, path: &Path) -> bool {
        let spare = super::spare_writable_disk_path(spare_dir, bytes);
        if !std::fs::metadata(&spare).is_ok_and(|m| m.len() == bytes) {
            return false;
        }
        // No guest has had it: a spare leaves `spare_dir` when it is taken.
        match nanosb_ext4::has_journal(&spare) {
            Ok(true) => {}
            Ok(false) => {
                // Made by an earlier version.
                let _ = std::fs::remove_file(&spare);
                return false;
            }
            // Another start takes it: not ours to delete.
            Err(e) => {
                info!("spare disk {} not taken: {e}", spare.display());
                return false;
            }
        }
        // Each start has a disk of its own, also when many take it at once.
        nanosb_platform::fs::take_file(&spare, path)
            .inspect_err(|e| info!("spare disk {} not taken: {e}", spare.display()))
            .is_ok()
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

    /// Size of the per-boot disk: the agent plus metadata, without the sources of patches.
    const BOOT_DISK_BYTES: u64 = 32 << 20;

    /// The per-boot root disk: the exec agent at `/.nanosb/exec-agent`
    /// (mode 0755, so no host exec bit is needed) and the mount points the
    /// guest init and `exec-agent boot` use. Replaced on every boot, so the
    /// agent always matches the host.
    ///
    /// The host's files that `patches` copy go onto it too; returned are the patches with
    /// their places there (`runtime_config::patch::stage` does this for a boot folder).
    pub fn create_boot_disk(
        path: &Path,
        agent: &Path,
        patches: &[RootfsPatchConfig],
    ) -> Result<Vec<RootfsPatchConfig>> {
        boot_disk_with(path, agent, patches, &mut || {})
    }

    /// [`create_boot_disk`], with a call once the sources were measured. They are read
    /// after that, and there may be more by then: once more, then the user is told.
    pub(super) fn boot_disk_with(
        path: &Path,
        agent: &Path,
        patches: &[RootfsPatchConfig],
        measured: &mut dyn FnMut(),
    ) -> Result<Vec<RootfsPatchConfig>> {
        let mut grew = false;
        let first = try_boot_disk(path, agent, patches, measured, &mut grew);
        if !grew {
            return first;
        }
        try_boot_disk(path, agent, patches, measured, &mut grew)
    }

    /// `grew`: set when there was no room for the sources.
    fn try_boot_disk(
        path: &Path,
        agent: &Path,
        patches: &[RootfsPatchConfig],
        measured: &mut dyn FnMut(),
        grew: &mut bool,
    ) -> Result<Vec<RootfsPatchConfig>> {
        let (mut bytes, mut entries) = (0, 0);
        let staged = each_source(patches, &mut |dir, name, _, kind| {
            entries += 1;
            bytes += match kind {
                Kind::File { .. } => dir.file(name)?.metadata()?.len().next_multiple_of(4096),
                _ => 4096,
            };
            Ok(())
        })?;
        measured();
        let mut src = std::fs::File::open(agent).map_err(|e| {
            Error::SandboxCreationFailed(format!("exec agent {}: {e}", agent.display()))
        })?;
        let tmp = path.with_extension("tmp");
        // Room for what the file system needs for them. (Sparse: unused space costs nothing.)
        let mut opts = ImageOptions::new(BOOT_DISK_BYTES + bytes + bytes / 16 + entries * 1024);
        opts.inodes = Some(u32::try_from(2048 + entries).unwrap_or(u32::MAX));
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
        if !patches.is_empty() {
            b.add_dir(PATCH_STAGE_DIR, &dir)
                .map_err(|e| ext4_err("boot disk", e))?;
        }
        each_source(patches, &mut |from, name, to, kind| {
            let added = match kind {
                Kind::Dir => b.add_dir(to, &dir),
                Kind::Link => b.add_symlink(to, from.read_link(name)?, &Metadata::with_mode(0o777)),
                _ => {
                    // As the guest sees a file in a shared folder.
                    let mode = match from.executable(name)? {
                        Some(true) => 0o755,
                        _ => 0o644,
                    };
                    let mut content = from.file(name)?;
                    b.add_file(to, &Metadata::with_mode(mode), &mut content)
                        .map(drop)
                }
            };
            added.map_err(|e| {
                use nanosb_ext4::Error::{NoInodes, NoSpace};
                *grew = matches!(e, NoSpace { .. } | NoInodes { .. });
                match *grew {
                    true => std::io::Error::other("it grew while it was copied"),
                    false => std::io::Error::other(e),
                }
            })
        })?;
        b.finish().map_err(|e| ext4_err("boot disk", e))?;
        // Replacing an existing file: the previous boot's disk is closed by now.
        let _ = std::fs::remove_file(path);
        std::fs::rename(&tmp, path)?;
        Ok(staged)
    }

    /// One of the host's files: its folder, its name there, its place on the boot disk.
    type Visit<'a> = dyn FnMut(&Dir, &OsStr, &str, Kind) -> std::io::Result<()> + 'a;

    /// Call `visit` with each file, folder and link that `patches` copy from the host, a
    /// folder before what is in it. Returns the patches with their places as sources.
    fn each_source(
        patches: &[RootfsPatchConfig],
        visit: &mut Visit,
    ) -> Result<Vec<RootfsPatchConfig>> {
        let mut staged = patches.to_vec();
        for (n, patch) in staged.iter_mut().enumerate() {
            let (from, folder) = match patch {
                RootfsPatchConfig::CopyFile { from, .. } => (from, false),
                RootfsPatchConfig::CopyDir { from, .. } => (from, true),
                _ => continue,
            };
            let at = format!("{PATCH_STAGE_DIR}/{n}");
            let visited = Path::new(from.as_str()).canonicalize().and_then(|real| {
                let (Some(parent), Some(name)) = (real.parent(), real.file_name()) else {
                    return Err(std::io::ErrorKind::InvalidInput.into());
                };
                let dir = Dir::open(parent)?;
                if (dir.kind(name)? == Kind::Dir) != folder {
                    return Err(std::io::Error::other(match folder {
                        true => "it is no folder",
                        false => "it is no file",
                    }));
                }
                each_entry(&dir, name, &at, visit)
            });
            visited.map_err(|e| Error::SandboxCreationFailed(format!("stage {from}: {e}")))?;
            *from = at;
        }
        Ok(staged)
    }

    fn each_entry(dir: &Dir, name: &OsStr, at: &str, visit: &mut Visit) -> std::io::Result<()> {
        let kind = dir.kind(name)?;
        let of_it = |e: std::io::Error| {
            std::io::Error::new(e.kind(), format!("{}: {e}", name.to_string_lossy()))
        };
        if kind == Kind::Other {
            return Err(of_it(std::io::Error::other(
                "neither file, folder nor link",
            )));
        }
        visit(dir, name, at, kind).map_err(of_it)?;
        if kind == Kind::Dir {
            let dir = dir.dir(name)?;
            for name in dir.names()? {
                let text = name.to_str().ok_or_else(|| {
                    let what = format!("a name that is no Unicode text: {}", name.display());
                    std::io::Error::other(what)
                })?;
                each_entry(&dir, &name, &format!("{at}/{text}"), visit)?;
            }
        }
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

    /// One that can't be read now is another start's, just being taken: it is not
    /// deleted as one without a journal is.
    #[test]
    fn a_spare_that_cannot_be_read_stays() {
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("rw.ext4");
        let spare = spare_writable_disk_path(dir.path(), 100);
        // Too short for the look at its journal.
        std::fs::write(&spare, [0; 100]).unwrap();
        assert!(!take_spare_writable_disk(dir.path(), 100, &to) && spare.exists());
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let mut alone = std::fs::OpenOptions::new();
            let taking = alone.read(true).share_mode(0).open(&spare).unwrap();
            assert!(!take_spare_writable_disk(dir.path(), 100, &to));
            drop(taking);
            assert!(spare.exists());
        }
        std::fs::write(&spare, [0; 4096]).unwrap();
        assert!(!take_spare_writable_disk(dir.path(), 4096, &to) && !spare.exists());
    }

    #[test]
    fn the_spare_writable_disk_is_named_by_its_size() {
        let p = spare_writable_disk_path(Path::new("/h/ext4"), 16 << 30);
        assert_eq!(p, Path::new("/h/ext4/spare-rw-16384m.ext4"));
    }

    /// A log that a program writes to, for example.
    #[test]
    fn a_source_that_grows_is_copied_again_or_named() {
        use crate::config::RootfsPatchConfig as Patch;
        let d = tempfile::tempdir().unwrap();
        let (log, disk) = (d.path().join("log"), d.path().join("boot.ext4"));
        let agent = d.path().join("agent");
        std::fs::write(&agent, "agent").unwrap();
        let patches = [Patch::CopyFile {
            from: log.to_string_lossy().into_owned(),
            to: "/log".into(),
            mode: None,
        }];
        let grows = |times: usize| {
            std::fs::write(&log, "x").unwrap();
            let mut measured = 0;
            build::boot_disk_with(&disk, &agent, &patches, &mut || {
                measured += 1;
                if measured <= times {
                    let more = vec![1; (60 * measured) << 20];
                    std::fs::write(&log, more).unwrap();
                }
            })
            .map(drop)
            .map_err(|e| e.to_string())
        };
        assert_eq!(grows(1), Ok(()));
        let why = grows(2).unwrap_err();
        assert!(why.contains("grew while it was copied"), "{why}");
        assert!(why.contains(&*log.to_string_lossy()), "{why}");
    }

    /// What patches copy is on the boot disk, however much it is, and only that.
    #[test]
    fn the_boot_disk_has_the_sources_of_patches() {
        use crate::config::RootfsPatchConfig as Patch;
        let d = tempfile::tempdir().unwrap();
        let host = d.path().join("host");
        std::fs::create_dir_all(host.join("sub/empty")).unwrap();
        let dir = nanosb_platform::beneath::Dir::open(&host).unwrap();
        // More than the disk has room for by itself, and in many files.
        let large: Vec<u8> = (0..40 << 20).map(|n: u32| (n >> 9) as u8 | 1).collect();
        std::fs::write(host.join("large"), &large).unwrap();
        for n in 0..3000 {
            std::fs::write(host.join(format!("sub/{n}")), "x").unwrap();
        }
        dir.create("run", b"#!/bin/sh").unwrap();
        dir.set_executable("run", true).unwrap();
        dir.make_link("link", b"sub/0").unwrap();
        let agent = d.path().join("agent");
        std::fs::write(&agent, "agent").unwrap();
        let text = |p: &Path| p.to_string_lossy().into_owned();
        let copy_dir = |from: &Path| Patch::CopyDir {
            from: text(from),
            to: "/opt".into(),
        };
        let copy_file = |from: &Path| Patch::CopyFile {
            from: text(from),
            to: "/a".into(),
            mode: None,
        };
        let remove = Patch::Remove {
            path: "/etc/motd".into(),
            recursive: false,
        };
        let disk = d.path().join("boot.ext4");
        let patches = [remove.clone(), copy_dir(&host), copy_file(&agent)];
        let staged = create_boot_disk(&disk, &agent, &patches).unwrap();
        let from = |p: &Patch| match p {
            Patch::CopyFile { from, .. } | Patch::CopyDir { from, .. } => Some(from.clone()),
            _ => None,
        };
        let from: Vec<_> = staged.iter().map(from).collect();
        let at = |n: &str| Some(format!("/.nanosb/stage/{n}"));
        assert_eq!(from, [None, at("1"), at("2")]);

        let mut image = nanosb_ext4::reader::Ext4Image::open(&disk).unwrap();
        let mut found = std::collections::BTreeMap::new();
        image
            .walk(&mut |image, path, inode| {
                let mut content = Vec::new();
                if !inode.is_dir() {
                    image.read_content(inode, &mut content)?;
                }
                let path = String::from_utf8_lossy(path).into_owned();
                found.insert(path, (inode.mode, content));
                Ok(())
            })
            .unwrap();
        let of = |path: &str| {
            let (mode, content) = &found[&format!("/.nanosb/stage/{path}")];
            (*mode, content.as_slice())
        };
        assert_eq!(of("1/run"), (0o100_755, &b"#!/bin/sh"[..]));
        assert_eq!(of("1/link"), (0o120_777, &b"sub/0"[..]));
        assert_eq!(of("1/sub/empty").0, 0o040_755);
        assert_eq!(of("1/sub/2999"), (0o100_644, &b"x"[..]));
        assert!(of("1/large").1 == large);
        assert_eq!(of("2"), (0o100_644, &b"agent"[..]));
        assert!(!found.contains_key("/.nanosb/stage/0"));

        // Without any it is as it always was.
        create_boot_disk(&disk, &agent, &[]).unwrap();
        assert_eq!(std::fs::metadata(&disk).unwrap().len(), 32 << 20);
        for (wrong, why) in [
            (copy_dir(&host.join("none")), "none"),
            (copy_file(&host), "it is no file"),
            (copy_dir(&agent), "it is no folder"),
        ] {
            let e = create_boot_disk(&disk, &agent, &[wrong]).unwrap_err();
            let e = e.to_string();
            assert!(e.contains("stage ") && e.contains(why), "{e}");
        }
    }

    #[test]
    fn writable_disk_follows_the_quota() {
        assert_eq!(writable_disk_bytes(0), DEFAULT_WRITABLE_DISK_MB << 20);
        assert_eq!(writable_disk_bytes(2048), 2048 << 20);
        assert_eq!(writable_disk_bytes(1), MIN_WRITABLE_DISK_MB << 20);
    }
}
