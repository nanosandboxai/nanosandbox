//! A small reader of raw kernel BTF (`/sys/kernel/btf/vmlinux`), enough to
//! resolve the sensor's relocation table ([`crate::kern`]). No allocation:
//! the caller passes a scratch slice with one `u32` per type
//! ([`type_count`] + 1), used as the type-id index.

use crate::kern::{KernelOffsets, Spec, COUNT, MAX_ARG, SPECS};

const MAGIC: u16 = 0xEB9F;

const KIND_INT: u32 = 1;
const KIND_PTR: u32 = 2;
const KIND_ARRAY: u32 = 3;
const KIND_STRUCT: u32 = 4;
const KIND_UNION: u32 = 5;
const KIND_ENUM: u32 = 6;
const KIND_FWD: u32 = 7;
const KIND_TYPEDEF: u32 = 8;
const KIND_VOLATILE: u32 = 9;
const KIND_CONST: u32 = 10;
const KIND_RESTRICT: u32 = 11;
const KIND_FUNC: u32 = 12;
const KIND_FUNC_PROTO: u32 = 13;
const KIND_VAR: u32 = 14;
const KIND_DATASEC: u32 = 15;
const KIND_FLOAT: u32 = 16;
const KIND_DECL_TAG: u32 = 17;
const KIND_TYPE_TAG: u32 = 18;
const KIND_ENUM64: u32 = 19;

/// Why the table could not be resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Not BTF, or a section points outside the blob.
    BadHeader,
    /// A type record runs past the type section, or an unknown kind.
    BadType(u32),
    /// The scratch slice is shorter than `type_count() + 1`.
    Scratch,
    /// Entry `n` of [`SPECS`] does not exist in this kernel.
    Missing(usize),
    /// Entry `n` is a bitfield or an argument past [`MAX_ARG`].
    Unusable(usize),
}

fn u16_at(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(off..off + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(off..off + 4)?.try_into().ok()?))
}

/// The type and string sections of a BTF blob.
struct Sections<'a> {
    types: &'a [u8],
    strs: &'a [u8],
}

fn sections(blob: &[u8]) -> Result<Sections<'_>, Error> {
    if u16_at(blob, 0) != Some(MAGIC) {
        return Err(Error::BadHeader);
    }
    let field = |o| u32_at(blob, o).ok_or(Error::BadHeader).map(|v| v as usize);
    let hdr_len = field(4)?;
    let (type_off, type_len) = (field(8)?, field(12)?);
    let (str_off, str_len) = (field(16)?, field(20)?);
    let slice = |off: usize, len: usize| {
        let start = hdr_len.checked_add(off).ok_or(Error::BadHeader)?;
        let end = start.checked_add(len).ok_or(Error::BadHeader)?;
        blob.get(start..end).ok_or(Error::BadHeader)
    };
    Ok(Sections {
        types: slice(type_off, type_len)?,
        strs: slice(str_off, str_len)?,
    })
}

/// Length of the type record at `off` (header + kind data).
fn record_len(types: &[u8], off: usize) -> Result<usize, Error> {
    let info = u32_at(types, off + 4).ok_or(Error::BadType(off as u32))?;
    let vlen = (info & 0xffff) as usize;
    let kind = (info >> 24) & 0x1f;
    let extra = match kind {
        KIND_INT | KIND_VAR | KIND_DECL_TAG => 4,
        KIND_ARRAY => 12,
        KIND_STRUCT | KIND_UNION | KIND_DATASEC | KIND_ENUM64 => 12 * vlen,
        KIND_ENUM | KIND_FUNC_PROTO => 8 * vlen,
        KIND_PTR | KIND_FWD | KIND_TYPEDEF | KIND_VOLATILE | KIND_CONST | KIND_RESTRICT
        | KIND_FUNC | KIND_FLOAT | KIND_TYPE_TAG => 0,
        _ => return Err(Error::BadType(off as u32)),
    };
    let len = 12 + extra;
    if off + len > types.len() {
        return Err(Error::BadType(off as u32));
    }
    Ok(len)
}

