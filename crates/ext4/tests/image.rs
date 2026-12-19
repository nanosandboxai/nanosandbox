//! WIN-26: image writer. External checks (e2fsck, debugfs) run when
//! NANOSB_E2FSCK / NANOSB_DEBUGFS point at the e2fsprogs tools.

mod common;

use std::io::Read;

use common::*;
use nanosb_ext4::reader::Ext4Image;
use nanosb_ext4::{Error, ImageBuilder, ImageOptions, Metadata, Special, Timestamp};

const MIB: u64 = 1 << 20;

fn meta(mode: u32, uid: u32, gid: u32) -> Metadata {
    Metadata {
        mode,
        uid,
        gid,
        atime: Timestamp::new(1_700_000_001, 111_111_111),
        mtime: Timestamp::new(1_700_000_002, 123_456_789),
        ctime: Timestamp::new(1_700_000_003, 999_999_999),
        xattrs: Vec::new(),
    }
}

/// Deterministic pseudo-random bytes.
fn pattern(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8 | 1
        })
        .collect()
}

#[test]
fn all_entry_kinds() {
    let dir = tempfile::tempdir().unwrap();
    let img = dir.path().join("kinds.ext4");
    let mut b = ImageBuilder::create(&img, ImageOptions::new(64 * MIB)).unwrap();

    b.add_dir("/etc", &meta(0o755, 0, 0)).unwrap();
    b.add_dir("/home/user", &meta(0o2750, 70000, 80000))
        .unwrap(); // implicit /home
    b.add_dir("/tmp", &meta(0o1777, 0, 0)).unwrap();
    b.add_file("/empty", &meta(0o600, 1, 2), &mut &b""[..])
        .unwrap();
    b.add_file("/etc/hostname", &meta(0o644, 0, 0), &mut &b"sandbox\n"[..])
        .unwrap();
    let multi = pattern(3 * 4096 + 17, 1);
    b.add_file(
        "/home/user/multi.bin",
        &meta(0o4755, 70000, 80000),
        &mut &multi[..],
    )
    .unwrap();
    // Holes: zero block in the middle and trailing zeros.
    let mut holey = pattern(4096, 2);
    holey.extend(vec![0u8; 8192]);
    holey.extend(pattern(100, 3));
    holey.extend(vec![0u8; 5000]);
    b.add_file("/holey", &meta(0o644, 0, 0), &mut &holey[..])
        .unwrap();
    // All-zero file: no blocks at all.
    b.add_file("/zeros", &meta(0o644, 0, 0), &mut &vec![0u8; 50_000][..])
        .unwrap();

    b.add_symlink("/fast", "etc/hostname", &meta(0o777, 0, 0))
        .unwrap();
    let slow_target = "a/".repeat(60) + "target";
    b.add_symlink("/slow", &slow_target, &meta(0o777, 5, 6))
        .unwrap();
    let max_target = "x".repeat(4095);
    b.add_symlink("/maxlink", &max_target, &meta(0o777, 0, 0))
        .unwrap();
    b.add_hardlink("/etc/hostname.link1", "/etc/hostname")
        .unwrap();
    b.add_hardlink("/hostname.link2", "etc/hostname").unwrap();
    b.add_special(
        "/dev/null",
        Special::Char { major: 1, minor: 3 },
        &meta(0o666, 0, 0),
    )
    .unwrap();
    b.add_special(
        "/dev/sda",
        Special::Block { major: 8, minor: 0 },
        &meta(0o660, 0, 6),
    )
    .unwrap();
    b.add_special(
        "/dev/big",
        Special::Char {
            major: 300,
            minor: 70000,
        },
        &meta(0o600, 0, 0),
    )
    .unwrap();
    b.add_special("/fifo", Special::Fifo, &meta(0o644, 0, 0))
        .unwrap();
    b.add_special("/sock", Special::Socket, &meta(0o755, 0, 0))
        .unwrap();

    let cap = vec![
        0x01, 0x00, 0x00, 0x02, 0x00, 0x20, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    let mut m = meta(0o755, 0, 0);
    m.xattrs = vec![
        (b"security.capability".to_vec(), cap.clone()),
        (b"user.small".to_vec(), b"v".to_vec()),
    ];
    b.add_file("/capfile", &m, &mut &b"#!/bin/sh\n"[..])
        .unwrap();
    let mut m = meta(0o644, 0, 0);
    let big = pattern(1000, 9);
    m.xattrs = vec![
        (b"user.big".to_vec(), big.clone()),
        (b"user.empty".to_vec(), Vec::new()),
        (b"trusted.t".to_vec(), b"trusted value".to_vec()),
    ];
    b.add_file("/xattr-block", &m, &mut &b"x"[..]).unwrap();
    let mut m = meta(0o755, 0, 0);
    m.xattrs = vec![(b"user.dir".to_vec(), b"on a directory".to_vec())];
    b.add_dir("/xdir", &m).unwrap();
    // Root metadata update.
    b.add_dir("/", &meta(0o755, 0, 0)).unwrap();

    // Error cases that must not corrupt the builder.
    assert!(matches!(
        b.add_file("/etc/hostname", &meta(0o644, 0, 0), &mut &b""[..]),
        Err(Error::AlreadyExists(_))
    ));
    assert!(matches!(
        b.add_file("/etc/hostname/x", &meta(0o644, 0, 0), &mut &b""[..]),
        Err(Error::NotADirectory(_))
    ));
    assert!(matches!(
        b.add_hardlink("/l", "/nope"),
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        b.add_hardlink("/l", "/etc"),
        Err(Error::HardLinkToDirectory(_))
    ));
    assert!(matches!(
        b.add_file("/../x", &meta(0o644, 0, 0), &mut &b""[..]),
        Err(Error::InvalidPath { .. })
    ));
    let mut m = meta(0o644, 0, 0);
    m.xattrs = vec![(b"bogus.ns".to_vec(), Vec::new())];
    assert!(matches!(
        b.add_file("/bogus", &m, &mut &b""[..]),
        Err(Error::UnsupportedXattr { .. })
    ));
    m.xattrs = vec![(b"user.huge".to_vec(), vec![1u8; 5000])];
    assert!(matches!(
        b.add_file("/huge-xattr", &m, &mut &b""[..]),
        Err(Error::XattrTooLarge(_))
    ));
    assert!(matches!(
        b.add_symlink("/toolong", "y".repeat(4096), &meta(0o777, 0, 0)),
        Err(Error::SymlinkTooLong(_))
    ));
    b.finish().unwrap();

    assert_fsck_clean(&img);

    // Read back with our reader.
    let m = manifest_map(&img);
    let get = |p: &str| m.get(p.as_bytes()).unwrap_or_else(|| panic!("{p} missing"));
    assert_eq!(
        get("/home/user").line(),
        "/home/user d 2750 70000 80000 - - - - -"
    );
    assert_eq!(get("/home").mode, 0o755);
    assert_eq!(get("/tmp").mode, 0o1777);
    assert_eq!(get("/empty").size, Some(0));
    assert_eq!(get("/empty").sha256, Some(sha(b"")));
    assert_eq!(get("/home/user/multi.bin").sha256, Some(sha(&multi)));
    assert_eq!(get("/home/user/multi.bin").mode, 0o4755);
    assert_eq!(get("/holey").sha256, Some(sha(&holey)));
    assert_eq!(get("/zeros").sha256, Some(sha(&[0u8; 50_000])));
    assert_eq!(get("/fast").target.as_deref(), Some(&b"etc/hostname"[..]));
    assert_eq!(get("/slow").target.as_deref(), Some(slow_target.as_bytes()));
    assert_eq!(
        get("/maxlink").target.as_deref(),
        Some(max_target.as_bytes())
    );
    assert_eq!(get("/etc/hostname").nlink, Some(3));
    assert_eq!(get("/hostname.link2").nlink, Some(3));
    assert_eq!(get("/dev/null").line(), "/dev/null c 0666 0 0 1 0 - 1,3 -");
    assert_eq!(get("/dev/sda").line(), "/dev/sda b 0660 0 6 1 0 - 8,0 -");
    assert_eq!(get("/dev/big").target.as_deref(), Some(&b"300,70000"[..]));
    assert_eq!(get("/fifo").kind, 'p');
    assert_eq!(get("/sock").kind, 's');
    assert_eq!(
        get("/capfile").xattrs,
        vec![
            (b"user.small".to_vec(), b"v".to_vec()),
            (b"security.capability".to_vec(), cap.clone())
        ]
    );
    let mut xs = get("/xattr-block").xattrs.clone();
    xs.sort();
    assert_eq!(
        xs,
        vec![
            (b"trusted.t".to_vec(), b"trusted value".to_vec()),
            (b"user.big".to_vec(), big.clone()),
            (b"user.empty".to_vec(), Vec::new()),
        ]
    );
    assert!(get("/lost+found").kind == 'd');

    // Timestamps with nanoseconds, uid/gid > 16 bit.
    let mut im = Ext4Image::open(&img).unwrap();
    let mut found = None;
    im.walk(&mut |_, p, inode| {
        if p == b"/home/user/multi.bin" {
            found = Some(inode.clone());
        }
        Ok(())
    })
    .unwrap();
    let ino = found.unwrap();
    assert_eq!(ino.mtime, Timestamp::new(1_700_000_002, 123_456_789));
    assert_eq!(ino.atime, Timestamp::new(1_700_000_001, 111_111_111));
    assert_eq!(ino.ctime, Timestamp::new(1_700_000_003, 999_999_999));
    assert_eq!((ino.uid, ino.gid), (70000, 80000));

    // Independent checks with debugfs.
    if let Some(s) = debugfs_text(&img, "stat /home/user/multi.bin") {
        eprintln!("{s}");
        assert!(s.contains("User: 70000"), "{s}");
        assert!(s.contains("Group: 80000"), "{s}");
        assert!(s.contains("Mode:  04755"), "{s}");
        // mtime extra = nsec << 2 = 123456789 << 2 = 0x1d6f3454
        assert!(s.contains("mtime: 0x6553f102:1d6f3454"), "{s}");
        assert!(s.contains("atime: 0x6553f101:1a7daf1c"), "{s}");
        assert!(s.contains("ctime: 0x6553f103:ee6b27fc"), "{s}");
    }
    if let Some(s) = debugfs_text(&img, "stat /etc/hostname") {
        assert!(s.contains("Links: 3"), "{s}");
    }
    if let Some(s) = debugfs_text(&img, "stat /dev/null") {
        assert!(s.contains("Type: character special"), "{s}");
        assert!(s.contains("Device major/minor number: 01:03"), "{s}");
    }
    if let Some(s) = debugfs_text(&img, "stat /dev/big") {
        assert!(s.contains("Device major/minor number: 300:70000"), "{s}");
    }
    if let Some(s) = debugfs_text(&img, "stat /dev/sda") {
        assert!(s.contains("Type: block special"), "{s}");
    }
    if let Some(s) = debugfs_text(&img, "stat /fifo") {
        assert!(s.contains("Type: FIFO"), "{s}");
    }
    if let Some(s) = debugfs_text(&img, "stat /sock") {
        assert!(s.contains("Type: socket"), "{s}");
    }
    if let Some(s) = debugfs_text(&img, "stat /fast") {
        assert!(s.contains("Fast link dest: \"etc/hostname\""), "{s}");
    }
    if let Some(s) = debugfs_text(&img, "stat /slow") {
        assert!(s.contains("Type: symlink"), "{s}");
        assert!(s.contains("EXTENTS"), "{s}");
    }
    if let Some(s) = debugfs_text(&img, "ea_list /capfile") {
        assert!(s.contains("security.capability"), "{s}");
        assert!(s.contains("user.small (1) = \"v\""), "{s}");
    }
    if let Some(s) = debugfs_text(&img, "ea_get /xattr-block user.big") {
        assert!(!s.contains("not found"), "{s}");
    }
    if let Some(s) = debugfs_text(&img, "stat /xattr-block") {
        assert!(
            s.contains("File ACL: ") && !s.contains("File ACL: 0"),
            "{s}"
        );
    }
    if let Some(s) = debugfs_text(&img, "ea_list /xdir") {
        assert!(s.contains("user.dir (14) = \"on a directory\""), "{s}");
    }
    assert_debugfs_content(&img, "/home/user/multi.bin", &sha(&multi));
    assert_debugfs_content(&img, "/holey", &sha(&holey));
    assert_debugfs_content(&img, "/zeros", &sha(&[0u8; 50_000]));
    if let Some(t) = debugfs(&img, "cat /slow") {
        assert_eq!(t, slow_target.as_bytes());
    }
}

#[test]
fn directory_with_10000_entries() {
    let dir = tempfile::tempdir().unwrap();
    let img = dir.path().join("big-dir.ext4");
    let mut b = ImageBuilder::create(&img, ImageOptions::new(256 * MIB)).unwrap();
    for i in 0..10_000 {
        let name = format!("/many/file-with-a-longish-name-{i:05}");
        b.add_file(&name, &meta(0o644, 0, 0), &mut format!("{i}").as_bytes())
            .unwrap();
    }
    for i in 0..300 {
        b.add_dir(format!("/many/sub{i}"), &meta(0o755, 0, 0))
            .unwrap();
    }
    b.finish().unwrap();
    assert_fsck_clean(&img);
    let m = manifest_map(&img);
    let under: Vec<_> = m.keys().filter(|k| k.starts_with(b"/many/")).collect();
    assert_eq!(under.len(), 10_300);
    assert_eq!(
        m[&b"/many/file-with-a-longish-name-09999"[..]].sha256,
        Some(sha(b"9999"))
    );
    if let Some(s) = debugfs_text(&img, "stat /many") {
        assert!(s.contains("Links: 302"), "{s}");
        // 10,300 entries of 40 bytes do not fit one 4 KiB block.
        assert!(!s.contains("Size: 4096\n"), "{s}");
    }
    if let Some(s) = debugfs_text(&img, "ls /many") {
        assert!(s.contains("file-with-a-longish-name-00000"));
        assert!(s.contains("file-with-a-longish-name-09999"));
    }
    assert_debugfs_content(&img, "/many/file-with-a-longish-name-04711", &sha(b"4711"));
}

/// Streams `len` bytes: `data` bytes of pattern then `hole` zero bytes, repeated.
struct Striped {
    len: u64,
    pos: u64,
    data: u64,
    hole: u64,
}

impl Read for Striped {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = (self.len - self.pos).min(buf.len() as u64) as usize;
        for (i, b) in buf[..n].iter_mut().enumerate() {
            let p = self.pos + i as u64;
            let in_period = p % (self.data + self.hole);
            *b = if in_period < self.data {
                (p / 4096) as u8 | 1
            } else {
                0
            };
        }
        self.pos += n as u64;
        Ok(n)
    }
}

