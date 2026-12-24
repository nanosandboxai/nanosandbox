//! Helper-side OCI image cache verbs (`images` capability): list / pull /
//! remove / prune. Served only by the `nanosb-runtime` helper.
//!
//! The verb logic runs against the small [`ImageStore`] trait so the conflict
//! and prune rules are unit-tested without a registry; [`RuntimeImageStore`]
//! is the real store over `runtime::ImageManager`. `used_by` comes from the
//! sandbox configs in the helper's state dir, never guessed.

use std::collections::HashSet;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use nanosb_protocol::{ImageInfo, ImagePruneResult, ImagePullProgress, ProtocolError};
use runtime::{ImageRef, LayerProgress, PullProgressFn};

/// A cached image as the store reports it (before `used_by` is attached).
#[derive(Debug, Clone, PartialEq)]
pub struct CachedImage {
    /// Fully-qualified reference (see [`normalize_reference`]).
    pub reference: String,
    pub digest: String,
    pub size_bytes: u64,
    pub pulled_at_ms: u64,
}

/// The image cache the verbs operate on.
pub trait ImageStore {
    fn list(&self) -> anyhow::Result<Vec<CachedImage>>;
    /// Remove one cached image (by normalized reference); returns bytes freed.
    fn remove(&self, reference: &str) -> anyhow::Result<u64>;
    /// Take the cache-wide lock exclusively (pulls hold it shared), waiting a
    /// bounded time; `Ok(None)` when a pull kept it busy. Released on drop.
    fn lock_for_removal(&self) -> anyhow::Result<Option<std::fs::File>>;
}

/// How long removal waits for running pulls before answering "busy" (below
/// the client's 30 s call timeout).
pub const REMOVAL_LOCK_WAIT: Duration = Duration::from_secs(10);

/// Run `f` holding the cache lock exclusively, so the in-use scan inside it and
/// the deletions that follow cannot interleave with a pull's cached-layer
/// check and manifest write.
fn with_removal_lock<T>(
    store: &dyn ImageStore,
    f: impl FnOnce() -> Result<T, ProtocolError>,
) -> Result<T, ProtocolError> {
    let Some(_guard) = store.lock_for_removal().map_err(store_err)? else {
        return Err(ProtocolError::invalid_state(
            "the image cache is busy: an image pull (or a sandbox create pulling its image) \
             is in progress; try again when it finishes",
        ));
    };
    f()
}

/// `image_remove` under the cache lock: `scan` (the in-use check) runs only
/// once the lock is held.
pub fn remove_locked(
    store: &dyn ImageStore,
    scan: impl FnOnce() -> Result<Vec<SandboxUse>, ProtocolError>,
    reference: &str,
    force: bool,
) -> Result<u64, ProtocolError> {
    with_removal_lock(store, || remove(store, &scan()?, reference, force))
}

/// `image_prune` under the cache lock (see [`remove_locked`]).
pub fn prune_locked(
    store: &dyn ImageStore,
    scan: impl FnOnce() -> Result<Vec<SandboxUse>, ProtocolError>,
) -> Result<ImagePruneResult, ProtocolError> {
    with_removal_lock(store, || prune(store, &scan()?))
}

/// One sandbox's image reference, from its persisted config.
#[derive(Debug, Clone, PartialEq)]
pub struct SandboxUse {
    pub sandbox: String,
    /// Normalized image reference.
    pub image: String,
    /// `running` or `starting` per its `state.json`.
    pub running: bool,
}

/// `alpine` → `docker.io/library/alpine:latest`, `claude` → the agent image
/// registry's `…/claude:latest`: `runtime::config::normalize_image`
/// (what every config writer applies, agent short names included) and then the
/// image cache's own normal form, so configs and cache entries compare equal.
pub fn normalize_reference(reference: &str) -> String {
    let image = runtime::config::normalize_image(reference.trim());
    ImageRef::parse(&image)
        .map(|r| r.full_ref())
        .unwrap_or(image)
}

