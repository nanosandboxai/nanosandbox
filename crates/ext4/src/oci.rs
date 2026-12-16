//! Merge ordered OCI layer tarballs into one tree and write it as an image (WIN-27).
//!
//! The merged tree holds metadata only; regular-file content is spooled into
//! one temporary file as each layer is read (layers may be compressed, so the
//! layer files cannot be seeked), which keeps memory bounded for large images.
//!
//! Layer semantics follow the OCI image spec (`layer.md`): entries are applied
//! in order, later layers replace earlier ones (a non-directory replaces a
//! directory and vice versa; a directory over a directory only updates its
//! metadata), `.wh.<name>` deletes `<name>` and `.wh..wh..opq` makes a
//! directory opaque (hides everything below it from lower layers). Hard links
//! may point at any non-directory already in the merged tree.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufRead, BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::manifest::{HashWriter, ManifestEntry};
use crate::writer::{ImageBuilder, ImageOptions, ImageStats, Metadata, Special, Timestamp};

type NodeId = usize;
type ObjId = usize;

#[derive(Debug)]
enum NodeKind {
    Dir {
        meta: Metadata,
        children: BTreeMap<Vec<u8>, NodeId>,
    },
    Leaf(ObjId),
}

#[derive(Debug)]
struct Node {
    kind: NodeKind,
    /// Index of the layer that last created or touched this entry.
    layer: usize,
}

#[derive(Debug, Clone)]
enum ObjKind {
    File { offset: u64, len: u64 },
    Symlink(Vec<u8>),
    Special(Special),
}

#[derive(Debug)]
struct Object {
    meta: Metadata,
    kind: ObjKind,
}

/// Compression of a layer stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    None,
    Gzip,
    Zstd,
}

/// The merged result of applying layers in order.
pub struct MergedTree {
    nodes: Vec<Node>,
    objects: Vec<Object>,
    spool: File,
    spool_len: u64,
    layers: usize,
}

const ROOT: NodeId = 0;
const WHITEOUT_PREFIX: &[u8] = b".wh.";
const OPAQUE: &[u8] = b".wh..wh..opq";

fn layer_err(layer: &str, message: impl Into<String>) -> Error {
    Error::Layer {
        layer: layer.to_string(),
        message: message.into(),
    }
}

/// Parse a PAX time (`1700000000.123456789`, possibly negative).
fn parse_pax_time(v: &[u8]) -> Option<Timestamp> {
    let s = std::str::from_utf8(v).ok()?.trim();
    let (neg, s) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s),
    };
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    let sec: i64 = if int.is_empty() { 0 } else { int.parse().ok()? };
    let mut digits: String = frac.chars().take(9).collect();
    if !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    while digits.len() < 9 {
        digits.push('0');
    }
    let nsec: u32 = digits.parse().ok()?;
    Some(if !neg {
        Timestamp::new(sec, nsec)
    } else if nsec == 0 {
        Timestamp::new(-sec, 0)
    } else {
        Timestamp::new(-sec - 1, 1_000_000_000 - nsec)
    })
}

/// Detect the compression of a buffered stream from its magic bytes.
pub fn detect(r: &mut dyn BufRead) -> std::io::Result<Compression> {
    let head = r.fill_buf()?;
    Ok(if head.starts_with(&[0x1f, 0x8b]) {
        Compression::Gzip
    } else if head.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        Compression::Zstd
    } else {
        Compression::None
    })
}

type ZstdFrame<R> = ruzstd::decoding::StreamingDecoder<
    std::io::Chain<Cursor<[u8; 4]>, R>,
    ruzstd::decoding::FrameDecoder,
>;

/// Multi-frame zstd decoder (skippable frames are skipped).
struct ZstdReader<R: Read> {
    source: Option<R>,
    decoder: Option<ZstdFrame<R>>,
}