fn striped_sha(len: u64, data: u64, hole: u64) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    let mut r = Striped {
        len,
        pos: 0,
        data,
        hole,
    };
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = r.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    h.finalize().into()
}

#[test]
fn large_sparse_and_fragmented_files() {
    let dir = tempfile::tempdir().unwrap();
    let img = dir.path().join("large.ext4");
    let mut b = ImageBuilder::create(&img, ImageOptions::new(1024 * MIB)).unwrap();
    // 300 MB: 1 MiB data, 1 MiB hole -> 143+ extents (depth-1 tree), crosses block groups.
    let big_len = 300 * 1000 * 1000;
    let mut r = Striped {
        len: big_len,
        pos: 0,
        data: MIB,
        hole: MIB,
    };
    assert_eq!(
        b.add_file("/big.bin", &meta(0o644, 0, 0), &mut r).unwrap(),
        big_len
    );
    // 2000 single-block extents -> depth-2 extent tree.
    let frag_len = 2000 * 8192;
    let mut r = Striped {
        len: frag_len,
        pos: 0,
        data: 4096,
        hole: 4096,
    };
    b.add_file("/frag.bin", &meta(0o644, 0, 0), &mut r).unwrap();
    // Contiguous 200 MiB: extents capped at 32768 blocks and split at group metadata.
    let mut r = Striped {
        len: 200 * MIB,
        pos: 0,
        data: 200 * MIB,
        hole: 0,
    };
    b.add_file("/dense.bin", &meta(0o644, 0, 0), &mut r)
        .unwrap();
    let stats = b.finish().unwrap();
    assert!(stats.free_blocks > 0);
    assert_fsck_clean(&img);

    let big_sha = striped_sha(big_len, MIB, MIB);
    let frag_sha = striped_sha(frag_len, 4096, 4096);
    let dense_sha = striped_sha(200 * MIB, 200 * MIB, 0);
    let m = manifest_map(&img);
    assert_eq!(m[&b"/big.bin"[..]].sha256, Some(big_sha));
    assert_eq!(m[&b"/frag.bin"[..]].sha256, Some(frag_sha));
    assert_eq!(m[&b"/dense.bin"[..]].sha256, Some(dense_sha));

    let mut im = Ext4Image::open(&img).unwrap();
    let mut inodes = std::collections::HashMap::new();
    im.walk(&mut |_, p, i| {
        inodes.insert(p.to_vec(), i.clone());
        Ok(())
    })
    .unwrap();
    let frag = &inodes[&b"/frag.bin"[..]];
    assert_eq!(im.extents(frag).unwrap().len(), 2000);
    // 2000 data blocks + 6 leaves + 1 index block, in 512-byte sectors.
    assert_eq!(frag.sectors, (2000 + 6 + 1) * 8);
    let big = &inodes[&b"/big.bin"[..]];
    assert!(im.extents(big).unwrap().len() >= 143);

    if let Some(s) = debugfs_text(&img, "ex /frag.bin") {
        assert!(
            s.contains(" 2/ 2 "),
            "expected a depth-2 tree:\n{}",
            &s[..s.len().min(2000)]
        );
    }
    if let Some(s) = debugfs_text(&img, "ex /big.bin") {
        assert!(
            s.contains(" 1/ 1 "),
            "expected a depth-1 tree:\n{}",
            &s[..s.len().min(2000)]
        );
    }
    assert_debugfs_content(&img, "/big.bin", &big_sha);
    assert_debugfs_content(&img, "/frag.bin", &frag_sha);
    assert_debugfs_content(&img, "/dense.bin", &dense_sha);

    // The host file stays sparse: far less than the image size is allocated.
    let md = std::fs::metadata(&img).unwrap();
    assert_eq!(md.len(), 1024 * MIB);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // ~143 MiB + 8 MiB + 200 MiB of data plus metadata.
        assert!(
            md.blocks() * 512 < 400 * MIB,
            "allocated {}",
            md.blocks() * 512
        );
    }
}

