//! The golden files restore, and saving the same disk gives the same names.
//! `tests/golden/vectors.json` describes them for other implementations.

use std::path::PathBuf;

use nanosb_volume::*;
use serde_json::Value;
use uuid::Uuid;

fn vectors() -> (PathBuf, Value) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let text = std::fs::read(dir.join("vectors.json")).unwrap();
    (dir, serde_json::from_slice(&text).unwrap())
}

fn uuid(value: &Value) -> Uuid {
    value.as_str().unwrap().parse().unwrap()
}

fn key(hex: &Value) -> [u8; 32] {
    let hex = hex.as_str().unwrap();
    std::array::from_fn(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
}

fn metadata_bytes(v: &Value) -> u64 {
    v["metadata"]["disk_bytes"].as_u64().unwrap()
}

#[test]
fn the_golden_checkpoint_restores() {
    let (golden, v) = vectors();
    let keys = SetKeys::derive(&VolumeKey::new(key(&v["test_volume_key"])), uuid(&v["set"]));
    let checkpoint = uuid(&v["metadata"]["checkpoint"]);
    let store = DirStore::open(golden).unwrap();

    let list = Checkpoint::load(&store, &keys, checkpoint).unwrap();
    let blocks: Vec<_> = list
        .blocks()
        .map(|(position, id)| serde_json::json!([position, id.to_string()]))
        .collect();
    assert_eq!(Value::from(blocks), v["blocks"]);

    let dir = tempfile::tempdir().unwrap();
    let disk = dir.path().join("disk.img");
    let metadata = restore(&store, &keys, checkpoint, metadata_bytes(&v), None, &disk).unwrap();
    assert_eq!(serde_json::to_value(&metadata).unwrap(), v["metadata"]);
    let block: Vec<u8> = (0..BLOCK_BYTES).map(|i| (i % 251) as u8).collect();
    let zeros = vec![0u8; BLOCK_BYTES];
    let expected = [&zeros[..], &block, &zeros, &block].concat();
    assert!(std::fs::read(&disk).unwrap() == expected);

    let store = DirStore::open(dir.path().join("store")).unwrap();
    save(&store, &keys, &disk, metadata, Scope::Full).unwrap();
    let again = Checkpoint::load(&store, &keys, checkpoint).unwrap();
    assert_eq!(again, list);
}
