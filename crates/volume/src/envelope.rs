//! The outer form that blocks and lists share: a header, a nonce and the
//! compressed content, encrypted.
//!
//! ```text
//! magic (4) | version (u16) | nonce (12) | AES-256-GCM(zstd(content)) + tag (16)
//! ```
//!
//! The header, the set and the name of the object are authenticated with the
//! content, so an object that is moved to another name does not open.

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::Aes256Gcm;
use uuid::Uuid;

use crate::error::{Error, Object, Result};

const VERSION: u16 = 1;
const ZSTD_LEVEL: i32 = 3;
const HEADER: usize = 6;
pub(crate) const NONCE: usize = 12;
const TAG: usize = 16;

/// One object's place: what it is, in which set, encrypted with the key of its
/// name.
pub(crate) struct Envelope {
    pub cipher: Aes256Gcm,
    pub set: Uuid,
    pub object: Object,
}

impl Envelope {
    fn magic(&self) -> &'static [u8; 4] {
        match self.object {
            Object::Block(_) => b"NSBB",
            Object::List(_) => b"NSBL",
        }
    }

    fn associated_data(&self, header: &[u8]) -> Vec<u8> {
        let mut data = header.to_vec();
        data.extend_from_slice(self.set.as_bytes());
        match &self.object {
            Object::Block(id) => data.extend_from_slice(id.as_bytes()),
            Object::List(checkpoint) => data.extend_from_slice(checkpoint.as_bytes()),
        }
        data
    }

    fn damaged(&self, reason: &'static str) -> Error {
        Error::Damaged {
            object: self.object,
            reason,
        }
    }

    /// Compress and encrypt `content` with a new random nonce.
    pub fn seal(&self, content: &[u8]) -> Result<Vec<u8>> {
        let mut nonce = [0u8; NONCE];
        getrandom::fill(&mut nonce)?;
        Ok(self.encrypt(&compress(content), nonce))
    }

    /// Encrypt compressed content. A nonce must never be used twice with one
    /// key, so only [`Envelope::seal`] and the golden files call this.
    pub fn encrypt(&self, compressed: &[u8], nonce: [u8; NONCE]) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER + NONCE + compressed.len() + TAG);
        out.extend_from_slice(self.magic());
        out.extend_from_slice(&VERSION.to_le_bytes());
        let payload = Payload {
            msg: compressed,
            aad: &self.associated_data(&out),
        };
        let encrypted = self
            .cipher
            .encrypt(&nonce.into(), payload)
            .expect("an object is far below the 64 GiB limit of AES-GCM");
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&encrypted);
        out
    }

    /// Check and decrypt `sealed`; the result is still compressed.
    pub fn decrypt(&self, sealed: &[u8]) -> Result<Vec<u8>> {
        let (header, rest) = sealed
            .split_first_chunk::<HEADER>()
            .ok_or_else(|| self.damaged("it is too short"))?;
        let [m0, m1, m2, m3, v0, v1] = *header;
        if [m0, m1, m2, m3] != *self.magic() {
            return Err(self.damaged("it does not start with the right mark"));
        }
        let version = u16::from_le_bytes([v0, v1]);
        if version != VERSION {
            return Err(Error::UnknownVersion {
                object: self.object,
                version,
            });
        }
        let (nonce, encrypted) = rest
            .split_first_chunk::<NONCE>()
            .ok_or_else(|| self.damaged("it is too short"))?;
        let payload = Payload {
            msg: encrypted,
            aad: &self.associated_data(header),
        };
        self.cipher
            .decrypt(&(*nonce).into(), payload)
            .map_err(|_| self.damaged("decryption failed"))
    }

    /// Check, decrypt and decompress `sealed`. Content of more than `limit`
    /// bytes is refused before that much memory is used.
    pub fn open(&self, sealed: &[u8], limit: usize) -> Result<Vec<u8>> {
        zstd::bulk::decompress(&self.decrypt(sealed)?, limit)
            .map_err(|_| self.damaged("its content is too long or not zstd data"))
    }
}

pub(crate) fn compress(content: &[u8]) -> Vec<u8> {
    zstd::bulk::compress(content, ZSTD_LEVEL).expect("zstd compresses any bytes in memory")
}

/// The largest object that `limit` bytes of content can become.
pub(crate) fn max_sealed(limit: usize) -> usize {
    HEADER + NONCE + zstd::zstd_safe::compress_bound(limit) + TAG
}
