//! Exec channel v2: negotiated binary framing between the host and the in-guest
//! exec agent (epic #288, TTY-7 #295; sessions TTY-8 #296).
//!
//! This is the private host <-> guest vsock channel, not the public NDJSON
//! control protocol. See `docs/protocol/exec-channel.md`.
//!
//! **Negotiation.** Every connection starts in v1 (4-byte LE length + JSON).
//! A v2-capable host sends [`hello_frame`] as its first v1 frame. A v2 guest
//! answers `{"type":"hello_ack","version":2}` and both sides switch to v2
//! framing for the rest of the connection. A v1 guest answers with a v1
//! `error` event (it cannot parse the frame) and keeps serving v1, so the host
//! simply continues in v1 on the same connection.
//!
//! **v2 frame.** `[kind: u8][flags: u8][len: u32 LE][payload: len bytes]`.
//! Data kinds (`STDIN`, `STDOUT`, `STDERR`) carry raw bytes; every other kind
//! carries a JSON payload (or nothing). `flags` is reserved and must be 0.

use serde::{Deserialize, Serialize};

/// Highest exec channel version this crate implements.
pub const EXEC_CHANNEL_VERSION: u8 = 2;
/// Size of a v2 frame header.
pub const HEADER_LEN: usize = 6;
/// Largest raw data payload (`STDIN`/`STDOUT`/`STDERR`) in one v2 frame.
pub const MAX_DATA_PAYLOAD: usize = 4 * 1024 * 1024;
/// Largest control (JSON) payload in one v2 frame, except `FS_REQ`/`FS_RESP`.
pub const MAX_CONTROL_PAYLOAD: usize = 64 * 1024;
/// Largest `FS_REQ`/`FS_RESP` payload (matches the v1 frame cap).
pub const MAX_FS_PAYLOAD: usize = 64 * 1024 * 1024;

/// v2 frame kinds.
pub mod kind {
    /// host -> guest: JSON exec request (same shape as the v1 request).
    pub const REQ: u8 = 0x01;
    /// host -> guest: raw stdin bytes.
    pub const STDIN: u8 = 0x02;
    /// guest -> host: raw stdout bytes (PTY output in tty mode).
    pub const STDOUT: u8 = 0x03;
    /// guest -> host: raw stderr bytes.
    pub const STDERR: u8 = 0x04;
    /// host -> guest: JSON `{"cols","rows"}`.
    pub const RESIZE: u8 = 0x05;
    /// host -> guest: JSON `{"signal"}`.
    pub const SIGNAL: u8 = 0x06;
    /// guest -> host: JSON `{"code"}`.
    pub const EXIT: u8 = 0x07;
    /// guest -> host: JSON `{"message"}`.
    pub const ERROR: u8 = 0x08;
    /// guest -> host: JSON `{"pid"}`.
    pub const STARTED: u8 = 0x09;
    /// host -> guest: close the process stdin (no payload).
    pub const STDIN_CLOSE: u8 = 0x0A;
    /// host -> guest: SIGKILL the process (no payload), or the plain command that
    /// another connection's `REQ` named: JSON `{"id"}` (additive).
    pub const KILL: u8 = 0x0B;
    /// host -> guest: JSON `FsRequest`.
    pub const FS_REQ: u8 = 0x10;
    /// guest -> host: JSON `FsResponse`.
    pub const FS_RESP: u8 = 0x11;
    /// Reserved: streamed fs data (not used yet).
    pub const FS_DATA: u8 = 0x12;
    /// Reserved: end of streamed fs data (not used yet).
    pub const FS_END: u8 = 0x13;
    /// host -> guest: JSON [`super::SessionOpen`].
    pub const SESSION_OPEN: u8 = 0x20;
    /// host -> guest: JSON [`super::SessionAttach`].
    pub const SESSION_ATTACH: u8 = 0x21;
    /// host -> guest: detach this connection, keep the session (no payload).
    pub const SESSION_DETACH: u8 = 0x22;
    /// host -> guest: list sessions (no payload); reply `SESSION_LIST_RESP`.
    pub const SESSION_LIST: u8 = 0x23;
    /// host -> guest: JSON `{"id"}`; kill and forget a session.
    pub const SESSION_CLOSE: u8 = 0x24;
    /// guest -> host: JSON [`super::SessionInfo`].
    pub const SESSION_INFO: u8 = 0x25;
    /// guest -> host: JSON `{"sessions": [SessionInfo]}`.
    pub const SESSION_LIST_RESP: u8 = 0x26;
    /// host -> guest: JSON [`super::Flush`]; write everything to the disks.
    pub const FLUSH: u8 = 0x30;
    /// guest -> host: JSON [`super::Flushed`].
    pub const FLUSHED: u8 = 0x31;
    /// host -> guest: JSON [`super::Quiesce`]; end everything but the agent.
    pub const QUIESCE: u8 = 0x32;
    /// guest -> host: JSON [`super::Quiesced`].
    pub const QUIESCED: u8 = 0x33;
    /// host -> guest: JSON [`super::Clock`]; the host's time.
    pub const CLOCK: u8 = 0x34;
    /// guest -> host: JSON [`super::ClockChecked`].
    pub const CLOCK_CHECKED: u8 = 0x35;