/// Every sandbox under `sandboxes_dir` and the image its `config.json` names —
/// running or stopped.
///
/// Fails closed: removal decisions depend on this list being complete, so any
/// error other than "no sandboxes dir" is returned, and so is a sandbox dir
/// whose `config.json` is missing, unreadable or not valid JSON (e.g. a create
/// in progress, or a half-written file). An unreadable or unparseable
/// `state.json` counts as running. Listing uses [`scan_sandbox_uses`], which
/// tolerates such dirs.
pub fn sandbox_uses(sandboxes_dir: &Path) -> Result<Vec<SandboxUse>, ProtocolError> {
    let scan = scan_sandbox_uses(sandboxes_dir)?;
    match scan.unknown.into_iter().next() {
        Some(e) => Err(e),
        None => Ok(scan.uses),
    }
}

/// What [`scan_sandbox_uses`] found.
#[derive(Debug)]
pub struct UsesScan {
    /// Sandboxes whose image is known.
    pub uses: Vec<SandboxUse>,
    /// One error per sandbox dir whose image cannot be told (no readable,
    /// parseable `config.json`).
    pub unknown: Vec<ProtocolError>,
}

/// [`sandbox_uses`] that collects config-less sandbox dirs in
/// [`UsesScan::unknown`] instead of failing (for `image_list`). Reading the
/// sandboxes dir itself still fails.
pub fn scan_sandbox_uses(sandboxes_dir: &Path) -> Result<UsesScan, ProtocolError> {
    let entries = match std::fs::read_dir(sandboxes_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(UsesScan {
                uses: Vec::new(),
                unknown: Vec::new(),
            })
        }
        Err(e) => {
            return Err(ProtocolError::io(format!(
                "cannot read {} to find which sandboxes use which images: {e}",
                sandboxes_dir.display()
            )))
        }
    };
    let mut out = Vec::new();
    let mut unknown_dirs = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| {
            ProtocolError::io(format!("cannot read {}: {e}", sandboxes_dir.display()))
        })?;
        let dir = entry.path();
        let is_dir = entry
            .file_type()
            .map_err(|e| ProtocolError::io(format!("cannot stat {}: {e}", dir.display())))?
            .is_dir();
        if !is_dir {
            continue;
        }
        let unknown = |why: String| {
            ProtocolError::invalid_state(format!(
                "cannot tell which image sandbox dir {} uses ({why}); refusing to remove images. \
                 Retry once its create finishes, or remove the stray directory",
                dir.display()
            ))
        };
        let config = match std::fs::read_to_string(dir.join("config.json"))
            .map_err(|e| unknown(format!("config.json: {e}")))
            .and_then(|text| {
                serde_json::from_str::<serde_json::Value>(&text)
                    .map_err(|e| unknown(format!("config.json is not valid JSON: {e}")))
            }) {
            Ok(config) => config,
            Err(e) => {
                unknown_dirs.push(e);
                continue;
            }
        };
        let Some(image) = config
            .get("image")
            .and_then(|i| i.as_str())
            .filter(|i| !i.is_empty())
        else {
            continue; // a non-OCI rootfs: uses no cached image
        };
        let running = match std::fs::read_to_string(dir.join(nanosb_protocol::STATE_FILE)) {
            Ok(s) => serde_json::from_str::<serde_json::Value>(&s)
                .ok()
                .and_then(|v| v.get("state").and_then(|s| s.as_str()).map(String::from))
                .is_none_or(|s| s == "running" || s == "starting"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => true,
        };
        out.push(SandboxUse {
            sandbox: entry.file_name().to_string_lossy().into_owned(),
            image: normalize_reference(image),
            running,
        });
    }
    out.sort_by(|a, b| a.sandbox.cmp(&b.sandbox));
    Ok(UsesScan {
        uses: out,
        unknown: unknown_dirs,
    })
}

/// Refuse removal when the helper's state root (`$NANOSB_HOME`) is not the
/// image cache's root: sandboxes under the other root would be invisible to
/// `used_by`, so their images could be deleted.
pub fn check_same_root(cache_root: &Path, state_root: &Path) -> Result<(), ProtocolError> {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    if canon(cache_root) == canon(state_root) {
        Ok(())
    } else {
        Err(ProtocolError::invalid_state(format!(
            "the image cache ({}) is shared with sandboxes outside this runtime's state root ({}, \
             set by NANOSB_HOME), so it cannot tell which images are in use; refusing to remove images",
            cache_root.display(),
            state_root.display()
        )))
    }
}

