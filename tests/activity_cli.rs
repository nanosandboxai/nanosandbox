//! `nanosb activity` against a real log written by the monitor crate.

use assert_cmd::Command;
use nanosb_monitor::{kind, ActivityWriter, RawEvent, Redactor, Source, WriterOptions};
use predicates::prelude::*;
use serde_json::json;
use std::path::Path;

fn write_run(home: &Path, sandbox: &str, events: Vec<RawEvent>) {
    let dir = home.join("sandboxes").join(sandbox).join("activity");
    std::fs::create_dir_all(&dir).unwrap();
    let r = Redactor::with_random_key();
    let mut w = ActivityWriter::open(&dir, WriterOptions::default()).unwrap();
    for e in events {
        w.append(r.apply(e)).unwrap();
    }
}

fn header() -> RawEvent {
    RawEvent::new(Source::Host, kind::MONITOR_CONFIG).field("agent", "opencode")
}

fn exec(argv: serde_json::Value) -> RawEvent {
    RawEvent::new(Source::Exec, kind::EXEC_REQUEST).field("argv", argv)
}

fn nanosb(home: &Path) -> Command {
    let mut c = Command::cargo_bin("nanosb").unwrap();
    c.env("HOME", home).env("NANOSB_HOME", home);
    c
}

#[test]
fn learn_then_detect_flags_only_new_behaviour() {
    let d = tempfile::tempdir().unwrap();
    write_run(
        d.path(),
        "trusted",
        vec![header(), exec(json!(["git", "status"]))],
    );
    write_run(
        d.path(),
        "suspect",
        vec![
            header(),
            exec(json!(["git", "push"])),
            exec(json!(["sh", "-c", "cat ~/.aws/credentials"])),
            RawEvent::new(Source::Net, kind::NET_FLOW_OPEN)
                .field("dst_ip", "5.6.7.8")
                .field("dst_scope", "internet")
                .field("name_source", "dns")
                .field("name", "paste.example.com"),
        ],
    );
    nanosb(d.path())
        .args(["activity", "learn", "trusted"])
        .assert()
        .success()
        .stdout(predicate::str::contains("opencode baseline"));
    assert!(d.path().join("monitor/profiles/opencode.json").exists());

    let out = nanosb(d.path())
        .args(["activity", "detect", "suspect", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let findings: Vec<serde_json::Value> = serde_json::from_slice(&out).unwrap();
    let rules: Vec<&str> = findings
        .iter()
        .map(|f| f["rule"].as_str().unwrap())
        .collect();
    assert!(rules.contains(&"seq.read_then_send"), "{rules:?}");
    assert!(rules.contains(&"baseline.first_seen"), "{rules:?}");
    // git was learned, so only `sh` and the new domain are first-seen.
    let firsts: Vec<&str> = findings
        .iter()
        .filter(|f| f["rule"] == "baseline.first_seen")
        .map(|f| f["summary"].as_str().unwrap())
        .collect();
    assert!(
        firsts.iter().any(|s| s.contains("executable sh")),
        "{firsts:?}"
    );
    assert!(
        firsts.iter().any(|s| s.contains("paste.example.com")),
        "{firsts:?}"
    );
    assert!(
        !firsts.iter().any(|s| s.contains("executable git")),
        "{firsts:?}"
    );
}

#[test]
fn learn_without_an_agent_header_fails_clearly() {
    let d = tempfile::tempdir().unwrap();
    write_run(d.path(), "anon", vec![exec(json!(["ls"]))]);
    nanosb(d.path())
        .args(["activity", "learn", "anon"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("no run header"));
}