#[test]
fn size_errors_are_typed() {
    let dir = tempfile::tempdir().unwrap();
    let img = dir.path().join("tiny.ext4");
    match ImageBuilder::create(&img, ImageOptions::new(1)) {
        Err(Error::ImageTooSmall { size: 1, minimum }) => {
            assert_eq!(minimum, nanosb_ext4::minimum_image_size())
        }
        other => panic!("expected ImageTooSmall, got {:?}", other.err()),
    }
    assert!(matches!(
        ImageBuilder::create(&img, ImageOptions::new(1 << 50)),
        Err(Error::ImageTooLarge { .. })
    ));

    // Smallest image works and is clean.
    let mut b =
        ImageBuilder::create(&img, ImageOptions::new(nanosb_ext4::minimum_image_size())).unwrap();
    b.add_file("/a", &meta(0o644, 0, 0), &mut &b""[..]).unwrap();
    // Out of space: only the 2 blocks for root and lost+found are free.
    assert!(matches!(
        b.add_file("/b", &meta(0o644, 0, 0), &mut &[1u8; 3 * 4096][..]),
        Err(Error::NoSpace { .. })
    ));
    drop(b);
    // Running out while writing directories at finish() is typed too.
    let mut b =
        ImageBuilder::create(&img, ImageOptions::new(nanosb_ext4::minimum_image_size())).unwrap();
    b.add_file("/b", &meta(0o644, 0, 0), &mut &[1u8; 2 * 4096][..])
        .unwrap();
    assert!(matches!(b.finish(), Err(Error::NoSpace { .. })));

    let mut b = ImageBuilder::create(&img, ImageOptions::new(4 * MIB)).unwrap();
    let r = b.add_file(
        "/big",
        &meta(0o644, 0, 0),
        &mut &vec![1u8; 8 * MIB as usize][..],
    );
    assert!(matches!(r, Err(Error::NoSpace { .. })), "{r:?}");
    drop(b);

    let mut opts = ImageOptions::new(4 * MIB);
    opts.inodes = Some(16);
    let mut b = ImageBuilder::create(&img, opts).unwrap();
    let mut last = Ok(());
    for i in 0..10 {
        last = b
            .add_file(format!("/f{i}"), &meta(0o644, 0, 0), &mut &b""[..])
            .map(|_| ());
        if last.is_err() {
            break;
        }
    }
    assert!(
        matches!(last, Err(Error::NoInodes { inodes: 16 })),
        "{last:?}"
    );
    b.finish().unwrap();
    assert_fsck_clean(&img);

    let mut b =
        ImageBuilder::create(&img, ImageOptions::new(nanosb_ext4::minimum_image_size())).unwrap();
    b.add_file("/a", &meta(0o644, 0, 0), &mut &b""[..]).unwrap();
    b.finish().unwrap();
    assert_fsck_clean(&img);
}