fn users<'a>(uses: &'a [SandboxUse], reference: &str) -> Vec<&'a SandboxUse> {
    uses.iter().filter(|u| u.image == reference).collect()
}

fn store_err(e: anyhow::Error) -> ProtocolError {
    ProtocolError::io(e.to_string())
}

/// `image_list`: cached images with `used_by`, sorted by reference.
/// `used_by_unknown` marks every image's `used_by` as possibly incomplete
/// (some sandbox dir's image could not be told, [`UsesScan::unknown`]).
pub fn list(
    store: &dyn ImageStore,
    uses: &[SandboxUse],
    used_by_unknown: bool,
) -> Result<Vec<ImageInfo>, ProtocolError> {
    let mut images: Vec<ImageInfo> = store
        .list()
        .map_err(store_err)?
        .into_iter()
        .map(|c| ImageInfo {
            used_by: users(uses, &c.reference)
                .into_iter()
                .map(|u| u.sandbox.clone())
                .collect(),
            reference: c.reference,
            digest: c.digest,
            size_bytes: c.size_bytes,
            pulled_at_ms: c.pulled_at_ms,
            used_by_unknown,
        })
        .collect();
    images.sort_by(|a, b| a.reference.cmp(&b.reference));
    Ok(images)
}

/// `image_remove`: `invalid_state` while any sandbox uses the image unless
/// `force`; `force` still refuses an image a running sandbox uses.
pub fn remove(
    store: &dyn ImageStore,
    uses: &[SandboxUse],
    reference: &str,
    force: bool,
) -> Result<u64, ProtocolError> {
    let reference = normalize_reference(reference);
    let cached = store.list().map_err(store_err)?;
    if !cached.iter().any(|c| c.reference == reference) {
        return Err(ProtocolError::not_found(format!(
            "image '{reference}' is not cached"
        )));
    }
    let using = users(uses, &reference);
    let running: Vec<&str> = using
        .iter()
        .filter(|u| u.running)
        .map(|u| u.sandbox.as_str())
        .collect();
    if !running.is_empty() {
        return Err(ProtocolError::invalid_state(format!(
            "image '{reference}' is used by running sandbox(es): {}",
            running.join(", ")
        )));
    }
    if !force && !using.is_empty() {
        let names: Vec<&str> = using.iter().map(|u| u.sandbox.as_str()).collect();
        return Err(ProtocolError::invalid_state(format!(
            "image '{reference}' is used by sandbox(es): {} (remove with force to delete anyway)",
            names.join(", ")
        )));
    }
    store.remove(&reference).map_err(store_err)
}

/// `image_prune`: remove every cached image no sandbox (running or stopped)
/// uses.
pub fn prune(
    store: &dyn ImageStore,
    uses: &[SandboxUse],
) -> Result<ImagePruneResult, ProtocolError> {
    let used: HashSet<&str> = uses.iter().map(|u| u.image.as_str()).collect();
    let mut result = ImagePruneResult {
        removed: Vec::new(),
        freed_bytes: 0,
    };
    let mut cached = store.list().map_err(store_err)?;
    cached.sort_by(|a, b| a.reference.cmp(&b.reference));
    for image in cached {
        if used.contains(image.reference.as_str()) {
            continue;
        }
        result.freed_bytes += store.remove(&image.reference).map_err(store_err)?;
        result.removed.push(image.reference);
    }
    Ok(result)
}

/// How a cancellable pull ended.
#[derive(Debug)]
pub enum PullOutcome {
    Completed,
    Failed(String),
    /// The client hung up (or a progress frame could not be delivered); the
    /// pull was aborted and its tasks dropped.
    Cancelled,
}

/// A pull future, given the progress callback to report through.
pub type PullFuture =
    Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + 'static>>;