/// Number of types in the blob (ids `1..=n`).
pub fn type_count(blob: &[u8]) -> Result<usize, Error> {
    let s = sections(blob)?;
    let (mut off, mut n) = (0, 0);
    while off < s.types.len() {
        off += record_len(s.types, off)?;
        n += 1;
    }
    Ok(n)
}

struct Btf<'a> {
    s: Sections<'a>,
    /// `index[id]` = byte offset of type `id` in the type section.
    index: &'a [u32],
}

struct Ty {
    name: u32,
    kind: u32,
    vlen: usize,
    kind_flag: bool,
    /// `size` or `type`, depending on the kind.
    st: u32,
    /// Offset of the kind data.
    data: usize,
}

impl<'a> Btf<'a> {
    fn new(blob: &'a [u8], scratch: &'a mut [u32]) -> Result<Self, Error> {
        let s = sections(blob)?;
        let (mut off, mut id) = (0usize, 1usize);
        while off < s.types.len() {
            *scratch.get_mut(id).ok_or(Error::Scratch)? = off as u32;
            off += record_len(s.types, off)?;
            id += 1;
        }
        Ok(Self {
            s,
            index: &scratch[..id],
        })
    }

    fn ty(&self, id: u32) -> Option<Ty> {
        if id == 0 {
            return None;
        }
        let off = *self.index.get(id as usize)? as usize;
        let info = u32_at(self.s.types, off + 4)?;
        Some(Ty {
            name: u32_at(self.s.types, off)?,
            kind: (info >> 24) & 0x1f,
            vlen: (info & 0xffff) as usize,
            kind_flag: info >> 31 == 1,
            st: u32_at(self.s.types, off + 8)?,
            data: off + 12,
        })
    }

    fn name_is(&self, off: u32, want: &[&str]) -> bool {
        let Some(rest) = self.s.strs.get(off as usize..) else {
            return false;
        };
        let mut i = 0;
        for part in want {
            let p = part.as_bytes();
            if rest.get(i..i + p.len()) != Some(p) {
                return false;
            }
            i += p.len();
        }
        rest.get(i) == Some(&0)
    }

    fn is_anon(&self, off: u32) -> bool {
        self.s.strs.get(off as usize) == Some(&0) || off == 0
    }

    /// Follow typedefs and qualifiers.
    fn skip_mods(&self, mut id: u32) -> Option<(u32, Ty)> {
        for _ in 0..32 {
            let t = self.ty(id)?;
            match t.kind {
                KIND_TYPEDEF | KIND_VOLATILE | KIND_CONST | KIND_RESTRICT | KIND_TYPE_TAG => {
                    id = t.st
                }
                _ => return Some((id, t)),
            }
        }
        None
    }

    fn find(&self, kind: u32, name: &[&str]) -> Option<(u32, Ty)> {
        (1..self.index.len() as u32).find_map(|id| {
            let t = self.ty(id)?;
            let full = kind != KIND_STRUCT || t.vlen > 0;
            (t.kind == kind && full && self.name_is(t.name, name)).then_some((id, t))
        })
    }

    /// Bit offset and type of member `name` of struct/union `id`, searching
    /// anonymous members.
    fn member(&self, id: u32, name: &str, depth: u32) -> Option<(u32, u32, bool)> {
        if depth > 8 {
            return None;
        }
        let (_, t) = self.skip_mods(id)?;
        if t.kind != KIND_STRUCT && t.kind != KIND_UNION {
            return None;
        }
        for i in 0..t.vlen {
            let m = t.data + 12 * i;
            let (mname, mtype) = (u32_at(self.s.types, m)?, u32_at(self.s.types, m + 4)?);
            let raw = u32_at(self.s.types, m + 8)?;
            let (bit, bitfield) = if t.kind_flag {
                (raw & 0x00ff_ffff, raw >> 24 != 0)
            } else {
                (raw, false)
            };
            if self.is_anon(mname) {
                if let Some((b, ty, bf)) = self.member(mtype, name, depth + 1) {
                    return Some((bit + b, ty, bf));
                }
            } else if self.name_is(mname, &[name]) {
                return Some((bit, mtype, bitfield));
            }
        }
        None
    }