impl<R: Read> Read for ZstdReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if let Some(dec) = &mut self.decoder {
                let n = dec.read(buf)?;
                if n > 0 || buf.is_empty() {
                    return Ok(n);
                }
                let dec = self.decoder.take().expect("decoder");
                self.source = Some(dec.into_inner().into_inner().1);
            }
            let Some(mut src) = self.source.take() else {
                return Ok(0);
            };
            let mut magic = [0u8; 4];
            let mut got = 0;
            while got < 4 {
                let n = src.read(&mut magic[got..])?;
                if n == 0 {
                    break;
                }
                got += n;
            }
            if got == 0 {
                return Ok(0);
            }
            if got < 4 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "truncated zstd frame",
                ));
            }
            let m = u32::from_le_bytes(magic);
            if (0x184D_2A50..=0x184D_2A5F).contains(&m) {
                let mut len = [0u8; 4];
                src.read_exact(&mut len)?;
                let len = u32::from_le_bytes(len) as u64;
                let skipped = std::io::copy(&mut (&mut src).take(len), &mut std::io::sink())?;
                if skipped != len {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "truncated zstd skippable frame",
                    ));
                }
                self.source = Some(src);
                continue;
            }
            let dec = ruzstd::decoding::StreamingDecoder::new(Cursor::new(magic).chain(src))
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
            self.decoder = Some(dec);
        }
    }
}

/// Wrap a layer stream in the right decompressor.
pub fn decompress<'a>(r: impl Read + 'a) -> std::io::Result<Box<dyn Read + 'a>> {
    let mut br = BufReader::with_capacity(1 << 16, r);
    Ok(match detect(&mut br)? {
        Compression::Gzip => Box::new(flate2::bufread::MultiGzDecoder::new(br)),
        Compression::Zstd => Box::new(ZstdReader {
            source: Some(br),
            decoder: None,
        }),
        Compression::None => Box::new(br),
    })
}

/// Normalise a tar path into components; `None` for paths escaping the root.
fn components(path: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    for c in path.split(|&b| b == b'/') {
        match c {
            b"" | b"." => {}
            b".." => return None,
            c => out.push(c.to_vec()),
        }
    }
    Some(out)
}

impl MergedTree {
    /// Empty tree (root 0755 owned by 0:0) with content spooled to an anonymous temp file
    /// in `spool_dir` (default: the system temp directory).
    pub fn new(spool_dir: Option<&Path>) -> Result<Self> {
        let spool = match spool_dir {
            Some(d) => tempfile::tempfile_in(d)?,
            None => tempfile::tempfile()?,
        };
        Ok(MergedTree {
            nodes: vec![Node {
                kind: NodeKind::Dir {
                    meta: Metadata::with_mode(0o755),
                    children: BTreeMap::new(),
                },
                layer: 0,
            }],
            objects: Vec::new(),
            spool,
            spool_len: 0,
            layers: 0,
        })
    }

    /// Apply layer files in order.
    pub fn from_layer_files(paths: &[impl AsRef<Path>], spool_dir: Option<&Path>) -> Result<Self> {
        let mut t = MergedTree::new(spool_dir)?;
        for p in paths {
            let p = p.as_ref();
            let f = File::open(p)?;
            t.apply_layer(f, &p.display().to_string())?;
        }
        Ok(t)
    }

    fn children(&self, dir: NodeId) -> &BTreeMap<Vec<u8>, NodeId> {
        match &self.nodes[dir].kind {
            NodeKind::Dir { children, .. } => children,
            NodeKind::Leaf(_) => unreachable!("not a directory"),
        }
    }

    fn children_mut(&mut self, dir: NodeId) -> &mut BTreeMap<Vec<u8>, NodeId> {
        match &mut self.nodes[dir].kind {
            NodeKind::Dir { children, .. } => children,
            NodeKind::Leaf(_) => unreachable!("not a directory"),
        }
    }

    fn is_dir(&self, n: NodeId) -> bool {
        matches!(self.nodes[n].kind, NodeKind::Dir { .. })
    }

    fn new_node(&mut self, kind: NodeKind, layer: usize) -> NodeId {
        self.nodes.push(Node { kind, layer });
        self.nodes.len() - 1
    }

