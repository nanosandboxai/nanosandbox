//! What a sandbox's guest stores in a shared folder that the host's own programs
//! do not know. On NTFS, as WSL stores it: a link (a reparse point) and a file's
//! mode (an extended attribute). On macOS the owner and the mode, in an
//! extended attribute beside the file's own. Only the formats, as bytes, so that
//! they are tested on every system; `fs_windows` and `beneath` read and write
//! them.
//!
//! The other side is libkrun's virtio-fs server: that of `krun.dll`
//! (nanosanbox-win, `deps/libkrun-patches`: 0002 for links, 0007 for modes), and
//! `src/devices/src/virtio/fs/macos/passthrough.rs` of the fork.
#![allow(dead_code)]

/// The extended attribute with the owner and mode of a file on macOS, as text:
/// `<uid>:<gid>:0<mode in octal>`, each `x` where it is the host's own.
pub(crate) const OVERRIDE: &std::ffi::CStr = c"user.containers.override_stat";

/// Whether the file whose [`OVERRIDE`] is `text` may be run by its owner.
/// `None`: the host's own mode counts.
pub(crate) fn override_executable(text: &[u8]) -> Option<bool> {
    let mode = std::str::from_utf8(text).ok()?.split(':').nth(2)?;
    let mode = u32::from_str_radix(mode.trim_end_matches('\0'), 8).ok()?;
    Some(mode & OWNER_RUNS != 0)
}

/// The user, the group and the mode with the kind of file in the [`OVERRIDE`]
/// `text`; `None` where the host's own counts.
pub(crate) fn override_parts(text: &[u8]) -> [Option<u32>; 3] {
    let text = std::str::from_utf8(text).unwrap_or_default();
    let mut parts = text.trim_end_matches('\0').split(':');
    [10, 10, 8].map(|radix| u32::from_str_radix(parts.next()?, radix).ok())
}

/// The [`OVERRIDE`] `text` with a mode that says whether the file may be run.
/// `None`: it has no mode, or is not whole.
pub(crate) fn override_with(text: &[u8], executable: bool) -> Option<String> {
    override_executable(text)?;
    let text = std::str::from_utf8(text).ok()?.trim_end_matches('\0');
    let (owner, mode) = text.rsplit_once(':')?;
    let mode = with_run_bits(u32::from_str_radix(mode, 8).ok()?, executable);
    Some(format!("{owner}:0{mode:o}"))
}

/// `mode` for a file that may be run by those who may read it, or by nobody.
pub(crate) fn with_run_bits(mode: u32, executable: bool) -> u32 {
    match executable {
        true => mode | (mode & 0o444) >> 2 | OWNER_RUNS,
        false => mode & !0o111,
    }
}

/// The reparse point of a link (`IO_REPARSE_TAG_LX_SYMLINK`).
const LX_SYMLINK: u32 = 0xA000_001D;
/// The one version of its content.
const LX_SYMLINK_VERSION: u32 = 2;
/// The most a reparse point holds, its head included.
pub(crate) const REPARSE_MAX: usize = 16 * 1024;
/// The extended attribute with a file's mode, a `u32`.
pub(crate) const MODE: &[u8] = b"$LXMOD";
/// `S_IXUSR`: what git's one mode bit is about.
const OWNER_RUNS: u32 = 0o100;

/// The reparse point that makes a file a link to `target`: tag, length of the
/// rest, reserved, then the version and the target, byte for byte. `None`: it is
/// too long.
pub(crate) fn link(target: &[u8]) -> Option<Vec<u8>> {
    let len = 4 + target.len();
    if 8 + len > REPARSE_MAX {
        return None;
    }
    let mut out = LX_SYMLINK.to_le_bytes().to_vec();
    out.extend((len as u16).to_le_bytes());
    out.extend([0, 0]);
    out.extend(LX_SYMLINK_VERSION.to_le_bytes());
    out.extend(target);
    Some(out)
}

/// Where the link in the reparse point `buf` leads. `None`: it is another kind
/// of reparse point. `Err`: it is one, and not whole.
pub(crate) fn link_target(buf: &[u8]) -> Option<std::io::Result<Vec<u8>>> {
    let word = |at: usize| Some(u32::from_le_bytes(buf.get(at..at + 4)?.try_into().ok()?));
    if word(0)? != LX_SYMLINK {
        return None;
    }
    let whole = || {
        let len = usize::from(u16::from_le_bytes(buf.get(4..6)?.try_into().ok()?));
        let content = buf.get(8..8 + len)?;
        (word(8)? == LX_SYMLINK_VERSION).then(|| content.get(4..).map(<[u8]>::to_vec))?
    };
    let odd = || std::io::Error::new(std::io::ErrorKind::InvalidData, "a link that is not whole");
    Some(whole().ok_or_else(odd))
}

/// `name` = `value` as the one entry of a `FILE_FULL_EA_INFORMATION` list:
/// next entry (none), flags, the lengths of the name and the value, the name
/// with a NUL, the value.
pub(crate) fn ea_entry(name: &[u8], value: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; 5];
    out.push(name.len() as u8);
    out.extend((value.len() as u16).to_le_bytes());
    out.extend(name);
    out.push(0);
    out.extend(value);
    out
}

/// `name` as the one entry of a `FILE_GET_EA_INFORMATION` list, which asks for it.
pub(crate) fn ea_question(name: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; 4];
    out.push(name.len() as u8);
    out.extend(name);
    out.push(0);
    out
}

