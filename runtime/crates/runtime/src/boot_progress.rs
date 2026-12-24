//! Structured boot progress: which phase of [`crate::Sandbox`] creation and
//! start is running, with an optional detail (e.g. image pull bytes).
//!
//! Opt-in via [`crate::Sandbox::create_with_boot_progress`]; every other
//! constructor reports nothing.

use std::collections::HashMap;
use std::sync::Arc;

use crate::image::LayerProgress;

/// A phase of creating and starting a sandbox, in boot order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BootPhase {
    /// Resolving the image: a cache hit, or pulling its missing layers.
    Image,
    /// Extracting (or cloning the cached) root filesystem.
    Rootfs,
    /// Configuring the VM: mounts, the gvproxy network sidecar.
    Network,
    /// Spawning the VM subprocess (kernel boot through guest init).
    Vm,
}

impl BootPhase {
    /// The phase's stable id (`image`, `rootfs`, `network`, `vm`).
    pub fn id(self) -> &'static str {
        match self {
            BootPhase::Image => "image",
            BootPhase::Rootfs => "rootfs",
            BootPhase::Network => "network",
            BootPhase::Vm => "vm",
        }
    }
}

/// One boot progress report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootEvent {
    pub phase: BootPhase,
    /// Human-readable detail (`cached`, `pulling <ref> 12/80 MB`).
    pub detail: Option<String>,
    /// Image pull bytes `(done, total)` while layers download.
    pub bytes: Option<(u64, u64)>,
}

impl BootEvent {
    /// An event for `phase` with no detail.
    pub fn phase(phase: BootPhase) -> Self {
        Self {
            phase,
            detail: None,
            bytes: None,
        }
    }
}

/// Callback receiving [`BootEvent`]s. Called from the boot task and, while
/// an image pulls, from its download tasks.
pub type BootProgressFn = Arc<dyn Fn(BootEvent) + Send + Sync>;

const MB: u64 = 1024 * 1024;

/// Folds per-layer [`LayerProgress`] into one image-pull [`BootEvent`].
#[derive(Debug, Default)]
pub struct PullTally {
    image: String,
    /// digest → (current, total)
    layers: HashMap<String, (u64, u64)>,
    downloading: bool,
}

impl PullTally {
    pub fn new(image: &str) -> Self {
        Self {
            image: image.to_string(),
            ..Self::default()
        }
    }

    /// Record a layer report; returns the event to emit, if any (a cached
    /// layer emits nothing: the pull may still turn out to be all cached).
    pub fn record(&mut self, p: &LayerProgress) -> Option<BootEvent> {
        self.layers.insert(p.digest.clone(), (p.current, p.total));
        if p.done && !self.downloading {
            return None;
        }
        self.downloading = true;
        let (done, total) = self.bytes();
        Some(BootEvent {
            phase: BootPhase::Image,
            detail: Some(format!(
                "pulling {} {}/{} MB",
                self.image,
                done / MB,
                total.div_ceil(MB)
            )),
            bytes: Some((done, total)),
        })
    }

    /// Bytes `(done, total)` over every layer seen.
    pub fn bytes(&self) -> (u64, u64) {
        self.layers
            .values()
            .fold((0, 0), |(d, t), (c, tot)| (d + c, t + tot))
    }

    /// The event once the pull finished: `cached` when nothing downloaded,
    /// else `pulled <ref> <total> MB` (no bytes, so a throttled writer never
    /// drops it).
    pub fn finished(&self) -> BootEvent {
        if self.downloading {
            let (_, total) = self.bytes();
            BootEvent {
                phase: BootPhase::Image,
                detail: Some(format!("pulled {} {} MB", self.image, total.div_ceil(MB))),
                bytes: None,
            }
        } else {
            BootEvent {
                phase: BootPhase::Image,
                detail: Some("cached".to_string()),
                bytes: None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(digest: &str, current: u64, total: u64, done: bool) -> LayerProgress {
        LayerProgress {
            digest: digest.to_string(),
            current,
            total,
            done,
        }
    }

    #[test]
    fn phase_ids_are_stable() {
        let ids: Vec<_> = [
            BootPhase::Image,
            BootPhase::Rootfs,
            BootPhase::Network,
            BootPhase::Vm,
        ]
        .iter()
        .map(|p| p.id())
        .collect();
        assert_eq!(ids, ["image", "rootfs", "network", "vm"]);
    }

    #[test]
    fn an_all_cached_pull_reports_cached() {
        let mut t = PullTally::new("alpine:3");
        assert_eq!(t.record(&layer("a", 5 * MB, 5 * MB, true)), None);
        assert_eq!(t.record(&layer("b", MB, MB, true)), None);
        let fin = t.finished();
        assert_eq!(fin.detail.as_deref(), Some("cached"));
        assert_eq!(fin.bytes, None);
    }

    #[test]
    fn a_download_reports_bytes_over_every_layer() {
        let mut t = PullTally::new("ghcr.io/x/claude:1");
        assert_eq!(t.record(&layer("cached", 10 * MB, 10 * MB, true)), None);
        let ev = t.record(&layer("new", 0, 110 * MB, false)).unwrap();
        assert_eq!(ev.phase, BootPhase::Image);
        assert_eq!(
            ev.detail.as_deref(),
            Some("pulling ghcr.io/x/claude:1 10/120 MB")
        );
        assert_eq!(ev.bytes, Some((10 * MB, 120 * MB)));
        let ev = t.record(&layer("new", 35 * MB, 110 * MB, false)).unwrap();
        assert_eq!(
            ev.detail.as_deref(),
            Some("pulling ghcr.io/x/claude:1 45/120 MB")
        );
        // Once downloading, a completed layer still reports.
        let ev = t.record(&layer("new", 110 * MB, 110 * MB, true)).unwrap();
        assert_eq!(ev.bytes, Some((120 * MB, 120 * MB)));
        assert_eq!(
            t.finished().detail.as_deref(),
            Some("pulled ghcr.io/x/claude:1 120 MB")
        );
        assert_eq!(t.finished().bytes, None, "never throttled away");
    }
}