    /// True for kinds whose payload is raw bytes rather than JSON.
    pub fn is_data(k: u8) -> bool {
        matches!(k, STDIN | STDOUT | STDERR)
    }
}

/// Maximum payload length accepted for a frame of kind `k`.
pub fn max_payload(k: u8) -> usize {
    match k {
        kind::STDIN | kind::STDOUT | kind::STDERR => MAX_DATA_PAYLOAD,
        kind::FS_REQ | kind::FS_RESP => MAX_FS_PAYLOAD,
        _ => MAX_CONTROL_PAYLOAD,
    }
}

/// The v1-framed JSON body a v2-capable host sends first.
pub fn hello_frame() -> Vec<u8> {
    serde_json::to_vec(&Hello {
        kind: "hello".into(),
        versions: vec![EXEC_CHANNEL_VERSION, 1],
    })
    .expect("hello serializes")
}

/// Host -> guest negotiation request (v1-framed JSON).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Hello {
    #[serde(rename = "type")]
    pub kind: String,
    pub versions: Vec<u8>,
}

/// Guest -> host negotiation reply (v1-framed JSON).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HelloAck {
    #[serde(rename = "type")]
    pub kind: String,
    pub version: u8,
}

impl HelloAck {
    pub fn v2() -> Self {
        Self {
            kind: "hello_ack".into(),
            version: EXEC_CHANNEL_VERSION,
        }
    }
}

/// How long a stop, a restart or a snapshot waits for [`Flush`], in seconds.
/// Every wait for a stop to end includes it.
pub const FLUSH_WITHIN_SECS: u64 = 15;

/// How long a stop gives the VM to end after SIGTERM (the stop event on
/// Windows) before it is killed, in seconds.
pub const VM_END_SECS: u64 = 10;

/// How long a stop on Windows lets the isolated workspace's last save go
/// without progress, before the flush, in seconds. A save that moves on goes on
/// (up to 2 h); every wait for a stop waits while one moves on (`save-progress.json`).
pub const WORKSPACE_SAVE_IDLE_SECS: u64 = 20;

/// The longest a save of the workspace at a stop runs, in seconds.
pub const WORKSPACE_SAVE_MAX_SECS: u64 = 2 * 60 * 60;

/// How long a kill on Windows gives the workspace's save in all, in seconds.
pub const KILL_SAVE_SECS: u64 = 30;

/// How long a kill gives the guest's flush in all, in seconds.
pub const KILL_FLUSH_SECS: u64 = 1;

/// The longest a normal stop takes on this OS once any Docker drain is done:
/// Windows' workspace save (one that stays idle that long ends), the guest's
/// flush and the VM's end.
pub const fn stop_budget_secs(windows: bool) -> u64 {
    let save = if windows { WORKSPACE_SAVE_IDLE_SECS } else { 0 };
    save + FLUSH_WITHIN_SECS + VM_END_SECS
}

/// The longest a kill takes on this OS: Windows' save, the flush, the VM's end.
pub const fn kill_budget_secs(windows: bool) -> u64 {
    let save = if windows { KILL_SAVE_SECS } else { 0 };
    save + KILL_FLUSH_SECS + VM_END_SECS
}

/// Write everything the guest still keeps in memory to its disks.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Flush {
    /// The VM ends right after this: also hold the disks, so that a write waits
    /// instead of being lost.
    #[serde(default)]
    pub hold: bool,
}

/// The answer to [`Flush`], once it is done.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Flushed {
    /// Where something could not be written, and why.
    #[serde(default)]
    pub errors: Vec<String>,
    /// Every disk is held.
    #[serde(default)]
    pub held: bool,
}

/// End everything in the guest but its agent, for the last save of the sandbox's
/// work: the VM ends after it. From then on only a command that names `word`
/// (`quiet_word` in its request) starts, and no file request is served.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Quiesce {
    pub word: String,
    /// How long programs have to end by themselves after SIGTERM.
    #[serde(default)]
    pub grace_secs: u64,
}

/// The answer to [`Quiesce`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Quiesced {
    /// What still runs, after SIGKILL too.
    #[serde(default)]
    pub left: Vec<String>,
}

