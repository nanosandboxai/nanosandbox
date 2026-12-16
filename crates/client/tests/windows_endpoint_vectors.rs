//! The Windows endpoint → pipe-name test vectors every SDK checks
//! (`sdk/conformance/windows-endpoint-vectors.json`, protocol.md §2.1) match
//! the reference mapping, `nanosb_platform::local::endpoint_name`.
#![cfg(windows)]

use std::path::Path;

use nanosb_platform::local::endpoint_name;

#[test]
fn sdk_vectors_match_endpoint_name() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../sdk/conformance/windows-endpoint-vectors.json");
    let raw = std::fs::read_to_string(&file).expect("read vectors");
    let doc: serde_json::Value = serde_json::from_str(&raw).expect("parse vectors");
    let vectors = doc["vectors"].as_array().expect("vectors array");
    assert!(vectors.len() >= 10, "too few vectors: {}", vectors.len());
    for v in vectors {
        let path = v["path"].as_str().expect("path");
        let pipe = v["pipe"].as_str().expect("pipe");
        assert_eq!(endpoint_name(Path::new(path)), pipe, "vector {path}");
    }
}