    fn new_dir(&mut self, meta: Metadata, layer: usize) -> NodeId {
        self.new_node(
            NodeKind::Dir {
                meta,
                children: BTreeMap::new(),
            },
            layer,
        )
    }

    /// Walk to the directory `comps`, creating (or replacing non-directories
    /// with) default directories as needed and marking them touched by `layer`.
    fn ensure_dir(&mut self, comps: &[Vec<u8>], layer: usize) -> NodeId {
        let mut cur = ROOT;
        for c in comps {
            let next = match self.children(cur).get(c) {
                Some(&n) if self.is_dir(n) => {
                    self.nodes[n].layer = layer;
                    n
                }
                _ => {
                    let n = self.new_dir(Metadata::with_mode(0o755), layer);
                    self.children_mut(cur).insert(c.clone(), n);
                    n
                }
            };
            cur = next;
        }
        cur
    }

    /// Find an existing node.
    fn lookup(&self, comps: &[Vec<u8>]) -> Option<NodeId> {
        let mut cur = ROOT;
        for c in comps {
            if !self.is_dir(cur) {
                return None;
            }
            cur = *self.children(cur).get(c)?;
        }
        Some(cur)
    }

    /// Remove from `dir`'s subtree every entry not created/touched by `layer`.
    fn prune_lower(&mut self, dir: NodeId, layer: usize) {
        let entries: Vec<(Vec<u8>, NodeId)> = self
            .children(dir)
            .iter()
            .map(|(k, &v)| (k.clone(), v))
            .collect();
        for (name, n) in entries {
            if self.nodes[n].layer < layer {
                self.children_mut(dir).remove(&name);
            } else if self.is_dir(n) {
                self.prune_lower(n, layer);
            }
        }
    }

    /// Apply one layer (plain, gzip or zstd tar stream).
    pub fn apply_layer(&mut self, reader: impl Read, name: &str) -> Result<()> {
        self.layers += 1;
        let layer = self.layers;
        let stream = decompress(reader)?;
        let mut archive = tar::Archive::new(stream);
        let entries = archive
            .entries()
            .map_err(|e| layer_err(name, format!("reading tar: {e}")))?;
        for entry in entries {
            let mut entry =
                entry.map_err(|e| layer_err(name, format!("reading tar entry: {e}")))?;
            self.apply_entry(&mut entry, layer, name)?;
        }
        Ok(())
    }

    fn entry_metadata(entry: &mut tar::Entry<'_, impl Read>, name: &str) -> Result<Metadata> {
        let h = entry.header();
        let bad = |what: &str, e: std::io::Error| layer_err(name, format!("bad {what}: {e}"));
        let mut meta = Metadata {
            mode: h.mode().map_err(|e| bad("mode", e))? & 0o7777,
            uid: h.uid().map_err(|e| bad("uid", e))? as u32,
            gid: h.gid().map_err(|e| bad("gid", e))? as u32,
            ..Default::default()
        };
        let mtime = Timestamp::new(h.mtime().map_err(|e| bad("mtime", e))? as i64, 0);
        meta.mtime = mtime;
        let (mut atime, mut ctime) = (None, None);
        if let Some(exts) = entry.pax_extensions().map_err(|e| bad("pax header", e))? {
            for ext in exts {
                let ext = ext.map_err(|e| bad("pax header", e))?;
                let key = ext.key_bytes();
                let value = ext.value_bytes();
                let num = || {
                    std::str::from_utf8(value)
                        .ok()
                        .and_then(|s| s.trim().parse::<u64>().ok())
                };
                match key {
                    b"uid" => {
                        meta.uid = num().ok_or_else(|| layer_err(name, "bad pax uid"))? as u32
                    }
                    b"gid" => {
                        meta.gid = num().ok_or_else(|| layer_err(name, "bad pax gid"))? as u32
                    }
                    b"mtime" => meta.mtime = parse_pax_time(value).unwrap_or(mtime),
                    b"atime" => atime = parse_pax_time(value),
                    b"ctime" => ctime = parse_pax_time(value),
                    k => {
                        if let Some(x) = k.strip_prefix(b"SCHILY.xattr.") {
                            meta.xattrs.retain(|(n, _)| n != x);
                            meta.xattrs.push((x.to_vec(), value.to_vec()));
                        }
                    }
                }
            }
        }
        meta.atime = atime.unwrap_or(meta.mtime);
        meta.ctime = ctime.unwrap_or(meta.mtime);
        Ok(meta)
    }

