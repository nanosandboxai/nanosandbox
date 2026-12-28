//! Where blocks and lists are kept.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use tempfile::{NamedTempFile, TempPath};
use uuid::Uuid;

use crate::block::{BlockId, BLOCK_BYTES};
use crate::envelope::max_sealed;
use crate::error::{Error, Object, Result};
use crate::files::{place, sync_parent};
use crate::list::MAX_BODY;

/// A place for the objects of one set: a volume and its copies.
///
/// Objects never change. When a `put` returns, the object is there to stay:
/// a list is written only after its blocks.
pub trait BlockStore {
    /// Whether the block is stored. It is not read or checked.
    fn has(&self, id: &BlockId) -> Result<bool>;

    /// Store a block. Storing one that is there already does nothing: its
    /// name says that the content is the same.
    fn put(&self, id: &BlockId, object: &[u8]) -> Result<()>;

    /// Read a block, or [`Error::Missing`].
    fn get(&self, id: &BlockId) -> Result<Vec<u8>>;

    /// Store the list of a checkpoint, or [`Error::CheckpointExists`].
    fn put_list(&self, checkpoint: Uuid, object: &[u8]) -> Result<()>;

    /// Read the list of a checkpoint, or [`Error::Missing`].
    fn get_list(&self, checkpoint: Uuid) -> Result<Vec<u8>>;
}

/// A [`BlockStore`] in a folder: `blocks/<2 hex>/<64 hex>` and `lists/<uuid>`.
///
/// Objects are written under a temporary name (`.tmp…`), synced and renamed,
/// so several processes may save to one folder at once. A process that is
/// killed can leave such a temporary file behind; it is never read.
#[derive(Clone, Debug)]
pub struct DirStore {
    root: PathBuf,
}

impl DirStore {
    /// Use the folder `root`, made if it does not exist.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root).map_err(Error::io(&root))?;
        for name in ["blocks", "lists"] {
            create_dir(&root.join(name))?;
        }
        Ok(DirStore { root })
    }

    fn path(&self, object: Object) -> PathBuf {
        match object {
            Object::Block(id) => {
                let name = id.to_string();
                self.root.join("blocks").join(&name[..2]).join(name)
            }
            Object::List(checkpoint) => self.root.join("lists").join(checkpoint.to_string()),
        }
    }
}

impl BlockStore for DirStore {
    fn has(&self, id: &BlockId) -> Result<bool> {
        let path = self.path(Object::Block(*id));
        path.try_exists().map_err(Error::io(&path))
    }

    fn put(&self, id: &BlockId, object: &[u8]) -> Result<()> {
        let path = self.path(Object::Block(*id));
        let dir = path.parent().expect("a block lies in a folder");
        create_dir(dir)?;
        match place(write_temporary(dir, object)?, &path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            other => other.map_err(Error::io(&path)),
        }
    }

    fn get(&self, id: &BlockId) -> Result<Vec<u8>> {
        let object = Object::Block(*id);
        read(&self.path(object), object, max_sealed(BLOCK_BYTES))
    }

    fn put_list(&self, checkpoint: Uuid, object: &[u8]) -> Result<()> {
        let path = self.path(Object::List(checkpoint));
        let dir = path.parent().expect("a list lies in a folder");
        match place(write_temporary(dir, object)?, &path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                Err(Error::CheckpointExists(checkpoint))
            }
            other => other.map_err(Error::io(&path)),
        }
    }

    fn get_list(&self, checkpoint: Uuid) -> Result<Vec<u8>> {
        let object = Object::List(checkpoint);
        read(&self.path(object), object, max_sealed(MAX_BODY))
    }
}

/// Make one folder, durable; it may exist.
fn create_dir(dir: &Path) -> Result<()> {
    match fs::create_dir(dir) {
        Ok(()) => sync_parent(dir).map_err(Error::io(dir)),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(source) => Err(Error::io(dir)(source)),
    }
}