/// The host's time, read right after the handshake of this connection. The guest sets
/// its clock to it when that is off by more than a second, forward or back.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Clock {
    /// Milliseconds since 1970, UTC.
    pub unix_ms: u64,
}

/// The answer to [`Clock`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClockChecked {
    /// How far the guest's clock was ahead of the host's (behind: negative).
    pub off_ms: i64,
    /// It was set.
    #[serde(default)]
    pub set: bool,
    /// Why it could not be set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// More than a second went by in the guest since the handshake (it was paused):
    /// the time is an old one, and nothing was set.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub late: bool,
}

/// What happens to a persistent session when its connection goes away.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum DetachPolicy {
    /// Keep the process running while detached; kill it once it has been
    /// detached for `idle_limit_secs` (0 = never).
    KeepRunning { idle_limit_secs: u64 },
    /// Kill the process `grace_secs` after the last connection detaches.
    KillAfter { grace_secs: u64 },
}

impl Default for DetachPolicy {
    fn default() -> Self {
        DetachPolicy::KeepRunning {
            idle_limit_secs: 24 * 60 * 60,
        }
    }
}

/// `SESSION_OPEN` payload: an exec request plus the detach policy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionOpen {
    pub request: serde_json::Value,
    #[serde(default)]
    pub policy: DetachPolicy,
}

/// `SESSION_ATTACH` payload. `since` is the output offset (total bytes of
/// output the client has already seen); the guest replays everything after it
/// that is still in its ring buffer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionAttach {
    pub id: String,
    #[serde(default)]
    pub since: u64,
}

/// `SESSION_INFO` payload.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: String,
    pub pid: u32,
    /// Total output bytes the session has produced so far.
    pub offset: u64,
    /// Offset of the oldest byte still in the ring buffer.
    pub ring_start: u64,
    /// Exit code once the process has exited.
    #[serde(default)]
    pub exited: Option<i32>,
    /// Whether a connection is currently attached.
    #[serde(default)]
    pub attached: bool,
}

/// Encode one v2 frame (header + payload) into a single buffer, so it can be
/// written with one `write_all` and never interleaves with another writer.
pub fn encode(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.push(kind);
    out.push(0);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// Encode a v2 frame with a JSON payload.
pub fn encode_json<T: Serialize>(kind: u8, value: &T) -> Vec<u8> {
    encode(
        kind,
        &serde_json::to_vec(value).expect("v2 payload serializes"),
    )
}

/// A decoded v2 frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: u8,
    pub flags: u8,
    pub payload: Vec<u8>,
}

/// Why a v2 frame was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// Announced payload exceeds [`max_payload`] for its kind.
    TooLarge { kind: u8, len: usize },
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeError::TooLarge { kind, len } => write!(
                f,
                "frame too large: kind {kind:#04x}, {len} bytes (max {})",
                max_payload(*kind)
            ),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Parse a v2 header; returns `(kind, flags, len)` after checking the limit.
pub fn parse_header(h: &[u8; HEADER_LEN]) -> Result<(u8, u8, usize), DecodeError> {
    let kind = h[0];
    let len = u32::from_le_bytes([h[2], h[3], h[4], h[5]]) as usize;
    if len > max_payload(kind) {
        return Err(DecodeError::TooLarge { kind, len });
    }
    Ok((kind, h[1], len))
}

/// Restartable v2 decoder: push arbitrary byte chunks, pop whole frames. A
/// frame split across reads is never lost; an oversized length is rejected
/// from the header alone, before any allocation for the body.
#[derive(Debug, Default)]
pub struct Decoder {
    buf: Vec<u8>,
    pos: usize,
}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append received bytes.
    pub fn push(&mut self, data: &[u8]) {
        if self.pos > 64 * 1024 && self.pos * 2 > self.buf.len() {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        self.buf.extend_from_slice(data);
    }

    /// True when no partial frame is buffered.
    pub fn is_empty(&self) -> bool {
        self.pos == self.buf.len()
    }

    /// Pop the next complete frame, if any.
    pub fn next_frame(&mut self) -> Result<Option<Frame>, DecodeError> {
        let avail = &self.buf[self.pos..];
        if avail.len() < HEADER_LEN {
            return Ok(None);
        }
        let mut h = [0u8; HEADER_LEN];
        h.copy_from_slice(&avail[..HEADER_LEN]);
        let (kind, flags, len) = parse_header(&h)?;
        if avail.len() < HEADER_LEN + len {
            return Ok(None);
        }
        let payload = avail[HEADER_LEN..HEADER_LEN + len].to_vec();
        self.pos += HEADER_LEN + len;
        if self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
        Ok(Some(Frame {
            kind,
            flags,
            payload,
        }))
    }
}

#[cfg(test)]
mod tests {