    fn field(&self, strct: &str, path: &str) -> Result<Option<u32>, ()> {
        self.field_at(strct, path).map(|f| f.map(|(off, _)| off))
    }

    /// Byte offset and type id of a field (see [`Btf::field`]).
    fn field_at(&self, strct: &str, path: &str) -> Result<Option<(u32, u32)>, ()> {
        let Some((mut id, _)) = self.find(KIND_STRUCT, &[strct]) else {
            return Ok(None);
        };
        let mut bits = 0u32;
        for part in path.split('.') {
            let Some((b, ty, bitfield)) = self.member(id, part, 0) else {
                return Ok(None);
            };
            if bitfield {
                return Err(());
            }
            bits += b;
            id = ty;
        }
        if !bits.is_multiple_of(8) {
            return Err(());
        }
        Ok(Some((bits / 8, id)))
    }

    fn proto(&self, name: &[&str]) -> Option<Ty> {
        let (_, f) = self.find(KIND_FUNC, name)?;
        let (_, proto) = self.skip_mods(f.st)?;
        (proto.kind == KIND_FUNC_PROTO).then_some(proto)
    }

    fn param(&self, proto: &Ty, param: &str) -> Option<u32> {
        (0..proto.vlen).find_map(|i| {
            let p = proto.data + 8 * i;
            let n = u32_at(self.s.types, p)?;
            self.name_is(n, &[param]).then_some(i as u32)
        })
    }

    fn lsm_arg(&self, hook: &str, param: &str) -> Option<u32> {
        self.param(&self.proto(&["bpf_lsm_", hook])?, param)
    }

    /// Context slot of parameter `param` of kernel function `func` (a
    /// struct passed by value before it takes two slots).
    fn fn_arg(&self, func: &str, param: &str) -> Option<u32> {
        let proto = self.proto(&[func])?;
        let idx = self.param(&proto, param)? as usize;
        let mut slots = 0;
        for i in 0..idx {
            let ty = u32_at(self.s.types, proto.data + 8 * i + 4)?;
            slots += self.size_of(ty)?.div_ceil(8).max(1);
        }
        let ty = u32_at(self.s.types, proto.data + 8 * idx + 4)?;
        // A struct argument itself cannot be read as one u64.
        (self.size_of(ty)? <= 8).then_some(slots)
    }

    /// Size in bytes of type `id` (after typedefs and qualifiers).
    fn size_of(&self, id: u32) -> Option<u32> {
        let (_, t) = self.skip_mods(id)?;
        match t.kind {
            KIND_PTR => Some(8),
            KIND_INT | KIND_ENUM | KIND_ENUM64 | KIND_STRUCT | KIND_UNION | KIND_FLOAT => {
                Some(t.st)
            }
            _ => None,
        }
    }

    /// Position of the return value in an `fexit` context of `func`: after
    /// its arguments, each taking one 8-byte slot (a struct passed by value
    /// of up to 16 bytes takes two).
    fn fn_ret(&self, func: &str) -> Option<u32> {
        let proto = self.proto(&[func])?;
        let mut slots = 0;
        for i in 0..proto.vlen {
            let ty = u32_at(self.s.types, proto.data + 8 * i + 4)?;
            slots += self.size_of(ty)?.div_ceil(8).max(1);
        }
        Some(slots)
    }
}

