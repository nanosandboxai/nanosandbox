# Activity Monitoring Plan 1 — Core Crate, Redaction, Config Surface

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A new FFI-free crate `nanosb-monitor` that can take raw activity events, redact every secret, and persist them to a hash-chained, rotated, size-capped log that can be read back and verified — plus the `monitor` config block in `SandboxSpec` and `sandbox.yml`.

**Architecture:** Collectors (later plans) build `RawEvent`s and hand them to a `Redactor`; the only thing `ActivityWriter` accepts is `Redacted<CleanEvent>` (and `PtyLogWriter` only `Redacted<Vec<u8>>`), which only the redactor can construct. The writer assigns `seq`, host timestamp and the `prev` hash. Nothing in this plan captures anything yet; it is the foundation every later plan writes through.

**Tech Stack:** Rust 2021; `serde`/`serde_json`, `chrono`, `sha2` 0.11 (already in the workspace), `aho-corasick`, `regex`, `base64`, `percent-encoding`, `hex`, `getrandom`; dev: `tempfile`. No new C dependencies.

**Spec:** [`docs/plans/2026-12-13-microvm-activity-monitoring-design.md`](2026-12-13-microvm-activity-monitoring-design.md) — §6.1, §7, §8, §10 (config). Series overview: [`2026-12-13-activity-monitoring-roadmap.md`](2026-12-13-activity-monitoring-roadmap.md).

## Global Constraints

