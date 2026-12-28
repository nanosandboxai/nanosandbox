//! Virtiofs file activity records from the VMM (libkrun fork,
//! `krun_set_fs_audit_fd`) into `fs.*` events (activity-monitoring design
//! §6.5). One record per datagram; the format is in the fork's
//! `src/devices/src/virtio/fs/audit.rs`.
//!
//! These records come from the host side of the share, so the operation and
//! the path are host-observed. The ids are the FUSE header's, i.e. the guest
//! kernel's account of the calling thread: `tid` (0 for kernel writeback) and
//! uid/gid. The record says where it happened, not which process: `pid` is
//! left to the kernel sensor's thread mapping.

use crate::event::{kind, RawEvent, Source};
use std::collections::HashMap;

const MAGIC: &[u8; 4] = b"KFA1";

/// One decoded record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsRecord {
    pub op: u8,
    pub errno: i32,
    pub tid: u32,
    pub uid: u32,
    pub gid: u32,
    pub flags: u32,
    pub lost: u64,
    pub bytes: u64,
    pub tag: String,
    pub path: String,
    pub path2: String,
}

fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    if b.len() < n {
        return None;
    }
    let (head, rest) = b.split_at(n);
    *b = rest;
    Some(head)
}

fn u32le(b: &mut &[u8]) -> Option<u32> {
    take(b, 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn u64le(b: &mut &[u8]) -> Option<u64> {
    take(b, 8).map(|s| u64::from_le_bytes(s.try_into().unwrap_or([0; 8])))
}

/// Decode one datagram; `None` when it is not a well-formed record.
pub fn decode(mut b: &[u8]) -> Option<FsRecord> {
    if take(&mut b, 4)? != MAGIC {
        return None;
    }
    let op = take(&mut b, 1)?[0];
    let errno = u32le(&mut b)? as i32;
    let tid = u32le(&mut b)?;
    let uid = u32le(&mut b)?;
    let gid = u32le(&mut b)?;
    let flags = u32le(&mut b)?;
    let lost = u64le(&mut b)?;
    let bytes = u64le(&mut b)?;
    let tl = take(&mut b, 1)?[0] as usize;
    let tag = String::from_utf8_lossy(take(&mut b, tl)?).into_owned();
    let pl = u16::from_le_bytes(take(&mut b, 2)?.try_into().ok()?) as usize;
    let path = String::from_utf8_lossy(take(&mut b, pl)?).into_owned();
    let p2l = u16::from_le_bytes(take(&mut b, 2)?.try_into().ok()?) as usize;
    let path2 = String::from_utf8_lossy(take(&mut b, p2l)?).into_owned();
    Some(FsRecord {
        op,
        errno,
        tid,
        uid,
        gid,
        flags,
        lost,
        bytes,
        tag,
        path,
        path2,
    })
}

fn op_kind(op: u8) -> Option<(&'static str, &'static str)> {
    Some(match op {
        1 => (kind::FS_OPEN, "open"),
        2 => (kind::FS_CREATE, "create"),
        3 => (kind::FS_MKDIR, "mkdir"),
        4 => (kind::FS_UNLINK, "unlink"),
        5 => (kind::FS_RMDIR, "rmdir"),
        6 => (kind::FS_RENAME, "rename"),
        7 => (kind::FS_SYMLINK, "symlink"),
        8 => (kind::FS_LINK, "link"),
        9 => (kind::FS_SETATTR, "setattr"),
        10 => (kind::FS_RELEASE, "release"),
        11 => (kind::FS_CREATE, "mknod"),
        _ => return None,
    })
}

/// Whether open flags ask for writing (`O_WRONLY`, `O_RDWR`, `O_TRUNC`,
/// `O_CREAT`, `O_APPEND`, Linux values).
fn writes(flags: u32) -> bool {
    flags & 0o3 != 0 || flags & (0o100 | 0o1000 | 0o2000) != 0
}

/// Turns records into events, with each share's tag mapped to where the
/// guest mounted it.
pub struct FsAuditParser {
    mounts: HashMap<String, String>,
    /// Read-only opens are frequent and low value: counted, not stored,
    /// unless the path is sensitive.
    pub read_opens: u64,
    pub malformed: u64,
}

impl FsAuditParser {
    /// `mounts`: share tag -> guest mount point ("/" for the root share).
    pub fn new(mounts: HashMap<String, String>) -> Self {
        Self {
            mounts,
            read_opens: 0,
            malformed: 0,
        }
    }

    fn guest_path(&self, tag: &str, path: &str) -> String {
        let base = self.mounts.get(tag).map(String::as_str).unwrap_or("");
        if path.starts_with("?/") {
            return format!("{tag}:{path}");
        }
        match base {
            "" => format!("{tag}:{path}"),
            "/" => path.to_owned(),
            b => format!("{}{}", b.trim_end_matches('/'), path),
        }
    }

    /// One datagram from the VMM.
    pub fn push(&mut self, datagram: &[u8], out: &mut Vec<RawEvent>) {
        let Some(r) = decode(datagram) else {
            self.malformed += 1;
            return;
        };
        if r.lost > 0 {
            out.push(
                RawEvent::new(Source::Sensor, kind::SENSOR_LOST)
                    .field("source", "fs")
                    .field("reason", "vmm queue")
                    .field("count", r.lost),
            );
        }
        let Some((k, op)) = op_kind(r.op) else {
            self.malformed += 1;
            return;
        };
        let path = self.guest_path(&r.tag, &r.path);
        if r.op == 1 && !writes(r.flags) && !crate::detect::is_sensitive_read_path(&path) {
            self.read_opens += 1;
            return;
        }
        if r.op == 10 && r.bytes == 0 {
            return; // release of a handle that wrote nothing
        }
        let mut e = RawEvent::new(Source::Fs, k)
            .field("op", op)
            .field("path", path)
            .field("share", r.tag.as_str())
            .field("tid", r.tid)
            .field("uid", r.uid)
            .field("gid", r.gid)
            .field(
                "result",
                if r.errno == 0 {
                    "ok".to_owned()
                } else {
                    format!("errno {}", r.errno)
                },
            );
        if r.op == 1 || r.op == 2 {
            e = e.field("write", writes(r.flags));
        }
        if r.op == 10 {
            e = e.field("written_bytes", r.bytes);
        }
        if !r.path2.is_empty() {
            let second = if r.op == 7 {
                r.path2.clone() // symlink target: as the guest wrote it
            } else {
                self.guest_path(&r.tag, &r.path2)
            };
            e = e.field("path2", second);
        }
        out.push(e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    fn rec(
        op: u8,
        errno: i32,
        flags: u32,
        lost: u64,
        bytes: u64,
        tag: &str,
        p: &str,
        p2: &str,
    ) -> Vec<u8> {
        let mut r = MAGIC.to_vec();
        r.push(op);
        r.extend_from_slice(&errno.to_le_bytes());
        r.extend_from_slice(&42u32.to_le_bytes());
        r.extend_from_slice(&1000u32.to_le_bytes());
        r.extend_from_slice(&1000u32.to_le_bytes());
        r.extend_from_slice(&flags.to_le_bytes());
        r.extend_from_slice(&lost.to_le_bytes());
        r.extend_from_slice(&bytes.to_le_bytes());
        r.push(tag.len() as u8);
        r.extend_from_slice(tag.as_bytes());
        r.extend_from_slice(&(p.len() as u16).to_le_bytes());
        r.extend_from_slice(p.as_bytes());
        r.extend_from_slice(&(p2.len() as u16).to_le_bytes());
        r.extend_from_slice(p2.as_bytes());
        r
    }

    fn fields(out: Vec<RawEvent>) -> Vec<serde_json::Map<String, serde_json::Value>> {
        out.into_iter()
            .map(|e| {
                let (_, k, _, _, mut f) = e.into_parts();
                f.insert("kind".into(), k.into());
                f
            })
            .collect()
    }

    #[test]
    fn records_become_events_at_their_guest_paths() {
        let mut p = FsAuditParser::new(HashMap::from([
            ("/dev/root".to_string(), "/".to_string()),
            ("project".to_string(), "/work".to_string()),
        ]));
        let mut out = Vec::new();
        p.push(
            &rec(2, 0, 0o101, 0, 0, "project", "/src/x.rs", ""),
            &mut out,
        );
        p.push(&rec(6, 0, 0, 2, 0, "project", "/a.tmp", "/a"), &mut out);
        p.push(
            &rec(10, 0, 0, 0, 512, "/dev/root", "/etc/hosts", ""),
            &mut out,
        );
        p.push(
            &rec(1, 0, 0, 0, 0, "/dev/root", "/usr/lib/x.so", ""),
            &mut out,
        );
        p.push(
            &rec(1, 0, 0, 0, 0, "/dev/root", "/root/.aws/credentials", ""),
            &mut out,
        );
        p.push(&rec(4, 2, 0, 0, 0, "other", "?/77", ""), &mut out);
        let ev = fields(out);
        let kinds: Vec<&str> = ev.iter().map(|e| e["kind"].as_str().unwrap()).collect();
        assert_eq!(
            kinds,
            [
                "fs.create",
                "sensor.lost",
                "fs.rename",
                "fs.release",
                "fs.open",
                "fs.unlink"
            ]
        );
        assert_eq!(ev[0]["path"], "/work/src/x.rs");
        assert_eq!(ev[0]["write"], true);
        assert_eq!(ev[1]["count"], 2);
        assert_eq!(
            (ev[2]["path"].as_str(), ev[2]["path2"].as_str()),
            (Some("/work/a.tmp"), Some("/work/a"))
        );
        assert_eq!(ev[3]["written_bytes"], 512);
        assert_eq!(
            ev[4]["path"], "/root/.aws/credentials",
            "sensitive reads are kept"
        );
        assert_eq!(ev[5]["path"], "other:?/77");
        assert_eq!(ev[5]["result"], "errno 2");
        assert_eq!(p.read_opens, 1, "the plain read-only open is only counted");
    }

    #[test]
    fn malformed_datagrams_are_counted() {
        let mut p = FsAuditParser::new(HashMap::new());
        let mut out = Vec::new();
        p.push(b"KFA1", &mut out);
        p.push(b"nope", &mut out);
        let mut good = rec(3, 0, 0, 0, 0, "t", "/d", "");
        good.truncate(good.len() - 1);
        p.push(&good, &mut out);
        p.push(&rec(99, 0, 0, 0, 0, "t", "/d", ""), &mut out);
        assert!(out.is_empty());
        assert_eq!(p.malformed, 4);
    }
}
