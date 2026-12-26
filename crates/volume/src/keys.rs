//! The keys of a volume and its copies.

use std::fmt;

use aes_gcm::{Aes256Gcm, KeyInit};
use hkdf::Hkdf;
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

/// The keys made from a [`VolumeKey`] for one set (a volume and its copies).
/// Each purpose has its own key, so no key is used in two ways.
pub struct SetKeys {
    pub(crate) set: Uuid,
    /// Names blocks (HMAC).
    pub(crate) id: Zeroizing<[u8; 32]>,
    /// Encrypts blocks.
    pub(crate) block: Aes256Gcm,
    /// Encrypts lists.
    pub(crate) list: Aes256Gcm,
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
        let cipher = |info| Aes256Gcm::new((&*expand(info)).into());
        SetKeys {
            set,
            id: expand("nanosandbox volume v1 id"),
            block: cipher("nanosandbox volume v1 block"),
            list: cipher("nanosandbox volume v1 list"),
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