    fn apply_entry(
        &mut self,
        entry: &mut tar::Entry<'_, impl Read>,
        layer: usize,
        name: &str,
    ) -> Result<()> {
        use tar::EntryType as T;
        let etype = entry.header().entry_type();
        if matches!(
            etype,
            T::XGlobalHeader | T::XHeader | T::GNULongName | T::GNULongLink
        ) {
            return Ok(());
        }
        let raw_path = entry.path_bytes().into_owned();
        let comps = components(&raw_path).ok_or_else(|| {
            layer_err(
                name,
                format!(
                    "path escapes the root: {}",
                    crate::manifest::escape_path(&raw_path)
                ),
            )
        })?;
        let meta = Self::entry_metadata(entry, name)?;

        let Some((last, parent)) = comps.split_last() else {
            // The root itself.
            if etype == T::Directory {
                if let NodeKind::Dir { meta: m, .. } = &mut self.nodes[ROOT].kind {
                    *m = meta;
                }
            }
            return Ok(());
        };

        // Whiteouts.
        if last.as_slice() == OPAQUE {
            let dir = self.ensure_dir(parent, layer);
            self.prune_lower(dir, layer);
            return Ok(());
        }
        if let Some(target) = last.strip_prefix(WHITEOUT_PREFIX) {
            if target.starts_with(WHITEOUT_PREFIX) || target.is_empty() {
                return Ok(()); // other AUFS metadata (.wh..wh.plnk etc.)
            }
            if let Some(dir) = self.lookup(parent) {
                if self.is_dir(dir) {
                    self.children_mut(dir).remove(target);
                }
            }
            return Ok(());
        }

        let kind = match etype {
            T::Directory => {
                let dir = self.ensure_dir(parent, layer);
                match self.children(dir).get(last) {
                    Some(&n) if self.is_dir(n) => {
                        if let NodeKind::Dir { meta: m, .. } = &mut self.nodes[n].kind {
                            *m = meta;
                        }
                        self.nodes[n].layer = layer;
                    }
                    _ => {
                        let n = self.new_dir(meta, layer);
                        self.children_mut(dir).insert(last.clone(), n);
                    }
                }
                return Ok(());
            }
            T::Link => {
                let target = entry
                    .link_name_bytes()
                    .ok_or_else(|| layer_err(name, "hard link without target"))?
                    .into_owned();
                let tcomps = components(&target)
                    .ok_or_else(|| layer_err(name, "hard link target escapes the root"))?;
                let obj = match self.lookup(&tcomps).map(|n| &self.nodes[n].kind) {
                    Some(NodeKind::Leaf(o)) => *o,
                    Some(NodeKind::Dir { .. }) => {
                        return Err(layer_err(
                            name,
                            format!(
                                "hard link {} points to a directory",
                                crate::manifest::escape_path(&raw_path)
                            ),
                        ))
                    }
                    None => {
                        return Err(layer_err(
                            name,
                            format!(
                                "hard link {} -> {}: target not found",
                                crate::manifest::escape_path(&raw_path),
                                crate::manifest::escape_path(&target)
                            ),
                        ))
                    }
                };
                if tcomps == comps {
                    return Ok(());
                }
                let dir = self.ensure_dir(parent, layer);
                let n = self.new_node(NodeKind::Leaf(obj), layer);
                self.children_mut(dir).insert(last.clone(), n);
                return Ok(());
            }
            T::Regular | T::Continuous | T::GNUSparse => {
                let offset = self.spool_len;
                self.spool.seek(SeekFrom::Start(offset))?;
                let len = std::io::copy(entry, &mut self.spool)
                    .map_err(|e| layer_err(name, format!("reading file content: {e}")))?;
                self.spool_len += len;
                ObjKind::File { offset, len }
            }
            T::Symlink => {
                let target = entry
                    .link_name_bytes()
                    .ok_or_else(|| layer_err(name, "symlink without target"))?
                    .into_owned();
                ObjKind::Symlink(target)
            }
            T::Char | T::Block => {
                let h = entry.header();
                let major = h.device_major().ok().flatten().unwrap_or(0);
                let minor = h.device_minor().ok().flatten().unwrap_or(0);
                ObjKind::Special(if etype == T::Char {
                    Special::Char { major, minor }
                } else {
                    Special::Block { major, minor }
                })
            }
            T::Fifo => ObjKind::Special(Special::Fifo),
            other => {
                return Err(layer_err(
                    name,
                    format!(
                        "unsupported tar entry type {:?} for {}",
                        other.as_byte() as char,
                        crate::manifest::escape_path(&raw_path)
                    ),
                ))
            }
        };
        self.objects.push(Object { meta, kind });
        let obj = self.objects.len() - 1;
        let dir = self.ensure_dir(parent, layer);
        let n = self.new_node(NodeKind::Leaf(obj), layer);
        self.children_mut(dir).insert(last.clone(), n);
        Ok(())
    }

