//! Activity monitoring for nanosandbox: event schema, secret redaction and a
//! tamper-evident log.
//!
//! One choke point: raw events are never serialized or logged; only redacted
//! output may be written.
//!
//! # Fail-closed behavior of `Redactor::apply`
//!
//! - If redaction panics, the event is replaced by a `redaction.error` stub whose
//!   only field is `orig_kind`. The stub keeps the event's `origin` and drops its
//!   guest timestamp (`gts`).
//! - The first `apply` installs, once per process, a chaining panic hook that is
//!   silent while a redaction runs on the panicking thread (a slicing panic message
//!   embeds the raw string) and otherwise delegates to the previous hook. A host
//!   that installs its own hook after that must keep the chain.
//! - If the serialized fields of an event still exceed `MAX_EVENT_BYTES` after every
//!   string was replaced by a `[TRUNCATED:<len>]` marker, the fields are replaced
//!   by a single `event_too_large` field holding the byte size.
//! - Truncation of an over-long string happens in input coordinates, so a secret
//!   that straddles the limit is never emitted partially.

pub mod audit;
pub mod detect;
pub mod event;
pub mod fsaudit;
pub mod health;
mod hmac;
pub mod ksensor;
pub mod net;
pub mod policy;
pub mod profile;
pub mod pty;
pub mod reader;
pub mod recorder;
pub mod redact;
pub mod scan;
pub mod seed;
pub mod writer;

pub use detect::{detect, detect_with, max_severity, Detector, Finding, Severity};
pub use event::*;
pub use health::Health;
pub use policy::{MonitorPolicy, PolicyError, PolicyLayers};
pub use profile::{Novelty, Profile};
pub use pty::{PtyLogWriter, DEFAULT_PTY_SESSION_BYTES};
pub use reader::{
    sanitize_for_display, verify, ActivityReader, AnchorCheck, ChainBreak, VerifyReport,
};
pub use recorder::{
    is_low_priority, Recorder, RecorderHandle, RecorderOptions, DEFAULT_QUEUE_EVENTS,
    MIN_QUEUE_EVENTS,
};
pub use redact::{
    b64_inner_forms_for_tests, is_sensitive_name, validate_monitor, validate_spec_pattern,
    MonitorConfigError, PatternError, PatternScope, RedactKind, RedactStats, Redacted, Redactor,
    SecretAdded, StreamRedactor, MAX_EVENT_BYTES, MAX_STRING_FIELD, MIN_MAX_SIZE_BYTES,
    MIN_SECRET_LEN, REDACT_LOOKAHEAD,
};
pub use scan::{scan_dir, ScanHit};
pub use seed::{seed_from_dir, SeedStats};
pub use writer::{
    is_critical, segment_file_name, ActivityWriter, WriterOptions, ACTIVE_FILE, CRITICAL_FILE,
    CRITICAL_MAX_BYTES, DEFAULT_MAX_TOTAL_BYTES, DEFAULT_SEGMENT_BYTES, GENESIS_PREV, HEAD_FILE,
};
