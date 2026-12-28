//! The keys of a volume and its copies.

use std::fmt;

use aes_gcm::{Aes256Gcm, KeyInit};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use uuid::Uuid;
use zeroize::Zeroizing;

/// The random 32-byte key that a volume shares with its copies. It is wiped
/// from memory when dropped.
pub struct VolumeKey(Zeroizing<[u8; 32]>);

impl VolumeKey {
    pub fn new(bytes: [u8; 32]) -> Self {
        VolumeKey(Zeroizing::new(bytes))
    }
}

impl fmt::Debug for VolumeKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("VolumeKey(..)")
    }
}

/// Makes a key for each object of one kind from the object's name. A random
/// nonce is safe for about 2^32 messages with one key. Here a key only ever
/// encrypts one object, so a set can have any number of them.
pub(crate) struct ObjectKeys(Zeroizing<[u8; 32]>);

impl ObjectKeys {
    /// The cipher of the object called `name`: its key is HMAC-SHA256 of the name.
    pub fn cipher(&self, name: &[u8]) -> Aes256Gcm {
        let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(self.0.as_slice())
            .expect("HMAC takes a key of any length");
        mac.update(name);
        let key: Zeroizing<[u8; 32]> = Zeroizing::new(mac.finalize().into_bytes().into());
        Aes256Gcm::new((&*key).into())
    }
}

/// The keys made from a [`VolumeKey`] for one set (a volume and its copies).
/// Each purpose has its own key, so no key is used in two ways.
pub struct SetKeys {
    pub(crate) set: Uuid,
    /// Names blocks (HMAC).
    pub(crate) id: Zeroizing<[u8; 32]>,
    /// Gives each block the key it is encrypted with.
    pub(crate) block: ObjectKeys,
    /// The same for lists.
    pub(crate) list: ObjectKeys,
}

impl SetKeys {
    /// Derive the keys of `set` with HKDF-SHA256.
    pub fn derive(key: &VolumeKey, set: Uuid) -> Self {
        let hkdf = Hkdf::<Sha256>::new(Some(set.as_bytes()), key.0.as_slice());
        let expand = |info: &str| {
            let mut out = Zeroizing::new([0u8; 32]);
            hkdf.expand(info.as_bytes(), out.as_mut_slice())
                .expect("HKDF-SHA256 gives up to 8160 bytes");
            out
        };
        SetKeys {
            set,
            id: expand("nanosandbox volume v1 id"),
            block: ObjectKeys(expand("nanosandbox volume v1 block")),
            list: ObjectKeys(expand("nanosandbox volume v1 list")),
        }
    }
}

impl fmt::Debug for SetKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SetKeys({}, ..)", self.set)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_shows_no_key_bytes() {
        let key = VolumeKey::new([0xab; 32]);
        let set = Uuid::from_u128(7);
        assert_eq!(format!("{key:?}"), "VolumeKey(..)");
        assert_eq!(
            format!("{:?}", SetKeys::derive(&key, set)),
            format!("SetKeys({set}, ..)")
        );
    }
}
