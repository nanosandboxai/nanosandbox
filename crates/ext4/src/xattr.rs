//! Extended attribute encoding (in-inode area and external xattr block).

use crate::layout::{get_u16, get_u32, put_u16, put_u32, BLOCK_SIZE_USIZE, XATTR_MAGIC};

/// One attribute in ext4 form: namespace index, name suffix, value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskXattr {
    pub index: u8,
    pub name: Vec<u8>,
    pub value: Vec<u8>,
}

const PREFIXES: &[(&[u8], u8)] = &[
    (b"user.", 1),
    (b"trusted.", 4),
    (b"security.", 6),
    (b"system.", 7),
];

const ACL_ACCESS: &[u8] = b"system.posix_acl_access";
const ACL_DEFAULT: &[u8] = b"system.posix_acl_default";

/// Convert a full attribute name (`user.foo`) and its VFS value to ext4 form.
/// Returns `None` for unknown namespaces or malformed POSIX ACLs.
pub fn to_disk(name: &[u8], value: &[u8]) -> Option<DiskXattr> {
    if name == ACL_ACCESS || name == ACL_DEFAULT {
        let index = if name == ACL_ACCESS { 2 } else { 3 };
        return Some(DiskXattr {
            index,
            name: Vec::new(),
            value: acl_vfs_to_disk(value)?,
        });
    }
    for (prefix, index) in PREFIXES {
        if let Some(rest) = name.strip_prefix(*prefix) {
            if rest.is_empty() || rest.len() > 255 {
                return None;
            }
            return Some(DiskXattr {
                index: *index,
                name: rest.to_vec(),
                value: value.to_vec(),
            });
        }
    }
    None
}

/// Whether the image writer can store these attributes on one inode.
pub fn fit(xs: &[(Vec<u8>, Vec<u8>)]) -> bool {
    let mut disk = Vec::with_capacity(xs.len());
    for (name, value) in xs {
        let Some(x) = to_disk(name, value) else {
            return false;
        };
        disk.push(x);
    }
    sort(&mut disk);
    disk.is_empty() || encode_block(&disk).is_some()
}

/// Inverse of [`to_disk`]: full name and VFS value.
pub fn from_disk(x: &DiskXattr) -> (Vec<u8>, Vec<u8>) {
    match x.index {
        2 => (
            ACL_ACCESS.to_vec(),
            acl_disk_to_vfs(&x.value).unwrap_or_default(),
        ),
        3 => (
            ACL_DEFAULT.to_vec(),
            acl_disk_to_vfs(&x.value).unwrap_or_default(),
        ),
        i => {
            let prefix = PREFIXES
                .iter()
                .find(|(_, idx)| *idx == i)
                .map(|(p, _)| *p)
                .unwrap_or(b"unknown.");
            let mut n = prefix.to_vec();
            n.extend_from_slice(&x.name);
            (n, x.value.clone())
        }
    }
}

// POSIX ACL tags.
const ACL_USER_OBJ: u16 = 0x01;
const ACL_USER: u16 = 0x02;
const ACL_GROUP_OBJ: u16 = 0x04;
const ACL_GROUP: u16 = 0x08;
const ACL_MASK: u16 = 0x10;
const ACL_OTHER: u16 = 0x20;

/// VFS (`posix_acl_xattr`, version 2) to ext4 on-disk ACL (version 1).
fn acl_vfs_to_disk(v: &[u8]) -> Option<Vec<u8>> {
    if v.len() < 4 || !(v.len() - 4).is_multiple_of(8) || get_u32(v, 0) != 2 {
        return None;
    }
    let mut out = 1u32.to_le_bytes().to_vec();
    for e in v[4..].as_chunks::<8>().0 {
        let tag = get_u16(e, 0);
        out.extend_from_slice(&e[0..4]);
        match tag {
            ACL_USER | ACL_GROUP => out.extend_from_slice(&e[4..8]),
            ACL_USER_OBJ | ACL_GROUP_OBJ | ACL_MASK | ACL_OTHER => {}
            _ => return None,
        }
    }
    Some(out)
}

fn acl_disk_to_vfs(v: &[u8]) -> Option<Vec<u8>> {
    if v.len() < 4 || get_u32(v, 0) != 1 {
        return None;
    }
    let mut out = 2u32.to_le_bytes().to_vec();
    let mut i = 4;
    while i + 4 <= v.len() {
        let tag = get_u16(v, i);
        out.extend_from_slice(&v[i..i + 4]);
        if tag == ACL_USER || tag == ACL_GROUP {
            out.extend_from_slice(v.get(i + 4..i + 8)?);
            i += 8;
        } else {
            out.extend_from_slice(&u32::MAX.to_le_bytes());
            i += 4;
        }
    }
    Some(out)
}

fn pad4(n: usize) -> usize {
    (n + 3) & !3
}

fn entry_len(x: &DiskXattr) -> usize {
    16 + pad4(x.name.len())
}

/// Bytes needed for entries (+ terminator) and values.
fn space(xs: &[DiskXattr]) -> usize {
    xs.iter()
        .map(|x| entry_len(x) + pad4(x.value.len()))
        .sum::<usize>()
        + 4
}

/// Sort into the order the kernel's sorted lookup expects.
pub fn sort(xs: &mut [DiskXattr]) {
    xs.sort_by(|a, b| (a.index, a.name.len(), &a.name).cmp(&(b.index, b.name.len(), &b.name)));
}