    /// Reachable entries in depth-first name order: (path, node), root first as `/`.
    fn walk(&self) -> Vec<(Vec<u8>, NodeId)> {
        let mut out = vec![(b"/".to_vec(), ROOT)];
        let mut stack: Vec<(Vec<u8>, NodeId)> = vec![(Vec::new(), ROOT)];
        while let Some((prefix, dir)) = stack.pop() {
            let mut subdirs = Vec::new();
            for (name, &n) in self.children(dir) {
                let mut p = prefix.clone();
                p.push(b'/');
                p.extend_from_slice(name);
                if self.is_dir(n) {
                    subdirs.push((p.clone(), n));
                }
                out.push((p, n));
            }
            stack.extend(subdirs.into_iter().rev());
        }
        out
    }

    /// Number of inodes the image needs (directories + distinct objects + lost+found).
    pub fn inodes_needed(&self) -> u64 {
        let mut objs = std::collections::HashSet::new();
        let mut dirs = 0u64;
        for (_, n) in self.walk() {
            match self.nodes[n].kind {
                NodeKind::Dir { .. } => dirs += 1,
                NodeKind::Leaf(o) => {
                    objs.insert(o);
                }
            }
        }
        dirs + objs.len() as u64 + 1
    }

    fn content_reader(&self, offset: u64, len: u64) -> Result<impl Read + '_> {
        let mut f = &self.spool;
        f.seek(SeekFrom::Start(offset))?;
        Ok(f.take(len))
    }

    /// Write the merged tree into an image builder.
    pub fn write_to(&self, builder: &mut ImageBuilder) -> Result<()> {
        let mut written: HashMap<ObjId, Vec<u8>> = HashMap::new();
        for (path, n) in self.walk() {
            match &self.nodes[n].kind {
                NodeKind::Dir { meta, .. } => builder.add_dir(&path, meta)?,
                NodeKind::Leaf(o) => {
                    if let Some(first) = written.get(o) {
                        builder.add_hardlink(&path, first)?;
                        continue;
                    }
                    let obj = &self.objects[*o];
                    match &obj.kind {
                        ObjKind::File { offset, len } => {
                            let mut r = self.content_reader(*offset, *len)?;
                            let got = builder.add_file(&path, &obj.meta, &mut r)?;
                            if got != *len {
                                return Err(Error::Io(std::io::Error::new(
                                    std::io::ErrorKind::UnexpectedEof,
                                    "spool file truncated",
                                )));
                            }
                        }
                        ObjKind::Symlink(t) => builder.add_symlink(&path, t, &obj.meta)?,
                        ObjKind::Special(s) => builder.add_special(&path, *s, &obj.meta)?,
                    }
                    written.insert(*o, path);
                }
            }
        }
        Ok(())
    }

    /// Manifest of the merged tree (see [`crate::manifest`]).
    pub fn manifest(&self) -> Result<Vec<ManifestEntry>> {
        let walk = self.walk();
        let mut nlink: HashMap<ObjId, u32> = HashMap::new();
        for (_, n) in &walk {
            if let NodeKind::Leaf(o) = self.nodes[*n].kind {
                *nlink.entry(o).or_default() += 1;
            }
        }
        let mut out = Vec::with_capacity(walk.len());
        for (path, n) in walk {
            let e = match &self.nodes[n].kind {
                NodeKind::Dir { meta, .. } => ManifestEntry {
                    path,
                    kind: 'd',
                    mode: meta.mode & 0o7777,
                    uid: meta.uid,
                    gid: meta.gid,
                    nlink: None,
                    size: None,
                    sha256: None,
                    target: None,
                    xattrs: meta.xattrs.clone(),
                },
                NodeKind::Leaf(o) => {
                    let obj = &self.objects[*o];
                    let mut e = ManifestEntry {
                        path,
                        kind: 'f',
                        mode: obj.meta.mode & 0o7777,
                        uid: obj.meta.uid,
                        gid: obj.meta.gid,
                        nlink: Some(nlink[o]),
                        size: Some(0),
                        sha256: None,
                        target: None,
                        xattrs: obj.meta.xattrs.clone(),
                    };
                    match &obj.kind {
                        ObjKind::File { offset, len } => {
                            let mut h = HashWriter(Sha256::new());
                            std::io::copy(&mut self.content_reader(*offset, *len)?, &mut h)?;
                            e.size = Some(*len);
                            e.sha256 = Some(h.0.finalize().into());
                        }
                        ObjKind::Symlink(t) => {
                            e.kind = 'l';
                            e.size = Some(t.len() as u64);
                            e.target = Some(t.clone());
                        }
                        ObjKind::Special(s) => {
                            let (k, dev) = match *s {
                                Special::Char { major, minor } => ('c', Some((major, minor))),
                                Special::Block { major, minor } => ('b', Some((major, minor))),
                                Special::Fifo => ('p', None),
                                Special::Socket => ('s', None),
                            };
                            e.kind = k;
                            e.target = dev.map(|(a, b)| format!("{a},{b}").into_bytes());
                        }
                    }
                    e
                }
            };
            out.push(e);
        }
        Ok(out)
    }
}

