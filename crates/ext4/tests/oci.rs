//! WIN-27: OCI layers to image.

mod common;

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::*;
use nanosb_ext4::manifest::{image_manifest, ManifestEntry};
use nanosb_ext4::{build_image, ImageOptions, MergedTree};
use tar::EntryType as T;

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

/// Two zstd frames with a skippable frame between them.
fn zstd_multi_frame(data: &[u8]) -> Vec<u8> {
    use ruzstd::encoding::{compress_to_vec, CompressionLevel};
    let mid = data.len() / 2;
    let mut out = compress_to_vec(&data[..mid], CompressionLevel::Fastest);
    out.extend_from_slice(&0x184D_2A50u32.to_le_bytes());
    out.extend_from_slice(&5u32.to_le_bytes());
    out.extend_from_slice(b"skip!");
    out.extend(compress_to_vec(&data[mid..], CompressionLevel::Fastest));
    out
}

fn layer1() -> Vec<u8> {
    let mut t = Tar::new();
    t.dir(b"./", 0o755);
    t.dir(b"./bin/", 0o755);
    let mut e = E::new(T::Regular, b"./bin/busybox");
    e.mode = 0o755;
    e.data = b"BB";
    t.add(e);
    t.hardlink(b"./bin/sh", b"./bin/busybox");
    t.symlink(b"./bin/ls", b"busybox");
    t.dir(b"./etc/", 0o755);
    t.file(b"./etc/passwd", b"root:x:0:0::/root:/bin/sh\n");
    t.file(b"./etc/old", b"old");
    t.dir(b"./d1/", 0o755);
    t.file(b"./d1/a", b"a");
    t.dir(b"./d1/sub/", 0o755);
    t.file(b"./d1/sub/b", b"b");
    t.dir(b"./d2/", 0o755);
    t.file(b"./d2/c", b"c");
    t.dir(b"./d3/", 0o755);
    t.file(b"./d3/old", b"old");
    t.file(b"./f", b"file f");
    t.dir(b"./keep/", 0o755);
    t.file(b"./keep/x", b"x");
    let mut e = E::new(T::Regular, b"./usr/bin/ping");
    e.mode = 0o4755;
    e.uid = 70000;
    e.gid = 3;
    e.data = b"ping";
    e.pax = vec![
        (
            "SCHILY.xattr.security.capability",
            vec![
                1, 0, 0, 2, 0, 0x20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        ),
        ("SCHILY.xattr.user.note", b"hello".to_vec()),
        ("mtime", b"1600000000.5".to_vec()),
    ];
    t.add(e);
    t.finish()
}

fn layer2() -> Vec<u8> {
    let mut t = Tar::new();
    t.file(b"etc/.wh.old", b"");
    t.file(b".wh.nonexistent", b"");
    t.dir(b"d1/", 0o700);
    t.file(b"d1/.wh..wh..opq", b"");
    t.file(b"d1/new", b"new");
    t.file(b"d3/new", b"new3");
    t.file(b"d3/.wh..wh..opq", b"");
    t.dir(b"f/", 0o750);
    t.file(b"f/inside", b"inside");
    t.file(b"d2", b"now a file");
    t.file(b"bin/busybox", b"BB2");
    t.file(b"keep/y", b"y");
    t.hardlink(b"keep/x2", b"keep/x");
    t.finish()
}

fn layer3(deep: &[u8]) -> Vec<u8> {
    let mut t = Tar::new();
    t.dir(b"dev/", 0o755);
    let mut e = E::new(T::Char, b"dev/null");
    e.mode = 0o666;
    e.dev = (1, 3);
    t.add(e);
    let mut e = E::new(T::Block, b"dev/sda");
    e.mode = 0o660;
    e.dev = (8, 0);
    t.add(e);
    let mut e = E::new(T::Fifo, b"dev/fifo");
    e.mode = 0o600;
    t.add(e);
    t.file(deep, b"deep");
    t.file(b"keep/.wh.y", b"");
    let long_target = [b"../".repeat(10), b"t".repeat(150)].concat();
    t.symlink(b"long-link", &long_target);
    t.finish()
}

fn deep_path() -> Vec<u8> {
    let mut p = Vec::new();
    for i in 0..20 {
        p.extend_from_slice(format!("deep-directory-{i:02}/").as_bytes());
    }
    p.extend_from_slice(b"file.txt");
    p
}

fn write_layers(dir: &Path) -> Vec<PathBuf> {
    let deep = deep_path();
    let layers = [
        ("l1.tar.gz", gzip(&layer1())),
        ("l2.tar.zst", zstd_multi_frame(&layer2())),
        ("l3.tar", layer3(&deep)),
    ];
    // For cross-checking with an independent reference implementation.
    if let Some(keep) = std::env::var_os("NANOSB_EXT4_DUMP_LAYERS") {
        for (n, d) in &layers {
            std::fs::write(Path::new(&keep).join(n), d).unwrap();
        }
    }
    layers
        .iter()
        .map(|(n, d)| {
            let p = dir.join(n);
            std::fs::write(&p, d).unwrap();
            p
        })
        .collect()
}

fn by_path(entries: Vec<ManifestEntry>) -> BTreeMap<String, ManifestEntry> {
    entries
        .into_iter()
        .map(|e| (String::from_utf8(e.path.clone()).unwrap(), e))
        .collect()
}

#[test]
fn merge_semantics() {
    let dir = tempfile::tempdir().unwrap();
    let layers = write_layers(dir.path());
    let tree = MergedTree::from_layer_files(&layers, Some(dir.path())).unwrap();
    let m = by_path(tree.manifest().unwrap());
    let has = |p: &str| m.contains_key(p);

    // Whiteouts.
    assert!(!has("/etc/old"));
    assert!(has("/etc/passwd"));
    assert!(!has("/keep/y"));
    // Opaque directories (marker before and after the new entries).
    assert_eq!(m["/d1"].mode, 0o700);
    assert!(has("/d1/new") && !has("/d1/a") && !has("/d1/sub") && !has("/d1/sub/b"));
    assert!(has("/d3/new") && !has("/d3/old"));
    // File <-> directory replacement.
    assert_eq!(m["/f"].kind, 'd');
    assert_eq!(m["/f"].mode, 0o750);
    assert!(has("/f/inside"));
    assert_eq!(m["/d2"].kind, 'f');
    assert!(!has("/d2/c"));
    assert_eq!(m["/d2"].sha256, Some(sha(b"now a file")));
    // Overriding a hard-linked file breaks the link; cross-layer hard link.
    assert_eq!(m["/bin/busybox"].sha256, Some(sha(b"BB2")));
    assert_eq!(m["/bin/busybox"].nlink, Some(1));
    assert_eq!(m["/bin/sh"].sha256, Some(sha(b"BB")));
    assert_eq!(m["/bin/sh"].nlink, Some(1));
    assert_eq!(m["/bin/sh"].mode, 0o755);
    assert_eq!(m["/keep/x"].nlink, Some(2));
    assert_eq!(m["/keep/x2"].nlink, Some(2));
    assert_eq!(m["/bin/ls"].target.as_deref(), Some(&b"busybox"[..]));
    // Metadata, PAX xattrs.
    let ping = &m["/usr/bin/ping"];
    assert_eq!((ping.mode, ping.uid, ping.gid), (0o4755, 70000, 3));
    assert_eq!(ping.xattrs.len(), 2);
    assert_eq!(m["/dev/null"].line(), "/dev/null c 0666 0 0 1 0 - 1,3 -");
    assert_eq!(m["/dev/sda"].target.as_deref(), Some(&b"8,0"[..]));
    assert_eq!(m["/dev/fifo"].kind, 'p');
    let deep = String::from_utf8(deep_path()).unwrap();
    assert_eq!(m[&format!("/{deep}")].sha256, Some(sha(b"deep")));
    assert_eq!(m["/long-link"].size, Some(180));
    assert!(!m.keys().any(|k| k.contains(".wh.")));
}

#[test]
fn image_matches_merged_layers() {
    let dir = tempfile::tempdir().unwrap();
    let layers = write_layers(dir.path());
    let img = dir.path().join("rootfs.ext4");
    build_image(&layers, &img, ImageOptions::new(64 << 20), Some(dir.path())).unwrap();
    assert_fsck_clean(&img);

    let tree = MergedTree::from_layer_files(&layers, None).unwrap();
    let mut want = tree.manifest().unwrap();
    let mut got = image_manifest(&img, true).unwrap();
    let mut a = Vec::new();
    let mut b = Vec::new();
    nanosb_ext4::manifest::write_manifest(&mut want, &mut a).unwrap();
    nanosb_ext4::manifest::write_manifest(&mut got, &mut b).unwrap();
    assert_eq!(String::from_utf8(b).unwrap(), String::from_utf8(a).unwrap());

    // PAX nanosecond mtime made it into the image.
    if let Some(s) = debugfs_text(&img, "stat /usr/bin/ping") {
        // 1600000000 = 0x5f5e1000, 0.5 s -> extra 500000000 << 2 = 0x77359400
        assert!(s.contains("mtime: 0x5f5e1000:77359400"), "{s}");
        assert!(s.contains("security.capability (20)"), "{s}");
    }
    assert_debugfs_content(&img, "/bin/sh", &sha(b"BB"));
    if let Some(s) = debugfs_text(&img, "stat /keep/x2") {
        assert!(s.contains("Links: 2"), "{s}");
    }
}

#[test]
fn oci2ext4_cli() {
    let dir = tempfile::tempdir().unwrap();
    let layers = write_layers(dir.path());
    let img = dir.path().join("cli.ext4");
    let exe = env!("CARGO_BIN_EXE_oci2ext4");
    let st = Command::new(exe)
        .args(["--size", "32M", "--out"])
        .arg(&img)
        .args(&layers)
        .status()
        .unwrap();
    assert!(st.success());
    assert_fsck_clean(&img);
    let from_image = Command::new(exe)
        .args(["manifest", "--image"])
        .arg(&img)
        .output()
        .unwrap();
    assert!(from_image.status.success());
    let from_layers = Command::new(exe)
        .arg("manifest")
        .args(&layers)
        .output()
        .unwrap();
    assert!(from_layers.status.success());
    assert!(!from_image.stdout.is_empty());
    assert_eq!(
        String::from_utf8_lossy(&from_image.stdout),
        String::from_utf8_lossy(&from_layers.stdout)
    );

    // Too-small image: typed error surfaces as a failure with a clear message.
    let out = Command::new(exe)
        .args(["--size", "1", "--out"])
        .arg(dir.path().join("tiny.ext4"))
        .args(&layers)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("too small"));
}

#[test]
fn bad_layers_are_errors() {
    // Hard link to a missing target.
    let mut t = Tar::new();
    t.hardlink(b"a", b"missing");
    let mut tree = MergedTree::new(None).unwrap();
    let err = tree.apply_layer(&t.finish()[..], "bad").unwrap_err();
    assert!(err.to_string().contains("target not found"), "{err}");
    // Path escaping the root.
    let mut t = Tar::new();
    t.file(b"../evil", b"x");
    let mut tree = MergedTree::new(None).unwrap();
    assert!(tree.apply_layer(&t.finish()[..], "bad").is_err());
    // Truncated gzip.
    let gz = gzip(&layer1());
    let mut tree = MergedTree::new(None).unwrap();
    assert!(tree.apply_layer(&gz[..gz.len() / 2], "trunc").is_err());
}
