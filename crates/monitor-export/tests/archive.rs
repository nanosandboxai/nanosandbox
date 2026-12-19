//! Archive behaviour against an in-memory bucket and logs written by the real
//! `ActivityWriter`.

use futures::TryStreamExt;
use nanosb_monitor::*;
use nanosb_monitor_export::{store::Target, *};
use object_store::{memory::InMemory, path::Path as Key, ObjectStore, ObjectStoreExt};
use std::path::PathBuf;
use std::sync::Arc;

struct Env {
    dir: tempfile::TempDir,
    store: Arc<InMemory>,
    red: Redactor,
}

impl Env {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            store: Arc::new(InMemory::new()),
            red: Redactor::with_random_key(),
        }
    }
    fn activity(&self, name: &str) -> PathBuf {
        let p = self
            .dir
            .path()
            .join("sandboxes")
            .join(name)
            .join("activity");
        std::fs::create_dir_all(&p).unwrap();
        p
    }
    /// Appends `n` events; small segments force rotation.
    fn write(&self, name: &str, n: u64, segment_bytes: u64, max_total_bytes: u64) {
        let opts = WriterOptions {
            segment_bytes,
            max_total_bytes,
            ..WriterOptions::default()
        };
        let mut w = ActivityWriter::open(&self.activity(name), opts).unwrap();
        for i in 0..n {
            let ev = RawEvent::new(Source::Proc, kind::PROC_EXEC)
                .field("pid", i)
                .field(
                    "argv",
                    serde_json::json!(["curl", "--password", "hunter2hunter2"]),
                );
            w.append(self.red.apply(ev)).unwrap();
        }
    }
    fn target(&self, dest: &str) -> Target {
        Target::new(self.store.clone(), "pre/fix", dest).unwrap()
    }
    fn home(&self) -> MonitorHome {
        MonitorHome::open(&self.dir.path().join("monitor")).unwrap()
    }
    fn archiver(&self) -> Archiver {
        self.archiver_to("mem")
    }
    fn archiver_to(&self, dest: &str) -> Archiver {
        Archiver {
            target: self.target(dest),
            home: self.home(),
            sandboxes_root: self.dir.path().join("sandboxes"),
            labels: Default::default(),
            include_pty: false,
        }
    }
    async fn pass(&self, active: bool) -> PassReport {
        let r = self
            .archiver()
            .run(&PassOptions {
                include_active: active,
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        r
    }
    async fn keys(&self, part: &str) -> Vec<Key> {
        let mut k: Vec<Key> = self
            .store
            .list(None)
            .map_ok(|m| m.location)
            .try_collect()
            .await
            .unwrap();
        k.retain(|k| k.as_ref().contains(part));
        k.sort();
        k
    }
    async fn verify(&self, name: &str) -> ArchiveReport {
        verify_archive(&self.target("mem"), name, None)
            .await
            .unwrap()
    }
}

const ALL: u64 = u64::MAX;

#[tokio::test]
async fn closed_segments_are_archived_once_and_verify() {
    let e = Env::new();
    e.write("box", 20, 1500, ALL);
    let segs = ActivityReader::open(&e.activity("box"))
        .unwrap()
        .segments()
        .len() as u64
        - 1;
    assert!(segs >= 2);
    assert_eq!(e.pass(false).await.segments, segs);
    assert_eq!(e.pass(false).await.segments, 0);
    let r = e.verify("box").await;
    assert_eq!(
        (r.segments, r.problems.len(), r.known_gaps.len()),
        (segs, 0, 0)
    );

    // The native copy is the file on disk, byte for byte.
    let first = &ActivityReader::open(&e.activity("box")).unwrap().segments()[0].clone();
    let key = &e.keys("/native/").await[0];
    let body = e.store.get(key).await.unwrap().bytes().await.unwrap();
    let native = zstd::decode_all(&body[..]).unwrap();
    assert_eq!(native, std::fs::read(first).unwrap());
    assert!(key.as_ref().starts_with("pre/fix/native/sandbox=box/"));
}

#[tokio::test]
async fn no_secret_reaches_the_bucket() {
    let e = Env::new();
    e.write("box", 5, ALL, ALL);
    e.pass(true).await;
    for k in e.keys(".zst").await {
        let body = e.store.get(&k).await.unwrap().bytes().await.unwrap();
        let text = String::from_utf8(zstd::decode_all(&body[..]).unwrap()).unwrap();
        assert!(!text.contains("hunter2"), "{k}");
        assert!(text.contains("[REDACTED:"), "{k}");
    }
}

#[tokio::test]
async fn active_file_that_grows_is_archived_again_without_gaps() {
    let e = Env::new();
    e.write("box", 3, ALL, ALL);
    assert_eq!(e.pass(false).await.segments, 0);
    assert_eq!(e.pass(true).await.segments, 1);
    assert_eq!(e.pass(true).await.segments, 0);
    e.write("box", 4, ALL, ALL);
    assert_eq!(e.pass(true).await.segments, 1);
    let r = e.verify("box").await;
    assert_eq!((r.segments, r.events), (2, 7));
    assert!(r.problems.is_empty() && r.known_gaps.is_empty(), "{r:?}");
}

#[tokio::test]
async fn segments_lost_to_retention_are_a_known_gap() {
    let e = Env::new();
    e.write("box", 4, ALL, ALL);
    e.pass(true).await;
    // Far more than fits: everything after seq 4 rotates and mostly disappears.
    e.write("box", 100, 1500, 6000);
    e.pass(true).await;
    let r = e.verify("box").await;
    assert!(r.problems.is_empty(), "{r:?}");
    assert_eq!(r.known_gaps.len(), 1);
    assert_eq!(e.home().load("box").unwrap().unwrap().gaps, 1);
}

#[tokio::test]
async fn recreated_sandbox_does_not_overwrite_the_old_one() {
    let e = Env::new();
    e.write("box", 3, ALL, ALL);
    e.pass(true).await;
    std::fs::remove_dir_all(e.activity("box")).unwrap();
    e.write("box", 3, ALL, ALL);
    e.pass(true).await;
    let r = e.verify("box").await;
    assert_eq!((r.segments, r.events, r.problems.len()), (2, 6, 0));
}

#[tokio::test]
async fn changing_the_destination_uploads_everything_again() {
    let e = Env::new();
    e.write("box", 3, ALL, ALL);
    e.pass(true).await;
    let opts = PassOptions {
        include_active: true,
        ..Default::default()
    };
    let r = e.archiver_to("other").run(&opts).await.unwrap();
    assert_eq!(r.segments, 1);
}

#[tokio::test]
async fn tampering_in_the_bucket_is_detected() {
    let e = Env::new();
    e.write("box", 20, 1500, ALL);
    e.pass(true).await;
    let native = e.keys("/native/").await;
    let manifests = e.keys("/manifest/").await;
    let original = e
        .store
        .get(&native[1])
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();

    // Edited content.
    let mut text = String::from_utf8(zstd::decode_all(&original[..]).unwrap()).unwrap();
    text = text.replacen("curl", "wget", 1);
    let forged = zstd::encode_all(text.as_bytes(), 3).unwrap();
    e.store.put(&native[1], forged.into()).await.unwrap();
    let r = e.verify("box").await;
    assert!(
        matches!(r.problems[0], ArchiveProblem::Changed { .. }),
        "{r:?}"
    );

    // Deleted content.
    e.store.delete(&native[1]).await.unwrap();
    let r = e.verify("box").await;
    assert!(
        matches!(r.problems[0], ArchiveProblem::Missing { .. }),
        "{r:?}"
    );

    // A whole segment removed, manifest included.
    let saved = e
        .store
        .get(&manifests[1])
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    e.store.delete(&manifests[1]).await.unwrap();
    let r = e.verify("box").await;
    assert!(
        matches!(r.problems[..], [ArchiveProblem::MissingBefore { .. }]),
        "{r:?}"
    );

    // A manifest stored under another segment's key.
    e.store.put(&native[1], original.into()).await.unwrap();
    e.store.put(&manifests[0], saved.into()).await.unwrap();
    let r = e.verify("box").await;
    assert!(
        r.problems
            .iter()
            .any(|p| matches!(p, ArchiveProblem::BadManifest { .. })),
        "{r:?}"
    );
}

#[tokio::test]
async fn a_removed_tail_is_detected_with_the_local_cursor() {
    let e = Env::new();
    e.write("box", 20, 1500, ALL);
    e.pass(true).await;
    let c = e.home().load("box").unwrap().unwrap();
    let head = Some((c.last_seq.unwrap(), c.last_hash.as_deref().unwrap()));
    let t = e.target("mem");
    assert!(verify_archive(&t, "box", head)
        .await
        .unwrap()
        .problems
        .is_empty());
    let last = e.keys("/manifest/").await.pop().unwrap();
    e.store.delete(&last).await.unwrap();
    assert!(matches!(
        verify_archive(&t, "box", head).await.unwrap().problems[..],
        [ArchiveProblem::MissingTail { seq: 20 }]
    ));
}

#[tokio::test]
async fn a_log_damaged_on_the_host_is_archived_and_flagged() {
    let e = Env::new();
    e.write("box", 5, ALL, ALL);
    let p = e.activity("box").join(ACTIVE_FILE);
    let text = std::fs::read_to_string(&p).unwrap();
    std::fs::write(&p, text.replacen(r#""pid":2"#, r#""pid":9"#, 1)).unwrap();
    assert_eq!(e.pass(true).await.segments, 1);
    assert!(matches!(
        e.verify("box").await.problems[..],
        [ArchiveProblem::BrokenChain { .. }]
    ));
}

#[tokio::test]
async fn an_unreadable_segment_does_not_block_later_ones() {
    let e = Env::new();
    e.write("box", 20, 1500, ALL);
    let segs = ActivityReader::open(&e.activity("box")).unwrap();
    let total = segs.segments().len() as u64;
    std::fs::write(&segs.segments()[1], "garbage\n").unwrap();
    assert_eq!(e.pass(true).await.segments, total - 1);
    assert_eq!(e.pass(true).await.segments, 0);
    assert_eq!(e.home().load("box").unwrap().unwrap().unreadable, 1);
    let r = e.verify("box").await;
    assert_eq!((r.known_gaps.len(), r.problems.len()), (1, 0));
}

#[tokio::test]
async fn one_bad_sandbox_does_not_stop_the_others() {
    let e = Env::new();
    e.write("a", 3, ALL, ALL);
    e.write("b", 3, ALL, ALL);
    e.pass(true).await;
    std::fs::write(
        e.dir.path().join("monitor/cursors/object_store/a.json"),
        "broken",
    )
    .unwrap();
    e.write("b", 1, ALL, ALL);
    let r = e
        .archiver()
        .run(&PassOptions {
            include_active: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!((r.segments, r.errors.len()), (1, 1));
    assert_eq!(r.errors[0].0, "a");
}

#[tokio::test]
async fn hostile_names_stay_inside_their_prefix() {
    let e = Env::new();
    for name in ["a=b c", "x%2Fy", "naïve"] {
        e.write(name, 2, ALL, ALL);
    }
    e.pass(true).await;
    for k in e.keys("").await {
        assert!(k.as_ref().starts_with("pre/fix/"));
    }
    assert_eq!(e.keys("/native/sandbox=a%3Db%20c/").await.len(), 1);
    assert_eq!(e.keys("/native/sandbox=x%252Fy/").await.len(), 1);
    for name in ["a=b c", "x%2Fy", "naïve"] {
        let r = e.verify(name).await;
        assert_eq!((r.segments, r.problems.len()), (1, 0), "{name}");
    }
}

#[tokio::test]
async fn recordings_are_archived_only_when_enabled() {
    let e = Env::new();
    e.write("box", 1, ALL, ALL);
    std::fs::write(e.activity("box").join("pty-s1.log"), "hello").unwrap();
    assert_eq!(e.pass(true).await.recordings, 0);
    let mut a = e.archiver();
    a.include_pty = true;
    let mut opts = PassOptions::default();
    // Still being written: wait.
    assert_eq!(a.run(&opts).await.unwrap().recordings, 0);
    opts.include_active = true;
    assert_eq!(a.run(&opts).await.unwrap().recordings, 1);
    assert_eq!(a.run(&opts).await.unwrap().recordings, 0);
    assert_eq!(e.keys("/pty/sandbox=box/s1-").await.len(), 1);
}

/// A bucket that fails after `n` writes.
#[derive(Debug)]
struct Flaky(Arc<InMemory>, std::sync::atomic::AtomicI64);

#[tokio::test]
async fn an_interrupted_upload_leaves_no_manifest_and_resumes() {
    let e = Env::new();
    e.write("box", 20, 1500, ALL);
    let mut a = e.archiver();
    // native + ocsf + manifest of segment one, then only the native of two.
    a.target = Target::new(Arc::new(Flaky(e.store.clone(), 4.into())), "pre/fix", "mem").unwrap();
    let r = a.run(&PassOptions::default()).await.unwrap();
    assert_eq!((r.segments, r.errors.len()), (1, 1));
    assert_eq!(e.keys("/manifest/").await.len(), 1);
    let c = e.home().load("box").unwrap().unwrap();
    assert!(c.last_error.is_some());
    e.pass(false).await;
    assert_eq!(e.home().load("box").unwrap().unwrap().last_error, None);
    let r = e.verify("box").await;
    assert!(r.problems.is_empty() && r.known_gaps.is_empty(), "{r:?}");
}

mod flaky {
    use super::Flaky;
    use futures::stream::BoxStream;
    use object_store::{path::Path, *};
    use std::sync::atomic::Ordering;

    impl std::fmt::Display for Flaky {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("flaky")
        }
    }

    #[async_trait::async_trait]
    impl ObjectStore for Flaky {
        async fn put_opts(&self, l: &Path, p: PutPayload, o: PutOptions) -> Result<PutResult> {
            if self.1.fetch_sub(1, Ordering::SeqCst) <= 0 {
                return Err(Error::NotImplemented {
                    operation: "put".into(),
                    implementer: "flaky".into(),
                });
            }
            self.0.put_opts(l, p, o).await
        }
        async fn put_multipart_opts(
            &self,
            l: &Path,
            o: PutMultipartOptions,
        ) -> Result<Box<dyn MultipartUpload>> {
            self.0.put_multipart_opts(l, o).await
        }
        async fn get_opts(&self, l: &Path, o: GetOptions) -> Result<GetResult> {
            self.0.get_opts(l, o).await
        }
        fn delete_stream(
            &self,
            l: BoxStream<'static, Result<Path>>,
        ) -> BoxStream<'static, Result<Path>> {
            self.0.delete_stream(l)
        }
        fn list(&self, p: Option<&Path>) -> BoxStream<'static, Result<ObjectMeta>> {
            self.0.list(p)
        }
        async fn list_with_delimiter(&self, p: Option<&Path>) -> Result<ListResult> {
            self.0.list_with_delimiter(p).await
        }
        async fn copy_opts(&self, a: &Path, b: &Path, o: CopyOptions) -> Result<()> {
            self.0.copy_opts(a, b, o).await
        }
    }
}
