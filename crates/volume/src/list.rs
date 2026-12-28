//! Lists: which block lies where on the disk of a checkpoint.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use uuid::Uuid;

use crate::block::{BlockId, BLOCK_BYTES};
use crate::envelope::Envelope;
use crate::error::{Error, Object, Result};
use crate::keys::SetKeys;
use crate::store::BlockStore;

/// The largest disk, 1 TiB. It bounds the memory that a list can take
/// (1,048,576 blocks, about 36 MiB).
const MAX_BLOCKS: u32 = 1 << 20;
/// Bytes of one entry: the position and the block id.
const ENTRY: usize = 4 + 32;
/// Far above what [`Metadata`] can become as JSON.
const MAX_METADATA: usize = 4096;
/// The longest list body.
pub(crate) const MAX_BODY: usize = 4 + MAX_METADATA + 4 + MAX_BLOCKS as usize * ENTRY;

/// The processor type of the programs on a disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Arch {
    #[serde(rename = "aarch64")]
    Aarch64,
    #[serde(rename = "x86_64")]
    X86_64,
}

/// Why a checkpoint was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reason {
    Stop,
    Delete,
    Expiry,
    Timer,
    Handover,
    Copy,
    Manual,
}

/// What a checkpoint says about itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metadata {
    pub checkpoint: Uuid,
    pub volume: Uuid,
    /// The checkpoint this one follows; for the first one of a copy, the
    /// checkpoint it was copied from.
    #[serde(deserialize_with = "present")]
    pub previous: Option<Uuid>,
    pub disk_bytes: u64,
    pub arch: Arch,
    /// The owner of the home folder on the disk.
    pub uid: u32,
    pub gid: u32,
    /// Milliseconds since 1970-01-01 UTC.
    pub created_at_ms: u64,
    pub reason: Reason,
}

/// `null` or a value: without this, serde also takes a missing field.
fn present<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Option<Uuid>, D::Error> {
    Option::deserialize(d)
}

/// The number of blocks of a disk with `bytes` bytes.
pub(crate) fn block_count(bytes: u64) -> Result<u32> {
    let block = BLOCK_BYTES as u64;
    match u32::try_from(bytes / block) {
        Ok(n @ 1..=MAX_BLOCKS) if bytes.is_multiple_of(block) => Ok(n),
        _ => Err(Error::DiskSize { bytes }),
    }
}

/// A checkpoint: its metadata and the blocks of its disk. A position without
/// a block holds zeros.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    pub(crate) metadata: Metadata,
    pub(crate) blocks: BTreeMap<u32, BlockId>,
}

impl Checkpoint {
    pub fn metadata(&self) -> &Metadata {
        &self.metadata
    }

