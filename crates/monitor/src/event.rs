//! Activity event model: raw (unredacted) events and their stored form.

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

/// Log schema version.
pub const SCHEMA_VERSION: u32 = 1;

/// Where an event was observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Exec,
    Pty,
    Net,
    Fs,
    Proc,
    Sensor,
    Detect,
    Host,
}

/// Who asserted the facts of an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    Host,
    Guest,
}

/// Field keys owned by the log envelope; callers may not set them.
const RESERVED_KEYS: &[&str] = &[
    "v", "seq", "ep", "ts", "src", "kind", "origin", "prev", "gts",
];

/// Unredacted event. NOT `Serialize`, NOT `Display`. `Debug` prints src + kind only.
pub struct RawEvent {
    src: Source,
    kind: &'static str,
    origin: Origin,
    guest_ts: Option<DateTime<Utc>>,
    fields: Map<String, Value>,
}

impl std::fmt::Debug for RawEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RawEvent")
            .field("src", &self.src)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl RawEvent {
    pub fn new(src: Source, kind: &'static str) -> Self {
        Self {
            src,
            kind,
            origin: Origin::Host,
            guest_ts: None,
            fields: Map::new(),
        }
    }

    /// Add a field. Reserved envelope keys panic in debug builds and are
    /// ignored in release builds.
    pub fn field(mut self, key: &'static str, value: impl Into<Value>) -> Self {
        if RESERVED_KEYS.contains(&key) {
            debug_assert!(false, "reserved event field key: {key}");
            return self;
        }
        self.fields.insert(key.to_string(), value.into());
        self
    }

    /// Guest-side timestamp when the source has one (stored as `gts`).
    pub fn guest_ts(mut self, ts: DateTime<Utc>) -> Self {
        self.guest_ts = Some(ts);
        self
    }

    /// Mark the event's facts as asserted by the guest.
    pub fn guest_origin(mut self) -> Self {
        self.origin = Origin::Guest;
        self
    }

    pub fn src(&self) -> Source {
        self.src
    }

    pub fn kind(&self) -> &'static str {
        self.kind
    }

    pub(crate) fn into_parts(
        self,
    ) -> (
        Source,
        &'static str,
        Origin,
        Option<DateTime<Utc>>,
        Map<String, Value>,
    ) {
        (self.src, self.kind, self.origin, self.guest_ts, self.fields)
    }
}

/// An event that went through the redactor: what the writer serializes.
/// Fields are private; only this crate constructs it (via `Redactor::apply`).
#[derive(Debug, Clone, PartialEq)]
pub struct CleanEvent {
    src: Source,
    kind: &'static str,
    origin: Origin,
    guest_ts: Option<DateTime<Utc>>,
    fields: Map<String, Value>,
}

impl CleanEvent {
    pub(crate) fn new(
        src: Source,
        kind: &'static str,
        origin: Origin,
        guest_ts: Option<DateTime<Utc>>,
        fields: Map<String, Value>,
    ) -> Self {
        Self {
            src,
            kind,
            origin,
            guest_ts,
            fields,
        }
    }

    pub fn src(&self) -> Source {
        self.src
    }

    pub fn kind(&self) -> &str {
        self.kind
    }

    pub fn origin(&self) -> Origin {
        self.origin
    }

    /// Guest-side timestamp, when the source had one.
    pub fn guest_ts(&self) -> Option<DateTime<Utc>> {
        self.guest_ts
    }

    pub fn fields(&self) -> &Map<String, Value> {
        &self.fields
    }
}

/// One line read back from the log.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StoredEvent {
    pub v: u32,
    pub seq: u64,
    pub ep: String,
    pub ts: DateTime<Utc>,
    pub src: Source,
    pub kind: String,
    pub origin: Origin,
    pub prev: String,
    #[serde(flatten)]
    pub fields: Map<String, Value>,
}