fn entry(btf: &Btf, i: usize) -> Result<u32, Error> {
    match SPECS[i] {
        Spec::Field(s, p) => match btf.field(s, p) {
            Ok(Some(v)) => Ok(v),
            Ok(None) => Err(Error::Missing(i)),
            Err(()) => Err(Error::Unusable(i)),
        },
        Spec::OptField(s, p) => match btf.field(s, p) {
            Ok(Some(v)) => Ok(v),
            Ok(None) => Ok(u32::MAX),
            Err(()) => Err(Error::Unusable(i)),
        },
        Spec::LsmArg(h, p) => match btf.lsm_arg(h, p) {
            Some(v) if v <= MAX_ARG => Ok(v),
            Some(_) => Err(Error::Unusable(i)),
            None => Err(Error::Missing(i)),
        },
        Spec::FnArg(f, p) => match btf.fn_arg(f, p) {
            Some(v) if v <= MAX_ARG => Ok(v),
            Some(_) => Err(Error::Unusable(i)),
            None => Err(Error::Missing(i)),
        },
        Spec::FnRet(f) => match btf.fn_ret(f) {
            Some(v) if v <= MAX_ARG => Ok(v),
            Some(_) => Err(Error::Unusable(i)),
            None => Err(Error::Missing(i)),
        },
    }
}

/// Resolve every [`SPECS`] entry against `blob` (a kernel's raw BTF).
/// `scratch` needs [`type_count`]`(blob) + 1` entries. Fails on the first
/// entry the kernel does not have.
pub fn resolve(blob: &[u8], scratch: &mut [u32]) -> Result<KernelOffsets, Error> {
    let mut failed = [None; COUNT];
    let out = resolve_all(blob, scratch, &mut failed)?;
    match failed.iter().flatten().next() {
        Some(e) => Err(*e),
        None => Ok(out),
    }
}

/// Like [`resolve`], but tries every entry and reports each failure in
/// `failed` (the entry is then `u32::MAX`), so a loader can name all of
/// them at once. Errs only for a blob that is not BTF.
pub fn resolve_all(
    blob: &[u8],
    scratch: &mut [u32],
    failed: &mut [Option<Error>; COUNT],
) -> Result<KernelOffsets, Error> {
    let btf = Btf::new(blob, scratch)?;
    let mut out = KernelOffsets::ZERO;
    let mut i = 0;
    while i < COUNT {
        match entry(&btf, i) {
            Ok(v) => {
                out.v[i] = v;
                failed[i] = None;
            }
            Err(e) => {
                out.v[i] = u32::MAX;
                failed[i] = Some(e);
            }
        }
        i += 1;
    }
    Ok(out)
}

