//! What tells a disk image of the user's, the root of a sandbox, from another one: its size
//! and its first 64 KiB, as a VM reads them. A file system has its UUID there and when it was
//! last written. Not the file's time, path or format: a copy, a backup that is put back or a
//! `qemu-img convert` is the same image.
//!
//! Only what the VM can open is read: raw, qcow2 (backing files, deflated clusters, a data
//! file of its own) and a VMDK that names its raw files.

use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// How much of the image's beginning is part of the mark.
const START: u64 = 64 * 1024;

/// The mark of `image`; `format`: `raw`, `qcow2` or `vmdk`.
pub fn mark_of(image: &Path, format: &str) -> Result<[u8; 16]> {
    use sha2::Digest;
    let (size, start) = beginning(image, format, 0)?;
    let mut all = sha2::Sha256::new();
    all.update(size.to_be_bytes());
    all.update(&start);
    let mut mark = [0; 16];
    mark.copy_from_slice(&all.finalize()[..16]);
    Ok(mark)
}

fn wrong(path: &Path, what: &str) -> Error {
    Error::new(
        ErrorKind::InvalidData,
        format!("{}: {what}", path.display()),
    )
}

/// The size of the disk in `path` and its first [`START`] bytes. `format`: empty for a file
/// that says itself what it is. `below`: how many files name this one.
fn beginning(path: &Path, format: &str, below: usize) -> Result<(u64, Vec<u8>)> {
    if below >= super::disk_locks::MAX_CHAIN {
        return Err(wrong(path, "too many files that name each other"));
    }
    let mut file = open(path)?;
    let format = match format {
        "" if part(&mut file, 0, 4)? == b"QFI\xfb" => "qcow2",
        "" if part(&mut file, 0, 21)? == b"# Disk DescriptorFile" => "vmdk",
        "" => "raw",
        given => given,
    };
    match format {
        "qcow2" => qcow2(path, file, below),
        "vmdk" => vmdk(path, file),
        _ => {
            let size = file.seek(SeekFrom::End(0))?;
            Ok((size, part(&mut file, 0, START)?))
        }
    }
}

fn open(path: &Path) -> Result<File> {
    let named = |e: Error| Error::new(e.kind(), format!("{}: {e}", path.display()));
    // A guest may have written the name: nothing that an open waits for.
    let meta = std::fs::metadata(path).map_err(named)?;
    if !super::disk_locks::is_disk(meta.file_type()) {
        return Err(wrong(path, "neither a file nor a disk"));
    }
    File::open(path).map_err(named)
}

/// Up to `len` bytes at `at`, fewer at the end of the file.
fn part(file: &mut File, at: u64, len: u64) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    file.seek(SeekFrom::Start(at))?;
    file.by_ref().take(len).read_to_end(&mut buf)?;
    Ok(buf)
}

/// The path of a file that `path` names.
fn beside(path: &Path, name: &str) -> PathBuf {
    path.parent().unwrap_or(Path::new("")).join(name)
}