/// Event kind constants.
pub mod kind {
    pub const EXEC_REQUEST: &str = "exec.request";
    pub const EXEC_STARTED: &str = "exec.started";
    pub const EXEC_EXIT: &str = "exec.exit";
    pub const EXEC_FS: &str = "exec.fs";
    pub const EXEC_SESSION_OPEN: &str = "exec.session.open";
    pub const EXEC_SESSION_CLOSE: &str = "exec.session.close";
    pub const PTY_CHUNK: &str = "pty.chunk";
    pub const NET_DNS: &str = "net.dns";
    pub const NET_FLOW_OPEN: &str = "net.flow.open";
    pub const NET_FLOW_CLOSE: &str = "net.flow.close";
    pub const NET_HTTP: &str = "net.http";
    pub const NET_LISTEN: &str = "net.listen";
    pub const FS_OPEN: &str = "fs.open";
    pub const FS_CREATE: &str = "fs.create";
    pub const FS_MKDIR: &str = "fs.mkdir";
    pub const FS_UNLINK: &str = "fs.unlink";
    pub const FS_RMDIR: &str = "fs.rmdir";
    pub const FS_RENAME: &str = "fs.rename";
    pub const FS_SYMLINK: &str = "fs.symlink";
    pub const FS_LINK: &str = "fs.link";
    pub const FS_SETATTR: &str = "fs.setattr";
    pub const FS_RELEASE: &str = "fs.release";
    pub const FS_LOCAL_WRITE: &str = "fs.local.write";
    pub const FS_LOCAL_UNLINK: &str = "fs.local.unlink";
    pub const FS_LOCAL_RENAME: &str = "fs.local.rename";
    pub const PROC_EXEC: &str = "proc.exec";
    pub const PROC_EXIT: &str = "proc.exit";
    pub const PROC_CONNECT: &str = "proc.connect";
    pub const PROC_PRIV: &str = "proc.priv";
    pub const PROC_TAMPER: &str = "proc.tamper";
    pub const SENSOR_START: &str = "sensor.start";
    pub const SENSOR_STOP: &str = "sensor.stop";
    pub const SENSOR_GAP: &str = "sensor.gap";
    pub const SENSOR_LOST: &str = "sensor.lost";
    pub const SENSOR_RESTART: &str = "sensor.restart";
    pub const SENSOR_SPOOF: &str = "sensor.spoof";
    pub const COVERAGE_MISSING: &str = "coverage.missing";
    pub const COVERAGE_NOT_APPLICABLE: &str = "coverage.not_applicable";
    pub const REDACTION_ERROR: &str = "redaction.error";
    pub const DETECT_FINDING: &str = "detect.finding";
    pub const EXPORT_DROPPED: &str = "export.dropped";
    pub const SENSOR_DEAD: &str = "sensor.dead";
    pub const MONITOR_CONFIG: &str = "monitor.config";
    pub const REDACTOR_REKEY: &str = "redactor.rekey";
    pub const PTY_TRUNCATED: &str = "pty.truncated";
    pub const PTY_REDACTION_OVERRUN: &str = "pty.redaction_overrun";
    pub const NET_DNS_FOREIGN: &str = "net.dns.foreign";
    pub const BASELINE_FIRST_SEEN: &str = "baseline.first_seen";
    pub const LOG_RETENTION: &str = "log.retention";
    pub const EXEC_FRAME_OVERSIZE: &str = "exec.frame_oversize";

