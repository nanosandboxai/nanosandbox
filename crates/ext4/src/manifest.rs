//! File-for-file manifests of an image or of a merged layer set.
//!
//! One line per path, sorted by path, fields separated by one space:
//!
//! ```text
//! <path> <type> <mode> <uid> <gid> <nlink> <size> <sha256> <target> <xattrs>
//! ```
//!
//! * `path`: absolute, `/` for the root; bytes outside `!`..`~` and `\` are
//!   written as `\xNN`.
//! * `type`: `d` directory, `f` regular file, `l` symlink, `c`/`b` device,
//!   `p` FIFO, `s` socket.
//! * `mode`: permission bits in octal (4 digits).
//! * `nlink`: hard-link count for non-directories, `-` for directories.
//! * `size`: content size (symlink: target length; devices, FIFOs, sockets: 0;
//!   directories: `-`).
//! * `sha256`: hex SHA-256 of regular-file content, else `-`.
//! * `target`: symlink target (escaped), `major,minor` for devices, else `-`.
//! * `xattrs`: `name=hexvalue` joined by `,` in name order, or `-`.

use std::io::Write;

use sha2::{Digest, Sha256};

use crate::error::Result;
use crate::layout::*;
use crate::reader::Ext4Image;
use crate::writer::Special;

/// One manifest line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestEntry {
    pub path: Vec<u8>,
    pub kind: char,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub nlink: Option<u32>,
    pub size: Option<u64>,
    pub sha256: Option<[u8; 32]>,
    pub target: Option<Vec<u8>>,
    pub xattrs: Vec<(Vec<u8>, Vec<u8>)>,
}

/// Escape a byte path for the manifest.
pub fn escape_path(p: &[u8]) -> String {
    let mut s = String::with_capacity(p.len());
    for &b in p {
        if (0x21..=0x7e).contains(&b) && b != b'\\' {
            s.push(b as char);
        } else {
            s.push_str(&format!("\\x{b:02x}"));
        }
    }
    s
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl ManifestEntry {
    /// Format as one manifest line (without newline).
    pub fn line(&self) -> String {
        let opt = |v: Option<String>| v.unwrap_or_else(|| "-".into());
        let mut xs = self.xattrs.clone();
        xs.sort();
        let xattrs = if xs.is_empty() {
            "-".to_string()
        } else {
            xs.iter()
                .map(|(n, v)| format!("{}={}", escape_path(n), hex(v)))
                .collect::<Vec<_>>()
                .join(",")
        };
        format!(
            "{} {} {:04o} {} {} {} {} {} {} {}",
            escape_path(&self.path),
            self.kind,
            self.mode & 0o7777,
            self.uid,
            self.gid,
            opt(self.nlink.map(|n| n.to_string())),
            opt(self.size.map(|n| n.to_string())),
            opt(self.sha256.map(|h| hex(&h))),
            opt(self.target.as_ref().map(|t| escape_path(t))),
            xattrs
        )
    }
}

/// Write manifest lines, sorted by path.
pub fn write_manifest(entries: &mut [ManifestEntry], out: &mut dyn Write) -> Result<()> {
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    for e in entries.iter() {
        writeln!(out, "{}", e.line())?;
    }
    Ok(())
}

/// Hashing sink.
pub struct HashWriter(pub Sha256);

impl Write for HashWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Type letter for an inode mode.
pub fn kind_char(mode: u16) -> char {
    match mode & S_IFMT {
        S_IFDIR => 'd',
        S_IFREG => 'f',
        S_IFLNK => 'l',
        S_IFCHR => 'c',
        S_IFBLK => 'b',
        S_IFIFO => 'p',
        S_IFSOCK => 's',
        _ => '?',
    }
}

/// Manifest of an ext4 image. With `skip_lost_found`, `/lost+found` (which
/// every image has) is left out so the result compares to a layer manifest.
pub fn image_manifest(path: &std::path::Path, skip_lost_found: bool) -> Result<Vec<ManifestEntry>> {
    let mut img = Ext4Image::open(path)?;
    let mut out = Vec::new();
    img.walk(&mut |img, p, inode| {
        if skip_lost_found && p == b"/lost+found" {
            return Ok(());
        }
        let kind = kind_char(inode.mode);
        let mut e = ManifestEntry {
            path: p.to_vec(),
            kind,
            mode: (inode.mode & 0o7777) as u32,
            uid: inode.uid,
            gid: inode.gid,
            nlink: (kind != 'd').then_some(inode.links as u32),
            size: None,
            sha256: None,
            target: None,
            xattrs: img.xattrs(inode)?,
        };
        match kind {
            'd' => {}
            'f' => {
                let mut h = HashWriter(Sha256::new());
                e.size = Some(img.read_content(inode, &mut h)?);
                e.sha256 = Some(h.0.finalize().into());
            }
            'l' => {
                let mut t = Vec::new();
                img.read_content(inode, &mut t)?;
                e.size = Some(t.len() as u64);
                e.target = Some(t);
            }
            _ => {
                e.size = Some(0);
                if let Some(Special::Char { major, minor } | Special::Block { major, minor }) =
                    inode.device()
                {
                    e.target = Some(format!("{major},{minor}").into_bytes());
                }
            }
        }
        out.push(e);
        Ok(())
    })?;
    // Skipping lost+found's subtree is not needed: it is empty in our images.
    Ok(out)
}