/// Drive a pull on its own runtime, forwarding progress to `sink` (which
/// returns `false` when the client is gone) and polling `client_gone` every
/// `poll`. On cancellation the runtime is shut down, which drops every
/// in-flight download task — their temp-file guards remove partial blobs, and
/// no manifest is written, so nothing partial is marked as cached.
pub fn run_cancellable_pull<S, G>(
    start: impl FnOnce(PullProgressFn) -> PullFuture,
    sink: S,
    client_gone: G,
    poll: Duration,
) -> PullOutcome
where
    S: Fn(ImagePullProgress) -> bool + Send + Sync + 'static,
    G: Fn() -> bool,
{
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => return PullOutcome::Failed(format!("start pull runtime: {e}")),
    };
    let dead = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let dead_cb = Arc::clone(&dead);
    let progress: PullProgressFn = Arc::new(move |p: LayerProgress| {
        if dead_cb.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let delivered = sink(ImagePullProgress {
            layer: p.digest,
            current: p.current,
            total: p.total,
            done: p.done,
        });
        if !delivered {
            dead_cb.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });
    let fut = start(progress);
    let handle = rt.spawn(fut);
    let outcome = rt.block_on(async {
        tokio::pin!(handle);
        loop {
            tokio::select! {
                res = &mut handle => {
                    return match res {
                        Ok(Ok(())) if dead.load(std::sync::atomic::Ordering::Relaxed) => {
                            PullOutcome::Cancelled
                        }
                        Ok(Ok(())) => PullOutcome::Completed,
                        Ok(Err(e)) => PullOutcome::Failed(e.to_string()),
                        Err(e) => PullOutcome::Failed(runtime::image::pull_task_error(&e)),
                    };
                }
                _ = tokio::time::sleep(poll) => {
                    if dead.load(std::sync::atomic::Ordering::Relaxed) || client_gone() {
                        handle.abort();
                        return PullOutcome::Cancelled;
                    }
                }
            }
        }
    });
    rt.shutdown_timeout(Duration::from_secs(5));
    outcome
}

/// The real store over `runtime::ImageManager` (`~/.nanosandbox`, the cache
/// sandbox creation pulls into).
pub struct RuntimeImageStore {
    mgr: runtime::ImageManager,
}

impl RuntimeImageStore {
    pub fn new(mgr: runtime::ImageManager) -> Self {
        Self { mgr }
    }

    pub fn open_default() -> anyhow::Result<Self> {
        Ok(Self::new(
            runtime::ImageManager::with_default_cache_and_auth()?,
        ))
    }

    /// The cache root (`~/.nanosandbox`).
    pub fn cache_root(&self) -> &Path {
        self.mgr.cache_dir()
    }

    fn infos(&self) -> anyhow::Result<Vec<runtime::image::ImageInfo>> {
        // `ImageManager::list` is async in signature but does only std fs work.
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        Ok(rt.block_on(self.mgr.list())?)
    }
}

fn short(digest: &str) -> &str {
    digest.strip_prefix("sha256:").unwrap_or(digest)
}

fn path_size(p: &Path) -> u64 {
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => std::fs::read_dir(p)
            .map(|es| es.flatten().map(|e| path_size(&e.path())).sum())
            .unwrap_or(0),
        Ok(m) => m.len(),
        Err(_) => 0,
    }
}

impl ImageStore for RuntimeImageStore {
    fn lock_for_removal(&self) -> anyhow::Result<Option<std::fs::File>> {
        Ok(self.mgr.try_lock_cache_exclusive(REMOVAL_LOCK_WAIT)?)
    }

    fn list(&self) -> anyhow::Result<Vec<CachedImage>> {
        Ok(self
            .infos()?
            .into_iter()
            .map(|i| CachedImage {
                reference: i.reference.full_ref(),
                digest: i.config_digest,
                size_bytes: i.size,
                pulled_at_ms: i.pulled_at.timestamp_millis().max(0) as u64,
            })
            .collect())
    }

