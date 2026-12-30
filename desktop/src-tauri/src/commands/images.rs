//! Images view (sketch screen 5, upper half): the helper's OCI image cache —
//! list, pull (streamed progress, cancellable), remove, prune.
//!
//! Every call needs the helper's `images` capability; without it the core
//! functions return `Unsupported` before touching the runtime and the page
//! shows its "needs the images capability" banner. Image-in-use refusals come
//! back from the helper as `invalid_state`, which the UI sees as `Conflict`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use nanosb_client::protocol::{ImageInfo, ImagePullProgress};
use nanosb_client::{ImagePullStream, LogStreamCloser, SandboxClient};
use nanosb_host::supervisor::nanosb_home;
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager};
use ts_rs::TS;

use super::sandboxes::{blocking, connect, require_cap};
use crate::error::{ApiError, ApiErrorCode};
use crate::registry_logins::{self, RegistryLogin};

const CAP: &str = "images";

/// One cached image as the table shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ImageRow {
    /// The full reference, passed back to pull / remove.
    pub reference: String,
    /// The Image column: Docker Hub names without `docker.io/(library/)`.
    pub name: String,
    /// The Tag column (`@sha256:…` digest references show the digest).
    pub tag: String,
    pub digest: String,
    #[ts(type = "number")]
    pub size_bytes: u64,
    #[ts(type = "number")]
    pub pulled_at_ms: u64,
    /// Sandboxes (running or stopped) using the image.
    pub used_by: Vec<String>,
    /// `used_by` may be incomplete: some sandbox dir's image cannot be told
    /// (no readable `config.json` yet). The UI shows "unknown".
    pub used_by_unknown: bool,
}

/// `docker.io/library/node:22-alpine` → (`node`, `22-alpine`);
/// `ghcr.io/a/b:1` → (`ghcr.io/a/b`, `1`); `x/y@sha256:…` → (`x/y`, `sha256:…`).
pub fn split_reference(reference: &str) -> (String, String) {
    let (repo, tag) = match reference.split_once('@') {
        Some((repo, digest)) => (repo, digest.to_string()),
        None => {
            // The tag is after the last ':' that follows the last '/'
            // (a registry port like `localhost:5000/x` is not a tag).
            let slash = reference.rfind('/').map_or(0, |i| i + 1);
            match reference[slash..].rfind(':') {
                Some(i) => (
                    &reference[..slash + i],
                    reference[slash + i + 1..].to_string(),
                ),
                None => (reference, "latest".to_string()),
            }
        }
    };
    let name = repo
        .strip_prefix("docker.io/library/")
        .or_else(|| repo.strip_prefix("docker.io/"))
        .unwrap_or(repo);
    (name.to_string(), tag)
}

impl From<ImageInfo> for ImageRow {
    fn from(i: ImageInfo) -> Self {
        let (name, tag) = split_reference(&i.reference);
        Self {
            name,
            tag,
            reference: i.reference,
            digest: i.digest,
            size_bytes: i.size_bytes,
            pulled_at_ms: i.pulled_at_ms,
            used_by: i.used_by,
            used_by_unknown: i.used_by_unknown,
        }
    }
}

/// What `image_prune` removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ImagePruneReport {
    pub removed: Vec<String>,
    #[ts(type = "number")]
    pub freed_bytes: u64,
}

/// What a pull sends on its channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum ImagePullEvent {
    /// Bytes of one layer received so far.
    Progress {
        layer: String,
        #[ts(type = "number")]
        current: u64,
        #[ts(type = "number")]
        total: u64,
        done: bool,
    },
    /// The pull ended: completed (`error` null, `cancelled` false), cancelled
    /// by `image_pull_cancel`, or failed (`error` says why).
    End {
        error: Option<String>,
        cancelled: bool,
    },
}

