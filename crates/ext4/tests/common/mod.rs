#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;

use nanosb_ext4::manifest::{image_manifest, ManifestEntry};

/// Path of an external tool from an env var, or `None` (test prints why it skips).
fn tool(var: &str) -> Option<PathBuf> {
    match std::env::var_os(var) {
        Some(p) if !p.is_empty() => Some(PathBuf::from(p)),
        _ => {
            eprintln!("SKIP external check: {var} is not set (path to the e2fsprogs tool)");
            None
        }
    }
}

/// Run `e2fsck -fn` and assert it reports the image clean (exit 0).
///
/// With `NANOSB_EXT4_KEEP_DIR` set, the image is also copied there (named
/// after the test thread plus a counter) so it can be checked elsewhere, e.g.
/// on Windows by `e2fsck` in a Linux guest (`scripts/fsck-kept.sh`).
pub fn assert_fsck_clean(img: &Path) {
    if let Some(keep) = std::env::var_os("NANOSB_EXT4_KEEP_DIR").filter(|v| !v.is_empty()) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let name = std::thread::current()
            .name()
            .unwrap_or("test")
            .replace("::", "-");
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dst = Path::new(&keep).join(format!("{}-{n}-{name}.ext4", std::process::id()));
        std::fs::create_dir_all(&keep).expect("create NANOSB_EXT4_KEEP_DIR");
        std::fs::copy(img, &dst).expect("keep image");
    }
    let Some(e2fsck) = tool("NANOSB_E2FSCK") else {
        return;
    };
    let out = Command::new(e2fsck)
        .arg("-fn")
        .arg(img)
        .output()
        .expect("run e2fsck");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    eprintln!("e2fsck -fn {}:\n{text}", img.display());
    assert_eq!(out.status.code(), Some(0), "e2fsck -fn not clean:\n{text}");
}

/// Run a debugfs request; `None` if NANOSB_DEBUGFS is unset.
pub fn debugfs(img: &Path, request: &str) -> Option<Vec<u8>> {
    let debugfs = tool("NANOSB_DEBUGFS")?;
    let out = Command::new(debugfs)
        .arg("-R")
        .arg(request)
        .arg(img)
        .output()
        .expect("run debugfs");
    assert!(out.status.success(), "debugfs {request} failed");
    Some(out.stdout)
}

pub fn debugfs_text(img: &Path, request: &str) -> Option<String> {
    debugfs(img, request).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// Assert `debugfs -R 'cat path'` returns exactly `expected`.
pub fn assert_debugfs_content(img: &Path, path: &str, expected_sha: &[u8; 32]) {
    use sha2::{Digest, Sha256};
    if let Some(data) = debugfs(img, &format!("cat \"{path}\"")) {
        let got: [u8; 32] = Sha256::digest(&data).into();
        assert_eq!(&got, expected_sha, "debugfs cat {path}: content differs");
    }
}

pub fn manifest_map(img: &Path) -> std::collections::BTreeMap<Vec<u8>, ManifestEntry> {
    image_manifest(img, false)
        .expect("manifest")
        .into_iter()
        .map(|e| (e.path.clone(), e))
        .collect()
}

pub fn sha(data: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(data).into()
}

/// Minimal tar writer for tests: raw byte paths, PAX records for long names,
/// xattrs and sub-second times; platform independent.
pub struct Tar {
    pub b: tar::Builder<Vec<u8>>,
}

pub struct E<'a> {
    pub path: &'a [u8],
    pub etype: tar::EntryType,
    pub link: &'a [u8],
    pub mode: u32,
    pub uid: u64,
    pub gid: u64,
    pub mtime: u64,
    pub data: &'a [u8],
    pub pax: Vec<(&'a str, Vec<u8>)>,
    pub dev: (u32, u32),
}

impl<'a> E<'a> {
    pub fn new(etype: tar::EntryType, path: &'a [u8]) -> Self {
        E {
            path,
            etype,
            link: b"",
            mode: 0o644,
            uid: 0,
            gid: 0,
            mtime: 1_600_000_000,
            data: b"",
            pax: Vec::new(),
            dev: (0, 0),
        }
    }
}

fn pax_record(key: &str, value: &[u8]) -> Vec<u8> {
    let body = 1 + key.len() + 1 + value.len() + 1;
    let mut len = body + 1;
    while len != body + len.to_string().len() {
        len = body + len.to_string().len();
    }
    let mut r = format!("{len} {key}=").into_bytes();
    r.extend_from_slice(value);
    r.push(b'\n');
    r
}

impl Tar {
    pub fn new() -> Self {
        Tar {
            b: tar::Builder::new(Vec::new()),
        }
    }

    pub fn add(&mut self, e: E<'_>) {
        let mut pax = e.pax.clone();
        if e.path.len() > 99 {
            pax.push(("path", e.path.to_vec()));
        }
        if e.link.len() > 99 {
            pax.push(("linkpath", e.link.to_vec()));
        }
        if !pax.is_empty() {
            let data: Vec<u8> = pax.iter().flat_map(|(k, v)| pax_record(k, v)).collect();
            let mut h = tar::Header::new_ustar();
            h.as_ustar_mut().unwrap().name[..9].copy_from_slice(b"PaxHeader");
            h.set_entry_type(tar::EntryType::XHeader);
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            self.b.append(&h, &data[..]).unwrap();
        }
        let mut h = tar::Header::new_ustar();
        {
            let u = h.as_ustar_mut().unwrap();
            let n = e.path.len().min(99);
            u.name[..n].copy_from_slice(&e.path[..n]);
            let l = e.link.len().min(99);
            u.linkname[..l].copy_from_slice(&e.link[..l]);
        }
        h.set_entry_type(e.etype);
        h.set_mode(e.mode);
        h.set_uid(e.uid);
        h.set_gid(e.gid);
        h.set_mtime(e.mtime);
        h.set_size(e.data.len() as u64);
        if matches!(e.etype, tar::EntryType::Char | tar::EntryType::Block) {
            h.set_device_major(e.dev.0).unwrap();
            h.set_device_minor(e.dev.1).unwrap();
        }
        h.set_cksum();
        self.b.append(&h, e.data).unwrap();
    }

    pub fn dir(&mut self, path: &[u8], mode: u32) {
        let mut e = E::new(tar::EntryType::Directory, path);
        e.mode = mode;
        self.add(e);
    }

    pub fn file(&mut self, path: &[u8], data: &[u8]) {
        let mut e = E::new(tar::EntryType::Regular, path);
        e.data = data;
        self.add(e);
    }

    pub fn symlink(&mut self, path: &[u8], target: &[u8]) {
        let mut e = E::new(tar::EntryType::Symlink, path);
        e.link = target;
        e.mode = 0o777;
        self.add(e);
    }

    pub fn hardlink(&mut self, path: &[u8], target: &[u8]) {
        let mut e = E::new(tar::EntryType::Link, path);
        e.link = target;
        self.add(e);
    }

    pub fn finish(self) -> Vec<u8> {
        self.b.into_inner().unwrap()
    }
}
