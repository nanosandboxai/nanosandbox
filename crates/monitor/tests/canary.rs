use nanosb_monitor::*;
use std::sync::Arc;

const CANARIES: &[(&str, &str)] = &[
    ("env-secret", "CANARY-env-7f3a9b2c1d"),
    ("store-secret", "CANARY/store+4e5f6a=7b"),
    ("api-key", "sk-ant-api03-CANARYCANARYCANARYCANARY00"),
    ("gh-token", "ghp_CANARY6789abcdefghijABCDEFGHIJ0123"),
    ("url-pass", "CANARYurlpass99"),
    ("query-val", "CANARYqueryval42"),
    ("flag-val", "CANARYflagval77"),
    (
        "file-content",
        "CANARY-file-content-should-never-be-collected",
    ),
    ("http-body", "CANARY-http-body-should-never-be-collected"),
    ("osc-title", "CANARY-osc-title-0123456789"),
];

fn all_bytes(dir: &std::path::Path) -> Vec<u8> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_file() {
            out.extend(std::fs::read(p).unwrap());
        }
    }
    out
}
fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn no_canary_reaches_the_activity_directory() {
    let d = tempfile::tempdir().unwrap();
    let red = Arc::new(Redactor::with_random_key());
    red.add_env("MY_SERVICE_TOKEN", CANARIES[0].1);
    red.add_secret(CANARIES[1].1);
    red.add_secret(CANARIES[9].1);
    let (rec, h) = Recorder::start(
        ActivityWriter::open(d.path(), WriterOptions::default()).unwrap(),
        red.clone(),
        RecorderOptions::default(),
    );

    let b64 = {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(CANARIES[1].1)
    };
    h.record(
        RawEvent::new(Source::Exec, kind::EXEC_REQUEST)
            .field(
                "argv",
                serde_json::json!([
                    "deploy",
                    "--password",
                    CANARIES[6].1,
                    format!("X={}", CANARIES[0].1)
                ]),
            )
            .field(
                "env",
                serde_json::json!([format!("MY_SERVICE_TOKEN={}", CANARIES[0].1)]),
            )
            .field("stdin", CANARIES[7].1)
            .field("hdrs", serde_json::json!({ CANARIES[3].1: 1 })),
    );
    h.record(RawEvent::new(Source::Proc, kind::PROC_EXEC).field(
        "argv",
        serde_json::json!([
            "curl",
            "-H",
            format!("Authorization: Bearer {}", CANARIES[2].1),
            format!(
                "https://u:{}@h.test/p?k={}&b={}",
                CANARIES[4].1, CANARIES[5].1, b64
            )
        ]),
    ));
    h.record(
        RawEvent::new(Source::Exec, kind::EXEC_FS)
            .field("path", "/home/developer/.env")
            .field("content", CANARIES[7].1),
    );
    h.record(
        RawEvent::new(Source::Net, kind::NET_HTTP)
            .field("host", "h.test")
            .field("path", format!("/a?t={}", CANARIES[5].1))
            .field("body", CANARIES[8].1),
    );

    // terminal output, split mid-secret, written through the only door there is for terminal bytes
    let basic = {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(format!("user:{}", CANARIES[1].1))
    };
    let hexed = hex::encode(CANARIES[1].1);
    let mut s = red.stream();
    let term = format!("$ env\r\nMY_SERVICE_TOKEN={}\r\n$ gh auth token\r\n{}\r\n{}\r\n\x1b]0;deploy {}\x07Authorization: Basic {}\r\n{}\r\n[REDACTED:x:{}]\r\n",
        CANARIES[0].1, CANARIES[3].1, b64, CANARIES[9].1, basic, hexed, CANARIES[2].1);
    let (a, b) = term.as_bytes().split_at(term.len() / 2);
    let mut pty = PtyLogWriter::open(d.path(), "s1", DEFAULT_PTY_SESSION_BYTES).unwrap();
    pty.append(s.push(a)).unwrap();
    pty.append(s.push(b)).unwrap();
    pty.append(s.finish()).unwrap();

    rec.shutdown().unwrap();
    let bytes = all_bytes(d.path());
    for (name, canary) in CANARIES {
        assert!(!contains(&bytes, canary.as_bytes()), "canary {name} leaked");
    }
    assert!(
        !contains(&bytes, b64.as_bytes()),
        "base64 of store-secret leaked"
    );
    assert!(
        !contains(&bytes, hexed.as_bytes()),
        "hex of store-secret leaked"
    );
    for form in nanosb_monitor::b64_inner_forms_for_tests(CANARIES[1].1.as_bytes()) {
        assert!(
            !contains(&bytes, form.as_bytes()),
            "an aligned base64 form of store-secret leaked"
        );
    }
    assert!(
        contains(&bytes, b"/home/developer/.env"),
        "paths must be kept (spec 8.5)"
    );
    assert!(contains(&bytes, b"content_len"));
    assert_eq!(scan_dir(d.path()).unwrap(), vec![]);
    assert!(verify(d.path()).unwrap().breaks.is_empty());
}
