//! Wire format between the in-guest sensor relay (`exec-agent monitor`) and
//! the supervisor's proc collector (activity-monitoring design §6.7; eBPF
//! kernel-sensor design §4.3). Full description: `docs/protocol/activity-relay.md`.
//!
//! The relay dials vsock port [`PORT`]; libkrun bridges it to
//! `<sandbox_dir>/monitor.sock`, where the supervisor accepts exactly one
//! connection per boot. Every frame is `[kind u8][len u32 LE][payload]`.
//!
//! - guest → host [`Kind::Hello`]: JSON [`Hello`], version 2:
//!   `{"v":2,"arch":"x86_64"|"aarch64","pid":<relay tgid>,"abi":<record ABI>}`.
//!   Exactly one per connection, first; the host refuses any other version
//!   ([`Hello::require_sensor`]; version 1 was the removed audit relay);
//! - host → guest [`Kind::Ack`]: empty, the stream is accepted;
//! - guest → host [`Kind::Record`]: `[frame u64 LE][type u16 LE][body]`, one
//!   binary kernel-sensor record (`ksensor-common`), `type` its record kind
//!   ([`Frame::SensorRecord`]);
//! - guest → host [`Kind::Heartbeat`]: `[frame u64 LE]` + JSON
//!   [`SensorStatus`], every [`HEARTBEAT_SECS`] seconds
//!   ([`Frame::SensorHeartbeat`]);
//! - guest → host [`Kind::Error`]: UTF-8 text: the sensor is not running
//!   (the relay exits after it);
//! - host → guest [`Kind::Drain`]: empty: send every record the ring holds
//!   and a final heartbeat now (the host is about to kill the VM), then go
//!   on forwarding;
//! - host → guest [`Kind::Stop`]: empty: ask the guest init to end the
//!   workload, so that init's own end-of-workload drain runs (a graceful
//!   stop).
//!
//! `frame` counts Record and Heartbeat frames from 1, so the host sees any
//! gap in the stream. The [`Decoder`] rejects a second hello, and Record or
//! Heartbeat frames that do not follow a v2 hello.

use serde::{Deserialize, Serialize};

/// Guest vsock port of the sensor relay.
pub const PORT: u32 = 1025;
/// Seconds between relay heartbeats.
pub const HEARTBEAT_SECS: u64 = 2;
/// Largest payload accepted (a kernel-sensor record is at most ~5 KiB).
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
    Drain = 6,
    Stop = 7,
}

impl Kind {
    pub fn from_u8(b: u8) -> Option<Self> {
        Some(match b {
            1 => Self::Hello,
            2 => Self::Ack,
            3 => Self::Record,
            4 => Self::Heartbeat,
            5 => Self::Error,
            6 => Self::Drain,
            7 => Self::Stop,
            _ => return None,
        })
    }
}

/// Hello version of the removed audit relay: refused.
pub const HELLO_V1: u32 = 1;
/// Hello version of the eBPF kernel-sensor relay.
pub const HELLO_V2: u32 = 2;

/// The relay's opening frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub v: u32,
    pub arch: String,
    /// The relay's guest pid, so the host ignores the relay's own activity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// v2: the record ABI (`ksensor_common::ABI_VERSION`) the relay sends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abi: Option<u16>,
    /// The guest init drains the relay at the workload's end (fork init
    /// with a control socket): the relay then ends its stream with a final
    /// heartbeat ([`SensorStatus::last`]), and a VM that ends on its own
    /// without one is a monitoring failure. Absent (false) from a relay
    /// started by an older init.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub drain: bool,
}

/// Why a kernel-sensor host refuses a relay's hello.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelloRefused {
    /// Not a v2 hello (no fallback to another sensor).
    Version(u32),
    /// A record ABI other than the host's.
    Abi { relay: Option<u16>, host: u16 },
}

impl Hello {
    /// A v2 (kernel-sensor) hello.
    pub fn sensor(arch: &str, pid: u32, abi: u16) -> Self {
        Self {
            v: HELLO_V2,
            arch: arch.to_owned(),
            pid: Some(pid),
            abi: Some(abi),
            drain: false,
        }
    }

    /// The same hello, announcing the end-of-workload drain.
    pub fn with_drain(mut self, drain: bool) -> Self {
        self.drain = drain;
        self
    }

    pub fn version(&self) -> u32 {
        self.v
    }

    /// Accept only a v2 hello with record ABI `abi`.
    pub fn require_sensor(&self, abi: u16) -> Result<(), HelloRefused> {
        if self.v != HELLO_V2 {
            return Err(HelloRefused::Version(self.v));
        }
        if self.abi != Some(abi) {
            return Err(HelloRefused::Abi {
                relay: self.abi,
                host: abi,
            });
        }
        Ok(())
    }
}