#[test]
fn deep_paths_and_names_illegal_on_ntfs() {
    let dir = tempfile::tempdir().unwrap();
    let img = dir.path().join("names.ext4");
    let mut b = ImageBuilder::create(&img, ImageOptions::new(32 * MIB)).unwrap();
    let comp = "directory-level-name";
    let deep: String = (0..40).map(|i| format!("/{comp}{i:02}")).collect();
    assert!(deep.len() > 260);
    let deep_file = format!("{deep}/leaf.txt");
    b.add_file(&deep_file, &meta(0o644, 0, 0), &mut &b"deep"[..])
        .unwrap();
    let long_name = "n".repeat(255);
    let names: Vec<Vec<u8>> = vec![
        b"Foo".to_vec(),
        b"foo".to_vec(),
        b"FOO".to_vec(),
        b"aux".to_vec(),
        b"CON".to_vec(),
        b"nul.txt".to_vec(),
        b"a:b".to_vec(),
        b"trailing.".to_vec(),
        b"trailing ".to_vec(),
        b"back\\slash".to_vec(),
        b"q?*<>|\"".to_vec(),
        b"\x01ctrl".to_vec(),
        "unicod\u{e9}-\u{1f600}".as_bytes().to_vec(),
        b"\xff\xfe-not-utf8".to_vec(),
        long_name.as_bytes().to_vec(),
    ];
    for (i, n) in names.iter().enumerate() {
        let mut p = b"/names/".to_vec();
        p.extend_from_slice(n);
        b.add_file(&p, &meta(0o644, 0, 0), &mut format!("{i}").as_bytes())
            .unwrap();
    }
    assert!(matches!(
        b.add_file(
            format!("/{}", "n".repeat(256)),
            &meta(0o644, 0, 0),
            &mut &b""[..]
        ),
        Err(Error::InvalidPath { .. })
    ));
    b.finish().unwrap();
    assert_fsck_clean(&img);
    let m = manifest_map(&img);
    assert_eq!(m[deep_file.as_bytes()].sha256, Some(sha(b"deep")));
    for (i, n) in names.iter().enumerate() {
        let mut p = b"/names/".to_vec();
        p.extend_from_slice(n);
        assert_eq!(m[&p].sha256, Some(sha(format!("{i}").as_bytes())), "{p:?}");
    }
    assert_debugfs_content(&img, &deep_file, &sha(b"deep"));
    assert_debugfs_content(&img, "/names/a:b", &sha(b"6"));
    assert_debugfs_content(&img, "/names/foo", &sha(b"1"));
    assert_debugfs_content(&img, "/names/FOO", &sha(b"2"));
}

