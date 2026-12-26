//! The files in `tests/golden`: fixed input and the exact bytes of format
//! version 1. Other implementations (the node agent of the cloud is written
//! in Go) are checked against the same files, so they never change.
//! `tests/golden.rs` restores them.
//!
//! Encrypting is compared from the compressed content on: another version of
//! zstd may compress differently, and what it writes is as valid.

use std::collections::BTreeMap;
use std::path::PathBuf;

use uuid::Uuid;

use crate::block::{self, BlockId, BLOCK_BYTES};
use crate::envelope::{compress, Envelope, NONCE};
use crate::keys::{SetKeys, VolumeKey};
use crate::list::{self, Arch, Checkpoint, Metadata, Reason, MAX_BODY};

/// The fixed input. Nonces are fixed only here.
struct Golden {
    keys: SetKeys,
    block: Vec<u8>,
    id: BlockId,
    checkpoint: Checkpoint,
}

const BLOCK_NONCE: [u8; NONCE] = *b"block nonce.";
const LIST_NONCE: [u8; NONCE] = *b"list nonce..";

impl Golden {
    fn new() -> Self {
        let uuid = |s| Uuid::parse_str(s).unwrap();
        let key = std::array::from_fn(|i| i as u8);
        let set = uuid("6f1d2c3b-4a59-4687-9786-a5b4c3d2e1f0");
        let keys = SetKeys::derive(&VolumeKey::new(key), set);
        let block: Vec<u8> = (0..BLOCK_BYTES).map(|i| (i % 251) as u8).collect();
        let id = BlockId::of(&keys, &block);
        let metadata = Metadata {
            checkpoint: uuid("0b6e7a52-93c4-4d18-8f27-5e9a1c3d7b46"),
            volume: uuid("c2a4e6f8-1b3d-4f5a-8c7e-9d0b2f4a6c8e"),
            previous: Some(uuid("1f2e3d4c-5b6a-4978-8695-a4b3c2d1e0ff")),
            disk_bytes: 4 * BLOCK_BYTES as u64,
            arch: Arch::X86_64,
            uid: 1000,
            gid: 1001,
            created_at_ms: 1_798_243_200_000,
            reason: Reason::Handover,
        };
        Golden {
            keys,
            block,
            id,
            checkpoint: Checkpoint {
                metadata,
                blocks: BTreeMap::from([(1, id), (3, id)]),
            },
        }
    }

    /// Both objects: envelope, nonce, content and path under `tests/golden`.
    fn objects(&self) -> [(Envelope<'_>, [u8; NONCE], Vec<u8>, String); 2] {
        let checkpoint = self.checkpoint.metadata.checkpoint;
        let name = self.id.to_string();
        [
            (
                block::envelope(&self.keys, self.id),
                BLOCK_NONCE,
                self.block.clone(),
                format!("blocks/{}/{name}", &name[..2]),
            ),
            (
                list::envelope(&self.keys, checkpoint),
                LIST_NONCE,
                self.checkpoint.body(),
                format!("lists/{checkpoint}"),
            ),
        ]
    }
}

fn path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name)
}

#[test]
fn the_format_has_not_changed() {
    let golden = Golden::new();
    for (envelope, nonce, content, name) in golden.objects() {
        let stored = std::fs::read(path(&name)).unwrap();
        assert!(
            envelope.open(&stored, MAX_BODY).unwrap() == content,
            "{name}"
        );
        let compressed = envelope.decrypt(&stored).unwrap();
        assert_eq!(envelope.encrypt(&compressed, nonce), stored, "{name}");
    }
}

/// Writes the files. Only for a new format version, in a folder of its own.
#[test]
#[ignore = "writes tests/golden"]
fn write_golden_files() {
    for (envelope, nonce, content, name) in Golden::new().objects() {
        let path = path(&name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, envelope.encrypt(&compress(&content), nonce)).unwrap();
    }
}
