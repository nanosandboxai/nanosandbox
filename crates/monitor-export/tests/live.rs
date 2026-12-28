//! Runs against a real or emulated bucket:
//!
//! ```text
//! NANOSB_TEST_EXPORT_CONFIG=/path/export.yml \
//!   cargo test -p nanosb-monitor-export --test live -- --ignored
//! ```
//!
//! Credentials come from the environment, as in production. Use a scratch
//! bucket: the objects are left in place.

use nanosb_monitor::*;
use nanosb_monitor_export::{store::Target, *};
use object_store::ObjectStoreExt;

#[tokio::test]
#[ignore = "needs NANOSB_TEST_EXPORT_CONFIG and a bucket"]
async fn archive_roundtrip() {
    let cfg = std::env::var("NANOSB_TEST_EXPORT_CONFIG").expect("NANOSB_TEST_EXPORT_CONFIG");
    let cfg = ExportConfig::load(cfg.as_ref()).unwrap();
    let target = Target::from_config(cfg.object_store.as_ref().unwrap()).unwrap();
    let d = tempfile::tempdir().unwrap();
    // A new name per run, and one that needs percent-encoding.
    let nanos = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let name = format!("live test={nanos}");
    let log = d.path().join("sandboxes").join(&name).join("activity");
    let red = Redactor::with_random_key();
    let mut w = ActivityWriter::open(
        &log,
        WriterOptions {
            segment_bytes: 2000,
            ..WriterOptions::default()
        },
    )
    .unwrap();
    for i in 0..30 {
        w.append(red.apply(RawEvent::new(Source::Proc, kind::PROC_EXEC).field("pid", i)))
            .unwrap();
    }
    drop(w);

    let a = Archiver {
        target: target.clone(),
        home: MonitorHome::open(&d.path().join("monitor")).unwrap(),
        sandboxes_root: d.path().join("sandboxes"),
        labels: cfg.labels,
        include_pty: false,
    };
    let opts = PassOptions {
        include_active: true,
        ..Default::default()
    };
    let r = a.run(&opts).await.unwrap();
    assert!(r.errors.is_empty(), "{:?}", r.errors);
    assert!(r.segments > 2);
    assert_eq!(a.run(&opts).await.unwrap().segments, 0);

    let c = a.home.load(&name).unwrap().unwrap();
    let head = Some((c.last_seq.unwrap(), c.last_hash.as_deref().unwrap()));
    let v = verify_archive(&target, &name, head).await.unwrap();
    assert!(v.problems.is_empty() && v.known_gaps.is_empty(), "{v:?}");
    assert_eq!((v.segments, v.events), (r.segments, 30));

    // An overwritten object is noticed on the real backend too.
    let mut list = target.store.list(Some(&target.path("native").unwrap()));
    let key = loop {
        use futures::StreamExt;
        let m = list.next().await.expect("a native object").unwrap();
        if m.location.as_ref().contains(&nanos.to_string()) {
            break m.location;
        }
    };
    target.store.put(&key, "x".into()).await.unwrap();
    let v = verify_archive(&target, &name, head).await.unwrap();
    assert!(
        matches!(v.problems[0], ArchiveProblem::Changed { .. }),
        "{v:?}"
    );
}
