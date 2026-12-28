//! `nanosb monitor` without a cloud account.
#![cfg(feature = "monitor-export")]

use assert_cmd::Command;
use predicates::prelude::*;

fn nanosb(home: &std::path::Path) -> Command {
    let mut c = Command::cargo_bin("nanosb").unwrap();
    c.env("HOME", home)
        .env("NANOSB_HOME", home)
        .env_remove("NANOSB_MONITOR_EXPORT")
        .arg("monitor");
    c
}

fn configure(home: &std::path::Path, yaml: &str) {
    let dir = home.join("monitor");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("export.yml"), yaml).unwrap();
}

#[test]
fn upload_without_configuration_names_the_file() {
    let d = tempfile::tempdir().unwrap();
    nanosb(d.path())
        .arg("upload")
        .assert()
        .failure()
        .stderr(predicate::str::contains("monitor/export.yml"));
}

#[test]
fn credentials_in_the_configuration_are_refused_without_echo() {
    let d = tempfile::tempdir().unwrap();
    configure(d.path(), "object_store: { url: 's3://K:SECRETVAL@b' }");
    nanosb(d.path())
        .arg("upload")
        .assert()
        .failure()
        .stderr(predicate::str::contains("SECRETVAL").not());
}

#[test]
fn status_works_without_configuration() {
    let d = tempfile::tempdir().unwrap();
    nanosb(d.path())
        .arg("status")
        .assert()
        .success()
        .stdout(predicate::str::contains("No sandbox"));
    std::fs::create_dir_all(d.path().join("sandboxes/box/activity")).unwrap();
    nanosb(d.path())
        .args(["status", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"waiting_segments\": 0"));
}

#[test]
fn an_unreachable_store_fails_and_is_recorded() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("sandboxes/box/activity");
    std::fs::create_dir_all(&dir).unwrap();
    let line = format!(
        r#"{{"v":1,"seq":1,"ep":"00000000","ts":"2026-12-19T00:00:00.000Z","src":"host","kind":"sensor.start","origin":"host","prev":"{}"}}"#,
        "0".repeat(64)
    );
    std::fs::write(dir.join("activity.jsonl"), line + "\n").unwrap();
    // Port 9 on loopback: nothing listens there.
    configure(
        d.path(),
        "object_store: { url: 's3://b', region: r, endpoint: 'http://127.0.0.1:9' }",
    );
    nanosb(d.path())
        .args(["upload", "box", "--include-active"])
        .env("AWS_ACCESS_KEY_ID", "test")
        .env("AWS_SECRET_ACCESS_KEY", "SECRETVAL")
        .assert()
        .failure()
        .stderr(
            predicate::str::contains("cloud storage")
                .and(predicate::str::contains("SECRETVAL").not()),
        );
    nanosb(d.path())
        .arg("status")
        .assert()
        .success()
        .stdout(predicate::str::contains("last error"));
}