impl From<ImagePullProgress> for ImagePullEvent {
    fn from(p: ImagePullProgress) -> Self {
        Self::Progress {
            layer: p.layer,
            current: p.current,
            total: p.total,
            done: p.done,
        }
    }
}

/// Returned by `image_pull`; pass to `image_pull_cancel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PullHandle {
    pub id: u32,
}

/// Where a pull delivers its events (a seam for tests).
pub trait PullSink: Send + 'static {
    fn send(&mut self, ev: ImagePullEvent) -> Result<(), String>;
}

impl PullSink for Channel<ImagePullEvent> {
    fn send(&mut self, ev: ImagePullEvent) -> Result<(), String> {
        Channel::send(self, ev).map_err(|e| e.to_string())
    }
}

/// A reference the runtime can parse: non-empty, no whitespace.
pub fn validate_reference(reference: &str) -> Result<&str, ApiError> {
    let r = reference.trim();
    if r.is_empty() || r.chars().any(char::is_whitespace) {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            format!("'{reference}' is not an image reference (e.g. alpine:3.20)"),
        ));
    }
    Ok(r)
}

/// Every cached image, sorted by the Image then Tag column.
pub fn list(client: &SandboxClient, capabilities: &[String]) -> Result<Vec<ImageRow>, ApiError> {
    require_cap(capabilities, CAP)?;
    let mut rows: Vec<ImageRow> = client
        .image_list()?
        .into_iter()
        .map(ImageRow::from)
        .collect();
    rows.sort_by(|a, b| (&a.name, &a.tag).cmp(&(&b.name, &b.tag)));
    Ok(rows)
}

/// Remove `reference`; `Conflict` (naming the sandboxes) while one uses it
/// and `force` is off, or while a running sandbox uses it.
pub fn remove(
    client: &SandboxClient,
    capabilities: &[String],
    reference: &str,
    force: bool,
) -> Result<(), ApiError> {
    require_cap(capabilities, CAP)?;
    let reference = validate_reference(reference)?;
    client.image_remove(reference, force)?;
    Ok(())
}

/// Remove every image no sandbox uses.
pub fn prune(
    client: &SandboxClient,
    capabilities: &[String],
) -> Result<ImagePruneReport, ApiError> {
    require_cap(capabilities, CAP)?;
    let r = client.image_prune()?;
    Ok(ImagePruneReport {
        removed: r.removed,
        freed_bytes: r.freed_bytes,
    })
}

/// A running pull: its socket closer and its reader thread.
pub struct Pull {
    closer: LogStreamCloser,
    cancelling: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Pull {
    /// Hang up (the helper aborts the pull) and wait for the reader thread.
    pub fn cancel(self) {
        self.cancelling.store(true, Ordering::SeqCst);
        if let Err(e) = self.closer.close() {
            eprintln!("nanosb-desktop: closing an image pull failed: {e}");
        }
        if self.thread.join().is_err() {
            eprintln!("nanosb-desktop: an image pull thread panicked");
        }
    }

    pub fn is_finished(&self) -> bool {
        self.thread.is_finished()
    }
}

/// Deliver `stream` to `sink` until it ends, then send [`ImagePullEvent::End`].
fn pump(mut stream: ImagePullStream, mut sink: impl PullSink, cancelling: &AtomicBool) {
    let end = loop {
        match stream.next() {
            Ok(Some(p)) => {
                if let Err(e) = sink.send(p.into()) {
                    eprintln!("nanosb-desktop: image pull channel closed: {e}");
                    return;
                }
            }
            Ok(None) => {
                break ImagePullEvent::End {
                    error: None,
                    cancelled: false,
                }
            }
            Err(_) if cancelling.load(Ordering::SeqCst) => {
                break ImagePullEvent::End {
                    error: None,
                    cancelled: true,
                }
            }
            Err(e) => {
                break ImagePullEvent::End {
                    error: Some(ApiError::from(e).message),
                    cancelled: false,
                }
            }
        }
    };
    if let Err(e) = sink.send(end) {
        eprintln!("nanosb-desktop: image pull channel closed: {e}");
    }
}

/// Start pulling `reference`; progress and the end go to `sink`.
pub fn start_pull(
    client: &SandboxClient,
    capabilities: &[String],
    reference: &str,
    sink: impl PullSink,
) -> Result<Pull, ApiError> {
    require_cap(capabilities, CAP)?;
    let reference = validate_reference(reference)?;
    let stream = client.image_pull_stream(reference)?;
    let closer = stream.closer()?;
    let cancelling = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancelling);
    let thread = std::thread::Builder::new()
        .name("image-pull".into())
        .spawn(move || pump(stream, sink, &flag))
        .map_err(|e| ApiError::internal(format!("spawn image pull reader: {e}")))?;
    Ok(Pull {
        closer,
        cancelling,
        thread,
    })
}