/// The value of `name` in the `FILE_FULL_EA_INFORMATION` list `eas`. One asked
/// for that a file lacks is there with an empty value.
fn ea_value<'a>(eas: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    let mut at = 0;
    loop {
        let head = eas.get(at..at + 8)?;
        let next = u32::from_le_bytes(head[..4].try_into().ok()?) as usize;
        let value = at + 8 + usize::from(head[5]) + 1;
        let len = usize::from(u16::from_le_bytes([head[6], head[7]]));
        // NTFS gives names in capitals; these are.
        if eas.get(at + 8..value - 1)? == name {
            return eas.get(value..value + len).filter(|v| !v.is_empty());
        }
        if next == 0 {
            return None;
        }
        at = at.checked_add(next)?;
    }
}

/// Whether the file with the extended attributes `eas` may be run by its owner.
/// `None`: no mode is stored.
pub(crate) fn executable(eas: &[u8]) -> Option<bool> {
    let mode = u32::from_le_bytes(ea_value(eas, MODE)?.try_into().ok()?);
    Some(mode & OWNER_RUNS != 0)
}

/// The mode to store for a file its owner may run, or not.
pub(crate) fn mode(executable: bool) -> [u8; 4] {
    let mode: u32 = if executable { 0o100_755 } else { 0o100_644 };
    mode.to_le_bytes()
}

/// `bytes` in words, which are aligned as the kernel wants these lists.
pub(crate) fn words(bytes: &[u8]) -> Vec<u32> {
    let mut out = vec![0u32; bytes.len().div_ceil(4)];
    for (at, b) in bytes.iter().enumerate() {
        out[at / 4] |= u32::from_ne_bytes({
            let mut one = [0u8; 4];
            one[at % 4] = *b;
            one
        });
    }
    out
}

/// The first `len` bytes of `words`.
pub(crate) fn bytes(words: &[u32], len: usize) -> Vec<u8> {
    let all = words.iter().flat_map(|w| w.to_ne_bytes());
    all.take(len).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As `lx_symlink_reparse_buffer` in patch 0002 writes it.
    #[test]
    fn a_link_is_the_reparse_point_the_share_makes() {
        let made = b"\x1d\0\0\xa0\x0a\0\0\0\x02\0\0\0../\xc3\xa9x";
        assert_eq!(link(b"../\xc3\xa9x").unwrap(), made);
        assert_eq!(link_target(made).unwrap().unwrap(), b"../\xc3\xa9x");
        // The buffer it is read into is longer.
        let mut long = made.to_vec();
        long.resize(100, 7);
        assert_eq!(link_target(&long).unwrap().unwrap(), b"../\xc3\xa9x");
        // Windows' own link; another version; cut short.
        assert!(link_target(b"\x0c\0\0\xa0\x0a\0\0\0\x02\0\0\0../abc").is_none());
        assert!(link_target(b"\x1d\0\0\xa0\x05\0\0\0\x01\0\0\0x")
            .unwrap()
            .is_err());
        assert!(link_target(&made[..14]).unwrap().is_err());
        assert!(link_target(b"").is_none());
        assert!(link(&[b'a'; REPARSE_MAX]).is_none());
    }

    /// As `set_xattr_stat` writes it and `get_xattr_common` reads it on macOS.
    #[test]
    fn a_mode_on_macos_is_the_attribute_beside_the_file() {
        assert_eq!(override_executable(b"1000:1000:0100755"), Some(true));
        assert_eq!(override_executable(b"1000:1000:0100644"), Some(false));
        assert_eq!(override_executable(b"1000:x:x"), None);
        for odd in [&b""[..], b"1000", b"\xff:1:0100755"] {
            assert_eq!(override_executable(odd), None);
        }
        let parts = override_parts;
        assert_eq!(
            parts(b"1000:20:0100755\0"),
            [Some(1000), Some(20), Some(0o100755)]
        );
        assert_eq!(parts(b"7:x:x"), [Some(7), None, None]);
        assert_eq!(parts(b"\xff:1:0644"), [None; 3]);
        let with = |text: &[u8]| override_with(text, true);
        assert_eq!(with(b"1000:20:0100600").unwrap(), "1000:20:0100700");
        assert_eq!(with(b"1000:20:0100644\0").unwrap(), "1000:20:0100755");
        let not = override_with(b"1000:20:0100750", false);
        assert_eq!(not.unwrap(), "1000:20:0100640");
        assert_eq!(with(b"1000:20:x"), None);
    }

    /// As `set_eas` and `query_eas` in the share's `passthrough.rs` write and
    /// read them: here the list of a file the guest made, its owner first.
    #[test]
    fn a_mode_is_the_attribute_the_share_keeps() {
        let run = b"\0\0\0\0\0\x06\x04\0$LXMOD\0\xed\x81\0\0";
        assert_eq!(ea_entry(MODE, &mode(true)), run);
        assert_eq!(executable(run), Some(true));
        assert_eq!(ea_question(MODE), b"\0\0\0\0\x06$LXMOD\0");
        let mut list = b"\x14\0\0\0\0\x06\x04\0$LXUID\0\xe8\x03\0\0\0".to_vec();
        list.extend(ea_entry(MODE, &mode(false)));
        assert_eq!(executable(&list), Some(false));
        assert_eq!(executable(&list[..20]), None);
        // Asked for, and not there.
        assert_eq!(executable(&ea_entry(MODE, b"")), None);
        // A list that points out of itself.
        list[0] = 0xff;
        assert_eq!(executable(&list), None);
        assert_eq!(bytes(&words(run), run.len()), run);
    }
}