/// The size in bytes of every [`Spec::Field`] / [`Spec::OptField`] entry
/// in `blob` (0 for a type without a size, such as an array; `u32::MAX`
/// for other entries and missing fields), so a loader can check them against
/// [`crate::kern::READ_SIZES`]. `scratch` as for [`resolve`].
pub fn field_sizes(blob: &[u8], scratch: &mut [u32], out: &mut [u32; COUNT]) -> Result<(), Error> {
    let btf = Btf::new(blob, scratch)?;
    for (i, spec) in SPECS.iter().enumerate() {
        out[i] = match spec {
            Spec::Field(s, p) | Spec::OptField(s, p) => match btf.field_at(s, p) {
                Ok(Some((_, ty))) => btf.size_of(ty).unwrap_or(0),
                _ => u32::MAX,
            },
            _ => u32::MAX,
        };
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Builds raw BTF for tests.
    #[derive(Default)]
    pub struct Builder {
        types: Vec<u8>,
        strs: Vec<u8>,
        next: u32,
    }

    impl Builder {
        pub fn new() -> Self {
            Self {
                types: Vec::new(),
                strs: vec![0],
                next: 1,
            }
        }
        fn s(&mut self, name: &str) -> u32 {
            if name.is_empty() {
                return 0;
            }
            let off = self.strs.len() as u32;
            self.strs.extend_from_slice(name.as_bytes());
            self.strs.push(0);
            off
        }
        fn hdr(&mut self, name: &str, kind: u32, vlen: usize, kf: bool, st: u32) -> u32 {
            let n = self.s(name);
            let info = (kind << 24) | vlen as u32 | if kf { 1 << 31 } else { 0 };
            for v in [n, info, st] {
                self.types.extend_from_slice(&v.to_le_bytes());
            }
            let id = self.next;
            self.next += 1;
            id
        }
        pub fn int(&mut self, name: &str, size: u32) -> u32 {
            let id = self.hdr(name, KIND_INT, 0, false, size);
            self.types.extend_from_slice(&(size * 8).to_le_bytes());
            id
        }
        pub fn ptr(&mut self, to: u32) -> u32 {
            self.hdr("", KIND_PTR, 0, false, to)
        }
        pub fn typedef(&mut self, name: &str, to: u32) -> u32 {
            self.hdr(name, KIND_TYPEDEF, 0, false, to)
        }
        /// members: (name, type, bit offset, bitfield size).
        pub fn composite(
            &mut self,
            union: bool,
            name: &str,
            size: u32,
            m: &[(&str, u32, u32, u32)],
        ) -> u32 {
            let kf = m.iter().any(|x| x.3 != 0);
            let kind = if union { KIND_UNION } else { KIND_STRUCT };
            let id = self.hdr(name, kind, m.len(), kf, size);
            for (n, t, bit, bf) in m {
                let n = self.s(n);
                let off = if kf { (bf << 24) | bit } else { *bit };
                for v in [n, *t, off] {
                    self.types.extend_from_slice(&v.to_le_bytes());
                }
            }
            id
        }
        pub fn func(&mut self, name: &str, params: &[(&str, u32)]) -> u32 {
            let proto = self.hdr("", KIND_FUNC_PROTO, params.len(), false, 0);
            for (n, t) in params {
                let n = self.s(n);
                self.types.extend_from_slice(&n.to_le_bytes());
                self.types.extend_from_slice(&t.to_le_bytes());
            }
            self.hdr(name, KIND_FUNC, 0, false, proto)
        }
        pub fn build(&self) -> Vec<u8> {
            let mut b = Vec::new();
            b.extend_from_slice(&MAGIC.to_le_bytes());
            b.push(1);
            b.push(0);
            let tl = self.types.len() as u32;
            for v in [24u32, 0, tl, tl, self.strs.len() as u32] {
                b.extend_from_slice(&v.to_le_bytes());
            }
            b.extend_from_slice(&self.types);
            b.extend_from_slice(&self.strs);
            b
        }
    }

    fn sample() -> Vec<u8> {
        let mut b = Builder::new();
        let int = b.int("int", 4);
        let u32_ = b.typedef("u32", int);
        // struct qstr { union { struct { u32 hash; u32 len; }; u64 hash_len; }; const char *name; }
        let inner = b.composite(false, "", 8, &[("hash", u32_, 0, 0), ("len", u32_, 32, 0)]);
        let un = b.composite(true, "", 8, &[("", inner, 0, 0), ("hash_len", int, 0, 0)]);
        let name_ptr = b.ptr(int);
        let qstr = b.composite(
            false,
            "qstr",
            16,
            &[("", un, 0, 0), ("name", name_ptr, 64, 0)],
        );
        // A forward declaration (vlen 0) before the real struct is skipped.
        b.composite(false, "dentry", 0, &[]);
        let dentry = b.composite(
            false,
            "dentry",
            64,
            &[
                ("d_flags", int, 0, 3),
                ("d_parent", name_ptr, 64, 0),
                ("d_name", qstr, 128, 0),
            ],
        );
        let dptr = b.ptr(dentry);
        b.func("bpf_lsm_path_unlink", &[("dir", dptr), ("dentry", dptr)]);
        b.func("do_unlinkat", &[("dfd", int), ("name", dptr)]);
        // bpfptr_t-like struct passed by value: two slots.
        let ptr_int = b.ptr(int);
        let bpfptr = b.composite(
            false,
            "bpfptr",
            16,
            &[("p", ptr_int, 0, 0), ("k", int, 64, 0)],
        );
        b.func(
            "__sys_bpf",
            &[("cmd", int), ("uattr", bpfptr), ("size", int)],
        );
        b.func(
            "bpf_lsm_inode_setxattr",
            &[("idmap", dptr), ("dentry", dptr), ("name", dptr)],
        );
        b.build()
    }

    fn with<R>(blob: &[u8], f: impl FnOnce(&Btf) -> R) -> R {
        let mut scratch = vec![0u32; type_count(blob).unwrap() + 1];
        let btf = Btf::new(blob, &mut scratch).unwrap();
        f(&btf)
    }

    #[test]
    fn fields_through_anonymous_unions_and_nested_paths() {
        let blob = sample();
        with(&blob, |btf| {
            assert_eq!(btf.field("dentry", "d_parent"), Ok(Some(8)));
            assert_eq!(btf.field("dentry", "d_name.len"), Ok(Some(16 + 4)));
            assert_eq!(btf.field("dentry", "d_name.hash_len"), Ok(Some(16)));
            assert_eq!(btf.field("dentry", "d_name.name"), Ok(Some(24)));
            assert_eq!(btf.field("qstr", "len"), Ok(Some(4)));
            assert_eq!(btf.field("dentry", "nope"), Ok(None));
            assert_eq!(btf.field("nope", "x"), Ok(None));
            assert_eq!(btf.field("dentry", "d_flags"), Err(()), "bitfield");
        });
    }

    #[test]
    fn lsm_argument_positions_by_name() {
        let blob = sample();
        with(&blob, |btf| {
            assert_eq!(btf.lsm_arg("path_unlink", "dentry"), Some(1));
            assert_eq!(btf.lsm_arg("inode_setxattr", "dentry"), Some(1));
            assert_eq!(btf.lsm_arg("inode_setxattr", "name"), Some(2));
            assert_eq!(btf.lsm_arg("path_unlink", "nope"), None);
            assert_eq!(btf.lsm_arg("path_unlin", "dir"), None, "whole name only");
        });
    }

    #[test]
    fn kernel_function_argument_and_return_positions() {
        let blob = sample();
        with(&blob, |btf| {
            assert_eq!(btf.fn_arg("do_unlinkat", "name"), Some(1));
            assert_eq!(btf.fn_arg("do_unlinkat", "nope"), None);
            assert_eq!(
                btf.fn_ret("do_unlinkat"),
                Some(2),
                "fexit: ret after the args"
            );
            assert_eq!(btf.fn_ret("do_unlinka"), None);
            assert_eq!(btf.fn_ret("__sys_bpf"), Some(4), "16-byte struct = 2 slots");
            assert_eq!(
                btf.fn_arg("__sys_bpf", "size"),
                Some(3),
                "slot, after the 2-slot struct"
            );
            assert_eq!(
                btf.fn_arg("__sys_bpf", "uattr"),
                None,
                "a struct is not one u64"
            );
            assert_eq!(
                btf.fn_arg("path_unlink", "dir"),
                None,
                "not the bpf_lsm_ name"
            );
        });
    }

    #[test]
    fn field_sizes_follow_typedefs_and_paths() {
        let blob = sample();
        let mut scratch = vec![0u32; type_count(&blob).unwrap() + 1];
        let mut sizes = [0u32; COUNT];
        field_sizes(&blob, &mut scratch, &mut sizes).unwrap();
        assert_eq!(
            sizes[crate::kern::DENTRY_NAME_LEN],
            4,
            "u32 through a typedef"
        );
        assert_eq!(sizes[crate::kern::DENTRY_NAME], 8, "pointer");
        assert_eq!(sizes[crate::kern::DENTRY_PARENT], 8);
        assert_eq!(sizes[crate::kern::TASK_PID], u32::MAX, "missing");
        assert_eq!(sizes[crate::kern::A_BPF_CMD], u32::MAX, "not a field");
        // The sample's fields match what the programs read.
        let bad: Vec<_> = crate::kern::size_mismatches(&sizes).collect();
        assert!(bad.is_empty(), "{bad:?}");
        // A field whose size changed is reported.
        sizes[crate::kern::DENTRY_NAME_LEN] = 8;
        let bad: Vec<_> = crate::kern::size_mismatches(&sizes).collect();
        assert_eq!(bad, [(crate::kern::DENTRY_NAME_LEN, 4, 8)]);
    }

    #[test]
    fn resolve_reports_the_first_missing_entry() {
        let blob = sample();
        let mut scratch = vec![0u32; type_count(&blob).unwrap() + 1];
        assert_eq!(resolve(&blob, &mut scratch), Err(Error::Missing(0)));
        assert_eq!(resolve(&blob, &mut [0u32; 2]), Err(Error::Scratch));
        let mut failed = [None; COUNT];
        let k = resolve_all(&blob, &mut scratch, &mut failed).unwrap();
        // The sample has `dentry` (d_parent, d_name.*) and two hooks only.
        let i = crate::kern::DENTRY_PARENT;
        assert_eq!((k.v[i], failed[i]), (8, None));
        assert_eq!(failed[0], Some(Error::Missing(0)));
        assert_eq!(k.v[0], u32::MAX);
        assert!(failed.iter().filter(|f| f.is_some()).count() > COUNT / 2);
    }

    #[test]
    fn garbage_is_an_error_not_a_panic() {
        let blob = sample();
        for cut in [0, 1, 4, 23, 24, 30, blob.len() - 1] {
            let b = &blob[..cut];
            let mut scratch = vec![0u32; 64];
            assert!(resolve(b, &mut scratch).is_err(), "cut {cut}");
        }
        let mut bad = blob.clone();
        bad[24 + 7] = 0x7f; // kind 31 in the first type's info
        assert!(type_count(&bad).is_err());
    }

    /// The real kernel BTF (`KSENSOR_TEST_BTF=<copy of
    /// /sys/kernel/btf/vmlinux>`): every entry resolves.
    #[test]
    fn real_kernel_btf_resolves_every_entry() {
        let Ok(path) = std::env::var("KSENSOR_TEST_BTF") else {
            eprintln!("KSENSOR_TEST_BTF not set; skipped");
            return;
        };
        let blob = std::fs::read(path).unwrap();
        let mut scratch = vec![0u32; type_count(&blob).unwrap() + 1];
        let mut failed = [None; COUNT];
        let k = resolve_all(&blob, &mut scratch, &mut failed).unwrap();
        for (i, s) in SPECS.iter().enumerate() {
            eprintln!("{:?} = {} {:?}", s, k.v[i] as i64, failed[i]);
        }
        // pt_regs constants of crate::sysno against the kernel's own layout.
        with(&blob, |btf| {
            if let Ok(Some(o)) = btf.field("pt_regs", "syscallno") {
                assert_eq!(o as usize, crate::sysno::Arch::Aarch64.pt_regs_syscall_nr());
                assert_eq!(btf.field("pt_regs", "orig_x0"), Ok(Some(272)));
            } else {
                assert_eq!(
                    btf.field("pt_regs", "orig_ax"),
                    Ok(Some(crate::sysno::Arch::X86_64.pt_regs_syscall_nr() as u32))
                );
            }
        });
        let bad: Vec<_> = (0..COUNT)
            .filter(|i| failed[*i].is_some())
            .map(|i| SPECS[i])
            .collect();
        assert!(
            bad.is_empty(),
            "{} entries do not resolve: {bad:?}",
            bad.len()
        );
        // Every field the programs read as a scalar has that size.
        let mut sizes = [0u32; COUNT];
        field_sizes(&blob, &mut scratch, &mut sizes).unwrap();
        let wrong: Vec<_> = crate::kern::size_mismatches(&sizes)
            .map(|(i, want, got)| (SPECS[i], want, got))
            .collect();
        assert!(wrong.is_empty(), "field sizes differ: {wrong:?}");
    }
}