    /// Every kind constant.
    pub const ALL: &[&str] = &[
        EXEC_REQUEST,
        EXEC_STARTED,
        EXEC_EXIT,
        EXEC_FS,
        EXEC_SESSION_OPEN,
        EXEC_SESSION_CLOSE,
        PTY_CHUNK,
        NET_DNS,
        NET_FLOW_OPEN,
        NET_FLOW_CLOSE,
        NET_HTTP,
        NET_LISTEN,
        FS_OPEN,
        FS_CREATE,
        FS_MKDIR,
        FS_UNLINK,
        FS_RMDIR,
        FS_RENAME,
        FS_SYMLINK,
        FS_LINK,
        FS_SETATTR,
        FS_RELEASE,
        FS_LOCAL_WRITE,
        FS_LOCAL_UNLINK,
        FS_LOCAL_RENAME,
        PROC_EXEC,
        PROC_EXIT,
        PROC_CONNECT,
        PROC_PRIV,
        PROC_TAMPER,
        SENSOR_START,
        SENSOR_STOP,
        SENSOR_GAP,
        SENSOR_LOST,
        SENSOR_RESTART,
        SENSOR_SPOOF,
        COVERAGE_MISSING,
        COVERAGE_NOT_APPLICABLE,
        REDACTION_ERROR,
        DETECT_FINDING,
        EXPORT_DROPPED,
        SENSOR_DEAD,
        MONITOR_CONFIG,
        REDACTOR_REKEY,
        PTY_TRUNCATED,
        PTY_REDACTION_OVERRUN,
        NET_DNS_FOREIGN,
        BASELINE_FIRST_SEEN,
        LOG_RETENTION,
        EXEC_FRAME_OVERSIZE,
    ];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_prints_field_values() {
        let ev = RawEvent::new(Source::Proc, kind::PROC_EXEC).field("argv", "hunter2-secret");
        let dbg = format!("{ev:?}");
        assert!(dbg.contains("proc.exec"));
        assert!(!dbg.contains("hunter2"));
    }

    #[test]
    fn source_serializes_lowercase() {
        assert_eq!(serde_json::to_string(&Source::Proc).unwrap(), "\"proc\"");
    }

    #[test]
    fn stored_event_parses_spec_example() {
        let line = r#"{"v":1,"seq":4812,"ep":"0a1b2c3d","ts":"2026-12-13T10:22:31.482Z","src":"proc","kind":"proc.exec","origin":"guest","pid":733,"exe":"/usr/bin/curl","prev":"b1946ac9"}"#;
        let ev: StoredEvent = serde_json::from_str(line).unwrap();
        assert_eq!(ev.seq, 4812);
        assert_eq!(ev.kind, "proc.exec");
        assert_eq!(ev.fields["pid"], 733);
        assert!(!ev.fields.contains_key("seq") && !ev.fields.contains_key("origin"));
        assert_eq!((ev.ep.as_str(), ev.origin), ("0a1b2c3d", Origin::Guest));
    }

    #[test]
    fn kinds_are_unique() {
        let all = kind::ALL;
        let set: std::collections::HashSet<_> = all.iter().collect();
        assert_eq!(set.len(), all.len());
        assert_eq!(all.len(), 50);
    }

    #[test]
    fn origin_defaults_host_and_guest_origin_marks_guest() {
        let (_, _, o, _, _) = RawEvent::new(Source::Exec, kind::EXEC_EXIT).into_parts();
        assert_eq!(o, Origin::Host);
        let (_, _, o, _, _) = RawEvent::new(Source::Exec, kind::EXEC_EXIT)
            .guest_origin()
            .into_parts();
        assert_eq!(o, Origin::Guest);
    }

    #[test]
    #[cfg(debug_assertions)]
    fn reserved_keys_panic_in_debug() {
        for key in RESERVED_KEYS {
            let r = std::panic::catch_unwind(|| {
                let _ = RawEvent::new(Source::Fs, kind::FS_OPEN).field(key, 1);
            });
            assert!(r.is_err(), "{key} should be rejected");
        }
    }

    #[test]
    fn into_parts_carries_fields_and_guest_ts() {
        let ts = Utc::now();
        let (s, k, _, g, f) = RawEvent::new(Source::Net, kind::NET_DNS)
            .field("name", "example.com")
            .guest_ts(ts)
            .into_parts();
        assert_eq!((s, k, g), (Source::Net, "net.dns", Some(ts)));
        assert_eq!(f["name"], "example.com");
    }
}
