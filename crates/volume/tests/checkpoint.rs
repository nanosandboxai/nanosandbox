//! Save and restore whole disks through the public API.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

use nanosb_ext4::reader::Ext4Image;
use nanosb_ext4::{ImageBuilder, ImageOptions, Metadata as FileMetadata};
use nanosb_platform::sparse::{data_bytes, mark_sparse};
use nanosb_volume::*;
use uuid::Uuid;

const MIB: u64 = 1 << 20;
/// The largest disk that these tests restore.
const LIMIT: u64 = 64 * 1024 * MIB;
/// A sparse copy of the disk of `make_disk` takes less. Its blocks are 3 MiB,
/// but APFS also gives space to small holes between them.
const SPARSE: u64 = 16 * MIB;

struct Setup {
    dir: tempfile::TempDir,
    store: DirStore,
    keys: SetKeys,
}

impl Setup {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Setup {
            store: DirStore::open(dir.path().join("store")).unwrap(),
            keys: SetKeys::derive(&VolumeKey::new([3; 32]), Uuid::from_u128(77)),
            dir,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Save `disk` as the checkpoint `n`.
    fn save(&self, disk: &Path, n: u128, scope: Scope<'_>) -> Result<Saved> {
        let metadata = metadata(n, fs::metadata(disk).unwrap().len());
        save(&self.store, &self.keys, disk, metadata, scope)
    }

    fn restore(&self, n: u128, dst: &Path) -> Result<Metadata> {
        let id = Uuid::from_u128(n);
        restore(&self.store, &self.keys, id, LIMIT, None, dst)
    }

    fn checkpoint(&self, n: u128) -> Checkpoint {
        Checkpoint::load(&self.store, &self.keys, Uuid::from_u128(n)).unwrap()
    }

    fn positions(&self, n: u128) -> Vec<u32> {
        self.checkpoint(n).blocks().map(|(p, _)| p).collect()
    }

    /// The file of the block at `position` of the checkpoint `n`.
    fn block_file(&self, n: u128, position: u32) -> PathBuf {
        let checkpoint = self.checkpoint(n);
        let (_, id) = checkpoint.blocks().find(|(p, _)| *p == position).unwrap();
        let name = id.to_string();
        self.path("store/blocks").join(&name[..2]).join(&name)
    }