fn qcow2(path: &Path, mut file: File, below: usize) -> Result<(u64, Vec<u8>)> {
    let head = part(&mut file, 0, START)?;
    if head.len() < 72 || !head.starts_with(b"QFI\xfb") {
        return Err(wrong(path, "no qcow2 image"));
    }
    let u32_at = |at: usize| match head.get(at..at + 4) {
        Some(b) => u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
        None => 0,
    };
    let u64_at = |at: usize| u64::from(u32_at(at)) << 32 | u64::from(u32_at(at + 4));
    let (version, bits, size) = (u32_at(4), u32_at(20), u64_at(24));
    if !(9..=21).contains(&bits) || u32_at(32) != 0 {
        return Err(wrong(path, "a qcow2 image that a sandbox can't use"));
    }
    let cluster = 1u64 << bits;
    let backing = match (u64_at(8), u32_at(16)) {
        (0, _) | (_, 0) => None,
        (at, len) => Some(part(&mut file, at, u64::from(len.min(1023)))?),
    };
    // Of version 3: where the clusters are a file of their own, and what the backing file is.
    let own_data = version >= 3 && u64_at(72) & 1 << 2 != 0;
    let (mut data, mut backing_format) = (None, String::new());
    let mut at = if version >= 3 {
        u32_at(100) as usize
    } else {
        72
    };
    while let (kind @ 1.., len) = (u32_at(at), u32_at(at + 4) as usize) {
        let text = head.get(at + 8..at + 8 + len).unwrap_or_default();
        let text = String::from_utf8_lossy(text);
        match kind {
            0xE279_2ACA => backing_format = text.into_owned(),
            0x4441_5441 if own_data => data = Some(open(&beside(path, &text))?),
            _ => {}
        }
        at += 8 + len.next_multiple_of(8);
    }
    if own_data && data.is_none() {
        return Err(wrong(path, "its data file is not named"));
    }

    let want = size.min(START);
    let mut start = Vec::new();
    let mut under: Option<Vec<u8>> = None;
    let entry = |file: &mut File, table: u64, n: u64| -> Result<u64> {
        let b = part(file, table + n * 8, 8)?;
        let b = b.try_into().map_err(|_| wrong(path, "cut off"))?;
        Ok(u64::from_be_bytes(b))
    };
    const OFFSET: u64 = 0x00ff_ffff_ffff_fe00;
    for n in 0..want.div_ceil(cluster) {
        let per_table = cluster / 8;
        let table = entry(&mut file, u64_at(40), n / per_table)? & OFFSET;
        let found = match table {
            0 => 0,
            table => entry(&mut file, table, n % per_table)?,
        };
        let from = n * cluster;
        let len = cluster.min(want - from);
        let mut bytes = if found & 1 << 62 != 0 {
            // Deflated: where it begins, and how many sectors it goes on.
            let shift = 62 - (bits - 8);
            let at = found & ((1 << shift) - 1);
            let sectors = (found >> shift & ((1 << (bits - 8)) - 1)) + 1;
            let packed = part(&mut file, at, sectors * 512 - at % 512)?;
            let mut bytes = Vec::new();
            flate2::read::DeflateDecoder::new(&packed[..])
                .take(len)
                .read_to_end(&mut bytes)?;
            bytes
        } else if version >= 3 && found & 1 != 0 {
            Vec::new()
        } else if found & OFFSET != 0 || own_data && found & 1 << 63 != 0 {
            part(data.as_mut().unwrap_or(&mut file), found & OFFSET, len)?
        } else if let Some(name) = &backing {
            let under = match &mut under {
                Some(under) => under,
                none => {
                    let name = beside(path, &String::from_utf8_lossy(name));
                    none.insert(beginning(&name, &backing_format, below + 1)?.1)
                }
            };
            let from = under.len().min(from as usize);
            under[from..under.len().min(from + len as usize)].to_vec()
        } else {
            Vec::new()
        };
        // What is not there reads as zeros.
        bytes.resize(len as usize, 0);
        start.extend(bytes);
    }
    Ok((size, start))
}