    /// The blocks with their positions (in blocks, not bytes), rising.
    pub fn blocks(&self) -> impl Iterator<Item = (u32, BlockId)> + '_ {
        self.blocks.iter().map(|(position, id)| (*position, *id))
    }

    /// Read the list of `checkpoint` from `store` and check it.
    pub fn load(store: &dyn BlockStore, keys: &SetKeys, checkpoint: Uuid) -> Result<Self> {
        Self::open(keys, checkpoint, &store.get_list(checkpoint)?)
    }

    pub(crate) fn seal(&self, keys: &SetKeys) -> Result<Vec<u8>> {
        envelope(keys, self.metadata.checkpoint).seal(&self.body())
    }

    /// Open the list stored as `checkpoint`.
    fn open(keys: &SetKeys, checkpoint: Uuid, sealed: &[u8]) -> Result<Self> {
        let body = envelope(keys, checkpoint).open(sealed, MAX_BODY)?;
        Self::parse(checkpoint, &body).map_err(|reason| Error::Damaged {
            object: Object::List(checkpoint),
            reason,
        })
    }

    pub(crate) fn body(&self) -> Vec<u8> {
        let json = serde_json::to_vec(&self.metadata).expect("metadata is plain JSON");
        let mut out = Vec::with_capacity(4 + json.len() + 4 + self.blocks.len() * ENTRY);
        out.extend_from_slice(&(json.len() as u32).to_le_bytes());
        out.extend_from_slice(&json);
        out.extend_from_slice(&(self.blocks.len() as u32).to_le_bytes());
        for (position, id) in &self.blocks {
            out.extend_from_slice(&position.to_le_bytes());
            out.extend_from_slice(id.as_bytes());
        }
        out
    }

    fn parse(checkpoint: Uuid, body: &[u8]) -> std::result::Result<Self, &'static str> {
        const SHORT: &str = "its list ends too early";
        let (len, rest) = split_u32(body).ok_or(SHORT)?;
        let (json, rest) = rest.split_at_checked(len as usize).ok_or(SHORT)?;
        let metadata: Metadata =
            serde_json::from_slice(json).map_err(|_| "its metadata cannot be read")?;
        if metadata.checkpoint != checkpoint {
            return Err("it is the list of another checkpoint");
        }
        let disk = block_count(metadata.disk_bytes).map_err(|_| "its disk size is not valid")?;
        let (count, entries) = split_u32(rest).ok_or(SHORT)?;
        if entries.len() as u64 != u64::from(count) * ENTRY as u64 {
            return Err("its number of blocks is wrong");
        }
        let mut blocks = BTreeMap::new();
        for entry in entries.as_chunks::<ENTRY>().0 {
            let (position, id) = split_u32(entry).ok_or(SHORT)?;
            if position >= disk {
                return Err("a block lies past the end of the disk");
            }
            if blocks.last_key_value().is_some_and(|(p, _)| *p >= position) {
                return Err("its blocks are out of order");
            }
            blocks.insert(
                position,
                BlockId::from_bytes(id.try_into().map_err(|_| SHORT)?),
            );
        }
        Ok(Checkpoint { metadata, blocks })
    }
}

pub(crate) fn envelope(keys: &SetKeys, checkpoint: Uuid) -> Envelope {
    Envelope {
        cipher: keys.list.cipher(checkpoint.as_bytes()),
        set: keys.set,
        object: Object::List(checkpoint),
    }
}