    fn assert_nothing_restored(&self, dst: &Path) {
        assert!(!dst.exists());
        assert!(!self.path("restored.img.partial").exists());
    }
}

/// Checkpoint `n` follows checkpoint `n - 1`.
fn metadata(n: u128, disk_bytes: u64) -> Metadata {
    Metadata {
        checkpoint: Uuid::from_u128(n),
        volume: Uuid::from_u128(88),
        previous: (n > 1).then(|| Uuid::from_u128(n - 1)),
        disk_bytes,
        arch: Arch::Aarch64,
        uid: 1000,
        gid: 1000,
        created_at_ms: 1_790_000_000_000,
        reason: Reason::Manual,
    }
}

fn write_at(disk: &Path, offset: u64, bytes: &[u8]) {
    let mut f = OpenOptions::new().write(true).open(disk).unwrap();
    f.seek(SeekFrom::Start(offset)).unwrap();
    f.write_all(bytes).unwrap();
}

/// A sparse disk with something in the blocks 0, 5 and 39 of 64.
fn make_disk(path: &Path, bytes: u64) {
    let f = File::create(path).unwrap();
    mark_sparse(&f);
    f.set_len(bytes).unwrap();
    write_at(path, 0, b"first");
    write_at(path, 5 * MIB + 77, &[9; 5000]);
    write_at(path, 40 * MIB - 3, b"end");
}

fn assert_same(a: &Path, b: &Path) {
    assert!(fs::read(a).unwrap() == fs::read(b).unwrap(), "disks differ");
}

#[test]
fn a_disk_comes_back_identical_and_sparse() {
    let s = Setup::new();
    let (disk, dst) = (s.path("disk.img"), s.path("restored.img"));
    make_disk(&disk, 64 * MIB);
    let saved = s.save(&disk, 1, Scope::Full).unwrap();
    assert_eq!((saved.blocks, saved.new_blocks), (3, 3));
    assert_eq!(s.positions(1), [0, 5, 39]);

    assert_eq!(s.restore(1, &dst).unwrap(), metadata(1, 64 * MIB));
    assert_same(&disk, &dst);
    assert!(data_bytes(&dst).unwrap() < SPARSE);
    assert!(!s.path("restored.img.partial").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&dst).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn an_empty_disk_has_no_blocks() {
    let s = Setup::new();
    let (disk, dst) = (s.path("disk.img"), s.path("restored.img"));
    let f = File::create(&disk).unwrap();
    mark_sparse(&f);
    f.set_len(64 * MIB).unwrap();
    // Zeros that were written are not stored either.
    write_at(&disk, 0, &[0; 4096]);
    assert_eq!(
        s.save(&disk, 1, Scope::Full).unwrap(),
        Saved {
            blocks: 0,
            new_blocks: 0,
            new_bytes: 0
        }
    );
    s.restore(1, &dst).unwrap();
    assert_same(&disk, &dst);
    assert_eq!(data_bytes(&dst).unwrap(), 0);
}

#[test]
fn only_changed_blocks_are_stored() {
    let s = Setup::new();
    let (disk, dst) = (s.path("disk.img"), s.path("restored.img"));
    make_disk(&disk, 64 * MIB);
    s.save(&disk, 1, Scope::Full).unwrap();

    write_at(&disk, 5 * MIB, b"changed");
    let saved = s.save(&disk, 2, Scope::Full).unwrap();
    assert_eq!((saved.blocks, saved.new_blocks), (3, 1));

    // Block 0 again at another position: nothing to store.
    let mut first = vec![0; MIB as usize];
    File::open(&disk).unwrap().read_exact(&mut first).unwrap();
    write_at(&disk, 20 * MIB, &first);
    let saved = s.save(&disk, 3, Scope::Full).unwrap();
    assert_eq!((saved.blocks, saved.new_blocks), (4, 0));
    s.restore(3, &dst).unwrap();
    assert_same(&disk, &dst);
}

/// Blocks that an earlier disk has are not read from the store, and one that is
/// not as it should be there is.
#[test]
fn an_earlier_disk_spares_the_store() {
    let s = Setup::new();
    let (disk, dst, have) = (s.path("disk.img"), s.path("new.img"), s.path("have.img"));
    make_disk(&disk, 64 * MIB);
    fs::copy(&disk, &have).unwrap();
    write_at(&disk, 20 * MIB, b"new");
    s.save(&disk, 1, Scope::Full).unwrap();
    // It is shorter, and one of its blocks is another one.
    let f = OpenOptions::new().write(true).open(&have).unwrap();
    f.set_len(39 * MIB).unwrap();
    write_at(&have, 5 * MIB, b"other");
    fs::remove_file(s.block_file(1, 0)).unwrap();
    let id = Uuid::from_u128(1);
    let blocks: Vec<_> = s.checkpoint(1).blocks().collect();
    let lacks = missing(&s.keys, &s.checkpoint(1), Some(&have)).unwrap();
    let want: Vec<_> = blocks.iter().filter(|(p, _)| *p != 0).collect();
    assert_eq!(lacks, want.iter().map(|(_, id)| *id).collect::<Vec<_>>());
    let all = missing(&s.keys, &s.checkpoint(1), None).unwrap();
    assert_eq!(all.len(), blocks.len());
    restore(&s.store, &s.keys, id, LIMIT, Some(&have), &dst).unwrap();
    assert_same(&disk, &dst);
    fs::remove_file(&dst).unwrap();
    assert!(matches!(s.restore(1, &dst), Err(Error::Missing(_))));
}

#[test]
fn a_block_that_became_zero_leaves_the_list() {
    let s = Setup::new();
    let disk = s.path("disk.img");
    make_disk(&disk, 64 * MIB);
    s.save(&disk, 1, Scope::Full).unwrap();
    let zeros = 5 * MIB..6 * MIB;
    write_at(&disk, zeros.start, &vec![0; MIB as usize]);
    s.save(&disk, 2, Scope::Full).unwrap();
    assert_eq!(s.positions(2), [0, 39]);
    save(
        &s.store,
        &s.keys,
        &disk,
        Metadata {
            previous: Some(Uuid::from_u128(1)),
            ..metadata(3, 64 * MIB)
        },
        Scope::Changed(&[zeros]),
    )
    .unwrap();
    assert_eq!(s.positions(3), [0, 39]);
}

#[test]
fn saving_changed_ranges_equals_a_full_save() {
    let s = Setup::new();
    let disk = s.path("disk.img");
    make_disk(&disk, 64 * MIB);
    s.save(&disk, 1, Scope::Full).unwrap();

    write_at(&disk, 7 * MIB - 2, b"over the edge");
    write_at(&disk, 40 * MIB - 3, &[0; 3]);
    write_at(&disk, 64 * MIB - 1, b"x");
    let ranges = [
        64 * MIB - 1..64 * MIB,
        7 * MIB - 2..7 * MIB + 11,
        40 * MIB - 3..40 * MIB,
        MIB..MIB,
    ];
    s.save(&disk, 2, Scope::Changed(&ranges)).unwrap();
    s.save(&disk, 3, Scope::Full).unwrap();
    assert_eq!(s.positions(2), [0, 5, 6, 7, 63]);
    assert!(s.checkpoint(2).blocks().eq(s.checkpoint(3).blocks()));

    // Nothing changed: the same blocks.
    s.save(&disk, 4, Scope::Changed(&[])).unwrap();
    assert!(s.checkpoint(4).blocks().eq(s.checkpoint(3).blocks()));
}

/// The caller names the changes; that the disk has another size is seen here.
#[test]
fn a_disk_of_another_size_equals_a_full_save() {
    let s = Setup::new();
    let disk = s.path("disk.img");
    make_disk(&disk, 64 * MIB);
    s.save(&disk, 1, Scope::Full).unwrap();
    let resize = |bytes| {
        let f = OpenOptions::new().write(true).open(&disk).unwrap();
        f.set_len(bytes).unwrap();
    };
    resize(80 * MIB);
    write_at(&disk, 70 * MIB, b"new part");
    s.save(&disk, 2, Scope::Changed(&[])).unwrap();
    assert_eq!(s.positions(2), [0, 5, 39, 70]);
    resize(20 * MIB);
    s.save(&disk, 3, Scope::Changed(&[])).unwrap();
    assert_eq!(s.positions(3), [0, 5]);
    s.restore(3, &s.path("restored.img")).unwrap();
    assert_same(&disk, &s.path("restored.img"));
}

#[test]
fn a_missing_or_damaged_block_leaves_no_disk() {
    let s = Setup::new();
    let (disk, dst) = (s.path("disk.img"), s.path("restored.img"));
    make_disk(&disk, 64 * MIB);
    s.save(&disk, 1, Scope::Full).unwrap();
    // The last block, so others are already written when it is read.
    let file = s.block_file(1, 39);
    let good = fs::read(&file).unwrap();

    let mut bad = good.clone();
    *bad.last_mut().unwrap() ^= 1;
    fs::write(&file, bad).unwrap();
    assert!(matches!(s.restore(1, &dst), Err(Error::Damaged { .. })));
    s.assert_nothing_restored(&dst);

    fs::remove_file(&file).unwrap();
    assert!(matches!(
        s.restore(1, &dst),
        Err(Error::Missing(Object::Block(_)))
    ));
    s.assert_nothing_restored(&dst);

    assert!(matches!(
        s.restore(2, &dst),
        Err(Error::Missing(Object::List(_)))
    ));
    s.assert_nothing_restored(&dst);

    fs::write(&file, good).unwrap();
    s.restore(1, &dst).unwrap();
    assert_same(&disk, &dst);
}

#[test]
fn a_disk_over_the_limit_makes_no_file() {
    let s = Setup::new();
    let (disk, dst) = (s.path("disk.img"), s.path("restored.img"));
    make_disk(&disk, 64 * MIB);
    s.save(&disk, 1, Scope::Full).unwrap();
    let to = |limit| restore(&s.store, &s.keys, Uuid::from_u128(1), limit, None, &dst);
    assert!(matches!(
        to(64 * MIB - 1),
        Err(Error::DiskTooLarge { bytes, limit }) if (bytes, limit) == (64 * MIB, 64 * MIB - 1)
    ));
    assert!(!dst.exists() && !s.path("restored.img.partial").exists());
    to(64 * MIB).unwrap();
}

#[test]
fn restore_replaces_no_file() {
    let s = Setup::new();
    let (disk, dst) = (s.path("disk.img"), s.path("restored.img"));
    make_disk(&disk, 64 * MIB);
    s.save(&disk, 1, Scope::Full).unwrap();

    fs::write(&dst, b"mine").unwrap();
    assert!(matches!(
        s.restore(1, &dst),
        Err(Error::DestinationExists(p)) if p == dst
    ));
    assert_eq!(fs::read(&dst).unwrap(), b"mine");
    fs::remove_file(&dst).unwrap();

    // Another restore is at work: its file stays.
    let partial = s.path("restored.img.partial");
    fs::write(&partial, b"theirs").unwrap();
    assert!(matches!(
        s.restore(1, &dst),
        Err(Error::PartialExists(p)) if p == partial
    ));
    assert_eq!(fs::read(&partial).unwrap(), b"theirs");
    assert!(!dst.exists());
}

#[test]
fn a_save_that_cannot_be_right_is_refused() {
    let s = Setup::new();
    let disk = s.path("disk.img");
    make_disk(&disk, 64 * MIB);
    let save_as = |metadata, scope: Scope<'_>| save(&s.store, &s.keys, &disk, metadata, scope);

    assert!(matches!(
        save_as(metadata(1, 63 * MIB), Scope::Full),
        Err(Error::DiskSizeDiffers { expected, found }) if (expected, found) == (63 * MIB, 64 * MIB)
    ));
    assert!(matches!(
        save_as(metadata(1, 64 * MIB + 1), Scope::Full),
        Err(Error::DiskSize { .. })
    ));
    assert!(matches!(
        save_as(metadata(1, 64 * MIB), Scope::Changed(&[])),
        Err(Error::NoPrevious)
    ));
    assert!(matches!(
        save_as(metadata(2, 64 * MIB), Scope::Changed(&[])),
        Err(Error::Missing(Object::List(_)))
    ));
    save_as(metadata(1, 64 * MIB), Scope::Full).unwrap();
    let past = 64 * MIB..64 * MIB + 1;
    assert!(matches!(
        save_as(metadata(2, 64 * MIB), Scope::Changed(&[past])),
        Err(Error::ChangedRange { .. })
    ));
    let backwards = Range { start: 2, end: 1 };
    assert!(matches!(
        save_as(metadata(2, 64 * MIB), Scope::Changed(&[backwards])),
        Err(Error::ChangedRange { .. })
    ));
    assert!(matches!(
        save_as(metadata(1, 64 * MIB), Scope::Full),
        Err(Error::CheckpointExists(_))
    ));
}

#[test]
fn two_savers_share_a_store() {
    let s = Setup::new();
    let disk = s.path("disk.img");
    make_disk(&disk, 64 * MIB);
    std::thread::scope(|scope| {
        for n in 1..=4 {
            let (s, disk) = (&s, &disk);
            scope.spawn(move || s.save(disk, n, Scope::Full).unwrap());
        }
    });
    for n in 1..=4 {
        let dst = s.path(&format!("restored-{n}.img"));
        s.restore(n, &dst).unwrap();
        assert_same(&disk, &dst);
    }
}

/// The size of the default disk. It is never read or held as a whole.
#[test]
fn a_16_gib_disk() {
    let s = Setup::new();
    let (disk, dst) = (s.path("disk.img"), s.path("restored.img"));
    make_disk(&disk, 16 << 30);
    write_at(&disk, (16 << 30) - 4, b"last");
    let saved = s.save(&disk, 1, Scope::Full).unwrap();
    assert_eq!((saved.blocks, saved.new_blocks), (4, 4));
    s.restore(1, &dst).unwrap();
    assert_eq!(fs::metadata(&dst).unwrap().len(), 16 << 30);
    assert!(data_bytes(&dst).unwrap() < SPARSE);
    s.save(&dst, 2, Scope::Full).unwrap();
    assert!(s.checkpoint(1).blocks().eq(s.checkpoint(2).blocks()));
}

/// Needs `NANOSB_SMALL_DIR`, a folder on a file system with 1 to 8 MiB of
/// space, such as `docker run --tmpfs /small:size=4m`.
#[test]
#[ignore = "needs a small file system (NANOSB_SMALL_DIR)"]
fn a_full_disk_leaves_nothing() {
    let small = PathBuf::from(std::env::var_os("NANOSB_SMALL_DIR").expect("NANOSB_SMALL_DIR"));
    let s = Setup::new();
    let disk = s.path("disk.img");
    make_disk(&disk, 64 * MIB);
    for position in 10..20u8 {
        write_at(&disk, u64::from(position) * MIB, &[position; 9]);
    }
    s.save(&disk, 1, Scope::Full).unwrap();
    let error = s.restore(1, &small.join("restored.img")).unwrap_err();
    assert!(
        matches!(&error, Error::Io { source, .. } if source.kind() == std::io::ErrorKind::StorageFull),
        "{error}"
    );
    assert_eq!(fs::read_dir(&small).unwrap().count(), 0);
}

/// Names that a Mac or Windows folder would merge or change survive, because
/// only the disk holds them.
#[test]
fn an_ext4_image_keeps_its_files() {
    let files: [(&str, &str); 4] = [
        ("/home/README", "upper"),
        ("/home/readme", "lower"),
        ("/home/caf\u{e9}", "one character"),
        ("/home/cafe\u{301}", "two characters"),
    ];
    let s = Setup::new();
    let (disk, dst) = (s.path("disk.img"), s.path("restored.img"));
    let mut options = ImageOptions::new(64 * MIB);
    options.journal = true;
    let mut image = ImageBuilder::create(&disk, options).unwrap();
    let meta = FileMetadata::with_mode(0o644);
    for (path, content) in files {
        image
            .add_file(path, &meta, &mut content.as_bytes())
            .unwrap();
    }
    image.finish().unwrap();

    s.save(&disk, 1, Scope::Full).unwrap();
    s.restore(1, &dst).unwrap();
    assert_same(&disk, &dst);

    let mut image = Ext4Image::open(&dst).unwrap();
    let mut list = |inode| {
        let inode = image.inode(inode).unwrap();
        image.read_dir(&inode).unwrap()
    };
    let home = list(2).into_iter().find(|e| e.0 == b"home").unwrap().1;
    let entries = list(home);
    for (path, content) in files {
        let name = path.strip_prefix("/home/").unwrap().as_bytes();
        let entry = entries.iter().find(|e| e.0 == name).unwrap();
        let inode = image.inode(entry.1).unwrap();
        let mut read = Vec::new();
        image.read_content(&inode, &mut read).unwrap();
        assert_eq!(read, content.as_bytes(), "{path}");
    }
}