/// Hash of one entry (`ext4_xattr_hash_entry`, unsigned-char variant).
pub fn entry_hash(x: &DiskXattr) -> u32 {
    let mut hash: u32 = 0;
    for &c in &x.name {
        hash = (hash << 5) ^ (hash >> 27) ^ c as u32;
    }
    let mut padded = x.value.clone();
    padded.resize(pad4(padded.len()), 0);
    for w in padded.as_chunks::<4>().0 {
        hash = (hash << 16) ^ (hash >> 16) ^ get_u32(w, 0);
    }
    hash
}

/// Write entries at `buf[entries_off..]` with values packed downward from `buf.len()`;
/// value offsets are relative to `base`.
fn write_entries(buf: &mut [u8], entries_off: usize, base: usize, xs: &[DiskXattr]) {
    let mut e = entries_off;
    let mut vend = buf.len();
    for x in xs {
        let vlen = pad4(x.value.len());
        let voff = if x.value.is_empty() { 0 } else { vend - vlen };
        if !x.value.is_empty() {
            buf[voff..voff + x.value.len()].copy_from_slice(&x.value);
            vend = voff;
        }
        buf[e] = x.name.len() as u8;
        buf[e + 1] = x.index;
        put_u16(
            buf,
            e + 2,
            if x.value.is_empty() {
                0
            } else {
                (voff - base) as u16
            },
        );
        put_u32(buf, e + 4, 0);
        put_u32(buf, e + 8, x.value.len() as u32);
        put_u32(buf, e + 12, entry_hash(x));
        buf[e + 16..e + 16 + x.name.len()].copy_from_slice(&x.name);
        e += entry_len(x);
    }
    // Terminator: four zero bytes (buffer is zero-initialised).
}

/// Try to encode into the in-inode area of `area_len` bytes (after `i_extra_isize`).
pub fn encode_in_inode(xs: &[DiskXattr], area_len: usize) -> Option<Vec<u8>> {
    if xs.is_empty() || 4 + space(xs) > area_len {
        return None;
    }
    let mut buf = vec![0u8; area_len];
    put_u32(&mut buf, 0, XATTR_MAGIC);
    write_entries(&mut buf, 4, 4, xs);
    Some(buf)
}

/// Encode an external xattr block; `None` if it does not fit.
pub fn encode_block(xs: &[DiskXattr]) -> Option<Vec<u8>> {
    if 32 + space(xs) > BLOCK_SIZE_USIZE {
        return None;
    }
    let mut buf = vec![0u8; BLOCK_SIZE_USIZE];
    put_u32(&mut buf, 0, XATTR_MAGIC);
    put_u32(&mut buf, 4, 1); // h_refcount
    put_u32(&mut buf, 8, 1); // h_blocks
    write_entries(&mut buf, 32, 0, xs);
    let mut hash: u32 = 0;
    for x in xs {
        hash = (hash << 16) ^ (hash >> 16) ^ entry_hash(x);
    }
    put_u32(&mut buf, 12, hash);
    Some(buf)
}

/// Parse entries starting at `entries_off`, value offsets relative to `base`.
pub fn parse_entries(buf: &[u8], entries_off: usize, base: usize) -> Option<Vec<DiskXattr>> {
    let mut out = Vec::new();
    let mut e = entries_off;
    loop {
        if e + 4 > buf.len() {
            return None;
        }
        if get_u32(buf, e) == 0 {
            return Some(out);
        }
        if e + 16 > buf.len() {
            return None;
        }
        let name_len = buf[e] as usize;
        let index = buf[e + 1];
        let voff = get_u16(buf, e + 2) as usize;
        let vinum = get_u32(buf, e + 4);
        let vsize = get_u32(buf, e + 8) as usize;
        if vinum != 0 {
            return None;
        }
        let name = buf.get(e + 16..e + 16 + name_len)?.to_vec();
        let value = if vsize == 0 {
            Vec::new()
        } else {
            buf.get(base + voff..base + voff + vsize)?.to_vec()
        };
        out.push(DiskXattr { index, name, value });
        e += 16 + pad4(name_len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let x = to_disk(b"security.capability", b"\x01\x02").unwrap();
        assert_eq!((x.index, x.name.as_slice()), (6, &b"capability"[..]));
        assert_eq!(from_disk(&x).0, b"security.capability");
        assert!(to_disk(b"foo.bar", b"").is_none());
        assert!(to_disk(b"user.", b"").is_none());
    }

    #[test]
    fn acl_roundtrip() {
        let mut v = 2u32.to_le_bytes().to_vec();
        for (tag, perm, id) in [(1u16, 7u16, u32::MAX), (2, 5, 1000), (4, 5, u32::MAX)] {
            v.extend_from_slice(&tag.to_le_bytes());
            v.extend_from_slice(&perm.to_le_bytes());
            v.extend_from_slice(&id.to_le_bytes());
        }
        let d = to_disk(b"system.posix_acl_access", &v).unwrap();
        assert_eq!(d.value.len(), 4 + 4 + 8 + 4);
        assert_eq!(from_disk(&d).1, v);
    }

    #[test]
    fn inode_and_block_roundtrip() {
        let mut xs = vec![
            to_disk(b"user.b", b"hello").unwrap(),
            to_disk(b"security.capability", &[1; 8]).unwrap(),
            to_disk(b"user.empty", b"").unwrap(),
        ];
        sort(&mut xs);
        let inode = encode_in_inode(&xs, 96).unwrap();
        assert_eq!(parse_entries(&inode, 4, 4).unwrap(), xs);
        let block = encode_block(&xs).unwrap();
        assert_eq!(parse_entries(&block, 32, 0).unwrap(), xs);
        let big = vec![to_disk(b"user.big", &[7; 200]).unwrap()];
        assert!(encode_in_inode(&big, 96).is_none());
        assert!(encode_block(&[to_disk(b"user.huge", &[7; 5000]).unwrap()]).is_none());
    }
}