/// Every open pull, by handle id.
#[derive(Default)]
pub struct ImagePulls {
    next: AtomicU32,
    open: Mutex<HashMap<u32, Pull>>,
}

impl ImagePulls {
    fn lock(&self) -> MutexGuard<'_, HashMap<u32, Pull>> {
        self.open.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Track `pull`; also reaps pulls that already ended.
    pub fn insert(&self, pull: Pull) -> PullHandle {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let mut open = self.lock();
        let ended: Vec<u32> = open
            .iter()
            .filter(|(_, p)| p.is_finished())
            .map(|(id, _)| *id)
            .collect();
        for id in ended {
            if let Some(p) = open.remove(&id) {
                p.cancel();
            }
        }
        open.insert(id, pull);
        PullHandle { id }
    }

    /// Cancel `handle`'s pull; `false` when it is not open.
    pub fn cancel(&self, handle: PullHandle) -> bool {
        let pull = self.lock().remove(&handle.id);
        match pull {
            Some(p) => {
                p.cancel();
                true
            }
            None => false,
        }
    }
}

#[tauri::command]
pub async fn image_list(app: AppHandle) -> Result<Vec<ImageRow>, ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        list(&client, &status.capabilities)
    })
    .await
}

/// Pull (or re-pull) `reference`; events go to `on_event`. Cancel with
/// `image_pull_cancel`.
#[tauri::command]
pub async fn image_pull(
    app: AppHandle,
    reference: String,
    on_event: Channel<ImagePullEvent>,
) -> Result<PullHandle, ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        let pull = start_pull(&client, &status.capabilities, &reference, on_event)?;
        Ok(app.state::<ImagePulls>().insert(pull))
    })
    .await
}

/// Cancel a pull started by `image_pull` (idempotent).
#[tauri::command]
pub async fn image_pull_cancel(app: AppHandle, handle: PullHandle) -> Result<(), ApiError> {
    blocking(move || {
        app.state::<ImagePulls>().cancel(handle);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn image_remove(app: AppHandle, reference: String, force: bool) -> Result<(), ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        remove(&client, &status.capabilities, &reference, force)
    })
    .await
}

#[tauri::command]
pub async fn image_prune(app: AppHandle) -> Result<ImagePruneReport, ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        prune(&client, &status.capabilities)
    })
    .await
}

/// The logins for private registries: their registries and user names
/// ([`registry_logins::list`]).
#[tauri::command]
pub async fn registry_logins() -> Result<Vec<RegistryLogin>, ApiError> {
    blocking(|| registry_logins::list(&nanosb_home())).await
}

/// Add a login, or change it (`password` `None`: it stays); the new list.
#[tauri::command]
pub async fn registry_login_save(
    registry: String,
    username: String,
    password: Option<String>,
) -> Result<Vec<RegistryLogin>, ApiError> {
    blocking(move || {
        let password = password.map(zeroize::Zeroizing::new);
        let password = password.as_ref().map(|p| p.as_str());
        registry_logins::save(&nanosb_home(), &registry, &username, password)
    })
    .await
}

