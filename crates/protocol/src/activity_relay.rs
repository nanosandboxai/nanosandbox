//! Wire format between the in-guest audit relay (`exec-agent monitor`) and
//! the supervisor's proc collector (activity-monitoring design §6.7).
//!
//! The relay dials vsock port [`PORT`]; libkrun bridges it to
//! `<sandbox_dir>/monitor.sock`, where the supervisor accepts exactly one
//! connection per boot. Every frame is `[kind u8][len u32 LE][payload]`.
//!
//! - guest → host [`Kind::Hello`]: JSON `{"v":1,"arch":"x86_64"|"aarch64"}`;
//! - host → guest [`Kind::Ack`]: empty, the stream is accepted;
//! - guest → host [`Kind::Record`]: `[frame u64 LE][audit type u16 LE][text]`,
//!   one raw kernel audit record, never parsed or filtered in the guest;
//! - guest → host [`Kind::Heartbeat`]: `[frame u64 LE]` + JSON
//!   [`AuditStatus`], every [`HEARTBEAT_SECS`] seconds;
//! - guest → host [`Kind::Error`]: UTF-8 text, a setup step that failed.
//!
//! `frame` counts Record and Heartbeat frames from 1, so the host sees any
//! gap in the stream.

use serde::{Deserialize, Serialize};

/// Guest vsock port of the audit relay.
pub const PORT: u32 = 1025;
/// Seconds between relay heartbeats.
pub const HEARTBEAT_SECS: u64 = 2;
/// Largest payload accepted (an audit record is at most ~8 KiB).
pub const MAX_PAYLOAD: usize = 64 * 1024;
/// Frame header length.
pub const HEADER: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Hello = 1,
    Ack = 2,
    Record = 3,
    Heartbeat = 4,
    Error = 5,
}

impl Kind {
    pub fn from_u8(b: u8) -> Option<Self> {
        Some(match b {
            1 => Self::Hello,
            2 => Self::Ack,
            3 => Self::Record,
            4 => Self::Heartbeat,
            5 => Self::Error,
            _ => return None,
        })
    }
}

/// The relay's opening frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub v: u32,
    pub arch: String,
    /// The relay's guest pid, so the host ignores the relay's own activity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

/// Kernel audit status, as `AUDIT_GET` reports it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditStatus {
    pub enabled: u32,
    pub failure: u32,
    pub lost: u32,
    pub backlog: u32,
    pub backlog_limit: u32,
    pub backlog_wait_time: u32,
    pub rules: u32,
}

/// Encode one frame.
pub fn encode(kind: Kind, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(HEADER + payload.len());
    f.push(kind as u8);
    f.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    f.extend_from_slice(payload);
    f
}

/// A Record frame.
pub fn record(frame: u64, audit_type: u16, text: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(10 + text.len());
    p.extend_from_slice(&frame.to_le_bytes());
    p.extend_from_slice(&audit_type.to_le_bytes());
    p.extend_from_slice(text);
    encode(Kind::Record, &p)
}

/// A Heartbeat frame.
pub fn heartbeat(frame: u64, status: &AuditStatus) -> Vec<u8> {
    let mut p = frame.to_le_bytes().to_vec();
    p.extend_from_slice(&serde_json::to_vec(status).unwrap_or_default());
    encode(Kind::Heartbeat, &p)
}

/// A decoded frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Hello(Hello),
    Ack,
    Record {
        frame: u64,
        audit_type: u16,
        text: Vec<u8>,
    },
    Heartbeat {
        frame: u64,
        status: AuditStatus,
    },
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    UnknownKind(u8),
    TooLarge(usize),
    Malformed(&'static str),
}