fn journaled(size: u64) -> ImageOptions {
    ImageOptions {
        journal: true,
        ..ImageOptions::new(size)
    }
}

/// A journaled image of every size class is clean for `e2fsck`, which reads
/// the journal's superblock, inode and backup; an image without one is
/// unchanged.
#[test]
fn journal_is_valid_at_every_size() {
    let dir = tempfile::tempdir().unwrap();
    for (mib, blocks) in [(64u64, 1024u64), (256, 4096), (1536, 8192), (16384, 16384)] {
        let path = dir.path().join(format!("j{mib}.ext4"));
        let mut b = ImageBuilder::create(&path, journaled(mib * MIB)).unwrap();
        b.add_file("a/b", &meta(0o644, 1, 2), &mut &b"hello"[..])
            .unwrap();
        b.finish().unwrap();
        assert_fsck_clean(&path);
        assert!(nanosb_ext4::has_journal(&path).unwrap());
        let mut img = Ext4Image::open(&path).unwrap();
        let j = img.inode(8).unwrap();
        assert_eq!((j.size, j.mode), (blocks * 4096, 0o100600), "{mib} MiB");
        let extents = img.extents(&j).unwrap();
        assert!(extents.len() <= 4, "in the inode: {extents:?}");
        let mut head = [0u8; 32];
        img.content(&j).unwrap().read_exact(&mut head).unwrap();
        assert_eq!(head[..4], [0xc0, 0x3b, 0x39, 0x98]);
        assert_eq!(head[16..20], (blocks as u32).to_be_bytes());
        // Sparse: the journal costs no host space until it is used.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let used = std::fs::metadata(&path).unwrap().blocks() * 512;
            assert!(used < 12 * MIB, "{mib} MiB image uses {used} bytes");
        }
        std::fs::remove_file(&path).unwrap();
    }
    let plain = dir.path().join("plain.ext4");
    ImageBuilder::create(&plain, ImageOptions::new(64 * MIB))
        .unwrap()
        .finish()
        .unwrap();
    assert!(!nanosb_ext4::has_journal(&plain).unwrap());
}