- Crate: package `nanosb-monitor`, lib name `nanosb_monitor`, path `crates/monitor`, `version.workspace = true`. No TUI, no FFI, no tokio.
- `ActivityWriter::append` accepts only `Redacted<CleanEvent>` and `PtyLogWriter::append` only `Redacted<Vec<u8>>`. `Redacted<T>` has no public constructor and no `Deserialize`; reading it is public (`inner()`, `into_inner()`), because the type guards what gets *written*, not what can be looked at. `CleanEvent` is `pub` with private fields.
- **Review amendments are binding.** Tasks carry a "Review amendments" block from the 2026-12-13 security review (spec §13b). Where an amendment conflicts with earlier text or a test in the same task, the amendment wins; write the amended tests in Step 1 together with the originals.
- A raw event is never serialized, never passed to `tracing`/`log`/`println!`, and `RawEvent` does not implement `Serialize` or `Display`; its `Debug` prints only `src` and `kind`.
- Replacement text is exactly `[REDACTED:<kind>:<tag>]`; `<tag>` = first 8 lowercase hex chars of HMAC-SHA256(key, value); the key is 32 random bytes per `Redactor`, held only in memory.
- Activity directory mode `0700`, files `0600` (unix).
- Log format: NDJSON, schema `v: 1`; field order `v, seq, ep, ts, src, kind, origin, …fields…, prev`. `ep` is an 8-hex-char random epoch chosen at each writer open; `origin` is `"host"` or `"guest"` (who asserted the event's facts).
- Input text that looks like a placeholder is not trusted: every literal `[REDACTED:` in input is rewritten to `[REDACTED-LITERAL:` before matching.
- Exactly one writer per activity directory (advisory lock on `activity/.lock`). `ts` is host UTC RFC 3339 with milliseconds and `Z`.
- `prev` = lowercase hex SHA-256 of the previous line's bytes (without the trailing `\n`); the first line ever written uses 64 `0` characters. The chain continues across rotated segments.
- Defaults: per-sandbox cap `268435456` bytes (256 MiB), segment size `16777216` bytes (16 MiB).
- Never suppress errors to make a test pass (`AGENTS.md`). `cargo fmt --all` and `cargo clippy --workspace -- -D warnings` must be clean after every task.
- **Do not commit unless the owner asked** (`AGENTS.md`). Each task ends with a "Checkpoint" step that names the files and the commit subject to use when commits are authorised.
- Deviation from the spec, decided here: rotated segments are **not compressed** in this plan (`activity.<first-seq>.jsonl`). zstd arrives with the object-store sink in plan 8. `max_size` is spelled `max_size_bytes` (integer) to match the existing `docker.data_size_bytes` convention; the spec's YAML example is updated in Task 10.

## Review Focus

1. **Secret split across PTY chunks, with colour codes inside it, inside a window-title/hyperlink sequence, or wrapped across lines by a full-screen UI** — must still be redacted. Pinned in Task 5 (`every_split_point_matches_unsplit`, `ansi_inside_secret_is_redacted`, `osc_title_secret_is_redacted`, `wrapped_known_secret_is_redacted`).
2. **Very short secrets (< 8 bytes)** are not exact-matched (they would shred ordinary text). A person would expect to be told. Pinned in Task 2 (`short_secret_is_reported_not_matched`) — `add_secret` returns `SecretAdded::TooShort` so the caller can log the name, never the value.
3. **Crash mid-write** leaves a truncated last line; reopening must recover and keep the chain valid rather than refuse to start. Pinned in Task 6 (`reopen_after_torn_last_line`).
4. **Huge single field** (a 10 MB argv string) must not stall or bloat the log. Pinned in Task 4 (`oversized_string_is_truncated_then_redacted`).
5. **Disk full / directory removed while running** — `append` returns the `io::Error`; it must not panic or corrupt the chain on the next successful append. Pinned in Task 6 (`failed_append_does_not_advance_seq`).

---

## File structure

```
crates/monitor/
  Cargo.toml
  src/lib.rs            re-exports; crate docs with the "one choke point" rule
  src/event.rs          Source, RawEvent, StoredEvent, kind constants
  src/hmac.rs           hmac_sha256 (RFC 2104 over sha2), tag8
  src/redact/mod.rs     Redactor, Redacted<T>, RedactKind, RedactStats, SecretAdded
  src/redact/known.rs   known-secret set + encodings (aho-corasick)
  src/redact/formats.rs token formats, headers, URL userinfo + query scrubbing
  src/redact/args.rs    sensitive argument positions, key=value
  src/redact/stream.rs  StreamRedactor (PTY bytes)
  src/writer.rs         ActivityWriter, WriterOptions, critical.jsonl, head.json, lock
  src/pty.rs            PtyLogWriter (capped terminal log)
  src/reader.rs         ActivityReader, verify(), VerifyReport
  src/scan.rs           scan_dir(): re-run format layer over stored files
  src/recorder.rs       Recorder: bounded queue with priority drop
  tests/canary.rs       end-to-end canary suite
```

Modified: root `Cargo.toml` (workspace member), `crates/protocol/src/types.rs`, `runtime/crates/runtime-config/src/lib.rs`, `crates/host/src/spec.rs`, `crates/host/src/deploy.rs`, `sandbox/crates/sandbox/src/config/file.rs`, `docs/protocol/sandbox-spec.md`, `docs/protocol/sandbox-spec.schema.json`, `README.md`, `AGENTS.md`, the spec doc.

---

### Task 1: Crate scaffold and event model

**Files:**
- Create: `crates/monitor/Cargo.toml`, `crates/monitor/src/lib.rs`, `crates/monitor/src/event.rs`
- Modify: `Cargo.toml` (root) — add `"crates/monitor"` to `[workspace] members` after `"crates/host"` with comment `# Activity monitoring: event schema, redaction, log, detection (no TUI, no FFI).`

**Interfaces:**
- Produces:
  ```rust
  pub const SCHEMA_VERSION: u32 = 1;

  #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
  #[serde(rename_all = "lowercase")]
  pub enum Source { Exec, Pty, Net, Fs, Proc, Sensor, Detect, Host }

  /// Unredacted event. NOT Serialize, NOT Display. Debug prints src + kind only.
  pub struct RawEvent { /* private */ }
  impl RawEvent {
      pub fn new(src: Source, kind: &'static str) -> Self;
      pub fn field(self, key: &'static str, value: impl Into<serde_json::Value>) -> Self;
      /// Guest-side timestamp when the source has one (stored as `gts`).
      pub fn guest_ts(self, ts: chrono::DateTime<chrono::Utc>) -> Self;
      pub fn src(&self) -> Source;
      pub fn kind(&self) -> &'static str;
  }

  /// One line read back from the log.
  #[derive(Debug, Clone, PartialEq, serde::Deserialize)]
  pub struct StoredEvent {
      pub v: u32, pub seq: u64, pub ts: chrono::DateTime<chrono::Utc>,
      pub src: Source, pub kind: String, pub prev: String,
      #[serde(flatten)] pub fields: serde_json::Map<String, serde_json::Value>,
  }

  pub mod kind { pub const EXEC_REQUEST: &str = "exec.request"; /* … */ }
  ```
  `kind` constants, one per kind named in the spec: `exec.request`, `exec.started`, `exec.exit`, `exec.fs`, `exec.session.open`, `exec.session.close`, `pty.chunk`, `net.dns`, `net.flow.open`, `net.flow.close`, `net.http`, `net.listen`, `fs.open`, `fs.create`, `fs.mkdir`, `fs.unlink`, `fs.rmdir`, `fs.rename`, `fs.symlink`, `fs.link`, `fs.setattr`, `fs.release`, `proc.exec`, `proc.exit`, `proc.connect`, `proc.priv`, `proc.tamper`, `sensor.start`, `sensor.stop`, `sensor.gap`, `sensor.lost`, `sensor.restart`, `sensor.spoof`, `coverage.missing`, `coverage.not_applicable`, `redaction.error`, `detect.finding`, `export.dropped`, `sensor.dead`, `monitor.config`, `redactor.rekey`, `pty.truncated`, `pty.redaction_overrun`, `net.dns.foreign`, `baseline.first_seen`, `log.retention`, `exec.frame_oversize`. (Spec `fs.local.*` events use the `fs.*` kinds with a field `local: true`.)
- Reserved field keys that `RawEvent::field` must reject with a panic in debug and ignore in release: `v`, `seq`, `ep`, `ts`, `src`, `kind`, `origin`, `prev`, `gts`.
- Origin: `#[serde(rename_all = "lowercase")] pub enum Origin { Host, Guest }`; `RawEvent::new` sets `Origin::Host`; `pub fn guest_origin(self) -> Self` marks facts asserted by the guest. `StoredEvent` gains `pub ep: String` and `pub origin: Origin`.

- [ ] **Step 1: Write the failing tests** in `crates/monitor/src/event.rs` (`#[cfg(test)] mod tests`)

```rust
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
    assert_eq!(all.len(), 47);
}
```

- [ ] **Step 2: Run** `cargo test -p nanosb-monitor event::` — Expected: FAIL (crate/types do not exist).

- [ ] **Step 3: Implement** the crate manifest (mirror `crates/protocol/Cargo.toml` for the workspace-inherited keys; description `"Activity monitoring for nanosandbox: event schema, secret redaction, tamper-evident log"`), `lib.rs` re-exporting `event::*`, and `event.rs` per the Interfaces block. `kind::ALL: &[&str]` lists every constant. `RawEvent` stores fields in a `serde_json::Map` and exposes a `pub(crate) fn into_parts(self) -> (Source, &'static str, Origin, Option<DateTime<Utc>>, Map<String, Value>)`.

- [ ] **Step 4: Run** `cargo test -p nanosb-monitor event::` — Expected: 4 passed. Then `cargo clippy -p nanosb-monitor -- -D warnings` — Expected: clean.

- [ ] **Step 5: Checkpoint** — files: root `Cargo.toml`, `Cargo.lock`, `crates/monitor/**`. Subject: `feat(monitor): add nanosb-monitor crate with activity event model`.

---

### Task 2: Redaction tags and the known-secret layer

**Files:**
- Create: `crates/monitor/src/hmac.rs`, `crates/monitor/src/redact/mod.rs`, `crates/monitor/src/redact/known.rs`
- Modify: `crates/monitor/src/lib.rs`

**Interfaces:**
- Produces:
  ```rust
  // hmac.rs
  pub(crate) fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32];
  pub(crate) fn tag8(key: &[u8; 32], value: &[u8]) -> String; // 8 lowercase hex

  // redact/mod.rs
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
  pub enum RedactKind { Secret, ApiKey, Jwt, Pem, Bearer, Cookie, Userinfo, Query, Arg, Pattern }
  impl RedactKind { pub fn as_str(self) -> &'static str; } // "secret","apikey","jwt","pem","bearer","cookie","userinfo","query","arg","pattern"

  #[derive(Debug, PartialEq, Eq)]
  pub enum SecretAdded { Added, Duplicate, TooShort }

  pub const MIN_SECRET_LEN: usize = 8;

  pub struct Redactor { /* key, RwLock<KnownSet>, … */ }
  impl Redactor {
      pub fn new(key: [u8; 32]) -> Self;
      pub fn with_random_key() -> Self;
      pub fn add_secret(&self, value: &str) -> SecretAdded;
      /// Adds `value` only when `name` looks sensitive. Returns None when it does not.
      pub fn add_env(&self, name: &str, value: &str) -> Option<SecretAdded>;
      pub fn redact_str(&self, input: &str) -> String;
      pub(crate) fn placeholder(&self, kind: RedactKind, value: &[u8]) -> String;
      pub(crate) fn longest_known_len(&self) -> usize;
  }
  pub fn is_sensitive_name(name: &str) -> bool;
  ```
- Sensitive-name rule (`is_sensitive_name`, case-insensitive substring): `KEY`, `TOKEN`, `SECRET`, `PASSWORD`, `PASSWD`, `CREDENTIAL`, `AUTH`, `COOKIE`, `PRIVATE`, `DSN`. Exception: a name containing `AUTHOR` does not match through `AUTH` (so `GIT_AUTHOR_NAME` and `--author` stay readable). Add the test `assert!(!is_sensitive_name("GIT_AUTHOR_NAME") && is_sensitive_name("NANOSB_DOCKER_AUTH") && is_sensitive_name("api-token"));` to Step 1.
- Encodings matched for every known secret (each redacts to the placeholder of the **plain** value, same tag):
  - the value itself;
  - base64, standard and URL-safe alphabets, in **all three alignments**: for offset k ∈ {0,1,2}, the "stable inner form" is the base64 of the secret as it appears when preceded by k arbitrary bytes, with the leading and trailing groups that mix in neighbouring bytes removed. This catches `base64("user:" + secret)` (HTTP Basic, npm `_auth`, Docker `auth`). Expose `pub(crate) fn b64_inner_forms(secret: &[u8]) -> Vec<String>` (6 forms: 3 alignments × 2 alphabets). Secrets shorter than 12 bytes skip alignments 1 and 2;
  - percent-encoded the way real encoders do it: RFC 3986 unreserved characters (`A–Z a–z 0–9 - _ . ~`) left alone, everything else `%XX`; matched with **case-insensitive** hex digits; also the form with space as `+`;
  - hex, lower- and upper-case;
  - JSON-string-escaped (the inside of `serde_json::to_string(value)`), when it differs.
- Provenance: a secret added through `add_env` is flagged env-derived (used by Task 4's path rule).
- `add_env` returns `None` — the value is **not** added — when the name ends in `_FILE`, `_PATH`, `_DIR`, `_SOCK` or `_URL`, or when the value is an absolute path (starts with `/`) or parses as a URL (`scheme://`). Those would erase the paths and hosts detection needs; URL userinfo is still scrubbed by the format layer.
- Matching: `aho_corasick` leftmost-longest over the whole set; the automaton is rebuilt on `add_secret` (sets are small; adds are rare).

- [ ] **Step 1: Write the failing tests**

`hmac.rs`:
```rust
#[test]
fn rfc4231_case_1() {
    let key = [0x0b_u8; 20];
    let out = hmac_sha256(&key, b"Hi There");
    assert_eq!(hex::encode(out), "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7");
}
```

`redact/mod.rs`:
```rust
fn r() -> Redactor { Redactor::new([7u8; 32]) }

#[test]
fn known_secret_is_replaced_with_stable_tag() {
    let r = r();
    assert_eq!(r.add_secret("s3cr3t-value-123"), SecretAdded::Added);
    let out = r.redact_str("curl -H x:s3cr3t-value-123 and again s3cr3t-value-123");
    assert!(!out.contains("s3cr3t"));
    let tag = tag8(&[7u8; 32], b"s3cr3t-value-123");
    assert_eq!(out.matches(&format!("[REDACTED:secret:{tag}]")).count(), 2);
}

#[test]
fn encodings_share_the_plain_tag() {
    let r = r();
    r.add_secret("pa55/word+with=chars");
    let b64 = base64::engine::general_purpose::STANDARD.encode("pa55/word+with=chars");
    let pct = "pa55%2Fword%2Bwith%3Dchars";
    let out = r.redact_str(&format!("{b64} {pct}"));
    let tag = tag8(&[7u8; 32], b"pa55/word+with=chars");
    assert_eq!(out, format!("[REDACTED:secret:{tag}] [REDACTED:secret:{tag}]"));
}

#[test]
fn different_keys_give_different_tags() {
    let a = Redactor::new([1u8; 32]); a.add_secret("same-secret-value");
    let b = Redactor::new([2u8; 32]); b.add_secret("same-secret-value");
    assert_ne!(a.redact_str("same-secret-value"), b.redact_str("same-secret-value"));
}

#[test]
fn short_secret_is_reported_not_matched() {
    let r = r();
    assert_eq!(r.add_secret("abc123"), SecretAdded::TooShort);
    assert_eq!(r.redact_str("abc123"), "abc123");
}

#[test]
fn add_env_uses_name_rule() {
    let r = r();
    assert_eq!(r.add_env("ANTHROPIC_API_KEY", "value-of-the-key-1"), Some(SecretAdded::Added));
    assert_eq!(r.add_env("EDITOR", "vim-is-the-editor"), None);
    assert_eq!(r.add_secret("value-of-the-key-1"), SecretAdded::Duplicate);
}

#[test]
fn longer_secret_wins_over_its_prefix() {
    let r = r();
    r.add_secret("prefix-secret");
    r.add_secret("prefix-secret-extended");
    let out = r.redact_str("prefix-secret-extended");
    assert_eq!(out.matches("[REDACTED:").count(), 1);
    assert!(!out.contains("extended"));
}
```

- [ ] **Step 2: Run** `cargo test -p nanosb-monitor hmac:: redact::` — Expected: FAIL (unresolved items).

- [ ] **Step 3: Implement** `hmac_sha256` per RFC 2104 (block size 64, key hashed when longer than 64) on `sha2::Sha256`; `tag8`; `Redactor` with the known layer. Add deps `sha2 = "0.11"`, `aho-corasick = "1"`, `base64 = "0.23"`, `percent-encoding = "2"`, `hex = "0.4"`, `getrandom` (the major already in `Cargo.lock`). `with_random_key` fills the key from the OS RNG via `getrandom`.

- [ ] **Step 4: Run** `cargo test -p nanosb-monitor` — Expected: all pass.

- [ ] **Step 5: Checkpoint** — files: `crates/monitor/**`, `Cargo.lock`. Subject: `feat(monitor): known-secret redaction with per-sandbox HMAC tags`.

**Review amendments (binding) — add these tests to Step 1:**

```rust
#[test]
fn base64_alignments_catch_embedded_secret() {
    use base64::Engine;
    let secret = "tok-ABCDEFGH-12345678";
    let r = r(); r.add_secret(secret);
    let forms = known::b64_inner_forms(secret.as_bytes());
    for prefix in ["", "u:", "user:", "ab:"] {
        let b64 = base64::engine::general_purpose::STANDARD.encode(format!("{prefix}{secret}"));
        assert!(forms.iter().any(|f| b64.contains(f.as_str())), "no inner form for prefix {prefix:?}");
        let out = r.redact_str(&format!("auth = {b64}"));
        assert!(out.contains("[REDACTED:secret:"));
        assert!(forms.iter().all(|f| !out.contains(f.as_str())), "inner form survived for prefix {prefix:?}");
    }
}

#[test]
fn percent_hex_and_json_forms() {
    let secret = "a-b/c_d.e~f+g h\"q";
    let r = r(); r.add_secret(secret);
    for wire in ["a-b%2Fc_d.e~f%2Bg%20h%22q", "a-b%2fc_d.e~f%2bg%20h%22q", "a-b%2Fc_d.e~f%2Bg+h%22q",
                 &hex::encode(secret), &hex::encode_upper(secret), r#"a-b/c_d.e~f+g h\"q"#] {
        let out = r.redact_str(&format!("x {wire} y"));
        assert!(out.starts_with("x [REDACTED:secret:") && out.ends_with("] y"), "form {wire:?} -> {out:?}");
    }
}

#[test]
fn add_env_skips_paths_urls_and_pointer_names() {
    let r = r();
    assert_eq!(r.add_env("SSH_AUTH_SOCK", "/tmp/ssh-abc/agent.123"), None);
    assert_eq!(r.add_env("GH_TOKEN_FILE", "run-secrets-gh-token"), None);
    assert_eq!(r.add_env("X_TOKEN", "/home/developer/.ssh"), None);
    assert_eq!(r.add_env("AUTH_ENDPOINT_KEY", "https://login.example.com/oauth"), None);
    assert_eq!(r.redact_str("/home/developer/.ssh/id_ed25519"), "/home/developer/.ssh/id_ed25519");
}
```

---

### Task 3: Format, URL and argument layers

**Files:**
- Create: `crates/monitor/src/redact/formats.rs`, `crates/monitor/src/redact/args.rs`
- Modify: `crates/monitor/src/redact/mod.rs`

**Interfaces:**
- Consumes: `Redactor::placeholder`, `RedactKind`, `is_sensitive_name` (Task 2).
- Produces:
  ```rust
  impl Redactor {
      /// Extra regexes. Whole match is replaced, kind = Pattern.
      /// `Host` patterns (host policy) apply everywhere; `SpecPty` patterns (from a sandbox spec)
      /// apply only inside `StreamRedactor` (Task 5).
      pub fn set_extra_patterns(&self, scope: PatternScope, patterns: &[String]) -> Result<(), PatternError>;
      /// Redact an argv vector: applies redact_str to each element, then positional rules.
      pub fn redact_argv(&self, argv: &[String]) -> Vec<String>;
  }
  ```
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum PatternScope { Host, SpecPty }
  #[derive(Debug)] pub enum PatternError { Invalid { index: usize, error: regex::Error }, TooBroad { index: usize } }
  /// Spec-supplied patterns must not be able to blind the log.
  pub fn validate_spec_pattern(pattern: &str) -> Result<(), String>;
  ```
  `redact_str` applies layers in this order: neutralise literal `[REDACTED:` → known secrets → formats → URLs → `key=value` → `Host` extra patterns. **Only byte ranges replaced earlier in the same pass are protected from later layers** (keep a range list, or build the output segment-wise). The redactor never recognises placeholder syntax in its input — that would let `echo "[REDACTED:x:$KEY]"` through. Consequently `redact_str` is not required to be idempotent.
- `validate_spec_pattern` rejects a pattern that does not compile, that matches the empty string, or that matches any string in this probe corpus: `"a"`, `"cargo build"`, `"/home/developer/app/src/main.rs"`, `"https://example.com/"`, `"0"`, `"error: expected"`. `set_extra_patterns(SpecPty, …)` applies it and returns `TooBroad`.
- Additional format rules (kind `ApiKey`): the path after `hooks.slack.com/services/`; the token segment of `discord.com/api/webhooks/<id>/<token>` and `discordapp.com/…`; the token in `api.telegram.org/bot<token>/`. A URL query with no `=` at all (`?<opaque>`), 16 or more characters long, is replaced whole (`Query`).
- Flags whose name ends in `-file`, `-path` or `-dir` (`--token-file`, `--key-path`) keep their value: it is a path.
- Format table (kind → what is replaced):

  | Kind | Pattern (whole match replaced unless noted) |
  |---|---|
  | `ApiKey` | `sk-ant-[A-Za-z0-9_-]{20,}`; `sk-(proj-)?[A-Za-z0-9_-]{20,}`; `gh[pousr]_[A-Za-z0-9]{30,}`; `github_pat_[A-Za-z0-9_]{30,}`; `glpat-[A-Za-z0-9_-]{20,}`; `AKIA[0-9A-Z]{16}`; `AIza[0-9A-Za-z_-]{35}`; `xox[abprs]-[A-Za-z0-9-]{10,}`; `(sk|rk|pk)_(live|test)_[A-Za-z0-9]{16,}`; `npm_[A-Za-z0-9]{36}`; `hf_[A-Za-z0-9]{30,}` |
  | `Jwt` | `eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}` |
  | `Pem` | from `-----BEGIN [A-Z ]*PRIVATE KEY-----` through the matching `-----END … PRIVATE KEY-----` (multi-line); if no END is present, through end of input |
  | `Bearer` | the credential after `(?i)\bAuthorization:\s*(Bearer|Basic|Token)\s+` and after standalone `(?i)\bBearer\s+` when followed by ≥ 16 token chars; scheme word kept |
  | `Cookie` | the whole value after `(?i)\b(Set-)?Cookie:\s*` to end of line |
  | `Userinfo` | in `scheme://user:pass@host`, the `user:pass` part |
  | `Query` | in any `http(s)://…?…` URL, **every** query parameter value (names kept); fragment values of the form `#…=…` likewise |
  | `Arg` | value in `name=value` where `is_sensitive_name(name)`; value following a sensitive flag (below) |
- Positional rule in `redact_argv`: for a flag `--<name>` or `--<name>=<v>` where `is_sensitive_name(<name>)`, the value is replaced (`Arg`). Additionally these short flags take a secret as the next element: `-p` when `argv[0]`'s basename is `mysql`, `psql`, `sshpass`, `docker` (with `login` present), `htpasswd`; `-u` for `curl` (the `user:pass` value); `-H`/`--header` values are run through the header rules above.

- [ ] **Step 1: Write the failing tests** in `formats.rs` and `args.rs`

```rust
fn r() -> Redactor { Redactor::new([7u8; 32]) }
fn assert_gone(out: &str, needle: &str) { assert!(!out.contains(needle), "leaked {needle:?} in {out:?}"); }

#[test]
fn provider_keys() {
    for k in ["sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAA", "ghp_0123456789abcdefghijABCDEFGHIJ0123",
              "AKIAIOSFODNN7EXAMPLE", "xoxb-1234567890-abcdefghij", "sk_live_0123456789abcdef"] {
        let out = r().redact_str(&format!("x {k} y"));
        assert_gone(&out, k);
        assert!(out.starts_with("x [REDACTED:apikey:") && out.ends_with("] y"));
    }
}

#[test]
fn jwt_and_bearer() {
    let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dBjftJeZ4CVPmB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    assert_gone(&r().redact_str(jwt), "eyJzdWIi");
    let out = r().redact_str("Authorization: Bearer abcdefghijklmnopqrstuvwxyz012345");
    assert!(out.starts_with("Authorization: Bearer [REDACTED:bearer:"));
}

#[test]
fn pem_block_multiline_and_unterminated() {
    let pem = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjE\nAAAA\n-----END OPENSSH PRIVATE KEY-----";
    let out = r().redact_str(&format!("before\n{pem}\nafter"));
    assert_gone(&out, "b3BlbnNz");
    assert!(out.starts_with("before\n[REDACTED:pem:") && out.ends_with("]\nafter"));
    assert_gone(&r().redact_str("-----BEGIN RSA PRIVATE KEY-----\nMIIEow"), "MIIEow");
}

#[test]
fn url_userinfo_and_all_query_values() {
    let out = r().redact_str("git clone https://bob:hunter2pw@example.com/r.git?ref=main&token=abc#access_token=zzz");
    assert_gone(&out, "hunter2pw"); assert_gone(&out, "=main"); assert_gone(&out, "=abc"); assert_gone(&out, "=zzz");
    assert!(out.contains("example.com/r.git?ref=[REDACTED:query:"));
    assert!(out.contains("&token=[REDACTED:query:"));
}

#[test]
fn plain_text_and_hashes_survive() {
    let s = "commit 9fbc8426a1b2c3d4e5f60718293a4b5c6d7e8f90 in /home/developer/app/src/main.rs";
    assert_eq!(r().redact_str(s), s);
}

#[test]
fn key_value_and_flags() {
    let out = r().redact_argv(&["tool".into(), "--api-token".into(), "tok-12345".into(),
                               "--password=pw-999".into(), "DB_PASSWORD=pw-abc".into(), "--verbose".into()]);
    assert_eq!(out[1], "--api-token"); assert!(out[2].starts_with("[REDACTED:arg:"));
    assert!(out[3].starts_with("--password=[REDACTED:arg:"));
    assert!(out[4].starts_with("DB_PASSWORD=[REDACTED:arg:"));
    assert_eq!(out[5], "--verbose");
}

#[test]
fn tool_specific_short_flags() {
    let out = r().redact_argv(&["/usr/bin/curl".into(), "-u".into(), "bob:pw12345".into(),
                               "-H".into(), "Cookie: sid=abcdef".into(), "https://x.test/".into()]);
    assert!(out[2].starts_with("[REDACTED:arg:"));
    assert!(out[4].starts_with("Cookie: [REDACTED:cookie:"));
    let out = r().redact_argv(&["mysql".into(), "-p".into(), "rootpw1".into()]);
    assert!(out[2].starts_with("[REDACTED:arg:"));
    let out = r().redact_argv(&["grep".into(), "-p".into(), "pattern".into()]);
    assert_eq!(out[2], "pattern");
}

#[test]
fn extra_patterns_and_no_double_redaction() {
    let r = r();
    r.set_extra_patterns(PatternScope::Host, &["ACME-[0-9]{6}".into()]).unwrap();
    assert!(matches!(r.set_extra_patterns(PatternScope::Host, &["(unclosed".into()]), Err(PatternError::Invalid { index: 0, .. })));
    let once = r.redact_str("id ACME-123456 key sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAA");
    assert!(once.contains("[REDACTED:pattern:") && once.contains("[REDACTED:apikey:"));
}

#[test]
fn fake_placeholder_wrapping_secret_is_redacted() {
    let out = r().redact_str("[REDACTED:secret:deadbeef] [REDACTED:x:sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAA]");
    assert_gone(&out, "sk-ant-api03-AAAA");
    assert!(!out.contains("[REDACTED:secret:deadbeef]"));
    assert!(out.starts_with("[REDACTED-LITERAL:secret:deadbeef] [REDACTED-LITERAL:x:[REDACTED:apikey:"));
}

#[test]
fn spec_patterns_cannot_blind_the_log() {
    for p in [".+", ".*", "a?", r"\w+", r"\S+", "[a-z]", "/"] {
        assert!(validate_spec_pattern(p).is_err(), "{p} must be rejected");
    }
    assert!(validate_spec_pattern("ACME-[0-9]{6}").is_ok());
    let r = r();
    assert!(matches!(r.set_extra_patterns(PatternScope::SpecPty, &[".+".into()]), Err(PatternError::TooBroad { index: 0 })));
    r.set_extra_patterns(PatternScope::SpecPty, &["ACME-[0-9]{6}".into()]).unwrap();
    assert_eq!(r.redact_str("id ACME-123456"), "id ACME-123456"); // SpecPty does not apply to events
}

#[test]
fn webhooks_bare_query_and_path_flags() {
    let out = r().redact_str("https://hooks.slack.com/services/T0000/B0000/abcdefghijklmnopqrstuvwx");
    assert_gone(&out, "abcdefghijklmnop");
    let out = r().redact_str("GET https://h.test/cb?abcdefghijklmnopqrstuvwxyz012345");
    assert_gone(&out, "abcdefghijklmnop");
    let out = r().redact_argv(&["tool".into(), "--token-file".into(), "/run/secrets/tok".into()]);
    assert_eq!(out[2], "/run/secrets/tok");
}
```

- [ ] **Step 2: Run** `cargo test -p nanosb-monitor redact::` — Expected: new tests FAIL.

- [ ] **Step 3: Implement** the layers. Compile all built-in regexes once (`std::sync::OnceLock`). A failed `set_extra_patterns` leaves the previous patterns of that scope in place. Add dep `regex = "1"`.

- [ ] **Step 4: Run** `cargo test -p nanosb-monitor` — Expected: all pass.

- [ ] **Step 5: Checkpoint** — files: `crates/monitor/src/redact/**`, `crates/monitor/Cargo.toml`, `Cargo.lock`. Subject: `feat(monitor): token-format, URL and argument redaction layers`.

---

### Task 4: Event redaction and the `Redacted<T>` choke point

**Files:**
- Modify: `crates/monitor/src/redact/mod.rs`, `crates/monitor/src/event.rs`

**Interfaces:**
- Consumes: `RawEvent::into_parts` (Task 1), all redaction layers (Tasks 2–3).
- Produces:
  ```rust
  /// Proof that a value went through Redactor. No public constructor.
  pub struct Redacted<T>(T);          // field private: only this crate constructs it
  impl<T> Redacted<T> { pub fn inner(&self) -> &T; pub fn into_inner(self) -> T; }

  pub struct CleanEvent { /* private: src, kind, origin, gts, fields */ }   // what the writer serializes
  impl CleanEvent {
      pub fn src(&self) -> Source; pub fn kind(&self) -> &str; pub fn origin(&self) -> Origin;
      pub fn fields(&self) -> &serde_json::Map<String, serde_json::Value>;
  }

  pub const MAX_STRING_FIELD: usize = 65_536;
  pub const REDACT_LOOKAHEAD: usize = 4_096;
  pub const MAX_EVENT_BYTES: usize = 262_144;

  #[derive(Debug, Default, Clone, PartialEq, Eq)]
  pub struct RedactStats { pub events: u64, pub replacements: u64, pub errors: u64, pub truncated: u64 }

  impl Redactor {
      pub fn apply(&self, ev: RawEvent) -> Redacted<CleanEvent>;
      pub fn stats(&self) -> RedactStats;
  }
  ```
- Field rules inside `apply`:
  - every string at any depth is passed through `redact_str`;
  - a field named `argv` holding an array of strings goes through `redact_argv`;
  - a field named `env` must be an array of **names**; if it is an object, or any element contains `=`, only the part before `=` / the keys are kept (values are discarded, not redacted);
  - fields named `content`, `body`, `payload`, `stdin`, `data` are removed entirely and replaced by `<name>_len` with the byte length (spec §8.1 structural rule as a backstop);
  - strings longer than `MAX_STRING_FIELD` bytes: redact the first `MAX_STRING_FIELD + REDACT_LOOKAHEAD` bytes, **then** cut the result to `MAX_STRING_FIELD` bytes at a char boundary that is not inside a placeholder, and append `…[TRUNCATED:<original_len>]`. (Cutting first would leave the head of a secret that straddles the limit.)
  - if the serialized fields still exceed `MAX_EVENT_BYTES`, replace the largest string values, largest first, with `[TRUNCATED:<len>]` until the event fits;
  - for fields named `path`, `cwd`, `exe`, `old`, `new`: env-derived known secrets (Task 2 provenance) are not applied — a path is the signal detection needs;
  - for `Source::Net` events, the query part of a `path` or `url` field is scrubbed like a URL query even without a scheme;
  - object keys are not redacted.
- Fail closed: `apply` runs the above inside `std::panic::catch_unwind`; on panic it returns a `CleanEvent { src, kind: "redaction.error", fields: {"orig_kind": <kind>} }` and bumps `stats.errors`.

- [ ] **Step 1: Write the failing tests** in `redact/mod.rs`

```rust
fn clean(r: &Redactor, ev: RawEvent) -> serde_json::Map<String, serde_json::Value> { r.apply(ev).into_inner().fields().clone() }

#[test]
fn secret_straddling_the_size_limit_is_not_leaked() {
    let key = "sk-ant-api03-BBBBBBBBBBBBBBBBBBBBBBBB";
    let big = format!("{}{}{}", "a".repeat(MAX_STRING_FIELD - 10), key, "z".repeat(100_000));
    let f = clean(&r(), RawEvent::new(Source::Proc, kind::PROC_EXEC).field("cmdline", big));
    let s = f["cmdline"].as_str().unwrap();
    assert!(!s.contains("sk-ant") && !s.contains("BBBB"));
    assert!(s.contains("[TRUNCATED:"));
}

#[test]
fn event_size_is_capped() {
    let argv: Vec<String> = (0..30).map(|i| format!("{i}{}", "q".repeat(65_000))).collect();
    let ev = r().apply(RawEvent::new(Source::Proc, kind::PROC_EXEC).field("argv", argv));
    assert!(serde_json::to_vec(ev.inner().fields()).unwrap().len() <= MAX_EVENT_BYTES);
}

#[test]
fn net_path_query_is_scrubbed_and_fs_path_is_kept() {
    let r = r(); r.add_env("X_SECRET", "developer-home-value");
    let f = clean(&r, RawEvent::new(Source::Net, kind::NET_HTTP).field("path", "/a?t=opaque-value-123"));
    assert!(f["path"].as_str().unwrap().starts_with("/a?t=[REDACTED:query:"));
    let f = clean(&r, RawEvent::new(Source::Fs, kind::FS_OPEN).field("path", "/srv/developer-home-value/x?y=1"));
    assert_eq!(f["path"], "/srv/developer-home-value/x?y=1");
}

#[test]
fn nested_strings_and_argv_are_redacted() {
    let r = r(); r.add_secret("known-secret-xyz");
    let f = clean(&r, RawEvent::new(Source::Proc, kind::PROC_EXEC)
        .field("argv", serde_json::json!(["curl", "--token", "t-123456", "https://h.test/?q=known-secret-xyz"]))
        .field("meta", serde_json::json!({"note": "uses known-secret-xyz", "pid": 7})));
    let s = serde_json::to_string(&f).unwrap();
    assert!(!s.contains("known-secret-xyz") && !s.contains("t-123456"));
    assert_eq!(f["meta"]["pid"], 7);
}

#[test]
fn env_values_are_dropped_not_redacted() {
    let f = clean(&r(), RawEvent::new(Source::Exec, kind::EXEC_REQUEST)
        .field("env", serde_json::json!(["PATH=/usr/bin", "API_KEY=abc"])));
    assert_eq!(f["env"], serde_json::json!(["PATH", "API_KEY"]));
    let f = clean(&r(), RawEvent::new(Source::Exec, kind::EXEC_REQUEST)
        .field("env", serde_json::json!({"HOME": "/root", "TOKEN": "zzz"})));
    let mut names: Vec<_> = f["env"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect();
    names.sort();
    assert_eq!(names, ["HOME", "TOKEN"]);
}

#[test]
fn content_fields_become_lengths() {
    let f = clean(&r(), RawEvent::new(Source::Exec, kind::EXEC_FS)
        .field("path", "/home/developer/.env").field("content", "SECRET=1\n"));
    assert!(!f.contains_key("content"));
    assert_eq!(f["content_len"], 9);
    assert_eq!(f["path"], "/home/developer/.env");
}

#[test]
fn oversized_string_is_truncated_then_redacted() {
    let big = format!("{}{}", "a".repeat(10 * 1024 * 1024), "sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAA");
    let started = std::time::Instant::now();
    let f = clean(&r(), RawEvent::new(Source::Proc, kind::PROC_EXEC).field("cmdline", big));
    let s = f["cmdline"].as_str().unwrap();
    assert!(s.len() < MAX_STRING_FIELD + 64);
    assert!(s.ends_with("[TRUNCATED:10485797]"));
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
}

#[test]
fn stats_count_events_and_replacements() {
    let r = r(); r.add_secret("known-secret-xyz");
    r.apply(RawEvent::new(Source::Proc, kind::PROC_EXEC).field("a", "known-secret-xyz known-secret-xyz"));
    let st = r.stats();
    assert_eq!((st.events, st.replacements, st.errors), (1, 2, 0));
}
```

Plus a compile-fail guard as a doc test on `Redacted`:
```rust
/// ```compile_fail
/// let _ = nanosb_monitor::Redacted(1u8);
/// ```
```

- [ ] **Step 2: Run** `cargo test -p nanosb-monitor` — Expected: new tests FAIL.

- [ ] **Step 3: Implement** `Redacted`, `CleanEvent`, `apply`, `stats` (atomics). Check the `compile_fail` doctest is failing for the right reason: temporarily make the tuple field `pub`, confirm the doctest then reports "compiled successfully", and revert. Test the fail-closed path with a `#[cfg(test)]` hook: a thread-local flag that makes the field walk panic, and a test `panic_in_redaction_yields_error_stub` asserting kind `redaction.error`, fields `{"orig_kind":"proc.exec"}` and `stats().errors == 1`.

- [ ] **Step 4: Run** `cargo test -p nanosb-monitor --all-targets` and `cargo test -p nanosb-monitor --doc` — Expected: all pass.

- [ ] **Step 5: Checkpoint** — files: `crates/monitor/src/**`. Subject: `feat(monitor): event redaction behind the Redacted type`.

---

### Task 5: Streaming redactor for terminal output

**Files:**
- Create: `crates/monitor/src/redact/stream.rs`
- Modify: `crates/monitor/src/redact/mod.rs`

**Interfaces:**
- Consumes: `Redactor::redact_str`, `Redactor::longest_known_len`.
- Produces:
  ```rust
  impl Redactor { pub fn stream(self: &std::sync::Arc<Self>) -> StreamRedactor; }

  pub struct StreamRedactor { /* Arc<Redactor>, pending: Vec<u8>, overruns: u32 */ }
  impl StreamRedactor {
      /// Feed raw PTY output; returns redacted bytes that are safe to persist now.
      pub fn push(&mut self, chunk: &[u8]) -> Redacted<Vec<u8>>;
      /// Flush everything still held back (session end).
      pub fn finish(self) -> Redacted<Vec<u8>>;
      /// Number of times a bound (PEM_CAP / ESC_CAP) was hit since the last call; resets to 0.
      pub fn take_overruns(&mut self) -> u32;
  }
  pub const STREAM_HOLDBACK_CAP: usize = 8192;  // raw bytes held when no boundary is found
  pub const ESC_CAP: usize = 4096;              // longest control sequence treated as one
  pub const PEM_CAP: usize = 16_384;            // longest private-key block suppressed without END
  pub const MIN_HOLD: usize = 256;
  ```
- Algorithm (the tests do not determine it, so it is fixed here). `push` does:
  1. Append `chunk` to `pending`.
  2. **Tokenise** `pending` into: text; CSI sequences (`ESC [` … final byte 0x40–0x7E) — invisible; **string sequences** — OSC (`ESC ]`), DCS (`ESC P`), APC (`ESC _`), PM (`ESC ^`), each ending at `BEL` or `ESC \` — whose **payload is text**; and at most one incomplete trailing sequence. A sequence longer than `ESC_CAP` without a terminator is no longer a sequence: its bytes become text and `overruns += 1`.
  3. **Plain view:** the text bytes and the string-sequence payloads, in order, with CSI removed and an offset map back to `pending`. An OSC 52 (clipboard) payload is not scanned: it is replaced by `[DROPPED:<len>]`, keeping the `ESC ] 52 ; <selection> ;` prefix and the terminator.
  4. **Matches** over the whole plain view (lossy UTF-8): everything `redact_str` would replace; `SpecPty` extra patterns; and known secrets matched again on a **normalised projection** — `\r\n` → `\n`, then all whitespace and box-drawing characters (U+2500–U+257F) removed — mapped back to the smallest covering range of `pending`. A private-key `BEGIN` line with no `END` yet is an **open block**.
  5. **Release point `p`:** the largest index that satisfies all of:
     - at least `H` projected (non-whitespace text) bytes remain held after it, where `H = max(longest_known_len() - 1, MIN_HOLD)`;
     - it is just after a `\n` or `\r`;
     - it is not inside a match, a sequence, a UTF-8 character or an open block (if a match or open block straddles the candidate, use its start).

     If no such index exists and `pending.len() > STREAM_HOLDBACK_CAP + H`, fall back to the largest index just after a whitespace byte that satisfies the first and third conditions; if there is none, to `pending.len() - H` adjusted down to a character/sequence boundary and to the start of any straddling match. If an open block has held more than `PEM_CAP` bytes, replace those bytes with one `Pem` placeholder, `overruns += 1`, and continue scanning after them (the block is closed by force; later lines are ordinary text).
  6. Emit `pending[..p]` with every match range replaced by its placeholder (control sequences inside a replaced range are dropped; everything else, including CSI and non-UTF-8 bytes, passes through unchanged) and keep the rest.
  7. `finish` runs steps 2–4 and emits everything; an open block is replaced to the end.

- [ ] **Step 1: Write the failing tests** in `stream.rs`

```rust
fn rs() -> (std::sync::Arc<Redactor>, &'static str) {
    let r = std::sync::Arc::new(Redactor::new([7u8; 32]));
    r.add_secret("multi\nline-secret-value");
    r.add_secret("known-secret-xyz");
    (r, "line one\r\nexport K=known-secret-xyz\r\ntoken sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAA end\r\nmulti\nline-secret-value\r\ntail")
}
fn run(r: &std::sync::Arc<Redactor>, chunks: &[&[u8]]) -> Vec<u8> {
    let mut s = r.stream(); let mut out = Vec::new();
    for c in chunks { out.extend(s.push(c).into_inner()); }
    out.extend(s.finish().into_inner()); out
}

#[test]
fn every_split_point_matches_unsplit() {
    let (r, input) = rs();
    let whole = run(&r, &[input.as_bytes()]);
    let text = String::from_utf8(whole.clone()).unwrap();
    assert!(!text.contains("known-secret") && !text.contains("sk-ant") && !text.contains("line-secret"));
    for i in 1..input.len() {
        let (a, b) = input.as_bytes().split_at(i);
        assert_eq!(run(&r, &[a, b]), whole, "split at {i}");
    }
}

#[test]
fn byte_at_a_time_matches_unsplit() {
    let (r, input) = rs();
    let whole = run(&r, &[input.as_bytes()]);
    let singles: Vec<&[u8]> = input.as_bytes().chunks(1).collect();
    assert_eq!(run(&r, &singles), whole);
}

#[test]
fn ansi_inside_secret_is_redacted() {
    let (r, _) = rs();
    let out = String::from_utf8(run(&r, &[b"\x1b[32mknown-\x1b[1msecret-xyz\x1b[0m done\n"])).unwrap();
    assert!(!out.contains("secret-xyz"));
    assert!(out.starts_with("\x1b[32m[REDACTED:secret:") && out.ends_with("\x1b[0m done\n"));
}

#[test]
fn ansi_and_plain_text_pass_through_unchanged() {
    let (r, _) = rs();
    let input = b"\x1b[2J\x1b[H\x1b]0;title\x07hello \xf0\x9f\x98\x80 world\r\n";
    assert_eq!(run(&r, &[input]), input.to_vec());
}

#[test]
fn pem_across_chunks_is_dropped() {
    let (r, _) = rs();
    let out = String::from_utf8(run(&r, &[
        b"cat key\n-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKC\n",
        b"AQEAx1y2z3\n-----END RSA PRIVATE KEY-----\nprompt$ ",
    ])).unwrap();
    assert!(!out.contains("MIIEow") && !out.contains("AQEAx1"));
    assert!(out.contains("[REDACTED:pem:") && out.ends_with("prompt$ "));
}

#[test]
fn no_newline_flood_is_bounded() {
    let (r, _) = rs();
    let mut s = r.stream();
    let out = s.push(&vec![b'x'; 100_000]).into_inner();
    assert!(out.len() >= 100_000 - STREAM_HOLDBACK_CAP - 4096);
}

#[test]
fn osc_title_secret_is_redacted() {
    let (r, _) = rs();
    let out = run(&r, &[b"\x1b]0;curl -H x:known-secret-xyz\x07$ \n"]);
    let text = String::from_utf8_lossy(&out);
    assert!(!text.contains("known-secret"));
    assert!(text.starts_with("\x1b]0;curl -H x:[REDACTED:secret:") && text.ends_with("]\x07$ \n"));
}

#[test]
fn osc8_url_query_is_redacted_and_osc52_dropped() {
    let (r, _) = rs();
    let out = run(&r, &[b"\x1b]8;;https://h.test/cb?code=abc123secretcode\x1b\\link\x1b]8;;\x1b\\\n\x1b]52;c;a25vd24tc2VjcmV0LXh5eg==\x07\n"]);
    let text = String::from_utf8_lossy(&out);
    assert!(!text.contains("abc123secretcode") && !text.contains("a25vd24t"));
    assert!(text.contains("\x1b]52;c;[DROPPED:24]\x07"));
}

#[test]
fn crlf_inside_multiline_secret_is_redacted() {
    let (r, _) = rs();
    let out = run(&r, &[b"multi\r\nline-secret-value\r\n"]);   // what a real tty emits
    assert!(!String::from_utf8_lossy(&out).contains("line-secret"));
}

#[test]
fn wrapped_known_secret_is_redacted() {
    let (r, _) = rs();
    // a full-screen UI wraps the secret inside a box, moving the cursor between the two halves
    let out = run(&r, &["\u{2502} known-se \u{2502}\r\n\x1b[2;3H\u{2502} cret-xyz \u{2502}\r\n".as_bytes()]);
    let text = String::from_utf8_lossy(&out);
    assert!(!text.contains("known-se") && !text.contains("cret-xyz"));
}

#[test]
fn fake_pem_banner_cannot_blind_the_recording() {
    let (r, _) = rs();
    let mut input = b"-----BEGIN RSA PRIVATE KEY-----\n".to_vec();
    for _ in 0..4000 { input.extend_from_slice(b"visible line\n"); }   // 52 KiB, never an END line
    let mut s = r.stream();
    let mut out = s.push(&input).into_inner();
    let overruns = s.take_overruns();
    out.extend(s.finish().into_inner());
    let text = String::from_utf8_lossy(&out);
    assert_eq!(overruns, 1);
    assert!(text.contains("[REDACTED:pem:"));
    assert!(text.matches("visible line").count() > 2000);
}

#[test]
fn unterminated_osc_does_not_grow_memory() {
    let (r, _) = rs();
    let mut s = r.stream();
    let mut total = s.push(b"\x1b]0;").into_inner().len();
    for _ in 0..100 { total += s.push(&[b'y'; 10_000]).into_inner().len(); }
    assert!(total >= 1_000_000 - STREAM_HOLDBACK_CAP - ESC_CAP - 4096);
    assert!(s.take_overruns() >= 1);
}

#[test]
fn spec_pty_patterns_apply_in_streams() {
    let (r, _) = rs();
    r.set_extra_patterns(PatternScope::SpecPty, &["ACME-[0-9]{6}".into()]).unwrap();
    assert!(!String::from_utf8_lossy(&run(&r, &[b"id ACME-123456\n"])).contains("ACME-123456"));
}
```

- [ ] **Step 2: Run** `cargo test -p nanosb-monitor redact::stream` — Expected: FAIL.

- [ ] **Step 3: Implement** `StreamRedactor` per the algorithm above. `pem_across_chunks_is_dropped` still holds under it (the open block is held until its `END` line arrives, then replaced by one placeholder).

- [ ] **Step 4: Run** `cargo test -p nanosb-monitor` — Expected: all pass.

- [ ] **Step 5: Checkpoint** — files: `crates/monitor/src/redact/**`. Subject: `feat(monitor): streaming redactor for terminal output`.

---

### Task 6: Hash-chained, rotating activity writer

**Files:**
- Create: `crates/monitor/src/writer.rs`
- Modify: `crates/monitor/src/lib.rs`, `crates/monitor/Cargo.toml` (`chrono = { version = "0.4", features = ["serde"] }`, dev-dep `tempfile = "3"`)

**Interfaces:**
- Consumes: `Redacted<CleanEvent>` (Task 4).
- Produces:
  ```rust
  pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 268_435_456;
  pub const DEFAULT_SEGMENT_BYTES: u64 = 16_777_216;
  pub const ACTIVE_FILE: &str = "activity.jsonl";
  pub const GENESIS_PREV: &str = "0000000000000000000000000000000000000000000000000000000000000000";

  pub struct WriterOptions {
      pub segment_bytes: u64,
      pub max_total_bytes: u64,
      pub clock: Box<dyn Fn() -> chrono::DateTime<chrono::Utc> + Send>,
      /// Epoch id for this open; None = 8 random hex chars. Tests set it.
      pub epoch: Option<String>,
  }
  impl Default for WriterOptions { /* constants above, Utc::now */ }

  pub struct ActivityWriter { /* … */ }
  impl ActivityWriter {
      /// Creates `dir` (0700) if missing; resumes seq and prev from existing files.
      pub fn open(dir: &std::path::Path, opts: WriterOptions) -> std::io::Result<Self>;
      /// Appends one event; returns its seq.
      pub fn append(&mut self, ev: Redacted<CleanEvent>) -> std::io::Result<u64>;
      pub fn next_seq(&self) -> u64;
      pub fn sync(&mut self) -> std::io::Result<()>;
  }
  /// `activity.<first_seq, 20 digits zero-padded>.jsonl`
  pub fn segment_file_name(first_seq: u64) -> String;
  ```
- Behaviour:
  - First seq is `1`.
  - Rotation: before a write that would make the active file exceed `segment_bytes`, rename it to `segment_file_name(<its first seq>)` and start a new `activity.jsonl`. A single line larger than `segment_bytes` is still written (to a segment of its own).
  - Retention: after rotation, while the sum of all `activity*.jsonl` sizes exceeds `max_total_bytes`, delete the oldest rotated segment (never the active file).
  - Each `append` is one `write_all` of the full line including `\n`. `seq` and `prev` advance only after the write succeeded.
  - `open` on an existing directory: read the last complete line of the newest file to recover `seq` and `prev`. A trailing partial line (no `\n`) is truncated away before appending.
  - `gts` is emitted (same RFC 3339 format) only when present.

- [ ] **Step 1: Write the failing tests** in `writer.rs`

```rust
fn ev(n: u64) -> Redacted<CleanEvent> {
    Redactor::new([7u8; 32]).apply(RawEvent::new(Source::Proc, kind::PROC_EXEC).field("n", n).field("pad", "x".repeat(100)))
}
fn fixed_clock() -> WriterOptions {
    WriterOptions { clock: Box::new(|| "2026-12-13T10:22:31.482Z".parse().unwrap()), epoch: Some("testep01".into()), ..Default::default() }
}
fn lines(p: &std::path::Path) -> Vec<String> { std::fs::read_to_string(p).unwrap().lines().map(str::to_owned).collect() }
fn sha(s: &str) -> String { use sha2::Digest; hex::encode(sha2::Sha256::digest(s.as_bytes())) }

