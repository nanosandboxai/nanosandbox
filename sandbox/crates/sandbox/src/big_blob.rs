//! Taking a large file from one git directory to another piece by piece:
//! libgit2 has a packed one in memory at once, and packs a loose one anew.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use flate2::{bufread, read::ZlibDecoder, write::ZlibEncoder, Compression};
use git2::{ObjectType, Odb, Oid};
use sha1_checked::{Digest, Sha1};

/// From this size on a file is read piece by piece.
pub(crate) const BIG: usize = 32 << 20;

/// Put the content of `file`, `size` bytes, as a blob in the `objects` folder
/// `to`. As git does it, but with less effort to make it small, which for large
/// files takes most of the time.
pub(crate) fn put(mut file: File, size: u64, to: &Path) -> Result<Oid, String> {
    let mut done = || -> io::Result<Option<Oid>> {
        let tmp = tempfile::Builder::new()
            .prefix("tmp_obj_")
            .tempfile_in(to)?;
        let mut out = ZlibEncoder::new(BufWriter::new(tmp), Compression::fast());
        let mut hash = Sha1::new();
        let head = format!("blob {size}\0");
        hash.update(&head);
        out.write_all(head.as_bytes())?;
        let mut left = size;
        let mut buf = vec![0; 256 << 10];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            let Some(rest) = left.checked_sub(n as u64) else {
                return Ok(None);
            };
            left = rest;
            hash.update(&buf[..n]);
            out.write_all(&buf[..n])?;
        }
        if left > 0 {
            return Ok(None);
        }
        let id = Oid::from_bytes(&hash.finalize()).map_err(io::Error::other)?;
        let tmp = out.finish()?.into_inner().map_err(|e| e.into_error())?;
        let name = id.to_string();
        std::fs::create_dir_all(to.join(&name[..2]))?;
        tmp.persist(to.join(&name[..2]).join(&name[2..]))?;
        Ok(Some(id))
    };
    match done() {
        Ok(Some(id)) => Ok(id),
        Ok(None) => Err("it changed while it was read".to_string()),
        Err(e) => Err(e.to_string()),
    }
}

/// Put the blob `id` of the `objects` folder `from` into the one at `to`, which
/// alone is in `to_odb`, checked. `Ok(false)`: it is not there, or can't be
/// read in pieces (a delta).
pub(crate) fn copy(
    from: &Path,
    id: Oid,
    size: usize,
    to: &Path,
    to_odb: &Odb<'_>,
) -> Result<bool, String> {
    let failed = |e: &dyn std::fmt::Display| format!("a large file could not be read: {e}");
    let write = |read: &mut dyn Read| -> Result<bool, String> {
        let mut out = to_odb
            .writer(size, ObjectType::Blob)
            .map_err(|e| failed(&e))?;
        // One that is longer than it says is not read to its end.
        let n = io::copy(&mut read.take(size as u64), &mut out).map_err(|e| failed(&e))?;
        let more = read.read(&mut [0]).map_err(|e| failed(&e))? > 0;
        if n != size as u64 || more || out.finalize().map_err(|e| failed(&e))? != id {
            return Err(failed(&"it is not what its name says"));
        }
        Ok(true)
    };
    let name = id.to_string();
    let loose = Path::new(&name[..2]).join(&name[2..]);
    if from.join(&loose).is_file() {
        let to = to.join(&loose);
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir).map_err(|e| failed(&e))?;
        }
        // (Where the file system can, that takes no space and no time.)
        std::fs::copy(from.join(&loose), &to).map_err(|e| failed(&e))?;
        return match is_blob(&to, id, size) {
            Ok(true) => Ok(true),
            other => {
                let _ = std::fs::remove_file(&to);
                Err(match other {
                    Err(e) => failed(&e),
                    Ok(_) => failed(&"it is not what its name says"),
                })
            }
        };
    }
    let names = std::fs::read_dir(from.join("pack")).map_err(|e| failed(&e))?;
    for name in names.flatten().map(|e| e.path()) {
        if name.extension().is_none_or(|e| e != "idx") {
            continue;
        }
        let Some(at) = offset(&name, id).map_err(|e| failed(&e))? else {
            continue;
        };
        let file = File::open(name.with_extension("pack")).map_err(|e| failed(&e))?;
        if let Some(mut whole) = entry(file, at).map_err(|e| failed(&e))? {
            return write(&mut whole);
        }
    }
    Ok(false)
}