    /// Every wait for a stop or a kill is derived from these: Windows saves its
    /// workspace before the flush, the others have nothing to save.
    #[test]
    fn stop_and_kill_budgets_add_up() {
        assert_eq!(stop_budget_secs(false), 25);
        assert_eq!(stop_budget_secs(true), 45);
        assert_eq!(kill_budget_secs(false), 11);
        assert_eq!(kill_budget_secs(true), 41);
    }
    use super::*;

    /// Deterministic xorshift so the roundtrip test needs no dependency.
    fn xorshift(state: &mut u64) -> u64 {
        let mut x = *state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *state = x;
        x
    }

    #[test]
    fn v2_random_bytes_roundtrip() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut frames = Vec::new();
        let mut wire = Vec::new();
        for i in 0..1000 {
            let len = (xorshift(&mut seed) % 70_001) as usize;
            let payload: Vec<u8> = (0..len).map(|_| xorshift(&mut seed) as u8).collect();
            let k = if i % 2 == 0 {
                kind::STDOUT
            } else {
                kind::STDIN
            };
            wire.extend_from_slice(&encode(k, &payload));
            frames.push((k, payload));
        }
        // Feed in irregular chunks, including 1-byte ones.
        let mut dec = Decoder::new();
        let mut got = Vec::new();
        let mut off = 0;
        while off < wire.len() {
            let step = 1 + (xorshift(&mut seed) % 9000) as usize;
            let end = (off + step).min(wire.len());
            dec.push(&wire[off..end]);
            off = end;
            while let Some(f) = dec.next_frame().unwrap() {
                got.push((f.kind, f.payload));
            }
        }
        assert!(dec.is_empty());
        assert_eq!(got.len(), frames.len());
        assert!(got == frames, "payloads differ");
    }

    #[test]
    fn v2_header_rejects_oversized_before_body() {
        let mut dec = Decoder::new();
        dec.push(&[kind::STDOUT, 0, 0xff, 0xff, 0xff, 0xff]);
        assert!(matches!(
            dec.next_frame(),
            Err(DecodeError::TooLarge {
                kind: kind::STDOUT,
                ..
            })
        ));
        let mut dec = Decoder::new();
        dec.push(&encode(kind::RESIZE, &vec![b' '; MAX_CONTROL_PAYLOAD + 1])[..HEADER_LEN]);
        assert!(dec.next_frame().is_err());
    }

    #[test]
    fn v2_kind_codes_are_pinned() {
        // Wire ABI: these values must never change.
        let pinned = [
            (kind::REQ, 0x01),
            (kind::STDIN, 0x02),
            (kind::STDOUT, 0x03),
            (kind::STDERR, 0x04),
            (kind::RESIZE, 0x05),
            (kind::SIGNAL, 0x06),
            (kind::EXIT, 0x07),
            (kind::ERROR, 0x08),
            (kind::STARTED, 0x09),
            (kind::STDIN_CLOSE, 0x0A),
            (kind::KILL, 0x0B),
            (kind::FS_REQ, 0x10),
            (kind::FS_RESP, 0x11),
            (kind::SESSION_OPEN, 0x20),
            (kind::SESSION_ATTACH, 0x21),
            (kind::SESSION_DETACH, 0x22),
            (kind::SESSION_LIST, 0x23),
            (kind::SESSION_CLOSE, 0x24),
            (kind::SESSION_INFO, 0x25),
            (kind::SESSION_LIST_RESP, 0x26),
            (kind::FLUSH, 0x30),
            (kind::FLUSHED, 0x31),
            (kind::QUIESCE, 0x32),
            (kind::QUIESCED, 0x33),
            (kind::CLOCK, 0x34),
            (kind::CLOCK_CHECKED, 0x35),
        ];
        for (k, v) in pinned {
            assert_eq!(k, v);
        }
    }

    #[test]
    fn hello_roundtrip() {
        let h: Hello = serde_json::from_slice(&hello_frame()).unwrap();
        assert_eq!(h.kind, "hello");
        assert_eq!(h.versions, vec![2, 1]);
        let ack = serde_json::to_value(HelloAck::v2()).unwrap();
        assert_eq!(ack, serde_json::json!({"type": "hello_ack", "version": 2}));
    }

    #[test]
    fn detach_policy_wire_shape() {
        let p = DetachPolicy::KillAfter { grace_secs: 5 };
        assert_eq!(
            serde_json::to_value(p).unwrap(),
            serde_json::json!({"mode": "kill_after", "grace_secs": 5})
        );
        let open: SessionOpen =
            serde_json::from_value(serde_json::json!({"request": {"command": "sh"}})).unwrap();
        assert_eq!(open.policy, DetachPolicy::default());
    }
}