fn split_u32(bytes: &[u8]) -> Option<(u32, &[u8])> {
    let (first, rest) = bytes.split_first_chunk::<4>()?;
    Some((u32::from_le_bytes(*first), rest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::VolumeKey;

    const MIB: u64 = 1 << 20;

    fn keys(key: u8, set: u128) -> SetKeys {
        SetKeys::derive(&VolumeKey::new([key; 32]), Uuid::from_u128(set))
    }

    fn checkpoint(positions: &[u32]) -> Checkpoint {
        Checkpoint {
            metadata: Metadata {
                checkpoint: Uuid::from_u128(1),
                volume: Uuid::from_u128(2),
                previous: None,
                disk_bytes: 8 * MIB,
                arch: Arch::X86_64,
                uid: 1000,
                gid: 1000,
                created_at_ms: 1_790_000_000_000,
                reason: Reason::Stop,
            },
            blocks: positions
                .iter()
                .map(|p| (*p, BlockId::from_bytes([*p as u8; 32])))
                .collect(),
        }
    }

    fn open(k: &SetKeys, id: Uuid, object: &[u8]) -> Result<Checkpoint> {
        Checkpoint::open(k, id, object)
    }

    /// Open `body`, sealed as a holder of the key could.
    fn open_body(body: &[u8]) -> Result<Checkpoint> {
        let (k, id) = (keys(1, 1), Uuid::from_u128(1));
        open(&k, id, &envelope(&k, id).seal(body).unwrap())
    }

    fn reason(result: Result<Checkpoint>) -> &'static str {
        match result {
            Err(Error::Damaged { reason, .. }) => reason,
            other => panic!("expected damage, got {other:?}"),
        }
    }

    #[test]
    fn a_list_comes_back() {
        let k = keys(1, 1);
        for positions in [&[][..], &[0, 3, 7]] {
            let list = checkpoint(positions);
            let object = list.seal(&k).unwrap();
            assert_eq!(open(&k, Uuid::from_u128(1), &object).unwrap(), list);
            assert_eq!(list.blocks().map(|(p, _)| p).collect::<Vec<_>>(), positions);
        }
    }

    #[test]
    fn every_changed_or_missing_byte_is_found() {
        let k = keys(1, 1);
        let id = Uuid::from_u128(1);
        let object = checkpoint(&[0, 3]).seal(&k).unwrap();
        for i in 0..object.len() {
            let mut bad = object.clone();
            bad[i] ^= 1;
            assert!(open(&k, id, &bad).is_err(), "byte {i}");
            assert!(open(&k, id, &object[..i]).is_err(), "{i} bytes");
        }
        assert!(open(&k, id, &[&object[..], &[0]].concat()).is_err());
    }

    #[test]
    fn a_wrong_key_set_or_checkpoint_is_refused() {
        let (k, id) = (keys(1, 1), Uuid::from_u128(1));
        let list = checkpoint(&[0]);
        let object = list.seal(&k).unwrap();
        reason(open(&keys(2, 1), id, &object));
        reason(open(&keys(1, 2), id, &object));
        reason(open(&k, Uuid::from_u128(9), &object));
        // Sealed under the asked name, but the metadata names another one.
        let other = Uuid::from_u128(9);
        let moved = envelope(&k, other).seal(&list.body()).unwrap();
        assert_eq!(
            reason(open(&k, other, &moved)),
            "it is the list of another checkpoint"
        );
    }

    #[test]
    fn an_unknown_version_is_named() {
        let k = keys(1, 1);
        let mut object = checkpoint(&[]).seal(&k).unwrap();
        object[5] = 1;
        assert!(matches!(
            open(&k, Uuid::from_u128(1), &object),
            Err(Error::UnknownVersion { version: 257, .. })
        ));
    }

    #[test]
    fn malformed_lists_are_refused() {
        assert_eq!(
            reason(open_body(&checkpoint(&[8]).body())),
            "a block lies past the end of the disk"
        );
        let good = checkpoint(&[2, 5]).body();
        let entries = good.len() - 2 * ENTRY;
        let count = entries - 4;

        let mut swapped = good.clone();
        swapped[entries..].rotate_left(ENTRY);
        assert_eq!(reason(open_body(&swapped)), "its blocks are out of order");
        let mut twice = good.clone();
        twice.copy_within(entries..entries + ENTRY, entries + ENTRY);
        assert_eq!(reason(open_body(&twice)), "its blocks are out of order");

        let trailing = [&good[..], &[0]].concat();
        assert_eq!(
            reason(open_body(&trailing)),
            "its number of blocks is wrong"
        );
        let mut huge = good.clone();
        huge[count..entries].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(reason(open_body(&huge)), "its number of blocks is wrong");

        for len in 0..good.len() {
            reason(open_body(&good[..len]));
        }
        let mut long_json = good.clone();
        long_json[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(reason(open_body(&long_json)), "its list ends too early");
        reason(open_body(&vec![0; MAX_BODY + 1]));
    }

    #[test]
    fn malformed_metadata_is_refused() {
        let json = serde_json::to_string(&checkpoint(&[]).metadata).unwrap();
        let open_json = |json: &str| {
            let len = (json.len() as u32).to_le_bytes();
            open_body(&[&len[..], json.as_bytes(), &[0; 4]].concat())
        };
        open_json(&json).unwrap();
        for (from, to) in [
            ("\"previous\":null,", ""),
            ("\"uid\"", "\"extra\":1,\"uid\""),
            ("\"stop\"", "\"other\""),
            ("\"x86_64\"", "\"riscv64\""),
        ] {
            let bad = json.replace(from, to);
            assert_ne!(bad, json);
            assert_eq!(reason(open_json(&bad)), "its metadata cannot be read");
        }
        let odd = json.replace("8388608", "8388609");
        assert_eq!(reason(open_json(&odd)), "its disk size is not valid");
    }

    #[test]
    fn disk_sizes() {
        assert_eq!(block_count(MIB).unwrap(), 1);
        assert_eq!(block_count(1 << 40).unwrap(), MAX_BLOCKS);
        for bad in [0, 1, MIB - 1, MIB + 1, (1 << 40) + MIB, u64::MAX] {
            assert!(matches!(block_count(bad), Err(Error::DiskSize { bytes }) if bytes == bad));
        }
    }
}
