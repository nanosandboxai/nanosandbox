//! Blocks: 1 MiB pieces of a disk, named by their content.

use std::fmt;

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::envelope::Envelope;
use crate::error::{Error, Object, Result};
use crate::keys::SetKeys;

/// The size of a block. Blocks lie at multiples of it.
pub const BLOCK_BYTES: usize = 1 << 20;

/// The name of a block: an HMAC of its content, so equal blocks of a set are
/// stored once and the name tells nothing without the key.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId([u8; 32]);

impl BlockId {
    /// The id of the block with this content.
    pub(crate) fn of(keys: &SetKeys, block: &[u8]) -> Self {
        let mut mac = Hmac::<Sha256>::new_from_slice(keys.id.as_slice())
            .expect("HMAC takes a key of any length");
        mac.update(block);
        BlockId(mac.finalize().into_bytes().into())
    }

    pub(crate) fn from_bytes(bytes: [u8; 32]) -> Self {
        BlockId(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

/// Lower-case hex: the name of the object in a store.
impl fmt::Display for BlockId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl fmt::Debug for BlockId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BlockId({self})")
    }
}

pub(crate) fn envelope(keys: &SetKeys, id: BlockId) -> Envelope {
    Envelope {
        cipher: keys.block.cipher(id.as_bytes()),
        set: keys.set,
        object: Object::Block(id),
    }
}

/// The object to store for a block whose id is `id`.
pub(crate) fn seal(keys: &SetKeys, id: BlockId, block: &[u8]) -> Result<Vec<u8>> {
    envelope(keys, id).seal(block)
}

/// The content of the stored object `sealed`, checked against `id`.
pub(crate) fn open(keys: &SetKeys, id: BlockId, sealed: &[u8]) -> Result<Vec<u8>> {
    let block = envelope(keys, id).open(sealed, BLOCK_BYTES)?;
    let damaged = |reason| Error::Damaged {
        object: Object::Block(id),
        reason,
    };
    if block.len() != BLOCK_BYTES {
        return Err(damaged("its content is shorter than a block"));
    }
    if BlockId::of(keys, &block) != id {
        return Err(damaged("its content does not match its name"));
    }
    Ok(block)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::VolumeKey;
    use uuid::Uuid;

    fn keys(key: u8, set: u128) -> SetKeys {
        SetKeys::derive(&VolumeKey::new([key; 32]), Uuid::from_u128(set))
    }

    fn sealed(keys: &SetKeys) -> (BlockId, Vec<u8>) {
        let block = vec![7u8; BLOCK_BYTES];
        let id = BlockId::of(keys, &block);
        (id, seal(keys, id, &block).unwrap())
    }

    fn is_damaged(result: Result<Vec<u8>>) -> bool {
        matches!(result, Err(Error::Damaged { .. }))
    }

    #[test]
    fn a_block_comes_back() {
        let k = keys(1, 1);
        let (id, object) = sealed(&k);
        assert_eq!(open(&k, id, &object).unwrap(), vec![7u8; BLOCK_BYTES]);
        // A new nonce each time.
        assert_ne!(sealed(&k).1, object);
    }

    #[test]
    fn every_changed_or_missing_byte_is_found() {
        let k = keys(1, 1);
        let (id, object) = sealed(&k);
        assert!(object.len() < 200, "{} bytes", object.len());
        for i in 0..object.len() {
            for bit in 0..8 {
                let mut bad = object.clone();
                bad[i] ^= 1 << bit;
                assert!(open(&k, id, &bad).is_err(), "byte {i}, bit {bit}");
            }
            assert!(is_damaged(open(&k, id, &object[..i])), "{i} bytes");
        }
        let longer = [&object[..], &[0]].concat();
        assert!(is_damaged(open(&k, id, &longer)));
    }

    #[test]
    fn a_wrong_key_set_or_id_is_refused() {
        let k = keys(1, 1);
        let (id, object) = sealed(&k);
        assert!(is_damaged(open(&keys(2, 1), id, &object)));
        assert!(is_damaged(open(&keys(1, 2), id, &object)));
        assert!(is_damaged(open(&k, BlockId([0; 32]), &object)));
    }

    /// The key of an object opens no other one, whatever the associated data says.
    #[test]
    fn each_block_has_a_key_of_its_own() {
        let k = keys(1, 1);
        let (id, object) = sealed(&k);
        let other = Envelope {
            cipher: k.block.cipher(&[0; 32]),
            ..envelope(&k, id)
        };
        assert!(is_damaged(other.open(&object, BLOCK_BYTES)));
        assert!(envelope(&k, id).open(&object, BLOCK_BYTES).is_ok());
    }

    #[test]
    fn an_unknown_version_is_named() {
        let k = keys(1, 1);
        let (id, mut object) = sealed(&k);
        object[4] = 2;
        assert!(matches!(
            open(&k, id, &object),
            Err(Error::UnknownVersion { version: 2, object: Object::Block(b) }) if b == id
        ));
    }

    /// Objects that only a holder of the key can make, and that still are not
    /// a block with this id.
    #[test]
    fn content_of_another_length_or_id_is_refused() {
        let k = keys(1, 1);
        for len in [0, BLOCK_BYTES - 1, BLOCK_BYTES + 1, 64 * BLOCK_BYTES] {
            let content = vec![7u8; len];
            let id = BlockId::of(&k, &content);
            let object = seal(&k, id, &content).unwrap();
            assert!(is_damaged(open(&k, id, &object)), "{len} bytes");
        }
        let (id, _) = sealed(&k);
        let other = seal(&k, id, &vec![8u8; BLOCK_BYTES]).unwrap();
        assert!(is_damaged(open(&k, id, &other)));
        let not_zstd = envelope(&k, id).encrypt(b"not zstd", [0; 12]);
        assert!(is_damaged(open(&k, id, &not_zstd)));
    }
}