/// `RW 65536 FLAT "vol.raw" 0`: sectors, and where they begin in the file.
fn vmdk(path: &Path, mut file: File) -> Result<(u64, Vec<u8>)> {
    let text = part(&mut file, 0, 2 << 20)?;
    let text = String::from_utf8_lossy(&text);
    if !text.starts_with("# Disk DescriptorFile") {
        return Err(wrong(path, "a VMDK that a sandbox can't use"));
    }
    let (mut size, mut start) = (0u64, Vec::new());
    for line in text.lines().map(str::trim) {
        let mut words = line.split_whitespace();
        let access = words.next();
        if !matches!(access, Some("RW" | "RDONLY" | "NOACCESS")) {
            continue;
        }
        let bytes = |word: Option<&str>| {
            let sectors = word.and_then(|w| w.parse::<u64>().ok());
            let bytes = sectors.and_then(|s| s.checked_mul(512));
            bytes.ok_or_else(|| wrong(path, line))
        };
        let here = bytes(words.next())?;
        let want = here.min(START - start.len() as u64);
        let mut found = match words.next() {
            // (The VM gets nothing of one that it may not access.)
            Some("FLAT") if want > 0 && access != Some("NOACCESS") => {
                let mut quoted = line.splitn(3, '"').skip(1);
                let name = quoted.next().ok_or_else(|| wrong(path, line))?;
                let after = quoted.next().unwrap_or_default();
                let at = bytes(Some(after.split_whitespace().next().unwrap_or("0")))?;
                part(&mut open(&beside(path, name))?, at, want)?
            }
            _ => Vec::new(),
        };
        found.resize(want as usize, 0);
        start.extend(found);
        size = size.checked_add(here).ok_or_else(|| wrong(path, line))?;
    }
    Ok((size, start))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A disk with something in it that differs from cluster to cluster.
    fn disk(first: u8) -> Vec<u8> {
        let mut disk: Vec<u8> = (0..200_000u32).map(|n| (n / 4096) as u8).collect();
        disk[0] = first;
        disk.resize(1 << 20, 0);
        disk
    }

    /// `disk` as a qcow2 whose clusters are, in turn, as `how` says: `d`ata, `c`ompressed,
    /// `u`nallocated.
    fn as_qcow2(disk: &[u8], bits: u32, how: &str, backing: Option<(&str, &str)>) -> Vec<u8> {
        let cluster = 1usize << bits;
        let clusters: Vec<_> = disk.chunks(cluster).collect();
        let tables = clusters.len().div_ceil(cluster / 8);
        let mut file = vec![0u8; cluster * (2 + tables)];
        let mut put = |at: usize, b: &[u8]| file[at..at + b.len()].copy_from_slice(b);
        put(0, b"QFI\xfb");
        put(4, &3u32.to_be_bytes());
        put(20, &bits.to_be_bytes());
        put(24, &(disk.len() as u64).to_be_bytes());
        put(36, &(tables as u32).to_be_bytes());
        put(40, &(cluster as u64).to_be_bytes());
        put(100, &104u32.to_be_bytes());
        if let Some((name, format)) = backing {
            put(104, &0xE279_2ACAu32.to_be_bytes());
            put(108, &(format.len() as u32).to_be_bytes());
            put(112, format.as_bytes());
            put(8, &300u64.to_be_bytes());
            put(16, &(name.len() as u32).to_be_bytes());
            put(300, name.as_bytes());
        }
        for table in 0..tables {
            let at = (cluster * (2 + table)) as u64;
            put(cluster + table * 8, &(at | 1 << 63).to_be_bytes());
        }
        for (n, bytes) in clusters.into_iter().enumerate() {
            let at = file.len();
            let entry = match how.as_bytes()[n % how.len()] {
                b'u' => 0,
                b'c' => {
                    let fast = flate2::Compression::fast();
                    let mut to = flate2::write::DeflateEncoder::new(Vec::new(), fast);
                    to.write_all(bytes).unwrap();
                    let packed = to.finish().unwrap();
                    file.extend(&packed);
                    let more = (at + packed.len() - 1) / 512 - at / 512;
                    1 << 62 | (more as u64) << (62 - (bits - 8)) | at as u64
                }
                _ => {
                    let at = at.next_multiple_of(cluster);
                    file.resize(at, 0);
                    file.extend(bytes);
                    at as u64 | 1 << 63
                }
            };
            let its = cluster * 2 + n * 8;
            file[its..its + 8].copy_from_slice(&entry.to_be_bytes());
        }
        file
    }

    #[test]
    fn a_copy_is_the_same_image_and_a_rebuilt_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        std::fs::write(at("a.raw"), disk(1)).unwrap();
        let first = mark_of(&at("a.raw"), "raw").unwrap();
        // Another time, another place.
        let file = File::options().write(true).open(at("a.raw")).unwrap();
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        file.set_modified(old).unwrap();
        assert_eq!(mark_of(&at("a.raw"), "raw").unwrap(), first);
        std::fs::copy(at("a.raw"), at("b.raw")).unwrap();
        assert_eq!(mark_of(&at("b.raw"), "raw").unwrap(), first);
        // Another beginning, another size.
        std::fs::write(at("b.raw"), disk(2)).unwrap();
        assert_ne!(mark_of(&at("b.raw"), "raw").unwrap(), first);
        std::fs::write(at("b.raw"), &disk(1)[..1 << 19]).unwrap();
        assert_ne!(mark_of(&at("b.raw"), "raw").unwrap(), first);
        let none = mark_of(&at("none"), "raw").unwrap_err().to_string();
        assert!(none.contains("none"), "{none}");
        assert!(mark_of(dir.path(), "raw").is_err());
    }

    /// The mark is of what the VM reads, whatever file has it.
    #[test]
    fn every_format_of_one_disk_has_one_mark() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        let mark = |name: &str, format: &str| mark_of(&at(name), format).unwrap();
        std::fs::write(at("a.raw"), disk(1)).unwrap();
        let first = mark("a.raw", "raw");
        for bits in [9, 12, 16, 21] {
            for how in ["d", "c", "dc"] {
                std::fs::write(at("a.qcow2"), as_qcow2(&disk(1), bits, how, None)).unwrap();
                assert_eq!(mark("a.qcow2", "qcow2"), first, "{bits} {how}");
                std::fs::write(at("a.qcow2"), as_qcow2(&disk(2), bits, how, None)).unwrap();
                assert_ne!(mark("a.qcow2", "qcow2"), first, "{bits} {how}");
            }
        }
        // What is not in it is in its backing file, or zeros.
        for format in ["raw", ""] {
            let over = as_qcow2(&disk(1), 12, "ud", Some(("a.raw", format)));
            std::fs::write(at("over.qcow2"), over).unwrap();
            assert_eq!(mark("over.qcow2", "qcow2"), first, "{format:?}");
        }
        std::fs::write(at("zeros.raw"), vec![0; 1 << 20]).unwrap();
        std::fs::write(at("empty.qcow2"), as_qcow2(&disk(1), 16, "u", None)).unwrap();
        assert_eq!(mark("empty.qcow2", "qcow2"), mark("zeros.raw", "raw"));

        // In two parts, the first of which begins further back in its file.
        let whole = disk(1);
        let shifted = [&[9; 1024][..], &whole[..4096]].concat();
        std::fs::write(at("one part.raw"), shifted).unwrap();
        std::fs::write(at("rest.raw"), &whole[4096..]).unwrap();
        let text = format!(
            "# Disk DescriptorFile\nversion=1\nRW 8 FLAT \"one part.raw\" 2\nRW {} FLAT \"rest.raw\" 0\n",
            whole.len() / 512 - 8
        );
        std::fs::write(at("a.vmdk"), &text).unwrap();
        assert_eq!(mark("a.vmdk", "vmdk"), first);
        // A part that the VM gets nothing of: zeros, whatever its file has.
        let hidden = "# Disk DescriptorFile\nNOACCESS 8 FLAT \"one part.raw\" 2\nRW 8 ZERO\n";
        std::fs::write(at("hidden.vmdk"), hidden).unwrap();
        std::fs::write(at("no.raw"), [0; 8192]).unwrap();
        assert_eq!(mark("hidden.vmdk", "vmdk"), mark("no.raw", "raw"));
        std::fs::write(at("rest.raw"), &disk(1)[..4096]).unwrap();
        assert_ne!(mark("a.vmdk", "vmdk"), first);
    }

    /// What no VM can open is an error that names the file, and never read for ever.
    #[test]
    fn a_broken_image_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        let me = as_qcow2(&disk(1), 16, "u", Some(("me.qcow2", "qcow2")));
        std::fs::write(at("me.qcow2"), me).unwrap();
        std::fs::write(at("short.qcow2"), b"QFI\xfb").unwrap();
        let gone = as_qcow2(&disk(1), 16, "u", Some(("gone.raw", "raw")));
        std::fs::write(at("lost.qcow2"), gone).unwrap();
        std::fs::write(at("sparse.vmdk"), b"KDMV....").unwrap();
        for (name, format, says) in [
            ("me.qcow2", "qcow2", "me.qcow2"),
            ("short.qcow2", "qcow2", "short.qcow2"),
            ("lost.qcow2", "qcow2", "gone.raw"),
            ("sparse.vmdk", "vmdk", "sparse.vmdk"),
        ] {
            let why = mark_of(&at(name), format).unwrap_err().to_string();
            assert!(why.contains(says), "{name}: {why}");
        }
        let mut cut = as_qcow2(&disk(1), 16, "d", None);
        cut.truncate(70_000);
        std::fs::write(at("cut.qcow2"), cut).unwrap();
        assert!(mark_of(&at("cut.qcow2"), "qcow2").is_err());
    }
}