/// Merge `layers` (in order) and write an ext4 image of `opts.size` bytes to `out`.
/// If `opts.inodes` is unset, the default inode count is raised when the
/// image needs more.
pub fn build_image(
    layers: &[impl AsRef<Path>],
    out: impl AsRef<Path>,
    mut opts: ImageOptions,
    spool_dir: Option<&Path>,
) -> Result<ImageStats> {
    let tree = MergedTree::from_layer_files(layers, spool_dir)?;
    if opts.inodes.is_none() {
        let default = opts.size / crate::layout::DEFAULT_INODE_RATIO;
        let needed = tree.inodes_needed() + crate::layout::FIRST_INO as u64 + 64;
        if needed > default {
            opts.inodes = Some(needed.min(u32::MAX as u64) as u32);
        }
    }
    let mut b = ImageBuilder::create(out, opts)?;
    tree.write_to(&mut b)?;
    b.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pax_times() {
        assert_eq!(
            parse_pax_time(b"12.5"),
            Some(Timestamp::new(12, 500_000_000))
        );
        assert_eq!(parse_pax_time(b"12"), Some(Timestamp::new(12, 0)));
        assert_eq!(
            parse_pax_time(b"-1.25"),
            Some(Timestamp::new(-2, 750_000_000))
        );
        assert_eq!(
            parse_pax_time(b"1700000000.1234567891"),
            Some(Timestamp::new(1_700_000_000, 123_456_789))
        );
        assert_eq!(parse_pax_time(b"x"), None);
    }

    #[test]
    fn path_components() {
        assert_eq!(
            components(b"./a//b/./c/").unwrap(),
            vec![b"a".to_vec(), b"b".to_vec(), b"c".to_vec()]
        );
        assert!(components(b"a/../b").is_none());
        assert!(components(b"./").unwrap().is_empty());
    }
}