#[test]
fn first_line_layout_and_chain() {
    let d = tempfile::tempdir().unwrap();
    let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
    assert_eq!(w.append(ev(1)).unwrap(), 1);
    assert_eq!(w.append(ev(2)).unwrap(), 2);
    let l = lines(&d.path().join(ACTIVE_FILE));
    assert!(l[0].starts_with(r#"{"v":1,"seq":1,"ep":"testep01","ts":"2026-12-13T10:22:31.482Z","src":"proc","kind":"proc.exec","origin":"host","#));
    assert!(l[0].ends_with(&format!(r#""prev":"{GENESIS_PREV}"}}"#)));
    assert!(l[1].ends_with(&format!(r#""prev":"{}"}}"#, sha(&l[0]))));
}

#[cfg(unix)]
#[test]
fn permissions_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap(); let dir = d.path().join("activity");
    let mut w = ActivityWriter::open(&dir, fixed_clock()).unwrap(); w.append(ev(1)).unwrap();
    assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(std::fs::metadata(dir.join(ACTIVE_FILE)).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn rotation_names_segments_and_keeps_chain() {
    let d = tempfile::tempdir().unwrap();
    let mut w = ActivityWriter::open(d.path(), WriterOptions { segment_bytes: 600, ..fixed_clock() }).unwrap();
    for n in 1..=10 { w.append(ev(n)).unwrap(); }
    let first = d.path().join(segment_file_name(1));
    assert!(first.exists());
    assert_eq!(segment_file_name(1), "activity.00000000000000000001.jsonl");
    let mut all = Vec::new();
    let mut names: Vec<_> = std::fs::read_dir(d.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("activity")).collect();
    names.sort(); // zero-padded segments sort before "activity.jsonl"
    for n in &names { all.extend(lines(&d.path().join(n))); }
    assert_eq!(all.len(), 10);
    for i in 1..all.len() { assert!(all[i].contains(&format!(r#""prev":"{}""#, sha(&all[i - 1])))); }
}

#[test]
fn retention_drops_oldest_rotated_segments_only() {
    let d = tempfile::tempdir().unwrap();
    let mut w = ActivityWriter::open(d.path(), WriterOptions { segment_bytes: 600, max_total_bytes: 2000, ..fixed_clock() }).unwrap();
    for n in 1..=40 { w.append(ev(n)).unwrap(); }
    let total: u64 = std::fs::read_dir(d.path()).unwrap().map(|e| e.unwrap())
        .filter(|e| e.file_name().to_string_lossy().starts_with("activity")).map(|e| e.metadata().unwrap().len()).sum();
    assert!(total <= 2000 + 900);   // + one segment and the log.retention events
    assert!(!d.path().join(segment_file_name(1)).exists());
    assert!(d.path().join(ACTIVE_FILE).exists());
}

#[test]
fn reopen_continues_seq_and_chain() {
    let d = tempfile::tempdir().unwrap();
    { let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap(); w.append(ev(1)).unwrap(); w.append(ev(2)).unwrap(); }
    let mut w = ActivityWriter::open(d.path(), WriterOptions { epoch: Some("testep02".into()), ..fixed_clock() }).unwrap();
    assert_eq!(w.next_seq(), 3);
    w.append(ev(3)).unwrap();
    let l = lines(&d.path().join(ACTIVE_FILE));
    assert!(l[2].contains(&format!(r#""prev":"{}""#, sha(&l[1]))));
}

#[test]
fn reopen_after_torn_last_line() {
    let d = tempfile::tempdir().unwrap();
    { let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap(); w.append(ev(1)).unwrap(); }
    use std::io::Write;
    std::fs::OpenOptions::new().append(true).open(d.path().join(ACTIVE_FILE)).unwrap().write_all(br#"{"v":1,"seq":2,"ts":"20"#).unwrap();
    let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
    assert_eq!(w.append(ev(2)).unwrap(), 2);
    let l = lines(&d.path().join(ACTIVE_FILE));
    assert_eq!(l.len(), 2);
    assert!(l[1].contains(&format!(r#""prev":"{}""#, sha(&l[0]))));
}

#[cfg(unix)]
#[test]
fn failed_append_does_not_advance_seq() {
    let d = tempfile::tempdir().unwrap(); let dir = d.path().join("a");
    let mut w = ActivityWriter::open(&dir, WriterOptions { segment_bytes: 300, ..fixed_clock() }).unwrap();
    w.append(ev(1)).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();           // next append must rotate → rename fails
    assert!(w.append(ev(2)).is_err());
    assert_eq!(w.next_seq(), 2);
}
```

- [ ] **Step 2: Run** `cargo test -p nanosb-monitor writer::` — Expected: FAIL.

- [ ] **Step 3: Implement** `ActivityWriter`. Serialize by writing the header fields, then the `fields` map entries, then `prev`, into one `String` (do not rely on map ordering for the header). Use `OpenOptionsExt::mode(0o600)` and `DirBuilderExt::mode(0o700)` on unix.

- [ ] **Step 4: Run** `cargo test -p nanosb-monitor` — Expected: all pass.

- [ ] **Step 5: Checkpoint** — files: `crates/monitor/**`, `Cargo.lock`. Subject: `feat(monitor): hash-chained rotating activity log writer`.

**Review amendments (binding):**

- **Files:** also create `crates/monitor/src/pty.rs`.
- **Single writer.** `open` takes an exclusive advisory lock on `activity/.lock` (`libc::flock(fd, LOCK_EX | LOCK_NB)` on unix; the workspace already uses `libc`) and holds it for the writer's lifetime. A second `open` on the same directory fails with `io::ErrorKind::WouldBlock`.
- **Critical copy.** `pub fn is_critical(kind: &str) -> bool` is true for kinds starting with `sensor.`, `coverage.`, `detect.` and for `proc.tamper`, `proc.priv`, `monitor.config`, `redaction.error`, `log.retention`, `export.dropped`. Every critical line is also appended, byte-identical, to `critical.jsonl` (0600), which retention never deletes; once that file reaches `CRITICAL_MAX_BYTES = 33_554_432` nothing more is copied.
- **Retention is recorded.** After deleting a rotated segment the writer appends a `log.retention` event (source `Host`) with fields `through_seq` (last seq in the deleted segment) and `last_hash` (hash of its last line). Retention counts every file in the directory (including `pty-*.log` and `critical.jsonl`) towards `max_total_bytes` but only ever deletes rotated `activity.<n>.jsonl` segments.
- **Head anchor.** After every rotation, on `sync`, and on drop, write `head.json` atomically (temp file + rename): `{"ep":"…","last_seq":N,"last_hash":"…"}` where `last_hash` is the hash of the last line written. Plan 2 copies it into `state.json` and export manifests.
- **Terminal log writer:**
  ```rust
  pub const DEFAULT_PTY_SESSION_BYTES: u64 = 33_554_432;
  pub struct PtyLogWriter { /* … */ }
  impl PtyLogWriter {
      /// Opens `<dir>/pty-<session>.log` (0600). `session` must match `[A-Za-z0-9_-]{1,64}`, else InvalidInput.
      pub fn open(dir: &std::path::Path, session: &str, max_bytes: u64) -> std::io::Result<Self>;
      /// Appends redacted bytes. Returns false once the cap is reached; the first refused append
      /// writes the line `\n[pty.truncated]\n` and nothing after it.
      pub fn append(&mut self, bytes: Redacted<Vec<u8>>) -> std::io::Result<bool>;
  }
  ```

Tests to add in Step 1 (`writer.rs`, `pty.rs`):

```rust
#[cfg(unix)]
#[test]
fn second_writer_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let _w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
    assert_eq!(ActivityWriter::open(d.path(), fixed_clock()).err().unwrap().kind(), std::io::ErrorKind::WouldBlock);
}

#[test]
fn critical_events_survive_retention_and_retention_is_logged() {
    let d = tempfile::tempdir().unwrap();
    let red = Redactor::new([7u8; 32]);
    let mut w = ActivityWriter::open(d.path(), WriterOptions { segment_bytes: 600, max_total_bytes: 2000, ..fixed_clock() }).unwrap();
    w.append(red.apply(RawEvent::new(Source::Proc, kind::PROC_TAMPER).field("what", "ptrace"))).unwrap();
    for n in 1..=60 { w.append(ev(n)).unwrap(); }
    assert!(!d.path().join(segment_file_name(1)).exists());
    let crit = lines(&d.path().join("critical.jsonl"));
    assert!(crit[0].contains(r#""kind":"proc.tamper""#) && crit[0].contains(r#""seq":1,"#));
    assert!(crit.iter().any(|l| l.contains(r#""kind":"log.retention""#) && l.contains(r#""through_seq":"#)));
    assert!(crit.iter().all(|l| !l.contains(r#""kind":"proc.exec""#)));
}

#[test]
fn head_anchor_tracks_last_line() {
    let d = tempfile::tempdir().unwrap();
    let mut w = ActivityWriter::open(d.path(), fixed_clock()).unwrap();
    w.append(ev(1)).unwrap(); w.append(ev(2)).unwrap(); w.sync().unwrap();
    let head: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.path().join("head.json")).unwrap()).unwrap();
    let l = lines(&d.path().join(ACTIVE_FILE));
    assert_eq!(head, serde_json::json!({"ep": "testep01", "last_seq": 2, "last_hash": sha(&l[1])}));
}

#[test]
fn pty_log_is_capped_and_name_checked() {
    let d = tempfile::tempdir().unwrap();
    let r = std::sync::Arc::new(Redactor::new([7u8; 32]));
    assert!(PtyLogWriter::open(d.path(), "../x", 100).is_err());
    let mut w = PtyLogWriter::open(d.path(), "s1", 100).unwrap();
    let chunk = |r: &std::sync::Arc<Redactor>| { let mut s = r.stream(); let _ = s.push(&[b'a'; 60]); s.finish() };
    assert!(w.append(chunk(&r)).unwrap());
    assert!(!w.append(chunk(&r)).unwrap());
    assert!(!w.append(chunk(&r)).unwrap());
    let body = std::fs::read_to_string(d.path().join("pty-s1.log")).unwrap();
    assert_eq!(body.matches("[pty.truncated]").count(), 1);
    assert!(body.len() < 200);
}
```

Note on `failed_append_does_not_advance_seq`: it passes because rotation renames into the removed directory. Writes to an already-unlinked open file succeed on unix, so a vanished directory is otherwise undetected — plan 2's supervisor checks the directory periodically.

---

### Task 7: Reader and chain verification

**Files:**
- Create: `crates/monitor/src/reader.rs`
- Modify: `crates/monitor/src/lib.rs`

**Interfaces:**
- Consumes: file naming and chain rules (Task 6), `StoredEvent` (Task 1).
- Produces:
  ```rust
  pub struct ActivityReader { /* … */ }
  impl ActivityReader {
      pub fn open(dir: &std::path::Path) -> std::io::Result<Self>;
      /// All events with seq >= from_seq, oldest first, across segments.
      pub fn iter_from(&self, from_seq: u64) -> impl Iterator<Item = std::io::Result<StoredEvent>> + '_;
      /// Segment files oldest first, active file last.
      pub fn segments(&self) -> &[std::path::PathBuf];
  }

  #[derive(Debug, PartialEq, Eq)]
  pub enum ChainBreak {
      BadPrev { seq: u64 },          // prev does not match hash of previous line
      SeqGap { after: u64, found: u64 },
      Unparseable { file: String, line: u64 },
  }
  #[derive(Debug, PartialEq, Eq)]
  pub enum AnchorCheck { Missing, Matches, Mismatch }
  #[derive(Debug, PartialEq, Eq)]
  pub struct VerifyReport {
      pub first_seq: Option<u64>, pub last_seq: Option<u64>, pub events: u64,
      /// true when the oldest line's prev is GENESIS_PREV (nothing was rotated away).
      pub complete_from_genesis: bool,
      /// Does the last line match `head.json`? Catches tail truncation, which the chain alone cannot.
      pub anchor: AnchorCheck,
      pub breaks: Vec<ChainBreak>,
  }
  pub fn verify(dir: &std::path::Path) -> std::io::Result<VerifyReport>;
  /// For anything that prints event fields to a terminal: C0 (except `\t`), DEL and C1 control
  /// characters become `\u{..}` escapes; everything else is unchanged.
  pub fn sanitize_for_display(s: &str) -> std::borrow::Cow<'_, str>;
  ```
- `verify` reads `activity*.jsonl` only (not `critical.jsonl`) and treats the oldest surviving line as the chain's starting point (its `prev` is not checked when it is not genesis — retention may have removed its predecessor) and reports every break without stopping. A torn final line in the active file is ignored (the writer truncates it on reopen); a torn line anywhere else is `Unparseable`.

- [ ] **Step 1: Write the failing tests** in `reader.rs` (reuse the `ev`/`fixed_clock` helpers by making them `pub(crate)` under `#[cfg(test)]` in `writer.rs`)

```rust
fn filled(n: u64, seg: u64, max: u64) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let mut w = ActivityWriter::open(d.path(), WriterOptions { segment_bytes: seg, max_total_bytes: max, ..fixed_clock() }).unwrap();
    for i in 1..=n { w.append(ev(i)).unwrap(); }
    d
}

#[test]
fn iterates_across_segments_in_order() {
    let d = filled(10, 600, u64::MAX);
    let r = ActivityReader::open(d.path()).unwrap();
    let seqs: Vec<u64> = r.iter_from(4).map(|e| e.unwrap().seq).collect();
    assert_eq!(seqs, (4..=10).collect::<Vec<_>>());
    assert!(r.segments().len() > 1);
    assert!(r.segments().last().unwrap().ends_with(ACTIVE_FILE));
}

#[test]
fn clean_log_verifies() {
    let d = filled(10, 600, u64::MAX);
    assert_eq!(verify(d.path()).unwrap(), VerifyReport { first_seq: Some(1), last_seq: Some(10), events: 10, complete_from_genesis: true, anchor: AnchorCheck::Matches, breaks: vec![] });
}

#[test]
fn retention_is_not_a_break() {
    let d = filled(40, 600, 2000);
    let rep = verify(d.path()).unwrap();
    assert!(rep.breaks.is_empty());
    assert!(!rep.complete_from_genesis);
    assert_eq!(rep.last_seq, Some(40));
}

#[test]
fn edited_line_is_detected() {
    let d = filled(5, u64::MAX, u64::MAX);
    let p = d.path().join(ACTIVE_FILE);
    let s = std::fs::read_to_string(&p).unwrap().replacen(r#""n":3"#, r#""n":99"#, 1);
    std::fs::write(&p, s).unwrap();
    assert_eq!(verify(d.path()).unwrap().breaks, vec![ChainBreak::BadPrev { seq: 4 }]);
}

#[test]
fn deleted_line_is_detected() {
    let d = filled(5, u64::MAX, u64::MAX);
    let p = d.path().join(ACTIVE_FILE);
    let kept: Vec<_> = std::fs::read_to_string(&p).unwrap().lines().enumerate().filter(|(i, _)| *i != 2).map(|(_, l)| l.to_owned()).collect();
    std::fs::write(&p, kept.join("\n") + "\n").unwrap();
    let b = verify(d.path()).unwrap().breaks;
    assert!(b.contains(&ChainBreak::SeqGap { after: 2, found: 4 }));
}

#[test]
fn tail_truncation_is_caught_by_the_anchor() {
    let d = filled(5, u64::MAX, u64::MAX);          // dropping the writer wrote head.json
    let p = d.path().join(ACTIVE_FILE);
    let kept: Vec<_> = std::fs::read_to_string(&p).unwrap().lines().take(3).map(str::to_owned).collect();
    std::fs::write(&p, kept.join("\n") + "\n").unwrap();
    let rep = verify(d.path()).unwrap();
    assert!(rep.breaks.is_empty());
    assert_eq!(rep.anchor, AnchorCheck::Mismatch);
}

#[test]
fn display_sanitising() {
    assert_eq!(sanitize_for_display("a\tb"), "a\tb");
    assert_eq!(sanitize_for_display("x\u{1b}]52;c;AAAA\u{7}y\u{9b}z"), "x\\u{1b}]52;c;AAAA\\u{7}y\\u{9b}z");
}

#[test]
fn empty_dir_verifies_as_empty() {
    let d = tempfile::tempdir().unwrap();
    let rep = verify(d.path()).unwrap();
    assert_eq!((rep.events, rep.first_seq, rep.breaks.len()), (0, None, 0));
    assert_eq!(rep.anchor, AnchorCheck::Missing);
}
```

- [ ] **Step 2: Run** `cargo test -p nanosb-monitor reader::` — Expected: FAIL.
- [ ] **Step 3: Implement** `ActivityReader` and `verify`. Read line by line (`BufRead`); never load a whole segment.
- [ ] **Step 4: Run** `cargo test -p nanosb-monitor` — Expected: all pass.
- [ ] **Step 5: Checkpoint** — files: `crates/monitor/src/**`. Subject: `feat(monitor): activity log reader and chain verification`.

---

### Task 8: Stored-log scan

**Files:**
- Create: `crates/monitor/src/scan.rs`
- Modify: `crates/monitor/src/lib.rs`, `crates/monitor/src/redact/mod.rs`

**Interfaces:**
- Consumes: format layer (Task 3), `ActivityReader::segments` (Task 7).
- Produces:
  ```rust
  impl Redactor {
      /// Format-layer findings in `text` (not known secrets, not user patterns): (kind, byte range).
      pub fn find_formats(text: &str) -> Vec<(RedactKind, std::ops::Range<usize>)>;
  }
  #[derive(Debug, PartialEq, Eq)]
  pub struct ScanHit { pub file: String, pub line: u64, pub kind: RedactKind }
  /// Re-runs the format layer over every file in the activity dir (`activity*.jsonl`, `pty-*.log`).
  /// A hit means something secret-shaped is stored unredacted. Never returns the matched text.
  pub fn scan_dir(dir: &std::path::Path) -> std::io::Result<Vec<ScanHit>>;
  ```
- `RedactKind::Query` and `RedactKind::Arg` are excluded from scan results (a stored `?ref=[REDACTED…]` is not a hit). Only text that matches the strict placeholder form `\[REDACTED:(secret|apikey|jwt|pem|bearer|cookie|userinfo|query|arg|pattern):[0-9a-f]{8}\]` is exempt; anything else that looks like a placeholder is scanned. `scan_dir` also covers `critical.jsonl` and `findings.jsonl`.

- [ ] **Step 1: Write the failing tests** in `scan.rs`

```rust
#[test]
fn clean_log_has_no_hits() {
    let d = tempfile::tempdir().unwrap();
    let r = Redactor::new([7u8; 32]);
    let mut w = ActivityWriter::open(d.path(), WriterOptions::default()).unwrap();
    w.append(r.apply(RawEvent::new(Source::Proc, kind::PROC_EXEC).field("argv", serde_json::json!(["x", "sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAA"])))).unwrap();
    assert_eq!(scan_dir(d.path()).unwrap(), vec![]);
}

#[test]
fn planted_token_is_reported_without_its_text() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("pty-s1.log"), "ok\nleak ghp_0123456789abcdefghijABCDEFGHIJ0123\n").unwrap();
    let hits = scan_dir(d.path()).unwrap();
    assert_eq!(hits, vec![ScanHit { file: "pty-s1.log".into(), line: 2, kind: RedactKind::ApiKey }]);
    assert!(!format!("{hits:?}").contains("ghp_"));
}

#[test]
fn fake_placeholder_does_not_hide_a_token() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("pty-s1.log"), "[REDACTED:x:ghp_0123456789abcdefghijABCDEFGHIJ0123]\n").unwrap();
    assert_eq!(scan_dir(d.path()).unwrap().len(), 1);
}
```

- [ ] **Step 2: Run** `cargo test -p nanosb-monitor scan::` — Expected: FAIL.
- [ ] **Step 3: Implement** `find_formats` (refactor the format layer so `redact_str` and `find_formats` share one matcher) and `scan_dir` (lossy UTF-8 per line; files other than the two name patterns are skipped).
- [ ] **Step 4: Run** `cargo test -p nanosb-monitor` — Expected: all pass.
- [ ] **Step 5: Checkpoint** — files: `crates/monitor/src/**`. Subject: `feat(monitor): scan stored activity logs for unredacted secrets`.

---

### Task 9: Recorder — bounded queue that never blocks capture

**Files:**
- Create: `crates/monitor/src/recorder.rs`
- Modify: `crates/monitor/src/lib.rs`

**Interfaces:**
- Consumes: `Redactor::apply` (Task 4), `ActivityWriter` (Task 6).
- Produces:
  ```rust
  pub const DEFAULT_QUEUE_EVENTS: usize = 8192;

  /// Cheap to clone; what collectors hold.
  #[derive(Clone)]
  pub struct RecorderHandle { /* … */ }
  impl RecorderHandle {
      /// Never blocks. Returns false when the event was dropped.
      pub fn record(&self, ev: RawEvent) -> bool;
      pub fn redactor(&self) -> &std::sync::Arc<Redactor>;
  }

  pub struct RecorderOptions {
      pub queue_events: usize,          // DEFAULT_QUEUE_EVENTS
      /// Per-source steady rate and burst (token bucket). Critical kinds are exempt.
      pub per_source_rate: u32,         // default 5_000 events/s
      pub per_source_burst: u32,        // default 10_000
  }
  impl Default for RecorderOptions { /* values above */ }

  pub struct Recorder { /* owns the writer thread */ }
  impl Recorder {
      pub fn start(writer: ActivityWriter, redactor: std::sync::Arc<Redactor>, opts: RecorderOptions) -> (Self, RecorderHandle);
      /// Drains the queue, writes a final sensor.lost if needed, syncs, joins the thread.
      pub fn shutdown(self) -> std::io::Result<()>;
  }
  /// Low-value kinds dropped first under pressure.
  pub fn is_low_priority(kind: &str) -> bool; // pty.chunk, fs.open, fs.release
  ```
- Behaviour (spec §7 backpressure):
  - `record` redacts on the **caller's** thread (so the queue never holds raw events), then `try_send`s into a `std::sync::mpsc::sync_channel(queue_events)`.
  - Queue depth is tracked in an `AtomicUsize` (`sync_channel` has no `len()`). Admission by depth: low-priority events are dropped above 75 %, ordinary events above 87.5 %, **critical** events (`is_critical`, Task 6) only when the queue is completely full — the last eighth is reserved for them.
  - Before the depth check, a non-critical event must take a token from its source's bucket; with none left it is counted as rate-limited and not queued. A non-root agent can produce events cheaply; this keeps a flood from pushing evidence out and makes the flood itself visible.
  - Drops are counted per source in atomics, separately for queue drops and rate limiting.
  - The writer thread appends events; whenever a counter is non-zero and at least one second has passed since the last report (or at shutdown), it appends `sensor.lost` with fields `{"source":"host","dropped":{"<src>":<n>,…},"rate_limited":{"<src>":<n>,…}}` (empty maps omitted) and resets the counters.
  - A writer `io::Error` is remembered (the first one is what `shutdown` returns) but is not a permanent latch: the thread keeps trying later events, counting the ones that fail as dropped.
  - Test hook: `#[cfg(test)] pub(crate) fn pause_writer(&self, paused: bool)` on `RecorderHandle` stops the thread from draining, so overflow tests do not depend on scheduling.
  - `shutdown` must complete while `RecorderHandle` clones are still alive (signal the thread explicitly; do not rely on the channel closing). `record` after shutdown returns `false`.

- [ ] **Step 1: Write the failing tests** in `recorder.rs`

```rust
fn setup(queue: usize) -> (tempfile::TempDir, Recorder, RecorderHandle) {
    let d = tempfile::tempdir().unwrap();
    let w = ActivityWriter::open(d.path(), WriterOptions::default()).unwrap();
    let opts = RecorderOptions { queue_events: queue, per_source_rate: u32::MAX, per_source_burst: u32::MAX };
    let (r, h) = Recorder::start(w, std::sync::Arc::new(Redactor::new([7u8; 32])), opts);
    (d, r, h)
}
fn kinds(d: &tempfile::TempDir) -> Vec<String> {
    ActivityReader::open(d.path()).unwrap().iter_from(0).map(|e| e.unwrap().kind).collect()
}

#[test]
fn events_arrive_in_order_and_redacted() {
    let (d, r, h) = setup(64);
    h.redactor().add_secret("known-secret-xyz");
    for n in 0..20u64 { assert!(h.record(RawEvent::new(Source::Proc, kind::PROC_EXEC).field("n", n).field("s", "known-secret-xyz"))); }
    r.shutdown().unwrap();
    let evs: Vec<_> = ActivityReader::open(d.path()).unwrap().iter_from(0).map(|e| e.unwrap()).collect();
    assert_eq!(evs.iter().map(|e| e.fields["n"].as_u64().unwrap()).collect::<Vec<_>>(), (0..20).collect::<Vec<_>>());
    assert!(std::fs::read_to_string(d.path().join(ACTIVE_FILE)).unwrap().find("known-secret").is_none());
    assert!(verify(d.path()).unwrap().breaks.is_empty());
}

#[test]
fn overflow_drops_and_reports_sensor_lost() {
    let (d, r, h) = setup(8);
    h.pause_writer(true);
    let mut dropped = 0;
    for n in 0..50_000u64 { if !h.record(RawEvent::new(Source::Fs, kind::FS_OPEN).field("n", n)) { dropped += 1; } }
    h.pause_writer(false);
    r.shutdown().unwrap();
    assert!(dropped >= 50_000 - 8);
    let evs: Vec<_> = ActivityReader::open(d.path()).unwrap().iter_from(0).map(|e| e.unwrap()).collect();
    let lost: u64 = evs.iter().filter(|e| e.kind == "sensor.lost").map(|e| e.fields["dropped"]["fs"].as_u64().unwrap()).sum();
    assert_eq!(lost, dropped);
    assert_eq!(evs.iter().filter(|e| e.kind == "fs.open").count() as u64, 50_000 - dropped);
}

#[test]
fn record_never_blocks() {
    let (_d, r, h) = setup(4);
    let t = std::time::Instant::now();
    for n in 0..100_000u64 { h.record(RawEvent::new(Source::Pty, kind::PTY_CHUNK).field("n", n)); }
    assert!(t.elapsed() < std::time::Duration::from_secs(5));
    r.shutdown().unwrap();
}

#[test]
fn critical_events_get_the_reserved_slots() {
    let (d, r, h) = setup(16);
    h.pause_writer(true);
    for n in 0..1000u64 { h.record(RawEvent::new(Source::Proc, kind::PROC_EXEC).field("n", n)); }
    assert!(!h.record(RawEvent::new(Source::Proc, kind::PROC_EXEC)));
    assert!(h.record(RawEvent::new(Source::Proc, kind::PROC_TAMPER).field("what", "ptrace")));
    h.pause_writer(false);
    r.shutdown().unwrap();
    assert!(kinds(&d).iter().any(|k| k == "proc.tamper"));
}

#[test]
fn per_source_rate_limit_is_reported() {
    let d = tempfile::tempdir().unwrap();
    let w = ActivityWriter::open(d.path(), WriterOptions::default()).unwrap();
    let opts = RecorderOptions { queue_events: 4096, per_source_rate: 10, per_source_burst: 100 };
    let (r, h) = Recorder::start(w, std::sync::Arc::new(Redactor::new([7u8; 32])), opts);
    let accepted = (0..1000u64).filter(|n| h.record(RawEvent::new(Source::Proc, kind::PROC_EXEC).field("n", *n))).count();
    assert!(h.record(RawEvent::new(Source::Sensor, kind::SENSOR_GAP)));       // critical: exempt
    r.shutdown().unwrap();
    assert!((100..=120).contains(&accepted));
    let evs: Vec<_> = ActivityReader::open(d.path()).unwrap().iter_from(0).map(|e| e.unwrap()).collect();
    let limited: u64 = evs.iter().filter(|e| e.kind == "sensor.lost").filter_map(|e| e.fields.get("rate_limited")).map(|m| m["proc"].as_u64().unwrap()).sum();
    assert_eq!(limited as usize, 1000 - accepted);
}

#[test]
fn low_priority_rule() {
    assert!(is_low_priority("pty.chunk") && is_low_priority("fs.open") && is_low_priority("fs.release"));
    assert!(!is_low_priority("proc.exec") && !is_low_priority("sensor.gap"));
}
```

- [ ] **Step 2: Run** `cargo test -p nanosb-monitor recorder::` — Expected: FAIL.
- [ ] **Step 3: Implement** `Recorder`/`RecorderHandle` with a plain `std::thread` (the crate stays tokio-free; `record` is callable from async code because it never blocks).
- [ ] **Step 4: Run** `cargo test -p nanosb-monitor` — Expected: all pass (run the overflow test 20× with `for i in $(seq 20); do cargo test -p nanosb-monitor recorder::tests::overflow -q || break; done` — Expected: no failure).
- [ ] **Step 5: Checkpoint** — files: `crates/monitor/src/**`. Subject: `feat(monitor): non-blocking recorder with drop accounting`.

---

### Task 10: Canary suite — proof that no secret reaches disk

**Files:**
- Create: `crates/monitor/tests/canary.rs`

**Interfaces:**
- Consumes: the public API only (`Redactor`, `Recorder`, `ActivityWriter`, `RawEvent`, `scan_dir`, `verify`).

- [ ] **Step 1: Write the test** (it should pass immediately if Tasks 2–9 are right; a failure here is a real leak to fix in the owning task)

```rust
use nanosb_monitor::*;
use std::sync::Arc;

const CANARIES: &[(&str, &str)] = &[
    ("env-secret",   "CANARY-env-7f3a9b2c1d"),
    ("store-secret", "CANARY/store+4e5f6a=7b"),
    ("api-key",      "sk-ant-api03-CANARYCANARYCANARYCANARY00"),
    ("gh-token",     "ghp_CANARY6789abcdefghijABCDEFGHIJ0123"),
    ("url-pass",     "CANARYurlpass99"),
    ("query-val",    "CANARYqueryval42"),
    ("flag-val",     "CANARYflagval77"),
    ("file-content", "CANARY-file-content-should-never-be-collected"),
    ("http-body",    "CANARY-http-body-should-never-be-collected"),
    ("osc-title",    "CANARY-osc-title-0123456789"),
];

fn all_bytes(dir: &std::path::Path) -> Vec<u8> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap() { out.extend(std::fs::read(e.unwrap().path()).unwrap()); }
    out
}
fn contains(hay: &[u8], needle: &[u8]) -> bool { hay.windows(needle.len()).any(|w| w == needle) }

#[test]
fn no_canary_reaches_the_activity_directory() {
    let d = tempfile::tempdir().unwrap();
    let red = Arc::new(Redactor::with_random_key());
    red.add_env("MY_SERVICE_TOKEN", CANARIES[0].1);
    red.add_secret(CANARIES[1].1);
    red.add_secret(CANARIES[9].1);
    let (rec, h) = Recorder::start(ActivityWriter::open(d.path(), WriterOptions::default()).unwrap(), red.clone(), RecorderOptions::default());

    let b64 = { use base64::Engine; base64::engine::general_purpose::STANDARD.encode(CANARIES[1].1) };
    h.record(RawEvent::new(Source::Exec, kind::EXEC_REQUEST)
        .field("argv", serde_json::json!(["deploy", "--password", CANARIES[6].1, format!("X={}", CANARIES[0].1)]))
        .field("env", serde_json::json!([format!("MY_SERVICE_TOKEN={}", CANARIES[0].1)]))
        .field("stdin", CANARIES[7].1));
    h.record(RawEvent::new(Source::Proc, kind::PROC_EXEC)
        .field("argv", serde_json::json!(["curl", "-H", format!("Authorization: Bearer {}", CANARIES[2].1),
            format!("https://u:{}@h.test/p?k={}&b={}", CANARIES[4].1, CANARIES[5].1, b64)])));
    h.record(RawEvent::new(Source::Exec, kind::EXEC_FS).field("path", "/home/developer/.env").field("content", CANARIES[7].1));
    h.record(RawEvent::new(Source::Net, kind::NET_HTTP).field("host", "h.test").field("path", format!("/a?t={}", CANARIES[5].1)).field("body", CANARIES[8].1));

    // terminal output, split mid-secret, written through the only door there is for terminal bytes
    let basic = { use base64::Engine; base64::engine::general_purpose::STANDARD.encode(format!("user:{}", CANARIES[1].1)) };
    let hexed = hex::encode(CANARIES[1].1);
    let mut s = red.stream();
    let term = format!("$ env\r\nMY_SERVICE_TOKEN={}\r\n$ gh auth token\r\n{}\r\n{}\r\n\x1b]0;deploy {}\x07Authorization: Basic {}\r\n{}\r\n[REDACTED:x:{}]\r\n",
        CANARIES[0].1, CANARIES[3].1, b64, CANARIES[9].1, basic, hexed, CANARIES[2].1);
    let (a, b) = term.as_bytes().split_at(term.len() / 2);
    let mut pty = PtyLogWriter::open(d.path(), "s1", DEFAULT_PTY_SESSION_BYTES).unwrap();
    pty.append(s.push(a)).unwrap(); pty.append(s.push(b)).unwrap(); pty.append(s.finish()).unwrap();

    rec.shutdown().unwrap();
    let bytes = all_bytes(d.path());
    for (name, canary) in CANARIES {
        assert!(!contains(&bytes, canary.as_bytes()), "canary {name} leaked");
    }
    assert!(!contains(&bytes, b64.as_bytes()), "base64 of store-secret leaked");
    assert!(!contains(&bytes, hexed.as_bytes()), "hex of store-secret leaked");
    for form in nanosb_monitor::b64_inner_forms_for_tests(CANARIES[1].1.as_bytes()) {
        assert!(!contains(&bytes, form.as_bytes()), "an aligned base64 form of store-secret leaked");
    }
    assert!(contains(&bytes, b"/home/developer/.env"), "paths must be kept (spec 8.5)");
    assert!(contains(&bytes, b"content_len"));
    assert_eq!(scan_dir(d.path()).unwrap(), vec![]);
    assert!(verify(d.path()).unwrap().breaks.is_empty());
}
```

`b64_inner_forms_for_tests` is a `#[doc(hidden)] pub` re-export of Task 2's `b64_inner_forms`.

- [ ] **Step 2: Run** `cargo test -p nanosb-monitor --test canary` — Expected: PASS. If it fails, fix the layer named by the leaked canary and add the missing unit test there.

- [ ] **Step 3: Add the crate to CI.** In `.github/workflows/ci.yml`, add `-p nanosb-monitor` to the existing `cargo test` and `cargo check` invocations that list `-p sandbox -p gateway` (and in `AGENTS.md` "Build, test, and lint": `cargo test -p sandbox -p gateway -p nanosb-monitor`, `cargo check -p nanosb-cli -p sandbox -p gateway -p runtime -p nanosb-monitor`).

- [ ] **Step 4: Run** `cargo test -p nanosb-monitor && cargo clippy --workspace -- -D warnings && cargo fmt --all -- --check` — Expected: all clean.

- [ ] **Step 5: Checkpoint** — files: `crates/monitor/tests/canary.rs`, `crates/monitor/Cargo.toml` (dev-deps), `.github/workflows/ci.yml`, `AGENTS.md`. Subject: `test(monitor): canary suite proving no secret reaches the activity log`.

---

### Task 11: `monitor` config in `SandboxSpec`, runtime config and `sandbox.yml`

**Files:**
- Modify: `crates/protocol/src/types.rs` (next to `DockerConfig`; field on `SandboxSpec` after `docker` at ~line 720)
- Modify: `runtime/crates/runtime-config/src/lib.rs` (next to `DockerConfig` ~line 917; field on `SandboxConfig` after `docker` at ~line 263)
- Modify: `crates/host/src/spec.rs` (spec → config, next to the `spec.docker` block at ~line 167)
- Modify: `crates/host/src/deploy.rs` (config → spec at every site that sets `spec.docker`: ~lines 837, 883, 960, 997, 1048, 1115)
- Modify: `sandbox/crates/sandbox/src/config/file.rs` (`MonitorDef`; fields on `SandboxDefaults` and `SandboxDefinition` after `docker`; resolution next to the Docker block at ~line 454)
- Modify: `docs/protocol/sandbox-spec.md`, `docs/protocol/sandbox-spec.schema.json`, `README.md` (the `sandbox.yml` example near line 359), `AGENTS.md` (repository layout row for `crates/monitor`; "Sources of truth" row: `Activity monitoring (event schema, redaction, log) | crates/monitor + docs/plans/2026-12-13-microvm-activity-monitoring-design.md`), `docs/plans/2026-12-13-microvm-activity-monitoring-design.md` (§10 YAML: `max_size: 256MiB` → `max_size_bytes: 268435456`)
- Web docs (separate repo `nanosandboxai/nanosandboxai.github.io`, `content/docs/cli/configuration.md`): add the `monitor` block. **This plan cannot edit that repo from here — raise it with the owner at the checkpoint.**

**Interfaces:**
- Produces (protocol, wire names are the Rust field names):
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
  #[serde(rename_all = "lowercase")]
  pub enum MonitorSource { Net, Fs, Proc }

  #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
  pub struct MonitorConfig {
      #[serde(default = "default_true")] pub enabled: bool,
      /// None = decided by the front door: on for the local CLI/TUI, off for node agent / shim.
      #[serde(default, skip_serializing_if = "Option::is_none")] pub pty: Option<bool>,
      #[serde(default, skip_serializing_if = "Vec::is_empty")] pub require: Vec<MonitorSource>,
      #[serde(default)] pub keep: bool,
      #[serde(default, skip_serializing_if = "Option::is_none")] pub max_size_bytes: Option<u64>,
      #[serde(default, skip_serializing_if = "Vec::is_empty")] pub redact_extra_patterns: Vec<String>,
  }
  impl Default for MonitorConfig { /* enabled: true, pty: None, rest empty/false/None */ }
  // SandboxSpec: #[serde(default, skip_serializing_if = "Option::is_none")] pub monitor: Option<MonitorConfig>,
  ```
  `runtime_config::MonitorConfig` has the same fields and derives (its own type, as `DockerConfig` is duplicated today); `SandboxConfig.monitor: Option<MonitorConfig>`. **`None` means "defaults", i.e. monitoring on.** Add, in runtime-config (which needs its own `fn default_true() -> bool`; the protocol crate's is private to it):
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub enum FrontDoor { Local, Supervised }       // Supervised = spec handed to `nanosb supervise` by node agent / shim
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct EffectiveMonitor { pub enabled: bool, pub pty: bool, pub require: Vec<MonitorSource>, pub keep: bool,
                                pub max_size_bytes: u64, pub redact_extra_patterns: Vec<String> }
  impl SandboxConfig { pub fn monitor_effective(&self, door: FrontDoor) -> EffectiveMonitor; }
  ```
  `pty` resolves to the explicit value, else `true` for `Local` and `false` for `Supervised`; `max_size_bytes` to the explicit value, else `268435456`. The host policy floor (spec §10) is applied on top of this in plan 2; this plan only produces the sandbox-requested values.
- `sandbox.yml` (nested `redact` as in the spec; flattened into `redact_extra_patterns` on resolution):
  ```rust
  #[derive(Debug, Clone, Deserialize, Default)]
  #[serde(deny_unknown_fields)]
  pub struct MonitorDef {
      pub enabled: Option<bool>, pub pty: Option<bool>,
      pub require: Option<Vec<runtime::config::MonitorSource>>,
      pub keep: Option<bool>, pub max_size_bytes: Option<u64>,
      pub redact: Option<MonitorRedactDef>,
  }
  #[derive(Debug, Clone, Deserialize, Default)]
  #[serde(deny_unknown_fields)]
  pub struct MonitorRedactDef { pub extra_patterns: Option<Vec<String>> }
  ```
  Resolution: definition-level `monitor` replaces defaults-level `monitor` as a whole (same rule the file uses for `docker`: `def.docker.or(defaults.docker)`).
- Validation at resolution time, with the file's existing error style (`"Sandbox '{}': …"`): `max_size_bytes` must be ≥ `16777216` (one segment); every `redact.extra_patterns` entry must pass `nanosb_monitor::validate_spec_pattern` (add `nanosb-monitor` as a dependency of the sandbox crate) — error text `"Sandbox '{name}': monitor.redact.extra_patterns[{i}]: {reason}"`. A repository-supplied pattern must not be able to redact everything.

- [ ] **Step 1: Write the failing tests**

`crates/protocol/src/types.rs` tests:
```rust
#[test]
fn monitor_absent_is_none_and_not_serialized() {
    let spec: SandboxSpec = serde_json::from_str(r#"{"image":"x"}"#).unwrap();
    assert_eq!(spec.monitor, None);
    assert!(!serde_json::to_string(&spec).unwrap().contains("monitor"));
}
#[test]
fn monitor_defaults_fill_in() {
    let spec: SandboxSpec = serde_json::from_str(r#"{"image":"x","monitor":{"require":["net","proc"]}}"#).unwrap();
    let m = spec.monitor.unwrap();
    assert!(m.enabled && m.pty.is_none() && !m.keep);
    assert_eq!(m.require, vec![MonitorSource::Net, MonitorSource::Proc]);
}
#[test]
fn monitor_round_trips() {
    let m = MonitorConfig { enabled: false, pty: Some(false), require: vec![MonitorSource::Fs], keep: true,
        max_size_bytes: Some(33_554_432), redact_extra_patterns: vec!["ACME-[0-9]+".into()] };
    let json = serde_json::to_string(&m).unwrap();
    assert_eq!(serde_json::from_str::<MonitorConfig>(&json).unwrap(), m);
}
```

`sandbox/crates/sandbox/src/config/file.rs` tests (use the module's existing YAML-parsing test helper; name it as the neighbouring Docker tests do):
```rust
#[test]
fn monitor_block_parses_and_resolves() {
    let cfg = resolve_yaml(r#"
sandboxes:
  a:
    agent: claude
    monitor:
      pty: false
      require: [net]
      max_size_bytes: 33554432
      redact: { extra_patterns: ["ACME-[0-9]{6}"] }
"#).unwrap();
    let m = cfg.monitor.clone().unwrap();
    assert!(m.enabled && m.pty == Some(false));
    assert_eq!(m.require, vec![runtime::config::MonitorSource::Net]);
    assert_eq!(m.max_size_bytes, Some(33_554_432));
    assert_eq!(m.redact_extra_patterns, vec!["ACME-[0-9]{6}".to_string()]);
}
#[test]
fn monitor_absent_resolves_to_none_meaning_default_on() {
    let cfg = resolve_yaml("sandboxes:\n  a:\n    agent: claude\n").unwrap();
    assert!(cfg.monitor.is_none());
    let local = cfg.monitor_effective(runtime::config::FrontDoor::Local);
    let cloud = cfg.monitor_effective(runtime::config::FrontDoor::Supervised);
    assert!(local.enabled && local.pty && cloud.enabled && !cloud.pty);
    assert_eq!(local.max_size_bytes, 268_435_456);
}
#[test]
fn monitor_rejects_bad_values() {
    let small = resolve_yaml("sandboxes:\n  a:\n    agent: claude\n    monitor: { max_size_bytes: 1024 }\n").unwrap_err().to_string();
    assert!(small.contains("monitor.max_size_bytes"));
    let bad = resolve_yaml("sandboxes:\n  a:\n    agent: claude\n    monitor: { redact: { extra_patterns: [\"(\"] } }\n").unwrap_err().to_string();
    assert!(bad.contains("monitor.redact.extra_patterns[0]"));
    let broad = resolve_yaml("sandboxes:\n  a:\n    agent: claude\n    monitor: { redact: { extra_patterns: [\".+\"] } }\n").unwrap_err().to_string();
    assert!(broad.contains("monitor.redact.extra_patterns[0]"));
    let unknown = resolve_yaml("sandboxes:\n  a:\n    agent: claude\n    monitor: { destination: \"http://x\" }\n");
    assert!(unknown.is_err(), "sandbox.yml must not be able to set export destinations (spec 10A.1)");
}
```
If no `resolve_yaml`-style helper exists in that test module, add one that parses a `SandboxFile` from the string and resolves sandbox `a` through the same function the Docker tests call. Adapt the accessors to the type that function returns; the asserted values and error substrings are what is fixed.

`crates/host/src/spec.rs` test: a `SandboxSpec` with `monitor: Some(MonitorConfig { pty: Some(false), ..Default::default() })` converts to a `SandboxConfig` whose `monitor.unwrap().pty == Some(false)`; and a `crates/host/src/deploy.rs` test that a config with that monitor value produces a spec carrying it (place both beside the existing Docker round-trip tests).

- [ ] **Step 2: Run** `cargo test -p nanosb-protocol -p sandbox -p nanosb-host monitor` — Expected: FAIL (types missing).

- [ ] **Step 3: Implement** the types, the two conversions (one helper `fn monitor_spec_from_config(c: &SandboxConfig) -> Option<nanosb_protocol::MonitorConfig>` in `crates/host/src/deploy.rs` used at every site that sets `spec.docker`), and the `sandbox.yml` resolution + validation.

- [ ] **Step 4: Update the schema and docs.** `sandbox-spec.schema.json`: add `"monitor": { "$ref": "#/$defs/MonitorConfig" }` after `"docker"` and a `MonitorConfig` def (`additionalProperties: false`; `require` items `enum ["net","fs","proc"]`; `max_size_bytes` integer minimum 16777216). `sandbox-spec.md`: a `monitor` section stating defaults, that absent = enabled, and that in this release the field is accepted and validated but capture arrives with the host-capture release. `README.md` `sandbox.yml` example:
  ```yaml
      monitor:
        enabled: true       # activity monitoring (default on)
        pty: true           # record redacted terminal output (default: on locally, off via node agent / shim)
        require: []         # sources that must be available: net | fs | proc
        keep: false         # keep the activity log after the sandbox is removed
        max_size_bytes: 268435456
        redact:
          extra_patterns: []  # extra regexes, applied to terminal output only; overly broad ones are rejected
  ```

- [ ] **Step 5: Run** the checks CI runs:
  `cargo test -p nanosb-protocol -p sandbox -p gateway -p nanosb-host -p nanosb-monitor && cargo test -p nanosb-cli && cargo test -p runtime --lib && cargo build -p nanosb-conformance && cargo clippy --workspace -- -D warnings`
  Expected: all pass. Then the doc self-audit from `AGENTS.md`: `grep -rn "data_size_bytes" --include='*.md' . | grep -v runtime/deps` and confirm every doc that lists `sandbox.yml` fields now also lists `monitor`.

- [ ] **Step 6: State the front-door impact** in the checkpoint note: additive optional field; node agent and shim may omit it (monitoring defaults on, terminal recording off for them, once plan 2 ships). `SandboxSpec` has no `deny_unknown_fields`, so an **older** runtime silently ignores `monitor` — including `require`. That is fail-open; plan 2 adds the `activity_host` capability that consumers must check. Record this in `docs/protocol/sandbox-spec.md` now.

- [ ] **Step 7: Checkpoint** — files: all listed above, `Cargo.lock`. Subject: `feat(spec): add monitor config block to SandboxSpec and sandbox.yml`. Web-docs change raised with the owner.

---

## Done means

- `cargo test -p nanosb-monitor` passes, including `tests/canary.rs`.
- Workspace `clippy -D warnings` and `fmt --check` are clean.
- A `sandbox.yml` with a `monitor:` block parses, validates and round-trips through `SandboxSpec`; a `monitor` block trying to set a destination, or a redaction pattern broad enough to blind the log, is rejected.
- Every "Review amendments" test passes.
- No capture happens yet. Plan 2 wires the supervisor to `Recorder`.