/// Whether the loose object `at` is the blob `id` of `size` bytes, and nothing
/// more.
fn is_blob(at: &Path, id: Oid, size: usize) -> io::Result<bool> {
    let head = format!("blob {size}\0");
    let mut whole = bufread::ZlibDecoder::new(BufReader::new(File::open(at)?));
    let mut its = vec![0; head.len()];
    if whole.read_exact(&mut its).is_err() || its != head.as_bytes() {
        return Ok(false);
    }
    let mut hash = Sha1::new();
    hash.update(&its);
    let mut left = size;
    let mut buf = vec![0; 256 << 10];
    loop {
        let n = whole.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let Some(rest) = left.checked_sub(n) else {
            return Ok(false);
        };
        left = rest;
        hash.update(&buf[..n]);
    }
    let after = whole.get_mut().read(&mut [0])?;
    // (As git, which refuses one that was made to have another's name.)
    let hash = hash.try_finalize();
    let named = !hash.has_collision() && hash.hash()[..] == *id.as_bytes();
    Ok(left == 0 && after == 0 && named)
}

fn number(file: &mut File, at: u64) -> io::Result<u32> {
    let mut b = [0; 4];
    file.seek(SeekFrom::Start(at))?;
    file.read_exact(&mut b)?;
    Ok(u32::from_be_bytes(b))
}

/// Where `id` is in the pack of the index `idx` (of version 2, which git has
/// written since 2007).
fn offset(idx: &Path, id: Oid) -> io::Result<Option<u64>> {
    let mut f = File::open(idx)?;
    if number(&mut f, 0)? != 0xff74_4f63 || number(&mut f, 4)? != 2 {
        return Ok(None);
    }
    let first = u64::from(id.as_bytes()[0]);
    let fan = |f: &mut File, n: u64| number(f, 8 + 4 * n).map(u64::from);
    let all = fan(&mut f, 255)?;
    let mut low = match first {
        0 => 0,
        n => fan(&mut f, n - 1)?,
    };
    let mut high = fan(&mut f, first)?;
    let ids = 8 + 4 * 256;
    while low < high {
        let mid = low + (high - low) / 2;
        let mut b = [0; 20];
        f.seek(SeekFrom::Start(ids + 20 * mid))?;
        f.read_exact(&mut b)?;
        match b[..].cmp(id.as_bytes()) {
            std::cmp::Ordering::Less => low = mid + 1,
            std::cmp::Ordering::Greater => high = mid,
            std::cmp::Ordering::Equal => {
                let offsets = ids + 24 * all;
                let at = number(&mut f, offsets + 4 * mid)?;
                if at >> 31 == 0 {
                    return Ok(Some(u64::from(at)));
                }
                let far = offsets + 4 * all + 8 * u64::from(at & 0x7fff_ffff);
                let up = u64::from(number(&mut f, far)?);
                return Ok(Some((up << 32) | u64::from(number(&mut f, far + 4)?)));
            }
        }
    }
    Ok(None)
}