    /// Drop the manifest, then garbage-collect the blobs (and decompressed
    /// tars, and the golden rootfs) no remaining image references. Returns the
    /// bytes actually deleted.
    fn remove(&self, reference: &str) -> anyhow::Result<u64> {
        let infos = self.infos()?;
        let Some(target) = infos
            .iter()
            .find(|i| i.reference.full_ref() == reference)
            .cloned()
        else {
            anyhow::bail!("image '{reference}' is not cached");
        };
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        rt.block_on(self.mgr.remove(reference))?;

        let remaining: Vec<_> = infos
            .iter()
            .filter(|i| i.reference.full_ref() != reference)
            .collect();
        let kept_layers: HashSet<&str> = remaining
            .iter()
            .flat_map(|i| i.layers.iter().map(|l| short(l)))
            .collect();
        let kept_digests: HashSet<&str> =
            remaining.iter().map(|i| short(&i.config_digest)).collect();

        let mut freed = 0;
        let blobs = self.mgr.blobs_dir();
        for layer in &target.layers {
            let layer = short(layer);
            if kept_layers.contains(layer) {
                continue;
            }
            for p in [blobs.join(layer), blobs.join(format!("{layer}.tar"))] {
                let size = path_size(&p);
                if std::fs::remove_file(&p).is_ok() {
                    freed += size;
                }
            }
        }
        let digest = short(&target.config_digest);
        if !digest.is_empty() && !kept_digests.contains(digest) {
            let golden = self.mgr.extracted_dir().join(digest);
            let size = path_size(&golden);
            if std::fs::remove_dir_all(&golden).is_ok() {
                freed += size;
            }
        }
        Ok(freed)
    }
}