/// Incremental decoder: push bytes as they arrive, pull whole frames.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// The next whole frame, `Ok(None)` when more bytes are needed. After an
    /// error the stream is not trusted: stop reading it.
    pub fn next_frame(&mut self) -> Result<Option<Frame>, DecodeError> {
        if self.buf.len() < HEADER {
            return Ok(None);
        }
        let kind = Kind::from_u8(self.buf[0]).ok_or(DecodeError::UnknownKind(self.buf[0]))?;
        let len = u32::from_le_bytes([self.buf[1], self.buf[2], self.buf[3], self.buf[4]]) as usize;
        if len > MAX_PAYLOAD {
            return Err(DecodeError::TooLarge(len));
        }
        if self.buf.len() < HEADER + len {
            return Ok(None);
        }
        let payload: Vec<u8> = self.buf[HEADER..HEADER + len].to_vec();
        self.buf.drain(..HEADER + len);
        let frame_no = |p: &[u8]| -> Result<u64, DecodeError> {
            p.get(..8)
                .and_then(|b| b.try_into().ok())
                .map(u64::from_le_bytes)
                .ok_or(DecodeError::Malformed("short frame number"))
        };
        Ok(Some(match kind {
            Kind::Hello => Frame::Hello(
                serde_json::from_slice(&payload).map_err(|_| DecodeError::Malformed("hello"))?,
            ),
            Kind::Ack => Frame::Ack,
            Kind::Record => {
                let frame = frame_no(&payload)?;
                let t = payload
                    .get(8..10)
                    .ok_or(DecodeError::Malformed("short record"))?;
                Frame::Record {
                    frame,
                    audit_type: u16::from_le_bytes([t[0], t[1]]),
                    text: payload[10..].to_vec(),
                }
            }
            Kind::Heartbeat => Frame::Heartbeat {
                frame: frame_no(&payload)?,
                status: serde_json::from_slice(&payload[8..])
                    .map_err(|_| DecodeError::Malformed("heartbeat"))?,
            },
            Kind::Error => Frame::Error(String::from_utf8_lossy(&payload).into_owned()),
        }))
    }
}

/// Syscall numbers the audit rules and the host's record parser share, by
/// `AUDIT_ARCH_*` value (x86_64 and aarch64 only).
pub mod syscalls {
    pub const AUDIT_ARCH_X86_64: u32 = 0xC000_003E;
    pub const AUDIT_ARCH_AARCH64: u32 = 0xC000_00B7;

    pub const X86_64: &[(&str, u32)] = &[
        ("execve", 59),
        ("execveat", 322),
        ("connect", 42),
        ("bind", 49),
        ("accept", 43),
        ("accept4", 288),
        ("sendto", 44),
        ("setuid", 105),
        ("setgid", 106),
        ("setreuid", 113),
        ("setregid", 114),
        ("setresuid", 117),
        ("setresgid", 119),
        ("setfsuid", 122),
        ("setfsgid", 123),
        ("capset", 126),
        ("unshare", 272),
        ("setns", 308),
        ("ptrace", 101),
        ("process_vm_writev", 311),
        ("kill", 62),
        ("tgkill", 234),
        ("tkill", 200),
        ("mount", 165),
        ("umount2", 166),
        ("pivot_root", 155),
        ("chroot", 161),
        ("bpf", 321),
        ("perf_event_open", 298),
        ("memfd_create", 319),
        ("io_uring_setup", 425),
        ("reboot", 169),
        ("init_module", 175),
        ("finit_module", 313),
        ("delete_module", 176),
        ("open", 2),
        ("openat", 257),
        ("openat2", 437),
        ("creat", 85),
        ("unlink", 87),
        ("unlinkat", 263),
        ("rename", 82),
        ("renameat", 264),
        ("renameat2", 316),
        ("truncate", 76),
        ("ftruncate", 77),
        ("mkdir", 83),
        ("mkdirat", 258),
        ("rmdir", 84),
        ("link", 86),
        ("linkat", 265),
        ("symlink", 88),
        ("symlinkat", 266),
        ("chmod", 90),
        ("fchmod", 91),
        ("fchmodat", 268),
        ("chown", 92),
        ("fchown", 93),
        ("lchown", 94),
        ("fchownat", 260),
        ("setxattr", 188),
        ("lsetxattr", 189),
        ("fsetxattr", 190),
    ];