/// Kernel-sensor status (hello v2 heartbeats).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SensorStatus {
    /// Records the ring buffer could not take, summed over CPUs, since boot.
    pub lost: u64,
    /// Ring-buffer size.
    pub ringbuf_bytes: u32,
    /// eBPF programs attached.
    pub programs: u32,
    /// The final heartbeat: the guest init asked the relay to drain at the
    /// workload's end, and every record the ring held is sent before it.
    /// The host answers it with an Ack; nothing follows it.
    #[serde(default, rename = "final", skip_serializing_if = "std::ops::Not::not")]
    pub last: bool,
}

/// Encode one frame.
pub fn encode(kind: Kind, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(HEADER + payload.len());
    f.push(kind as u8);
    f.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    f.extend_from_slice(payload);
    f
}

/// A Record frame: one kernel-sensor record of kind `record_type`.
pub fn sensor_record(frame: u64, record_type: u16, bytes: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(10 + bytes.len());
    p.extend_from_slice(&frame.to_le_bytes());
    p.extend_from_slice(&record_type.to_le_bytes());
    p.extend_from_slice(bytes);
    encode(Kind::Record, &p)
}

/// A Heartbeat frame.
pub fn sensor_heartbeat(frame: u64, status: &SensorStatus) -> Vec<u8> {
    let mut p = frame.to_le_bytes().to_vec();
    p.extend_from_slice(&serde_json::to_vec(status).unwrap_or_default());
    encode(Kind::Heartbeat, &p)
}

/// A decoded frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Hello(Hello),
    Ack,
    /// One binary kernel-sensor record.
    SensorRecord {
        frame: u64,
        record_type: u16,
        bytes: Vec<u8>,
    },
    SensorHeartbeat {
        frame: u64,
        status: SensorStatus,
    },
    Error(String),
    /// Host → guest: drain now ([`Kind::Drain`]).
    Drain,
    /// Host → guest: end the workload gracefully ([`Kind::Stop`]).
    Stop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    UnknownKind(u8),
    TooLarge(usize),
    Malformed(&'static str),
}