/// The real pull: `ImageManager::pull_with_progress` on the default cache.
pub fn start_runtime_pull(reference: String) -> impl FnOnce(PullProgressFn) -> PullFuture {
    move |progress| {
        Box::pin(async move {
            let mgr = runtime::ImageManager::with_default_cache_and_auth()?;
            mgr.pull_with_progress(&normalize_reference(&reference), Some(progress))
                .await?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanosb_protocol::ErrorCode;
    use std::sync::Mutex;

    struct FakeStore {
        images: Mutex<Vec<CachedImage>>,
        removed: Mutex<Vec<String>>,
        /// A real cache (temp dir) for its lock file.
        cache: runtime::ImageManager,
        _dir: tempfile::TempDir,
    }

    impl Default for FakeStore {
        fn default() -> Self {
            let dir = tempfile::tempdir().unwrap();
            Self {
                images: Mutex::default(),
                removed: Mutex::default(),
                cache: runtime::ImageManager::new(dir.path().to_path_buf()).unwrap(),
                _dir: dir,
            }
        }
    }

    impl FakeStore {
        fn with(refs: &[(&str, u64)]) -> Self {
            let s = Self::default();
            for (r, size) in refs {
                s.images.lock().unwrap().push(CachedImage {
                    reference: normalize_reference(r),
                    digest: format!("sha256:{size}"),
                    size_bytes: *size,
                    pulled_at_ms: 1,
                });
            }
            s
        }
    }

    impl ImageStore for FakeStore {
        fn list(&self) -> anyhow::Result<Vec<CachedImage>> {
            Ok(self.images.lock().unwrap().clone())
        }
        fn remove(&self, reference: &str) -> anyhow::Result<u64> {
            let mut images = self.images.lock().unwrap();
            let i = images
                .iter()
                .position(|c| c.reference == reference)
                .expect("removed image must exist");
            let img = images.remove(i);
            self.removed.lock().unwrap().push(img.reference);
            Ok(img.size_bytes)
        }
        fn lock_for_removal(&self) -> anyhow::Result<Option<std::fs::File>> {
            Ok(self
                .cache
                .try_lock_cache_exclusive(Duration::from_millis(150))?)
        }
    }

    fn uses(list: &[(&str, &str, bool)]) -> Vec<SandboxUse> {
        list.iter()
            .map(|(s, i, r)| SandboxUse {
                sandbox: s.to_string(),
                image: normalize_reference(i),
                running: *r,
            })
            .collect()
    }

    #[test]
    fn short_agent_name_normalizes_like_configs() {
        // The agent registry prefix, not Docker Hub's `library/claude`.
        let claude = normalize_reference("claude");
        assert!(claude.starts_with("ghcr.io/nanosandboxai/"), "{claude}");
        assert!(claude.ends_with("/claude:latest"), "{claude}");
        assert_eq!(
            normalize_reference("claude"),
            normalize_reference(&runtime::config::normalize_image("claude"))
        );
        assert_eq!(normalize_reference("node:22"), "docker.io/library/node:22");
    }

    #[test]
    fn unreadable_sandboxes_dir_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        // Missing dir: there are no sandboxes.
        assert!(sandbox_uses(&dir.path().join("none")).unwrap().is_empty());
        // A non-NotFound error (here: the path is a file) must not read as
        // "no sandboxes", or prune would delete every image.
        let file = dir.path().join("file");
        std::fs::write(&file, "x").unwrap();
        let err = sandbox_uses(&file).unwrap_err();
        assert_eq!(err.code, ErrorCode::Io);
    }

    #[test]
    fn a_sandbox_without_a_readable_config_blocks_removal() {
        let dir = tempfile::tempdir().unwrap();
        let half = dir.path().join("half");
        std::fs::create_dir_all(&half).unwrap();
        std::fs::write(half.join("config.json"), r#"{"image":"alp"#).unwrap();
        let err = sandbox_uses(dir.path()).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidState);
        assert!(err.message.contains("half"), "{}", err.message);

        std::fs::remove_file(half.join("config.json")).unwrap();
        let err = sandbox_uses(dir.path()).unwrap_err();
        assert!(err.message.contains("half"), "{}", err.message);

        // A non-OCI sandbox (no image) is fine.
        std::fs::write(half.join("config.json"), r#"{"image":""}"#).unwrap();
        assert!(sandbox_uses(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn an_unparseable_state_counts_as_running() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().join("a");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("config.json"), r#"{"image":"alpine"}"#).unwrap();
        std::fs::write(d.join("state.json"), "{trunc").unwrap();
        assert!(sandbox_uses(dir.path()).unwrap()[0].running);
        std::fs::remove_file(d.join("state.json")).unwrap();
        assert!(!sandbox_uses(dir.path()).unwrap()[0].running);
    }

    #[test]
    fn a_different_state_root_refuses_removal() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        assert!(check_same_root(dir.path(), dir.path()).is_ok());
        let err = check_same_root(dir.path(), other.path()).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidState);
        assert!(err.message.contains("NANOSB_HOME"), "{}", err.message);
    }

    #[test]
    fn normalize_matches_the_cache_form() {
        assert_eq!(
            normalize_reference("alpine"),
            "docker.io/library/alpine:latest"
        );
        assert_eq!(
            normalize_reference("ghcr.io/a/b:1"),
            normalize_reference("ghcr.io/a/b:1")
        );
    }

    #[test]
    fn list_attaches_used_by_from_sandbox_configs() {
        let store = FakeStore::with(&[("alpine:3.20", 10), ("node:20", 20)]);
        let u = uses(&[
            ("a", "alpine:3.20", true),
            ("b", "docker.io/library/alpine:3.20", false),
        ]);
        let images = list(&store, &u, false).unwrap();
        assert_eq!(images.len(), 2);
        assert_eq!(images[0].reference, "docker.io/library/alpine:3.20");
        assert_eq!(images[0].used_by, vec!["a", "b"]);
        assert!(images[1].used_by.is_empty());
        assert!(!images[0].used_by_unknown);
        assert!(list(&store, &u, true)
            .unwrap()
            .iter()
            .all(|i| i.used_by_unknown));
    }

    /// A config-less sandbox dir (a create in progress) must not break the
    /// listing: its usage is unknown. Removal and prune still refuse.
    #[test]
    fn image_list_tolerates_config_less_sandbox_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let ok = dir.path().join("ok");
        std::fs::create_dir_all(&ok).unwrap();
        std::fs::write(ok.join("config.json"), r#"{"image":"alpine:3.20"}"#).unwrap();
        std::fs::create_dir_all(dir.path().join("creating")).unwrap();

        let scan = scan_sandbox_uses(dir.path()).unwrap();
        assert_eq!(scan.uses.len(), 1);
        assert_eq!(scan.unknown.len(), 1);
        assert!(scan.unknown[0].message.contains("creating"));
        let store = FakeStore::with(&[("alpine:3.20", 10), ("node:20", 20)]);
        let images = list(&store, &scan.uses, !scan.unknown.is_empty()).unwrap();
        assert_eq!(images[0].used_by, vec!["ok"]);
        assert!(images.iter().all(|i| i.used_by_unknown));

        // Removal decisions still fail closed.
        let err = sandbox_uses(dir.path()).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidState);
        let err = remove_locked(&store, || sandbox_uses(dir.path()), "node:20", false).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidState);
        let err = prune_locked(&store, || sandbox_uses(dir.path())).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidState);
        assert!(store.removed.lock().unwrap().is_empty());
    }

    #[test]
    fn image_remove_in_use_conflicts() {
        let store = FakeStore::with(&[("alpine:3.20", 10)]);
        // Used by a stopped sandbox: conflict unless forced.
        let stopped = uses(&[("old", "alpine:3.20", false)]);
        let err = remove(&store, &stopped, "alpine:3.20", false).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidState);
        assert!(err.message.contains("old"), "{}", err.message);
        assert!(store.removed.lock().unwrap().is_empty());

        // Used by a running sandbox: conflict even when forced, naming it.
        let running = uses(&[("live", "alpine:3.20", true), ("old", "alpine:3.20", false)]);
        let err = remove(&store, &running, "alpine:3.20", true).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidState);
        assert!(err.message.contains("live"), "{}", err.message);
        assert!(!err.message.contains("old"), "{}", err.message);
        assert!(store.removed.lock().unwrap().is_empty());

        // Forced with only stopped users: removed.
        assert_eq!(remove(&store, &stopped, "alpine:3.20", true).unwrap(), 10);
        assert_eq!(
            *store.removed.lock().unwrap(),
            vec!["docker.io/library/alpine:3.20"]
        );
    }

    #[test]
    fn remove_unused_and_missing() {
        let store = FakeStore::with(&[("alpine:3.20", 10)]);
        assert_eq!(remove(&store, &[], "alpine:3.20", false).unwrap(), 10);
        let err = remove(&store, &[], "alpine:3.20", false).unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
    }

    #[test]
    fn prune_removes_only_unused_images() {
        let store = FakeStore::with(&[("alpine:3.20", 10), ("node:20", 20), ("py:3", 5)]);
        let u = uses(&[("a", "alpine:3.20", false)]);
        let r = prune(&store, &u).unwrap();
        assert_eq!(r.freed_bytes, 25);
        assert_eq!(
            r.removed,
            vec!["docker.io/library/node:20", "docker.io/library/py:3"]
        );
        assert_eq!(store.images.lock().unwrap().len(), 1);
    }

    #[test]
    fn prune_waits_for_a_pull_holding_the_cache_lock() {
        let store = FakeStore::with(&[("alpine:3.20", 10), ("node:20", 20)]);
        // A pull in flight holds the cache lock shared.
        let pull = store.cache.lock_cache_shared().unwrap();
        let scanned = std::cell::Cell::new(false);
        let scan = || {
            scanned.set(true);
            Ok(Vec::new())
        };
        let err = prune_locked(&store, scan).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidState);
        assert!(err.message.contains("busy"), "{}", err.message);
        assert!(!scanned.get(), "the in-use scan must run under the lock");
        assert!(store.removed.lock().unwrap().is_empty());
        let err = remove_locked(&store, || Ok(Vec::new()), "alpine:3.20", false).unwrap_err();
        assert!(err.message.contains("busy"), "{}", err.message);

        drop(pull);
        let r = prune_locked(&store, || Ok(Vec::new())).unwrap();
        assert_eq!(r.removed.len(), 2);
    }

    #[test]
    fn a_failed_scan_removes_nothing() {
        let store = FakeStore::with(&[("alpine:3.20", 10)]);
        let err = prune_locked(&store, || Err(ProtocolError::io("EMFILE"))).unwrap_err();
        assert_eq!(err.code, ErrorCode::Io);
        let err = remove_locked(
            &store,
            || Err(ProtocolError::io("EMFILE")),
            "alpine:3.20",
            false,
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::Io);
        assert!(store.removed.lock().unwrap().is_empty());
    }

    #[test]
    fn sandbox_uses_reads_configs_and_state() {
        let dir = tempfile::tempdir().unwrap();
        for (name, image, state) in [("a", "alpine", "running"), ("b", "node:20", "stopped")] {
            let d = dir.path().join(name);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("config.json"), format!(r#"{{"image":"{image}"}}"#)).unwrap();
            std::fs::write(d.join("state.json"), format!(r#"{{"state":"{state}"}}"#)).unwrap();
        }
        let u = sandbox_uses(dir.path()).unwrap();
        assert_eq!(
            u,
            vec![
                SandboxUse {
                    sandbox: "a".into(),
                    image: "docker.io/library/alpine:latest".into(),
                    running: true
                },
                SandboxUse {
                    sandbox: "b".into(),
                    image: "docker.io/library/node:20".into(),
                    running: false
                },
            ]
        );
    }

    #[test]
    fn pull_forwards_progress_and_completes() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = Arc::clone(&seen);
        let outcome = run_cancellable_pull(
            |progress| {
                Box::pin(async move {
                    for (current, done) in [(0, false), (5, false), (10, true)] {
                        progress(LayerProgress {
                            digest: "sha256:l".into(),
                            current,
                            total: 10,
                            done,
                        });
                    }
                    Ok(())
                })
            },
            move |p| {
                s.lock().unwrap().push(p);
                true
            },
            || false,
            Duration::from_millis(10),
        );
        assert!(matches!(outcome, PullOutcome::Completed), "{outcome:?}");
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert!(seen[2].done && seen[2].current == 10);
    }

    #[test]
    fn pull_failure_is_reported() {
        let outcome = run_cancellable_pull(
            |_| Box::pin(async { anyhow::bail!("manifest unknown") }),
            |_| true,
            || false,
            Duration::from_millis(10),
        );
        assert!(matches!(outcome, PullOutcome::Failed(m) if m.contains("manifest unknown")));
    }

    /// A panic inside the pull (e.g. the macOS TLS verifier's "Attempted to
    /// create a NULL object.") is a plain pull error, not a raw panic string.
    #[test]
    fn a_crashed_pull_is_a_plain_pull_error() {
        let outcome = run_cancellable_pull(
            |_| Box::pin(async { panic!("Attempted to create a NULL object.") }),
            |_| true,
            || false,
            Duration::from_millis(10),
        );
        let PullOutcome::Failed(msg) = outcome else {
            panic!("expected a failed pull, got {outcome:?}");
        };
        assert!(!msg.contains("panicked") && !msg.contains("NULL"), "{msg}");
        assert!(msg.contains("internal error"), "{msg}");
    }

    /// Ruling 3: a client hang-up aborts the pull promptly and drops its
    /// in-flight work (here: a guard standing in for a temp blob file).
    #[test]
    fn pull_is_cancelled_when_the_client_goes_away() {
        struct Guard(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let d = Arc::clone(&dropped);
        let gone = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let g = Arc::clone(&gone);
        let start = std::time::Instant::now();
        let outcome = run_cancellable_pull(
            move |_| {
                Box::pin(async move {
                    // A spawned download task, like ImageManager's layer tasks.
                    let task = tokio::spawn(async move {
                        let _guard = Guard(d);
                        tokio::time::sleep(Duration::from_secs(60)).await;
                    });
                    let _ = task.await;
                    Ok(())
                })
            },
            |_| true,
            move || {
                g.store(true, std::sync::atomic::Ordering::SeqCst);
                true
            },
            Duration::from_millis(20),
        );
        assert!(matches!(outcome, PullOutcome::Cancelled), "{outcome:?}");
        assert!(gone.load(std::sync::atomic::Ordering::SeqCst));
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(
            dropped.load(std::sync::atomic::Ordering::SeqCst),
            "in-flight download tasks must be dropped on cancel"
        );
    }

    #[test]
    fn pull_is_cancelled_when_progress_cannot_be_delivered() {
        let outcome = run_cancellable_pull(
            |progress| {
                Box::pin(async move {
                    progress(LayerProgress {
                        digest: "sha256:l".into(),
                        current: 0,
                        total: 1,
                        done: false,
                    });
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    Ok(())
                })
            },
            |_| false,
            || false,
            Duration::from_millis(20),
        );
        assert!(matches!(outcome, PullOutcome::Cancelled), "{outcome:?}");
    }
}