    pub const AARCH64: &[(&str, u32)] = &[
        ("execve", 221),
        ("execveat", 281),
        ("connect", 203),
        ("bind", 200),
        ("accept", 202),
        ("accept4", 242),
        ("sendto", 206),
        ("setuid", 146),
        ("setgid", 144),
        ("setreuid", 145),
        ("setregid", 143),
        ("setresuid", 147),
        ("setresgid", 149),
        ("setfsuid", 151),
        ("setfsgid", 152),
        ("capset", 91),
        ("unshare", 97),
        ("setns", 268),
        ("ptrace", 117),
        ("process_vm_writev", 271),
        ("kill", 129),
        ("tgkill", 131),
        ("tkill", 130),
        ("mount", 40),
        ("umount2", 39),
        ("pivot_root", 41),
        ("chroot", 51),
        ("bpf", 280),
        ("perf_event_open", 241),
        ("memfd_create", 279),
        ("io_uring_setup", 425),
        ("reboot", 142),
        ("init_module", 105),
        ("finit_module", 273),
        ("delete_module", 106),
        ("openat", 56),
        ("openat2", 437),
        ("unlinkat", 35),
        ("renameat", 38),
        ("renameat2", 276),
        ("truncate", 45),
        ("ftruncate", 46),
        ("mkdirat", 34),
        ("linkat", 37),
        ("symlinkat", 36),
        ("fchmod", 52),
        ("fchmodat", 53),
        ("fchown", 55),
        ("fchownat", 54),
        ("setxattr", 5),
        ("lsetxattr", 6),
        ("fsetxattr", 7),
    ];

    fn table(arch: u32) -> &'static [(&'static str, u32)] {
        match arch {
            AUDIT_ARCH_X86_64 => X86_64,
            AUDIT_ARCH_AARCH64 => AARCH64,
            _ => &[],
        }
    }

    pub fn number(arch: u32, name: &str) -> Option<u32> {
        table(arch)
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, nr)| *nr)
    }

    pub fn name(arch: u32, nr: u32) -> Option<&'static str> {
        table(arch)
            .iter()
            .find(|(_, n)| *n == nr)
            .map(|(name, _)| *name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_across_chunk_boundaries() {
        let hello = serde_json::to_vec(&Hello {
            v: 1,
            arch: "x86_64".into(),
            pid: Some(9),
        })
        .unwrap();
        let status = AuditStatus {
            enabled: 2,
            lost: 3,
            ..Default::default()
        };
        let mut wire = encode(Kind::Hello, &hello);
        wire.extend(record(1, 1300, b"audit(1.0:7): syscall=59"));
        wire.extend(heartbeat(2, &status));
        wire.extend(encode(Kind::Error, b"rule load failed"));
        let mut d = Decoder::new();
        let mut got = Vec::new();
        for chunk in wire.chunks(3) {
            d.push(chunk);
            while let Some(f) = d.next_frame().unwrap() {
                got.push(f);
            }
        }
        assert_eq!(
            got,
            vec![
                Frame::Hello(Hello {
                    v: 1,
                    arch: "x86_64".into(),
                    pid: Some(9),
                }),
                Frame::Record {
                    frame: 1,
                    audit_type: 1300,
                    text: b"audit(1.0:7): syscall=59".to_vec()
                },
                Frame::Heartbeat { frame: 2, status },
                Frame::Error("rule load failed".into()),
            ]
        );
    }

    #[test]
    fn hostile_frames_are_errors_not_panics() {
        let mut d = Decoder::new();
        d.push(&[9, 0, 0, 0, 0]);
        assert_eq!(d.next_frame(), Err(DecodeError::UnknownKind(9)));
        let mut d = Decoder::new();
        d.push(&encode(Kind::Record, &[1, 2, 3]));
        assert!(matches!(d.next_frame(), Err(DecodeError::Malformed(_))));
        let mut d = Decoder::new();
        d.push(&[3, 0xff, 0xff, 0xff, 0x7f]);
        assert!(matches!(d.next_frame(), Err(DecodeError::TooLarge(_))));
    }
}