/// Incremental decoder of one connection: push bytes as they arrive, pull
/// whole frames.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
    /// The version of the connection's hello, once it was read.
    hello: Option<u32>,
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
            // One hello per connection: a later one could not change how
            // the frames after it are read.
            Kind::Hello if self.hello.is_some() => {
                return Err(DecodeError::Malformed("second hello"))
            }
            Kind::Hello => {
                let h: Hello = serde_json::from_slice(&payload)
                    .map_err(|_| DecodeError::Malformed("hello"))?;
                self.hello = Some(h.v);
                Frame::Hello(h)
            }
            Kind::Ack => Frame::Ack,
            Kind::Record | Kind::Heartbeat if self.hello != Some(HELLO_V2) => {
                return Err(DecodeError::Malformed("frame without a v2 hello"))
            }
            Kind::Record => {
                let frame = frame_no(&payload)?;
                let t = payload
                    .get(8..10)
                    .ok_or(DecodeError::Malformed("short record"))?;
                Frame::SensorRecord {
                    frame,
                    record_type: u16::from_le_bytes([t[0], t[1]]),
                    bytes: payload[10..].to_vec(),
                }
            }
            Kind::Heartbeat => Frame::SensorHeartbeat {
                frame: frame_no(&payload)?,
                status: serde_json::from_slice(&payload[8..])
                    .map_err(|_| DecodeError::Malformed("heartbeat"))?,
            },
            Kind::Error => Frame::Error(String::from_utf8_lossy(&payload).into_owned()),
            Kind::Drain => Frame::Drain,
            Kind::Stop => Frame::Stop,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v2_hello() -> Vec<u8> {
        encode(
            Kind::Hello,
            &serde_json::to_vec(&Hello::sensor("x86_64", 9, 1)).unwrap(),
        )
    }

    #[test]
    fn frames_round_trip_across_chunk_boundaries() {
        let status = SensorStatus {
            lost: 3,
            ringbuf_bytes: 8 << 20,
            programs: 120,
            last: false,
        };
        let last = SensorStatus {
            last: true,
            ..status.clone()
        };
        let mut wire = v2_hello();
        wire.extend(sensor_record(1, 1, b"record body"));
        wire.extend(sensor_heartbeat(2, &status));
        wire.extend(sensor_heartbeat(3, &last));
        wire.extend(encode(Kind::Error, b"sensor start: load failed"));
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
                Frame::Hello(Hello::sensor("x86_64", 9, 1)),
                Frame::SensorRecord {
                    frame: 1,
                    record_type: 1,
                    bytes: b"record body".to_vec()
                },
                Frame::SensorHeartbeat { frame: 2, status },
                Frame::SensorHeartbeat {
                    frame: 3,
                    status: last
                },
                Frame::Error("sensor start: load failed".into()),
            ]
        );
    }

    #[test]
    fn a_second_hello_is_malformed() {
        // A later hello must not change how the frames after it are read.
        for second in [
            v2_hello(),
            encode(Kind::Hello, br#"{"v":1,"arch":"x86_64","pid":9}"#),
        ] {
            let mut d = Decoder::new();
            d.push(&v2_hello());
            d.push(&second);
            d.push(&sensor_record(1, 1, b"x"));
            assert!(matches!(d.next_frame(), Ok(Some(Frame::Hello(_)))));
            assert_eq!(d.next_frame(), Err(DecodeError::Malformed("second hello")));
        }
    }

    #[test]
    fn records_and_heartbeats_need_a_v2_hello() {
        let beat = sensor_heartbeat(1, &SensorStatus::default());
        for frame in [sensor_record(1, 1, b"x"), beat] {
            // No hello at all.
            let mut d = Decoder::new();
            d.push(&frame);
            assert!(matches!(d.next_frame(), Err(DecodeError::Malformed(_))));
            // After a v1 hello.
            let mut d = Decoder::new();
            d.push(&encode(Kind::Hello, br#"{"v":1,"arch":"x86_64","pid":9}"#));
            d.push(&frame);
            assert!(matches!(d.next_frame(), Ok(Some(Frame::Hello(h))) if h.v == HELLO_V1));
            assert!(matches!(d.next_frame(), Err(DecodeError::Malformed(_))));
        }
    }

    #[test]
    fn host_frames_decode_without_a_hello() {
        let mut d = Decoder::new();
        d.push(&encode(Kind::Ack, &[]));
        d.push(&encode(Kind::Drain, &[]));
        d.push(&encode(Kind::Stop, &[]));
        assert_eq!(d.next_frame(), Ok(Some(Frame::Ack)));
        assert_eq!(d.next_frame(), Ok(Some(Frame::Drain)));
        assert_eq!(d.next_frame(), Ok(Some(Frame::Stop)));
        assert_eq!(d.next_frame(), Ok(None));
    }

    #[test]
    fn hello_v1_is_refused() {
        let v1 = Hello {
            v: HELLO_V1,
            arch: "x86_64".into(),
            pid: Some(9),
            abi: None,
            drain: false,
        };
        assert_eq!(v1.version(), HELLO_V1);
        assert_eq!(v1.require_sensor(1), Err(HelloRefused::Version(1)));
        let v2 = Hello::sensor("aarch64", 9, 1);
        assert_eq!(v2.version(), HELLO_V2);
        assert_eq!(v2.require_sensor(1), Ok(()));
        assert_eq!(
            v2.require_sensor(2),
            Err(HelloRefused::Abi {
                relay: Some(1),
                host: 2
            })
        );
        let no_abi = Hello { abi: None, ..v2 };
        assert!(no_abi.require_sensor(1).is_err());
        // The v2 hello is plain JSON with `abi`.
        let json = serde_json::to_value(Hello::sensor("x86_64", 7, 1)).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"v":2,"arch":"x86_64","pid":7,"abi":1})
        );
        // The drain capability is announced only when present.
        let json = serde_json::to_value(Hello::sensor("x86_64", 7, 1).with_drain(true)).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"v":2,"arch":"x86_64","pid":7,"abi":1,"drain":true})
        );
        let h: Hello = serde_json::from_value(json).unwrap();
        assert!(h.drain);
    }

    #[test]
    fn heartbeat_carries_lost() {
        let status = SensorStatus {
            lost: u64::from(u32::MAX) + 5,
            ringbuf_bytes: 8 << 20,
            programs: 31,
            last: false,
        };
        let mut wire = encode(
            Kind::Hello,
            &serde_json::to_vec(&Hello::sensor("x86_64", 9, 1)).unwrap(),
        );
        wire.extend(sensor_record(1, 8, &[1, 2, 3, 4]));
        wire.extend(sensor_heartbeat(2, &status));
        let mut d = Decoder::new();
        d.push(&wire);
        assert!(matches!(d.next_frame(), Ok(Some(Frame::Hello(h))) if h.v == HELLO_V2));
        assert_eq!(
            d.next_frame(),
            Ok(Some(Frame::SensorRecord {
                frame: 1,
                record_type: 8,
                bytes: vec![1, 2, 3, 4]
            }))
        );
        assert_eq!(
            d.next_frame(),
            Ok(Some(Frame::SensorHeartbeat { frame: 2, status }))
        );
        assert_eq!(d.next_frame(), Ok(None));
        // A heartbeat with a status of another shape breaks framing.
        let mut d = Decoder::new();
        d.push(&v2_hello());
        let mut p = 1u64.to_le_bytes().to_vec();
        p.extend_from_slice(br#"{"enabled":2,"lost":3}"#);
        d.push(&encode(Kind::Heartbeat, &p));
        assert!(d.next_frame().unwrap().is_some());
        assert!(matches!(d.next_frame(), Err(DecodeError::Malformed(_))));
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