/// A rebuild keeps the whole tree of a sound image, file for file.
#[test]
fn rebuild_copies_every_entry() {
    let dir = tempfile::tempdir().unwrap();
    let (old, new) = (dir.path().join("old"), dir.path().join("new"));
    let mut b = ImageBuilder::create(&old, ImageOptions::new(64 * MIB)).unwrap();
    let mut root = meta(0o755, 0, 0);
    root.xattrs = vec![(b"trusted.overlay.opaque".to_vec(), b"y".to_vec())];
    b.add_dir("upper/etc", &root).unwrap();
    let mut sparse = vec![0u8; 300_000];
    sparse.extend(pattern(50_000, 7));
    sparse.extend(vec![0u8; 100_000]);
    b.add_file(
        "upper/etc/sparse",
        &meta(0o4755, 1000, 1000),
        &mut &sparse[..],
    )
    .unwrap();
    b.add_file("upper/empty", &meta(0o600, 1, 1), &mut &b""[..])
        .unwrap();
    b.add_hardlink("upper/z-link", "upper/etc/sparse").unwrap();
    b.add_symlink("upper/short", "etc/sparse", &meta(0o777, 0, 0))
        .unwrap();
    b.add_symlink("upper/long", "x/".repeat(90), &meta(0o777, 0, 0))
        .unwrap();
    // An overlayfs whiteout, a device, a FIFO and a socket.
    for (name, kind) in [
        ("whiteout", Special::Char { major: 0, minor: 0 }),
        (
            "block",
            Special::Block {
                major: 259,
                minor: 700,
            },
        ),
        ("fifo", Special::Fifo),
        ("socket", Special::Socket),
    ] {
        b.add_special(format!("upper/{name}"), kind, &meta(0o640, 3, 4))
            .unwrap();
    }
    for i in 0..500 {
        b.add_file(
            format!("upper/many/{i}"),
            &meta(0o644, 0, 0),
            &mut &[1u8][..],
        )
        .unwrap();
    }
    b.finish().unwrap();
    let report = nanosb_ext4::rebuild_image(&old, &new, journaled(64 * MIB)).unwrap();
    assert_eq!(report.lost, Vec::<Vec<u8>>::new());
    assert_fsck_clean(&new);
    let m = |p| nanosb_ext4::manifest::image_manifest(p, true).unwrap();
    assert_eq!(m(&old), m(&new));
    assert!(nanosb_ext4::has_journal(&new).unwrap());
}