/// Delete the login of `registry`; the new list.
#[tauri::command]
pub async fn registry_login_remove(registry: String) -> Result<Vec<RegistryLogin>, ApiError> {
    blocking(move || registry_logins::remove(&nanosb_home(), &registry)).await
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use nanosb_client::protocol::{Response, StreamEvent};
    use nanosb_client::testserver::FakeHelper;

    use super::*;

    fn caps() -> Vec<String> {
        vec!["lifecycle".into(), "images".into()]
    }

    struct ChanSink(mpsc::Sender<ImagePullEvent>);

    impl PullSink for ChanSink {
        fn send(&mut self, ev: ImagePullEvent) -> Result<(), String> {
            self.0.send(ev).map_err(|e| e.to_string())
        }
    }

    fn info(reference: &str, used_by: &[&str]) -> ImageInfo {
        ImageInfo {
            reference: reference.into(),
            digest: "sha256:d".into(),
            size_bytes: 7,
            pulled_at_ms: 9,
            used_by: used_by.iter().map(|s| s.to_string()).collect(),
            used_by_unknown: false,
        }
    }

    #[test]
    fn references_split_into_the_image_and_tag_columns() {
        for (r, name, tag) in [
            ("docker.io/library/node:22-alpine", "node", "22-alpine"),
            ("docker.io/bitnami/redis:7", "bitnami/redis", "7"),
            (
                "ghcr.io/nanosandboxai/claude:latest",
                "ghcr.io/nanosandboxai/claude",
                "latest",
            ),
            ("localhost:5000/x", "localhost:5000/x", "latest"),
            ("localhost:5000/x:2", "localhost:5000/x", "2"),
            ("ghcr.io/a/b@sha256:abc", "ghcr.io/a/b", "sha256:abc"),
        ] {
            assert_eq!(split_reference(r), (name.into(), tag.into()), "{r}");
        }
    }

    #[test]
    fn list_maps_rows_with_used_by() {
        let h = FakeHelper::start();
        h.push_response(&Response::Images {
            images: vec![
                info("docker.io/library/ubuntu:24.04", &[]),
                info("docker.io/library/node:22-alpine", &["web"]),
                info("ghcr.io/nanosandboxai/claude:latest", &["a"]),
            ],
        });
        let c = SandboxClient::connect(h.path()).unwrap();
        let rows = list(&c, &caps()).unwrap();
        // Sorted by the Image column, as the sketch lists them.
        assert_eq!(rows[0].name, "ghcr.io/nanosandboxai/claude");
        assert_eq!(rows[1].name, "node");
        assert_eq!(rows[1].tag, "22-alpine");
        assert_eq!(rows[1].used_by, vec!["web"]);
        assert_eq!(rows[2].name, "ubuntu");
        assert!(rows[2].used_by.is_empty());
        assert!(!rows[2].used_by_unknown);

        // A helper that cannot tell every sandbox's image says so.
        let h = FakeHelper::start();
        h.push_response(&Response::Images {
            images: vec![ImageInfo {
                used_by_unknown: true,
                ..info("docker.io/library/ubuntu:24.04", &[])
            }],
        });
        let c = SandboxClient::connect(h.path()).unwrap();
        assert!(list(&c, &caps()).unwrap()[0].used_by_unknown);
    }

    #[test]
    fn an_in_use_image_remove_surfaces_as_conflict() {
        let h = FakeHelper::start();
        h.push_script(
            r#"{"type":"error","code":"invalid_state","message":"image 'docker.io/library/node:22-alpine' is used by running sandbox(es): web"}"#,
        );
        let c = SandboxClient::connect(h.path()).unwrap();
        let err = remove(&c, &caps(), "docker.io/library/node:22-alpine", true).unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert!(err.message.contains("web"), "{}", err.message);
        assert!(h.requests()[0].contains(r#""force":true"#));
    }

    #[test]
    fn prune_reports_what_was_removed() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"image_pruned","removed":["docker.io/library/ubuntu:24.04"],"freed_bytes":78}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let r = prune(&c, &caps()).unwrap();
        assert_eq!(r.removed, vec!["docker.io/library/ubuntu:24.04"]);
        assert_eq!(r.freed_bytes, 78);
    }

    #[test]
    fn without_the_capability_nothing_reaches_the_runtime() {
        let h = FakeHelper::start();
        let c = SandboxClient::connect(h.path()).unwrap();
        let caps = vec!["lifecycle".to_string()];
        let (tx, _rx) = mpsc::channel();
        let results: Vec<(&str, ApiError)> = vec![
            ("image_list", list(&c, &caps).unwrap_err()),
            ("image_remove", remove(&c, &caps, "x", false).unwrap_err()),
            ("image_prune", prune(&c, &caps).unwrap_err()),
            (
                "image_pull",
                start_pull(&c, &caps, "x", ChanSink(tx)).err().unwrap(),
            ),
        ];
        for (name, err) in results {
            assert_eq!(err.code, ApiErrorCode::Unsupported, "{name}: {err:?}");
        }
        assert!(h.requests().is_empty(), "{:?}", h.requests());
    }

    #[test]
    fn a_bad_reference_is_refused_before_the_runtime() {
        let h = FakeHelper::start();
        let c = SandboxClient::connect(h.path()).unwrap();
        let (tx, _rx) = mpsc::channel();
        let err = start_pull(&c, &caps(), "  ", ChanSink(tx)).err().unwrap();
        assert_eq!(err.code, ApiErrorCode::Conflict);
        let err = remove(&c, &caps(), "a b", false).unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert!(h.requests().is_empty());
    }

    #[test]
    fn a_pull_streams_progress_then_ends() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        h.push_response(&Response::Event(StreamEvent::ImagePull(
            ImagePullProgress {
                layer: "sha256:l".into(),
                current: 10,
                total: 10,
                done: true,
            },
        )));
        h.push_response(&Response::Event(StreamEvent::Done));
        let c = SandboxClient::connect(h.path()).unwrap();
        let (tx, rx) = mpsc::channel();
        let pull = start_pull(&c, &caps(), "alpine:3.20", ChanSink(tx)).unwrap();
        let first = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(first, ImagePullEvent::Progress { done: true, .. }));
        let end = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            end,
            ImagePullEvent::End {
                error: None,
                cancelled: false
            }
        );
        pull.cancel();
        assert!(h.requests()[0].contains(r#""reference":"alpine:3.20""#));
    }

    #[test]
    fn cancelling_a_pull_hangs_up_and_joins_its_thread() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        // No `done`: the pull is still running.
        let c = SandboxClient::connect(h.path()).unwrap();
        let (tx, rx) = mpsc::channel();
        let pulls = ImagePulls::default();
        let handle = pulls.insert(start_pull(&c, &caps(), "alpine", ChanSink(tx)).unwrap());
        std::thread::sleep(Duration::from_millis(50));
        let start = Instant::now();
        assert!(pulls.cancel(handle));
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            ImagePullEvent::End {
                error: None,
                cancelled: true
            }
        );
        assert!(!pulls.cancel(handle), "a second cancel is a no-op");
    }

    #[test]
    fn a_failed_pull_says_why() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        h.push_script(r#"{"type":"error","code":"io","message":"pull 'nope': manifest unknown"}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let (tx, rx) = mpsc::channel();
        let pull = start_pull(&c, &caps(), "nope", ChanSink(tx)).unwrap();
        match rx.recv_timeout(Duration::from_secs(2)).unwrap() {
            ImagePullEvent::End {
                error: Some(e),
                cancelled: false,
            } => assert!(e.contains("manifest unknown"), "{e}"),
            other => panic!("{other:?}"),
        }
        pull.cancel();
    }
}
