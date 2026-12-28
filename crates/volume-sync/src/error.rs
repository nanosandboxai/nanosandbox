//! What can go wrong between this device and the cloud.

use std::io;
use std::path::{Path, PathBuf};

use nanosb_host::volumes::VolumeError;

/// None of these holds a credential, a key or an access.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// One of the switches is off, so nothing was sent.
    #[error("{0}")]
    Off(String),
    /// The cloud does not take the credential of this device.
    #[error("the cloud does not know this device any more ({0}): sign in again")]
    SignedOut(String),
    /// The volume, or the link to it, is not in the cloud.
    #[error("the cloud does not have this volume, or this device is not linked to it")]
    NotFound,
    /// Somebody else has the right to write: `stale-writer`, or `not-current`.
    #[error("{0}")]
    LostRight(String),
    /// `volume-in-use`: who writes, as the cloud says it.
    #[error("{0}")]
    InUse(String),
    /// `blocks-missing`: these blocks have to be uploaded again.
    #[error("{} or more blocks did not arrive in the storage", .0.len())]
    BlocksMissing(Vec<String>),
    /// `conflict`: the name is taken.
    #[error("{0}")]
    NameTaken(String),
    /// Any other refusal. Asking again does not help.
    #[error("{0}")]
    Refused(String),
    /// The storage does not take the access any more.
    #[error("the access to the storage has ended")]
    AccessEnded,
    /// The network, or a cloud that is busy. Asking again can help.
    #[error("{0}")]
    Unreachable(String),
    #[error("the key store of the system cannot be used: {0}")]
    KeyStore(String),
    #[error(transparent)]
    Checkpoint(nanosb_volume::Error),
    #[error(transparent)]
    Volume(VolumeError),
    #[error("{}: {source}", .path.display())]
    Io { path: PathBuf, source: io::Error },
    /// Something this device cannot do now, in words for the user.
    #[error("{0}")]
    Not(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn io(path: &Path) -> impl FnOnce(io::Error) -> Error + '_ {
        move |source| Error::Io {
            path: path.to_path_buf(),
            source,
        }
    }

    /// Whether the same thing can work a little later, without anybody doing anything.
    pub fn passes(&self) -> bool {
        matches!(self, Error::Unreachable(_) | Error::AccessEnded)
    }
}

/// An error of the storage travels through `nanosb_volume` as an I/O error.
impl From<nanosb_volume::Error> for Error {
    fn from(e: nanosb_volume::Error) -> Self {
        match e {
            nanosb_volume::Error::Io { path, source } => match source.downcast::<Error>() {
                Ok(ours) => ours,
                Err(source) => Error::Io { path, source },
            },
            e => Error::Checkpoint(e),
        }
    }
}

impl From<VolumeError> for Error {
    fn from(e: VolumeError) -> Self {
        Error::Volume(e)
    }
}

impl From<nanosb_host::shared_volumes::Error> for Error {
    fn from(e: nanosb_host::shared_volumes::Error) -> Self {
        Error::Volume(e.into())
    }
}