/// Damage costs what it hit, not the disk: entries pointing at an inode that
/// was never written, at one reused for something else, a broken extent tree,
/// a directory loop; `e2fsck` finds nothing wrong with the result.
#[test]
fn rebuild_leaves_out_what_is_damaged() {
    use std::io::{Seek, SeekFrom, Write};
    let dir = tempfile::tempdir().unwrap();
    let (old, new) = (dir.path().join("old"), dir.path().join("new"));
    let mut b = ImageBuilder::create(&old, ImageOptions::new(64 * MIB)).unwrap();
    for f in [
        "good",
        "never-written",
        "bad-extents",
        "reused",
        "d/deep",
        "d/loop/x",
    ] {
        b.add_file(f, &meta(0o644, 0, 0), &mut &pattern(9000, 3)[..])
            .unwrap();
    }
    b.finish().unwrap();
    let ino = |img: &mut Ext4Image, name: &str| {
        let mut at = img.inode(2).unwrap();
        for part in name.split('/') {
            let e = img.read_dir(&at).unwrap();
            let i = e.iter().find(|e| e.0 == part.as_bytes()).unwrap().1;
            at = img.inode(i).unwrap();
        }
        at.ino
    };
    let mut img = Ext4Image::open(&old).unwrap();
    let table = u32::from_le_bytes(
        std::fs::read(&old).unwrap()[4096 + 8..4096 + 12]
            .try_into()
            .unwrap(),
    ) as u64;
    let at = |i: u32| table * 4096 + (i as u64 - 1) * 256;
    let inode_of = |i: u32| std::fs::read(&old).unwrap()[at(i) as usize..][..256].to_vec();
    let (never, extents, reused, looped, d) = (
        ino(&mut img, "never-written"),
        ino(&mut img, "bad-extents"),
        ino(&mut img, "reused"),
        ino(&mut img, "d/loop"),
        ino(&mut img, "d"),
    );
    let dir_inode = inode_of(d);
    let mut f = std::fs::OpenOptions::new().write(true).open(&old).unwrap();
    let mut write = |off: u64, data: &[u8]| {
        f.seek(SeekFrom::Start(off)).unwrap();
        f.write_all(data).unwrap();
    };
    write(at(never), &[0; 256]);
    write(at(extents) + 40, &[0; 60]);
    write(at(reused), &dir_inode);
    write(at(looped), &dir_inode);
    drop(f);
    let report = nanosb_ext4::rebuild_image(&old, &new, journaled(64 * MIB)).unwrap();
    let lost: Vec<String> = report
        .lost
        .iter()
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect();
    // `d/loop` now lists `d`'s entries: itself again, and a second `deep`.
    for p in ["/bad-extents", "/never-written", "/reused"] {
        assert!(lost.iter().any(|l| l == p), "{p}: {lost:?}");
    }
    assert!(
        !lost.iter().any(|l| l == "/good" || l == "/d/deep"),
        "{lost:?}"
    );
    assert_fsck_clean(&new);
    let mut img = Ext4Image::open(&new).unwrap();
    for f in ["good", "d/deep"] {
        let i = ino(&mut img, f);
        let i = img.inode(i).unwrap();
        let mut data = Vec::new();
        img.read_content(&i, &mut data).unwrap();
        assert_eq!(data, pattern(9000, 3), "{f}");
    }
    // Nothing to save: an error, not an empty disk.
    let mut f = std::fs::OpenOptions::new().write(true).open(&old).unwrap();
    f.seek(SeekFrom::Start(at(2))).unwrap();
    f.write_all(&[0; 256]).unwrap();
    assert!(nanosb_ext4::rebuild_image(&old, &new, journaled(64 * MIB)).is_err());
}