/// A synced file in `dir` with this content, readable by the owner only. It
/// is deleted unless it is renamed.
fn write_temporary(dir: &Path, content: &[u8]) -> Result<TempPath> {
    let write = || {
        let mut file = NamedTempFile::new_in(dir)?;
        file.write_all(content)?;
        file.as_file().sync_all()?;
        Ok(file.into_temp_path())
    };
    write().map_err(Error::io(dir))
}

/// Read a whole object. A file larger than any such object can be is damaged,
/// and is not read into memory.
fn read(path: &Path, object: Object, limit: usize) -> Result<Vec<u8>> {
    let file = File::open(path).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => Error::Missing(object),
        _ => Error::io(path)(e),
    })?;
    let mut content = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut content)
        .map_err(Error::io(path))?;
    if content.len() > limit {
        return Err(Error::Damaged {
            object,
            reason: "it is too long",
        });
    }
    Ok(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, DirStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = DirStore::open(dir.path().join("a/store")).unwrap();
        (dir, store)
    }

    const ID: [u8; 32] = [0xab; 32];

    #[test]
    fn a_block_is_stored_under_its_name() {
        let (_dir, store) = store();
        let id = BlockId::from_bytes(ID);
        assert!(!store.has(&id).unwrap());
        store.put(&id, b"object").unwrap();
        assert!(store.has(&id).unwrap());
        assert_eq!(store.get(&id).unwrap(), b"object");
        let path = store.root.join("blocks/ab").join("ab".repeat(32));
        assert_eq!(fs::read(path).unwrap(), b"object");
    }

    #[test]
    fn a_second_put_is_harmless() {
        let (_dir, store) = store();
        let id = BlockId::from_bytes(ID);
        store.put(&id, b"first").unwrap();
        // The same block sealed again has another nonce.
        store.put(&id, b"again").unwrap();
        assert_eq!(store.get(&id).unwrap(), b"first");
        let files = fs::read_dir(store.root.join("blocks/ab")).unwrap().count();
        assert_eq!(files, 1, "a temporary file is left");
    }

    #[test]
    fn a_list_is_never_replaced() {
        let (_dir, store) = store();
        let checkpoint = Uuid::from_u128(5);
        store.put_list(checkpoint, b"first").unwrap();
        assert!(matches!(
            store.put_list(checkpoint, b"second"),
            Err(Error::CheckpointExists(c)) if c == checkpoint
        ));
        assert_eq!(store.get_list(checkpoint).unwrap(), b"first");
        assert_eq!(fs::read_dir(store.root.join("lists")).unwrap().count(), 1);
    }

    #[test]
    fn a_missing_object_is_named() {
        let (_dir, store) = store();
        let id = BlockId::from_bytes(ID);
        let checkpoint = Uuid::from_u128(5);
        assert!(matches!(store.get(&id), Err(Error::Missing(Object::Block(b))) if b == id));
        assert!(matches!(
            store.get_list(checkpoint),
            Err(Error::Missing(Object::List(c))) if c == checkpoint
        ));
    }

    /// A process killed between writing and renaming leaves its temporary
    /// file. That is not a block, and does not stop the next put.
    #[test]
    fn an_interrupted_put_leaves_nothing_under_the_name() {
        let (_dir, store) = store();
        let id = BlockId::from_bytes(ID);
        let dir = store.root.join("blocks/ab");
        create_dir(&dir).unwrap();
        let left = write_temporary(&dir, b"obj").unwrap().keep().unwrap();
        assert!(left.exists());
        assert!(!store.has(&id).unwrap());
        assert!(matches!(store.get(&id), Err(Error::Missing(_))));
        store.put(&id, b"object").unwrap();
        assert_eq!(store.get(&id).unwrap(), b"object");
    }

    #[test]
    fn a_file_that_is_too_long_is_damaged() {
        let (_dir, store) = store();
        let id = BlockId::from_bytes(ID);
        store.put(&id, b"object").unwrap();
        let path = store.path(Object::Block(id));
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_len(1 << 32).unwrap();
        assert!(matches!(store.get(&id), Err(Error::Damaged { .. })));
    }
}
