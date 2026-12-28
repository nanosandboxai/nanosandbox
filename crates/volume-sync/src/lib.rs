//! Sharing volumes with the cloud (`docs/decisions/volume-sharing.md`).
//!
//! Everything that needs the cloud happens in **a process of its own** ([`process`]),
//! which runs only while sharing is on. It alone reads the device's credential. The
//! programs that work with sandboxes ask it through a local socket ([`client`]).
//!
//! Three switches must be on before a byte of a volume leaves: the device is signed
//! in, sharing is on, and the volume is linked. [`cloud::Cloud`] checks the first two
//! before every request, and only a link leads to the storage of a volume.

pub mod blobs;
pub mod clean;
pub mod client;
pub mod cloud;
pub mod credential;
pub mod error;
pub mod process;
pub mod secret;
pub mod transfer;