/// The blob at `at` in a pack; `None` if the pack holds it as a delta.
fn entry(mut pack: File, at: u64) -> io::Result<Option<impl Read>> {
    const BLOB: u8 = 3;
    pack.seek(SeekFrom::Start(at))?;
    let mut from = BufReader::new(pack);
    let mut byte = [0; 1];
    from.read_exact(&mut byte)?;
    let kind = (byte[0] >> 4) & 7;
    // The rest of its size, which the caller knows.
    while byte[0] & 0x80 != 0 {
        from.read_exact(&mut byte)?;
    }
    Ok((kind == BLOB).then(|| ZlibDecoder::new(from)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// What is written is what git writes, and one that changes is not taken.
    #[test]
    fn a_large_file_is_put_away_as_git_does() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init_bare(tmp.path()).unwrap();
        let bytes: Vec<u8> = (0..900_000u32)
            .flat_map(|i| (i / 3).to_le_bytes())
            .collect();
        let file = tmp.path().join("file");
        std::fs::write(&file, &bytes).unwrap();
        let objects = tmp.path().join("objects");
        let put = |size: usize| put(File::open(&file).unwrap(), size as u64, &objects);
        for wrong in [bytes.len() - 1, bytes.len() + 1] {
            assert!(put(wrong).unwrap_err().contains("changed"));
        }
        let id = put(bytes.len()).unwrap();
        assert_eq!(id, Oid::hash_object(ObjectType::Blob, &bytes).unwrap());
        assert_eq!(repo.find_blob(id).unwrap().content(), bytes);
        assert_eq!(put(bytes.len()).unwrap(), id);
        assert_eq!(std::fs::read_dir(&objects).unwrap().count(), 3, "no rest");
    }

    /// The same file loose, in a pack, and in one as a delta.
    #[test]
    fn a_large_file_comes_from_wherever_git_keeps_it() {
        let tmp = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(tmp.path())
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?} {out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        git(&["init", "-q"]);
        // Many small ones, so that the index has something to search.
        for n in 0..300 {
            std::fs::write(tmp.path().join(format!("s{n}")), format!("{n}")).unwrap();
        }
        let numbers = (0..300_000u32).map(|i| i.wrapping_mul(i));
        let mut bytes: Vec<u8> = numbers.flat_map(u32::to_le_bytes).collect();
        std::fs::write(tmp.path().join("big"), &bytes).unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "1"]);
        let first = git(&["rev-parse", "HEAD:big"]);
        bytes.push(1);
        std::fs::write(tmp.path().join("big"), &bytes).unwrap();
        git(&["commit", "-qam", "2"]);
        let second = git(&["rev-parse", "HEAD:big"]);
        let copied = |id: &str| {
            let from = git2::Repository::open(tmp.path()).unwrap();
            let other = tempfile::tempdir().unwrap();
            let to = git2::Repository::init_bare(other.path()).unwrap();
            let id = Oid::from_str(id).unwrap();
            let (size, _) = from.odb().unwrap().read_header(id).unwrap();
            let to = to.odb().unwrap();
            let from = tmp.path().join(".git/objects");
            let at = other.path().join("objects");
            let copy = |size| copy(&from, id, size, &at, &to);
            // Not what its header says: nothing of it arrives.
            if let Ok(done) = copy(size - 1) {
                assert!(!done);
            }
            assert!(!to.exists(id));
            let done = copy(size).unwrap();
            assert_eq!(to.exists(id), done);
            done
        };
        assert!(copied(&first) && copied(&second), "loose");
        // Something after its end, or another content.
        let loose = tmp.path().join(".git/objects").join(&first[..2]);
        let loose = loose.join(&first[2..]);
        let good = std::fs::read(&loose).unwrap();
        let other = tmp.path().join(".git/objects").join(&second[..2]);
        let bad = [
            [&good[..], b"x"].concat(),
            good[..good.len() - 9].to_vec(),
            std::fs::read(other.join(&second[2..])).unwrap(),
        ];
        std::fs::remove_file(&loose).unwrap();
        for bad in bad {
            std::fs::write(&loose, bad).unwrap();
            let id = Oid::from_str(&first).unwrap();
            assert!(!is_blob(&loose, id, 1_200_000).unwrap_or(false));
        }
        std::fs::write(&loose, good).unwrap();
        let id = Oid::from_str(&first).unwrap();
        assert!(is_blob(&loose, id, 1_200_000).unwrap());
        git(&["repack", "-qad", "--depth=0", "--window=0", "-f"]);
        assert!(copied(&first) && copied(&second), "packed");
        git(&["repack", "-qad", "-f"]);
        assert!(copied(&first) != copied(&second), "one is a delta");
    }
}
