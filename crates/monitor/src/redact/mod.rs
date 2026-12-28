//! Secret redaction. The known-secret layer lives in [`known`].

/// Compiles a built-in regex once per call site.
macro_rules! re {
    ($pat:expr) => {{
        static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        R.get_or_init(|| regex::Regex::new($pat).expect("built-in regex compiles"))
    }};
}

mod args;
mod formats;
mod known;

#[doc(hidden)]
pub use known::b64_inner_forms as b64_inner_forms_for_tests;
mod stream;

pub use stream::{StreamRedactor, ESC_CAP, MIN_HOLD, PEM_CAP, STREAM_HOLDBACK_CAP};

use crate::event::{kind, CleanEvent, RawEvent, Source};
use crate::hmac::tag8;
use known::KnownSet;
use regex::Regex;
use serde_json::{Map, Value};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;

/// Proof that a value went through [`Redactor`]. The field is private and there
/// is no public constructor, so only this crate can produce one; writers accept
/// only `Redacted<..>`. Reading is public: the type guards what gets written.
///
/// ```compile_fail
/// let _ = nanosb_monitor::Redacted(1u8);
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct Redacted<T>(T);

impl<T> Redacted<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(value)
    }

    pub fn inner(&self) -> &T {
        &self.0
    }

    pub fn into_inner(self) -> T {
        self.0
    }
}

/// Strings longer than this (bytes) are truncated.
pub const MAX_STRING_FIELD: usize = 65_536;
/// Extra bytes redacted past `MAX_STRING_FIELD` so a secret that straddles the
/// limit is matched whole before the cut.
pub const REDACT_LOOKAHEAD: usize = 4_096;
/// Cap on the serialized size of an event's fields.
pub const MAX_EVENT_BYTES: usize = 262_144;

/// Counters kept by a [`Redactor`] across `apply` calls.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RedactStats {
    /// Events processed (including ones that failed closed).
    pub events: u64,
    /// Placeholders present in emitted events.
    pub replacements: u64,
    /// Events replaced by a `redaction.error` stub after a panic.
    pub errors: u64,
    /// Strings cut or replaced by a `[TRUNCATED:..]` marker.
    pub truncated: u64,
}

#[derive(Default)]
struct AtomicStats {
    events: AtomicU64,
    replacements: AtomicU64,
    errors: AtomicU64,
    truncated: AtomicU64,
}

/// Options for [`Redactor::redact_str_with`].
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RedactOpts {
    /// Ignore known secrets that came from `add_env` (path fields).
    pub skip_env_known: bool,
    /// Scrub the query of the whole input even without a scheme (Net path/url).
    pub scrub_query: bool,
}

thread_local! {
    /// Set while this thread runs the field walk (see `install_panic_hook`).
    static IN_REDACTION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

type PanicHook = Box<dyn Fn(&std::panic::PanicHookInfo<'_>) + Send + Sync + 'static>;

/// A hook that stays silent while a redaction runs on the panicking thread and
/// otherwise delegates to `prev`. The default hook would print the panic
/// message, and a slicing panic embeds the raw string being sliced.
fn chain_quiet_hook(prev: PanicHook) -> PanicHook {
    Box::new(move |info| {
        if !IN_REDACTION.with(|c| c.get()) {
            prev(info);
        }
    })
}

/// Installs the quiet hook once per process, chained over the previous hook.
fn install_panic_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(chain_quiet_hook(prev));
    });
}

/// Clears `IN_REDACTION` on drop (also on unwind).
struct InRedaction;

impl InRedaction {
    fn enter() -> Self {
        IN_REDACTION.with(|c| c.set(true));
        InRedaction
    }
}

impl Drop for InRedaction {
    fn drop(&mut self) {
        IN_REDACTION.with(|c| c.set(false));
    }
}

#[cfg(test)]
thread_local! {
    /// Test hook: makes the field walk panic on this thread.
    pub(crate) static PANIC_IN_WALK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// What kind of value a placeholder replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RedactKind {
    Secret,
    ApiKey,
    Jwt,
    Pem,
    Bearer,
    Cookie,
    Userinfo,
    Query,
    Arg,
    Pattern,
}

impl RedactKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RedactKind::Secret => "secret",
            RedactKind::ApiKey => "apikey",
            RedactKind::Jwt => "jwt",
            RedactKind::Pem => "pem",
            RedactKind::Bearer => "bearer",
            RedactKind::Cookie => "cookie",
            RedactKind::Userinfo => "userinfo",
            RedactKind::Query => "query",
            RedactKind::Arg => "arg",
            RedactKind::Pattern => "pattern",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum SecretAdded {
    Added,
    Duplicate,
    TooShort,
}

/// Secrets shorter than this are reported, not matched (too many false hits).
pub const MIN_SECRET_LEN: usize = 8;

const LITERAL_FROM: &str = "[REDACTED:";
const LITERAL_TO: &str = "[REDACTED-LITERAL:";

/// Per-sandbox redactor. The HMAC key lives only in memory.
pub struct Redactor {
    key: [u8; 32],
    known: RwLock<KnownSet>,
    host_patterns: RwLock<Vec<Regex>>,
    spec_patterns: RwLock<Vec<Regex>>,
    stats: AtomicStats,
}

/// Which layer an extra pattern list belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatternScope {
    /// Host policy: applied by every `redact_str` call.
    Host,
    /// From a sandbox spec: applied only by the streaming redactor.
    SpecPty,
}

#[derive(Debug)]
pub enum PatternError {
    Invalid { index: usize, error: regex::Error },
    TooBroad { index: usize },
}

impl std::fmt::Display for PatternError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PatternError::Invalid { index, error } => {
                write!(f, "pattern {index} does not compile: {error}")
            }
            PatternError::TooBroad { index } => write!(f, "pattern {index} is too broad"),
        }
    }
}

impl std::error::Error for PatternError {}

/// Strings a spec-supplied pattern must not match (it would blind the log).
const PROBES: [&str; 6] = [
    "a",
    "cargo build",
    "/home/developer/app/src/main.rs",
    "https://example.com/",
    "0",
    "error: expected",
];

/// Spec-supplied patterns must not be able to blind the log: rejected when
/// the pattern does not compile, matches the empty string, or matches any probe.
pub fn validate_spec_pattern(pattern: &str) -> Result<(), String> {
    let re = Regex::new(pattern).map_err(|e| e.to_string())?;
    if re.is_match("") {
        return Err("pattern matches the empty string".into());
    }
    if let Some(p) = PROBES.iter().find(|p| re.is_match(p)) {
        return Err(format!("pattern is too broad: it matches {p:?}"));
    }
    Ok(())
}

/// Smallest accepted per-sandbox log cap (one 16 MiB segment). Must equal
/// `runtime_config::MONITOR_MIN_MAX_SIZE_BYTES` (checked by a host test).
pub const MIN_MAX_SIZE_BYTES: u64 = 16_777_216;

/// Why a monitor config block was rejected. Shared by the `sandbox.yml` and
/// `SandboxSpec` paths so both front doors enforce the same contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MonitorConfigError {
    /// `max_size_bytes` is below [`MIN_MAX_SIZE_BYTES`].
    MaxSizeTooSmall { min: u64 },
    /// `redact` extra pattern `index` was rejected for `reason`.
    Pattern { index: usize, reason: String },
}

/// Validate the user-supplied parts of a monitor block: the size cap and every
/// extra redaction pattern (see [`validate_spec_pattern`]).
pub fn validate_monitor(
    max_size_bytes: Option<u64>,
    patterns: &[String],
) -> Result<(), MonitorConfigError> {
    if let Some(max) = max_size_bytes {
        if max < MIN_MAX_SIZE_BYTES {
            return Err(MonitorConfigError::MaxSizeTooSmall {
                min: MIN_MAX_SIZE_BYTES,
            });
        }
    }
    for (index, p) in patterns.iter().enumerate() {
        validate_spec_pattern(p).map_err(|reason| MonitorConfigError::Pattern { index, reason })?;
    }
    Ok(())
}

/// One replacement over the (neutralised) input; `ph` is the full placeholder.
struct Hit {
    start: usize,
    end: usize,
    ph: String,
    /// The kind `ph` names.
    kind: RedactKind,
    /// 0 for a known secret, 1 for a URL query value, 2 for every other layer.
    prio: u8,
    /// Start of the whole match that produced this hit (`<= start`): a value
    /// captured after `NAME=` or `Authorization:` needs that context to match
    /// again. Used only by the streaming redactor to choose release points.
    ctx: usize,
}

impl Hit {
    /// Records the start of the surrounding match.
    fn with_ctx(mut self, ctx: usize) -> Self {
        self.ctx = ctx.min(self.start);
        self
    }
}

/// Sorts and merges overlapping or adjacent hits. A merged group is named by
/// its known-secret hit if it has one (so the tag correlates with the secret),
/// else by its first hit (earliest start, then longest, then layer order).
fn merge_hits(mut hits: Vec<Hit>) -> Vec<Hit> {
    // Stable sort: at equal start and end the earlier layer keeps priority.
    hits.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
    let mut merged: Vec<Hit> = Vec::new();
    for h in hits {
        match merged.last_mut() {
            Some(last) if h.start <= last.end => {
                last.end = last.end.max(h.end);
                last.ctx = last.ctx.min(h.ctx);
                if h.prio < last.prio {
                    last.prio = h.prio;
                    last.ph = h.ph;
                    last.kind = h.kind;
                }
            }
            _ => merged.push(h),
        }
    }
    merged
}

/// Merges overlapping or adjacent hits (see [`merge_hits`]) and builds the
/// output.
///
/// With `limit` (a byte offset into `input`) the output stops there: a merged
/// group that starts before it and ends after it is dropped whole.
fn apply_hits(input: String, hits: Vec<Hit>, limit: Option<usize>) -> String {
    let limit = limit.unwrap_or(input.len()).min(input.len());
    if hits.is_empty() {
        return input[..limit].to_owned();
    }
    let merged = merge_hits(hits);
    let mut out = String::with_capacity(input.len());
    let mut pos = 0;
    for h in merged {
        if limit < h.end {
            // The limit is in the gap before this group, or inside it.
            out.push_str(&input[pos..h.start.min(limit)]);
            return out;
        }
        out.push_str(&input[pos..h.start]);
        out.push_str(&h.ph);
        pos = h.end;
    }
    out.push_str(&input[pos..limit]);
    out
}

/// A known-secret hit (priority 0: it names any group it joins).
fn secret_hit(start: usize, end: usize, tag: &str) -> Hit {
    Hit {
        start,
        end,
        ph: format!("[REDACTED:{}:{tag}]", RedactKind::Secret.as_str()),
        kind: RedactKind::Secret,
        prio: 0,
        ctx: start,
    }
}

impl Redactor {
    pub fn new(key: [u8; 32]) -> Self {
        Self {
            key,
            known: RwLock::new(KnownSet::default()),
            host_patterns: RwLock::new(Vec::new()),
            spec_patterns: RwLock::new(Vec::new()),
            stats: AtomicStats::default(),
        }
    }

    /// A redactor with a fresh 32-byte key from the OS RNG.
    ///
    /// Panics if the OS RNG is unavailable: a predictable key would make the
    /// tags guessable, so there is no fallback.
    pub fn with_random_key() -> Self {
        let mut key = [0u8; 32];
        getrandom::fill(&mut key).expect("OS random number generator unavailable");
        Self::new(key)
    }

    pub fn add_secret(&self, value: &str) -> SecretAdded {
        self.add(value, false)
    }

    /// Adds `value` only when `name` looks sensitive. Returns None when it does not
    /// (or when the pair is a pointer to something else: a path, URL or `*_FILE`).
    pub fn add_env(&self, name: &str, value: &str) -> Option<SecretAdded> {
        if !is_sensitive_name(name) || is_pointer_name(name) || is_path_or_url(value) {
            return None;
        }
        Some(self.add(value, true))
    }

    fn add(&self, value: &str, env: bool) -> SecretAdded {
        if value.len() < MIN_SECRET_LEN {
            return SecretAdded::TooShort;
        }
        let tag = tag8(&self.key, value.as_bytes());
        let mut set = self.known.write().unwrap_or_else(|e| e.into_inner());
        set.add(value, tag, env)
    }

    /// Replaces every known secret, token format, URL credential, sensitive
    /// `key=value` and host pattern with its placeholder.
    ///
    /// All layers match against the same neutralised input; overlapping matches
    /// are merged, so no part of a match is ever emitted and a later layer can
    /// never touch bytes an earlier one replaced. Placeholder syntax in the input
    /// is never trusted, so this is not idempotent.
    pub fn redact_str(&self, input: &str) -> String {
        self.redact_str_with(input, RedactOpts::default())
    }

    /// Like `redact_str_with`, but the output ends at the placeholder-safe point
    /// that corresponds to byte `limit` of `input` (a char boundary): bytes of
    /// the input at or after `limit`, and any match that straddles it, are never
    /// emitted. The cut is in INPUT coordinates, so redactions that shrink the
    /// text earlier cannot pull unmatched bytes past the lookahead window in.
    pub(crate) fn redact_str_limited(&self, input: &str, opts: RedactOpts, limit: usize) -> String {
        let limit = floor_boundary(input, limit);
        let neutral_limit = input[..limit].replace(LITERAL_FROM, LITERAL_TO).len();
        self.redact_inner(input, opts, Some(neutral_limit))
    }

    /// `redact_str` with options; every layer is shared with the plain call.
    pub(crate) fn redact_str_with(&self, input: &str, opts: RedactOpts) -> String {
        self.redact_inner(input, opts, None)
    }

    /// `limit` is a byte offset into the neutralised input.
    fn redact_inner(&self, input: &str, opts: RedactOpts, limit: Option<usize>) -> String {
        let neutral = input.replace(LITERAL_FROM, LITERAL_TO);
        let hits = self.collect_hits(&neutral, opts);
        apply_hits(neutral, hits, limit)
    }

    /// Format-layer findings in `text` (token formats, JWT, PEM, auth headers,
    /// URL userinfo and query values; not known secrets, not user or spec
    /// patterns, not argument positions): `(kind, byte range into text)`,
    /// unmerged and sorted by start. Shares the matcher with `redact_str`, which
    /// matches over the neutralised input; ranges are mapped back to `text`.
    pub fn find_formats(text: &str) -> Vec<(RedactKind, std::ops::Range<usize>)> {
        static MATCHER: std::sync::OnceLock<Redactor> = std::sync::OnceLock::new();
        let r = MATCHER.get_or_init(|| Redactor::new([0u8; 32]));
        let neutral = text.replace(LITERAL_FROM, LITERAL_TO);
        let mut hits = Vec::new();
        formats::scan(r, &neutral, &mut hits);
        // Each `[REDACTED:` grew by `LITERAL_TO.len() - LITERAL_FROM.len()` bytes,
        // inserted after the first `[REDACTED` bytes (before the `:`).
        let grow = LITERAL_TO.len() - LITERAL_FROM.len();
        let at = LITERAL_FROM.len() - 1;
        let starts: Vec<usize> = text.match_indices(LITERAL_FROM).map(|(i, _)| i).collect();
        let back = |n: usize| -> usize {
            let mut shift = 0;
            for (i, &o) in starts.iter().enumerate() {
                let ns = o + i * grow;
                if n < ns + at {
                    break;
                }
                if n < ns + at + grow {
                    return o + at;
                }
                shift = (i + 1) * grow;
            }
            n - shift
        };
        let mut out: Vec<_> = hits
            .into_iter()
            .map(|h| (h.kind, back(h.start)..back(h.end)))
            .collect();
        out.sort_by(|a, b| a.1.start.cmp(&b.1.start).then(b.1.end.cmp(&a.1.end)));
        out
    }

    /// Every layer's hits over an already neutralised input (unmerged).
    fn collect_hits(&self, neutral: &str, opts: RedactOpts) -> Vec<Hit> {
        let mut hits: Vec<Hit> = self
            .known
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .hits(neutral, opts.skip_env_known)
            .into_iter()
            .map(|(start, end, tag)| secret_hit(start, end, tag))
            .collect();
        formats::scan(self, neutral, &mut hits);
        args::scan_text(self, neutral, &mut hits);
        for re in self
            .host_patterns
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
        {
            for m in re.find_iter(neutral).filter(|m| !m.is_empty()) {
                hits.push(self.hit(RedactKind::Pattern, neutral, m.start(), m.end()));
            }
        }
        if opts.scrub_query {
            formats::scan_url(self, neutral, 0, neutral.len(), &mut hits);
        }
        hits
    }

    /// A hit over `input[start..end]`, tagged by the HMAC of those bytes.
    fn hit(&self, kind: RedactKind, input: &str, start: usize, end: usize) -> Hit {
        Hit {
            start,
            end,
            ph: self.placeholder(kind, &input.as_bytes()[start..end]),
            kind,
            // A URL's own query rule names an overlapping group before generic layers.
            prio: if kind == RedactKind::Query { 1 } else { 2 },
            ctx: start,
        }
    }

    /// Extra regexes; the whole match is replaced (kind `Pattern`). `Host`
    /// patterns apply to every `redact_str`; `SpecPty` patterns are applied only
    /// by the streaming redactor. On error the previous patterns of that scope
    /// stay in place.
    pub fn set_extra_patterns(
        &self,
        scope: PatternScope,
        patterns: &[String],
    ) -> Result<(), PatternError> {
        let mut compiled = Vec::with_capacity(patterns.len());
        for (index, p) in patterns.iter().enumerate() {
            let re = Regex::new(p).map_err(|error| PatternError::Invalid { index, error })?;
            if scope == PatternScope::SpecPty && validate_spec_pattern(p).is_err() {
                return Err(PatternError::TooBroad { index });
            }
            compiled.push(re);
        }
        let slot = match scope {
            PatternScope::Host => &self.host_patterns,
            PatternScope::SpecPty => &self.spec_patterns,
        };
        *slot.write().unwrap_or_else(|e| e.into_inner()) = compiled;
        Ok(())
    }

    /// The spec-supplied PTY patterns (applied by the streaming redactor).
    pub(crate) fn spec_pty_patterns(&self) -> Vec<Regex> {
        self.spec_patterns
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn placeholder(&self, kind: RedactKind, value: &[u8]) -> String {
        format!("[REDACTED:{}:{}]", kind.as_str(), tag8(&self.key, value))
    }

    /// Length in bytes of the longest pattern the known layer can match.
    pub(crate) fn longest_known_len(&self) -> usize {
        self.known
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .longest()
    }
}

/// Fields whose value is replaced by `<name>_len` (spec §8.1 backstop).
const CONTENT_FIELDS: [&str; 5] = ["content", "body", "payload", "stdin", "data"];
/// Fields where env-derived known secrets are not applied.
const PATH_FIELDS: [&str; 5] = ["path", "cwd", "exe", "old", "new"];

/// Largest char boundary at or below `i`.
fn floor_boundary(s: &str, mut i: usize) -> usize {
    if i >= s.len() {
        return s.len();
    }
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn json_len(v: &Value) -> usize {
    match v {
        Value::String(s) => s.len(),
        other => serde_json::to_vec(other).map_or(0, |b| b.len()),
    }
}

fn collect_strings<'a>(v: &'a mut Value, out: &mut Vec<&'a mut String>) {
    match v {
        Value::String(s) => out.push(s),
        Value::Array(a) => a.iter_mut().for_each(|x| collect_strings(x, out)),
        Value::Object(m) => m.values_mut().for_each(|x| collect_strings(x, out)),
        _ => {}
    }
}

fn count_placeholders(v: &Value) -> u64 {
    match v {
        Value::String(s) => s.matches("[REDACTED:").count() as u64,
        Value::Array(a) => a.iter().map(count_placeholders).sum(),
        Value::Object(m) => m.values().map(count_placeholders).sum(),
        _ => 0,
    }
}

/// Field walk for one event.
struct Walk<'a> {
    r: &'a Redactor,
    src: Source,
    truncated: u64,
}

impl Walk<'_> {
    fn value(&mut self, v: &mut Value, opts: RedactOpts) {
        match v {
            Value::String(s) => *s = self.string(s, opts),
            Value::Array(a) => a.iter_mut().for_each(|x| self.value(x, opts)),
            Value::Object(m) => self.object(m, opts, true),
            _ => {}
        }
    }

    /// `nested` maps come from the event's field values: their keys are data and
    /// are redacted like values. Top-level keys are static field names.
    fn object(&mut self, m: &mut Map<String, Value>, opts: RedactOpts, nested: bool) {
        #[cfg(test)]
        if PANIC_IN_WALK.with(|c| c.get()) {
            panic!("injected redaction panic");
        }
        let keys: Vec<String> = m.keys().cloned().collect();
        for key in keys {
            let k = key.as_str();
            if CONTENT_FIELDS.contains(&k) {
                if let Some(v) = m.remove(&key) {
                    m.insert(format!("{key}_len"), Value::from(json_len(&v)));
                }
            } else if k == "env" {
                if let Some(v) = m.remove(&key) {
                    let v = self.env_names(v);
                    m.insert(key, v);
                }
            } else if k == "argv" && m[k].is_array() {
                if let Some(Value::Array(a)) = m.remove(&key) {
                    let v = self.argv(a);
                    m.insert(key, v);
                }
            } else {
                let mut o = opts;
                if PATH_FIELDS.contains(&k) {
                    o.skip_env_known = true;
                }
                if self.src == Source::Net && (k == "path" || k == "url") {
                    o.scrub_query = true;
                }
                let secret_name = is_sensitive_name(k) && !is_pointer_name(k);
                if let Some(v) = m.get_mut(&key) {
                    match v {
                        Value::String(s) if secret_name && !s.is_empty() => {
                            *v = Value::String(self.r.placeholder(RedactKind::Arg, s.as_bytes()));
                        }
                        _ => self.value(v, o),
                    }
                }
            }
        }
        if nested {
            self.rename_keys(m);
        }
    }

    /// Redacts every key of a nested map; keys that collapse to the same text
    /// stay as separate entries (`#2`, `#3`, ...).
    fn rename_keys(&mut self, m: &mut Map<String, Value>) {
        let old = std::mem::take(m);
        for (k, v) in old {
            let mut nk = self.string(&k, RedactOpts::default());
            if m.contains_key(&nk) {
                let base = nk.clone();
                let mut n = 2;
                while m.contains_key(&nk) {
                    nk = format!("{base}#{n}");
                    n += 1;
                }
            }
            m.insert(nk, v);
        }
    }

    /// Keeps names only; values are discarded, not redacted.
    fn env_names(&mut self, v: Value) -> Value {
        let name_of = |s: &str| s.split('=').next().unwrap_or_default().to_owned();
        let names: Vec<String> = match v {
            Value::Array(a) => a
                .into_iter()
                .flat_map(|e| match e {
                    Value::String(s) => vec![name_of(&s)],
                    Value::Object(m) => m.into_iter().map(|(k, _)| k).collect(),
                    _ => Vec::new(),
                })
                .collect(),
            Value::Object(m) => m.into_iter().map(|(k, _)| k).collect(),
            Value::String(s) => vec![name_of(&s)],
            other => return other,
        };
        Value::Array(
            names
                .iter()
                .map(|n| Value::String(self.string(n, RedactOpts::default())))
                .collect(),
        )
    }

    /// Positional redaction over the string elements; non-strings keep their
    /// slot (as an empty string for the rule) and their value.
    fn argv(&mut self, a: Vec<Value>) -> Value {
        let strs: Vec<&str> = a.iter().map(|v| v.as_str().unwrap_or("")).collect();
        // Bound the work: nothing past the lookahead window is ever emitted.
        let windowed: Vec<String> = strs
            .iter()
            .map(|s| s[..floor_boundary(s, MAX_STRING_FIELD + REDACT_LOOKAHEAD)].to_owned())
            .collect();
        let origs: Vec<usize> = strs.iter().map(|s| s.len()).collect();
        let red = self.r.redact_argv(&windowed);
        let mut out = Vec::with_capacity(a.len());
        for (i, v) in a.iter().enumerate() {
            if !v.is_string() {
                out.push(v.clone());
                continue;
            }
            let mut s = red[i].clone();
            if origs[i] > MAX_STRING_FIELD {
                // When no positional rule touched the element it is plain text:
                // cut it in input coordinates, like any other string.
                let opts = RedactOpts::default();
                if s == self.r.redact_str_with(&windowed[i], opts) {
                    s = self
                        .r
                        .redact_str_limited(&windowed[i], opts, MAX_STRING_FIELD);
                }
            }
            out.push(Value::String(self.finish(s, origs[i])));
        }
        Value::Array(out)
    }

    /// Redact first (over the string plus a lookahead), cut afterwards.
    fn string(&mut self, s: &str, opts: RedactOpts) -> String {
        let window = &s[..floor_boundary(s, MAX_STRING_FIELD + REDACT_LOOKAHEAD)];
        let out = if s.len() > MAX_STRING_FIELD {
            self.r.redact_str_limited(window, opts, MAX_STRING_FIELD)
        } else {
            self.r.redact_str_with(window, opts)
        };
        self.finish(out, s.len())
    }

    /// Cuts an already redacted string to `MAX_STRING_FIELD` (never inside a
    /// placeholder) and marks it when the original was longer.
    fn finish(&mut self, mut out: String, orig_len: usize) -> String {
        if orig_len <= MAX_STRING_FIELD {
            return out;
        }
        let mut cut = floor_boundary(&out, MAX_STRING_FIELD);
        // No other `[` can occur inside a placeholder, so the last one before the
        // cut is the start of any placeholder the cut would split.
        if let Some(p) = out[..cut].rfind('[') {
            if out[p..].starts_with("[REDACTED:")
                && out[p..].find(']').is_some_and(|e| p + e >= cut)
            {
                cut = p;
            }
        }
        out.truncate(cut);
        out.push_str(&format!("…[TRUNCATED:{orig_len}]"));
        self.truncated += 1;
        out
    }
}

/// Replaces the largest strings with `[TRUNCATED:<len>]`, largest first, until
/// the serialized fields fit `MAX_EVENT_BYTES`. Returns how many were replaced.
fn shrink_to_cap(fields: &mut Map<String, Value>) -> u64 {
    let ser = |s: &str| serde_json::to_string(s).map_or(s.len() + 2, |j| j.len());
    let mut total = serde_json::to_vec(&*fields).map_or(usize::MAX, |b| b.len());
    if total <= MAX_EVENT_BYTES {
        return 0;
    }
    let mut strings: Vec<&mut String> = Vec::new();
    fields
        .values_mut()
        .for_each(|v| collect_strings(v, &mut strings));
    strings.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let mut replaced = 0;
    for s in strings {
        if total <= MAX_EVENT_BYTES {
            break;
        }
        let marker = format!("[TRUNCATED:{}]", s.len());
        let (old, new) = (ser(s), ser(&marker));
        if new >= old {
            break; // sorted: nothing further can shrink
        }
        total = total - old + new;
        *s = marker;
        replaced += 1;
    }
    if total > MAX_EVENT_BYTES {
        // Only reachable with a huge number of small values or keys.
        let len = total;
        *fields = Map::new();
        fields.insert("event_too_large".into(), Value::from(len));
        replaced += 1;
    }
    replaced
}

impl Redactor {
    /// Redacts every field of `ev`. Fail closed: if redaction panics, the event
    /// is replaced by a `redaction.error` stub that carries only the original kind.
    pub fn apply(&self, ev: RawEvent) -> Redacted<CleanEvent> {
        let (src, orig_kind, origin, gts, fields) = ev.into_parts();
        self.stats.events.fetch_add(1, Ordering::Relaxed);
        install_panic_hook();
        let done = catch_unwind(AssertUnwindSafe(|| {
            let _quiet = InRedaction::enter();
            let mut walk = Walk {
                r: self,
                src,
                truncated: 0,
            };
            let mut fields = fields;
            walk.object(&mut fields, RedactOpts::default(), false);
            let truncated = walk.truncated + shrink_to_cap(&mut fields);
            let replacements = fields.values().map(count_placeholders).sum::<u64>();
            (fields, replacements, truncated)
        }));
        match done {
            Ok((fields, replacements, truncated)) => {
                self.stats
                    .replacements
                    .fetch_add(replacements, Ordering::Relaxed);
                self.stats.truncated.fetch_add(truncated, Ordering::Relaxed);
                Redacted::new(CleanEvent::new(src, orig_kind, origin, gts, fields))
            }
            Err(_) => {
                self.stats.errors.fetch_add(1, Ordering::Relaxed);
                let mut fields = Map::new();
                fields.insert("orig_kind".into(), Value::from(orig_kind));
                Redacted::new(CleanEvent::new(
                    src,
                    kind::REDACTION_ERROR,
                    origin,
                    None,
                    fields,
                ))
            }
        }
    }

    pub fn stats(&self) -> RedactStats {
        let s = &self.stats;
        RedactStats {
            events: s.events.load(Ordering::Relaxed),
            replacements: s.replacements.load(Ordering::Relaxed),
            errors: s.errors.load(Ordering::Relaxed),
            truncated: s.truncated.load(Ordering::Relaxed),
        }
    }
}

const SENSITIVE: [&str; 10] = [
    "KEY",
    "TOKEN",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "CREDENTIAL",
    "AUTH",
    "COOKIE",
    "PRIVATE",
    "DSN",
];

/// Case-insensitive substring rule. `AUTHOR` does not count as `AUTH`, but
/// `AUTHORIZ…` (AUTHORIZATION) does.
pub fn is_sensitive_name(name: &str) -> bool {
    let upper = name
        .to_ascii_uppercase()
        .replace("AUTHORIZ", "AUTHIZ")
        .replace("AUTHOR", "");
    SENSITIVE.iter().any(|s| upper.contains(s))
}

fn is_pointer_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    ["_FILE", "_PATH", "_DIR", "_SOCK", "_URL"]
        .iter()
        .any(|s| upper.ends_with(s))
}

fn is_path_or_url(value: &str) -> bool {
    if value.starts_with('/') {
        return true;
    }
    match value.find("://") {
        Some(i) if i > 0 => {
            let scheme = &value[..i];
            scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        }
        _ => false,
    }
}

#[cfg(test)]
mod validate_monitor_tests {
    use super::*;

    #[test]
    fn validates_size_and_patterns() {
        assert!(validate_monitor(None, &[]).is_ok());
        assert!(validate_monitor(Some(MIN_MAX_SIZE_BYTES), &["ACME-[0-9]{6}".into()]).is_ok());
        assert_eq!(
            validate_monitor(Some(1), &[]),
            Err(MonitorConfigError::MaxSizeTooSmall {
                min: MIN_MAX_SIZE_BYTES
            })
        );
        assert!(matches!(
            validate_monitor(None, &["ok-[0-9]+".into(), ".+".into()]),
            Err(MonitorConfigError::Pattern { index: 1, .. })
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hmac::tag8;

    fn r() -> Redactor {
        Redactor::new([7u8; 32])
    }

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
        use base64::Engine;
        let r = r();
        r.add_secret("pa55/word+with=chars");
        let b64 = base64::engine::general_purpose::STANDARD.encode("pa55/word+with=chars");
        let pct = "pa55%2Fword%2Bwith%3Dchars";
        let out = r.redact_str(&format!("{b64} {pct}"));
        let tag = tag8(&[7u8; 32], b"pa55/word+with=chars");
        assert_eq!(
            out,
            format!("[REDACTED:secret:{tag}] [REDACTED:secret:{tag}]")
        );
    }

    #[test]
    fn different_keys_give_different_tags() {
        let a = Redactor::new([1u8; 32]);
        a.add_secret("same-secret-value");
        let b = Redactor::new([2u8; 32]);
        b.add_secret("same-secret-value");
        assert_ne!(
            a.redact_str("same-secret-value"),
            b.redact_str("same-secret-value")
        );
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
        assert_eq!(
            r.add_env("ANTHROPIC_API_KEY", "value-of-the-key-1"),
            Some(SecretAdded::Added)
        );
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

    #[test]
    fn sensitive_name_rule() {
        assert!(
            !is_sensitive_name("GIT_AUTHOR_NAME")
                && is_sensitive_name("NANOSB_DOCKER_AUTH")
                && is_sensitive_name("api-token")
        );
    }

    #[test]
    fn base64_alignments_catch_embedded_secret() {
        use base64::Engine;
        let secret = "tok-ABCDEFGH-12345678";
        let r = r();
        r.add_secret(secret);
        let forms = known::b64_inner_forms(secret.as_bytes());
        assert_eq!(forms.len(), 6);
        for prefix in ["", "u:", "user:", "ab:"] {
            let b64 = base64::engine::general_purpose::STANDARD.encode(format!("{prefix}{secret}"));
            assert!(
                forms.iter().any(|f| b64.contains(f.as_str())),
                "no inner form for prefix {prefix:?}"
            );
            let out = r.redact_str(&format!("auth = {b64}"));
            assert!(out.contains("[REDACTED:secret:"));
            assert!(
                forms.iter().all(|f| !out.contains(f.as_str())),
                "inner form survived for prefix {prefix:?}"
            );
        }
    }

    #[test]
    fn eight_byte_secret_is_caught_inside_basic_auth() {
        use base64::Engine;
        let r = r();
        r.add_secret("hunter22");
        let forms = known::b64_inner_forms(b"hunter22");
        assert_eq!(forms.len(), 6);
        let b64 = base64::engine::general_purpose::STANDARD.encode("user:hunter22");
        let out = r.redact_str(&format!("Authorization: Basic {b64}"));
        assert!(out.contains("[REDACTED:secret:"), "{out}");
        assert!(forms.iter().all(|f| !out.contains(f.as_str())), "{out}");
    }

    #[test]
    fn authorization_names_are_sensitive_but_author_is_not() {
        assert!(is_sensitive_name("HTTP_AUTHORIZATION"));
        assert!(is_sensitive_name("PROXY_AUTHORIZATION"));
        assert!(is_sensitive_name("authorization"));
        assert!(!is_sensitive_name("GIT_AUTHOR_NAME"));
        assert!(!is_sensitive_name("--author"));
    }

    #[test]
    fn partially_overlapping_secrets_leave_no_tail() {
        let r = r();
        r.add_secret("secret-AAAA-BBBB");
        r.add_secret("BBBB-CCCC-secret");
        let out = r.redact_str("x secret-AAAA-BBBB-CCCC-secret y");
        for frag in ["AAAA", "BBBB", "CCCC"] {
            assert!(!out.contains(frag), "{frag} survived: {out}");
        }
        let tag = tag8(&[7u8; 32], b"secret-AAAA-BBBB");
        assert_eq!(out, format!("x [REDACTED:secret:{tag}] y"));
    }

    #[test]
    fn overlap_across_exact_and_folded_automata_leaves_no_tail() {
        let r = r();
        r.add_secret("p@ss!word-1");
        r.add_secret("%21word-1ZZZZ-extra");
        let out = r.redact_str("a p%40ss%21word-1ZZZZ-extra b");
        for frag in ["ZZZZ", "extra", "word", "%21"] {
            assert!(!out.contains(frag), "{frag} survived: {out}");
        }
        assert!(
            out.starts_with("a [REDACTED:secret:") && out.ends_with("] b"),
            "{out}"
        );
    }

    #[test]
    fn percent_variants_from_common_encoders() {
        let r = r();
        r.add_secret("p@ss!word-1");
        r.add_secret("a/b@c-1234");
        for wire in ["p%40ss!word-1", "a/b%40c-1234"] {
            let out = r.redact_str(&format!("x {wire} y"));
            assert!(
                out.starts_with("x [REDACTED:secret:") && out.ends_with("] y"),
                "{wire:?} -> {out:?}"
            );
        }
    }

    #[test]
    fn percent_hex_and_json_forms() {
        let secret = "a-b/c_d.e~f+g h\"q";
        let r = r();
        r.add_secret(secret);
        for wire in [
            "a-b%2Fc_d.e~f%2Bg%20h%22q",
            "a-b%2fc_d.e~f%2bg%20h%22q",
            "a-b%2Fc_d.e~f%2Bg+h%22q",
            &hex::encode(secret),
            &hex::encode_upper(secret),
            r#"a-b/c_d.e~f+g h\"q"#,
        ] {
            let out = r.redact_str(&format!("x {wire} y"));
            assert!(
                out.starts_with("x [REDACTED:secret:") && out.ends_with("] y"),
                "form {wire:?} -> {out:?}"
            );
        }
    }

    #[test]
    fn add_env_skips_paths_urls_and_pointer_names() {
        let r = r();
        assert_eq!(r.add_env("SSH_AUTH_SOCK", "/tmp/ssh-abc/agent.123"), None);
        assert_eq!(r.add_env("GH_TOKEN_FILE", "run-secrets-gh-token"), None);
        assert_eq!(r.add_env("X_TOKEN", "/home/developer/.ssh"), None);
        assert_eq!(
            r.add_env("AUTH_ENDPOINT_KEY", "https://login.example.com/oauth"),
            None
        );
        assert_eq!(
            r.redact_str("/home/developer/.ssh/id_ed25519"),
            "/home/developer/.ssh/id_ed25519"
        );
    }

    #[test]
    fn placeholder_and_longest_len() {
        let r = r();
        assert_eq!(r.longest_known_len(), 0);
        r.add_secret("abcdefgh-longer");
        let tag = tag8(&[7u8; 32], b"v");
        assert_eq!(
            r.placeholder(RedactKind::ApiKey, b"v"),
            format!("[REDACTED:apikey:{tag}]")
        );
        assert!(r.longest_known_len() >= "abcdefgh-longer".len());
        assert_eq!(RedactKind::Pattern.as_str(), "pattern");
        assert_eq!(
            Redactor::with_random_key().add_secret("abcdefgh"),
            SecretAdded::Added
        );
    }

    #[test]
    fn literal_placeholder_in_input_is_neutralised() {
        let r = r();
        assert_eq!(
            r.redact_str("[REDACTED:secret:deadbeef]"),
            "[REDACTED-LITERAL:secret:deadbeef]"
        );
    }

    // ---- Redactor::apply ----

    use crate::event::{kind, RawEvent, Source};
    use serde_json::{json, Map, Value};

    fn clean(r: &Redactor, ev: RawEvent) -> Map<String, Value> {
        r.apply(ev).into_inner().fields().clone()
    }

    #[test]
    fn secret_straddling_the_size_limit_is_not_leaked() {
        let key = "sk-ant-api03-BBBBBBBBBBBBBBBBBBBBBBBB";
        let big = format!(
            "{}{}{}",
            "a".repeat(MAX_STRING_FIELD - 10),
            key,
            "z".repeat(100_000)
        );
        let f = clean(
            &r(),
            RawEvent::new(Source::Proc, kind::PROC_EXEC).field("cmdline", big),
        );
        let s = f["cmdline"].as_str().unwrap();
        assert!(!s.contains("sk-ant") && !s.contains("BBBB"));
        assert!(s.contains("[TRUNCATED:"));
        assert!(!s.contains("[REDACTED") || s.matches('[').count() == 1);
    }

    #[test]
    fn truncation_never_cuts_inside_a_placeholder() {
        // Put the placeholder so that MAX_STRING_FIELD lands in its middle,
        // for every offset around the limit.
        let r = r();
        r.add_secret("known-secret-xyz");
        for back in 0..40 {
            let big = format!(
                "{}known-secret-xyz{}",
                "a".repeat(MAX_STRING_FIELD - back),
                "b".repeat(5_000)
            );
            let f = clean(
                &r,
                RawEvent::new(Source::Proc, kind::PROC_EXEC).field("c", big),
            );
            let s = f["c"].as_str().unwrap();
            let body = s.split("…[TRUNCATED:").next().unwrap();
            assert!(body.len() <= MAX_STRING_FIELD, "back={back}");
            // Every "[REDACTED" in the output is a complete placeholder.
            for (i, _) in body.match_indices("[REDACTED") {
                assert!(body[i..].contains(']'), "back={back}: partial placeholder");
            }
            assert!(!body.contains("known-secret"), "back={back}");
        }
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        let big = "é".repeat(MAX_STRING_FIELD); // 2 bytes each, odd cut points
        let f = clean(
            &r(),
            RawEvent::new(Source::Proc, kind::PROC_EXEC).field("c", big),
        );
        let s = f["c"].as_str().unwrap();
        assert!(s.ends_with(&format!("…[TRUNCATED:{}]", MAX_STRING_FIELD * 2)));
        assert!(s.len() <= MAX_STRING_FIELD + 40);
    }

    #[test]
    fn event_size_is_capped() {
        let argv: Vec<String> = (0..30)
            .map(|i| format!("{i}{}", "q".repeat(65_000)))
            .collect();
        let ev = r().apply(RawEvent::new(Source::Proc, kind::PROC_EXEC).field("argv", argv));
        assert!(serde_json::to_vec(ev.inner().fields()).unwrap().len() <= MAX_EVENT_BYTES);
        let all = serde_json::to_string(ev.inner().fields()).unwrap();
        assert!(all.contains("[TRUNCATED:"));
    }

    #[test]
    fn nested_object_keys_are_redacted_and_kept_distinct() {
        let r = r();
        let tok = "ghp_CANARY6789abcdefghijABCDEFGHIJ0123";
        let f = clean(
            &r,
            RawEvent::new(Source::Net, kind::NET_HTTP)
                .field("hdrs", json!({ tok: 1, "inner": { tok: 2 }, "plain": 3 })),
        );
        let all = serde_json::to_string(&f).unwrap();
        assert!(!all.contains(tok), "{all}");
        let hdrs = f["hdrs"].as_object().unwrap();
        assert_eq!(hdrs.len(), 3, "{all}");
        assert!(hdrs.contains_key("plain"));
        let inner = f["hdrs"]["inner"].as_object().unwrap();
        assert_eq!(inner.len(), 1);
        assert!(inner.keys().next().unwrap().starts_with("[REDACTED:"));
        // Two different keys that redact to one placeholder keep both entries.
        let f = clean(
            &r,
            RawEvent::new(Source::Net, kind::NET_HTTP)
                .field("h", json!({ "x ghp_CANARY6789abcdefghijABCDEFGHIJ0123": 1, "ghp_CANARY6789abcdefghijABCDEFGHIJ0123 y": 2 })),
        );
        assert_eq!(f["h"].as_object().unwrap().len(), 2, "{f:?}");
    }

    #[test]
    fn sensitive_field_names_redact_string_values() {
        let r = r();
        let f = clean(
            &r,
            RawEvent::new(Source::Net, kind::NET_HTTP)
                .field("token", "plainopaquevalue123")
                .field("cfg", json!({ "password": "hunter2hunter2x", "n": "ok" }))
                .field("token_file", "/run/x")
                .field("cfg2", json!({ "api_key_path": "/run/y", "secret": "" })),
        );
        let ph = r.placeholder(RedactKind::Arg, b"plainopaquevalue123");
        assert_eq!(f["token"], json!(ph));
        let ph2 = r.placeholder(RedactKind::Arg, b"hunter2hunter2x");
        assert_eq!(f["cfg"]["password"], json!(ph2));
        assert_eq!(f["cfg"]["n"], json!("ok"));
        assert_eq!(f["token_file"], json!("/run/x"));
        assert_eq!(f["cfg2"]["api_key_path"], json!("/run/y"));
        assert_eq!(f["cfg2"]["secret"], json!(""));
    }

    #[test]
    fn net_path_query_is_scrubbed_and_fs_path_is_kept() {
        let r = r();
        r.add_env("X_SECRET", "developer-home-value");
        let f = clean(
            &r,
            RawEvent::new(Source::Net, kind::NET_HTTP).field("path", "/a?t=opaque-value-123"),
        );
        assert!(f["path"]
            .as_str()
            .unwrap()
            .starts_with("/a?t=[REDACTED:query:"));
        let f = clean(
            &r,
            RawEvent::new(Source::Fs, kind::FS_OPEN)
                .field("path", "/srv/developer-home-value/x?y=1"),
        );
        assert_eq!(f["path"], "/srv/developer-home-value/x?y=1");
        // The same query on a non-Net source is not touched.
        let f = clean(
            &r,
            RawEvent::new(Source::Fs, kind::FS_OPEN).field("path", "/a?t=opaque-value-123"),
        );
        assert_eq!(f["path"], "/a?t=opaque-value-123");
        // Net `url` without a scheme.
        let f = clean(
            &r,
            RawEvent::new(Source::Net, kind::NET_HTTP).field("url", "host.test/p?k=v1v2v3"),
        );
        assert!(f["url"].as_str().unwrap().contains("?k=[REDACTED:query:"));
    }

    #[test]
    fn path_fields_still_get_non_env_secrets_and_format_rules() {
        let r = r();
        r.add_env("X_SECRET", "developer-home-value");
        r.add_secret("plain-added-secret-1");
        let f = clean(
            &r,
            RawEvent::new(Source::Fs, kind::FS_OPEN)
                .field("path", "/srv/plain-added-secret-1/developer-home-value")
                .field("cwd", "/home/developer-home-value")
                .field("exe", "/tmp/sk-ant-api03-CCCCCCCCCCCCCCCCCCCCCCCC"),
        );
        assert_eq!(
            f["path"].as_str().unwrap().replace(
                &r.placeholder(RedactKind::Secret, b"plain-added-secret-1"),
                "<P>"
            ),
            "/srv/<P>/developer-home-value"
        );
        assert_eq!(f["cwd"], "/home/developer-home-value");
        assert!(!f["exe"].as_str().unwrap().contains("sk-ant"));
        // Outside a path field the env-derived secret is redacted.
        let f = clean(
            &r,
            RawEvent::new(Source::Fs, kind::FS_OPEN).field("note", "x developer-home-value"),
        );
        assert!(f["note"].as_str().unwrap().contains("[REDACTED:secret:"));
    }

    #[test]
    fn nested_strings_and_argv_are_redacted() {
        let r = r();
        r.add_secret("known-secret-xyz");
        let f = clean(
            &r,
            RawEvent::new(Source::Proc, kind::PROC_EXEC)
                .field(
                    "argv",
                    json!([
                        "curl",
                        "--token",
                        "t-123456",
                        "https://h.test/?q=known-secret-xyz"
                    ]),
                )
                .field("meta", json!({"note": "uses known-secret-xyz", "pid": 7})),
        );
        let s = serde_json::to_string(&f).unwrap();
        assert!(!s.contains("known-secret-xyz") && !s.contains("t-123456"));
        assert_eq!(f["meta"]["pid"], 7);
    }

    #[test]
    fn deeply_nested_values_are_walked() {
        let r = r();
        r.add_secret("known-secret-xyz");
        let f = clean(
            &r,
            RawEvent::new(Source::Proc, kind::PROC_EXEC).field(
                "items",
                json!([
                    {"a": [{"b": "known-secret-xyz", "content": "raw body", "env": {"K": "v"}}]},
                    ["x", {"argv": ["tool", "--password", "hunter2hunter2"]}]
                ]),
            ),
        );
        let s = serde_json::to_string(&f).unwrap();
        assert!(!s.contains("known-secret-xyz"), "{s}");
        assert!(!s.contains("raw body"), "{s}");
        assert!(!s.contains("hunter2"), "{s}");
        let inner = &f["items"][0]["a"][0];
        assert!(inner.get("content").is_none());
        assert_eq!(inner["content_len"], 8);
        assert_eq!(inner["env"], json!(["K"]));
    }

    #[test]
    fn env_values_are_dropped_not_redacted() {
        let f = clean(
            &r(),
            RawEvent::new(Source::Exec, kind::EXEC_REQUEST)
                .field("env", json!(["PATH=/usr/bin", "API_KEY=abc"])),
        );
        assert_eq!(f["env"], json!(["PATH", "API_KEY"]));
        let f = clean(
            &r(),
            RawEvent::new(Source::Exec, kind::EXEC_REQUEST)
                .field("env", json!({"HOME": "/root", "TOKEN": "zzz"})),
        );
        let mut names: Vec<_> = f["env"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["HOME", "TOKEN"]);
        // Plain names stay; a lone "NAME=value" string keeps only the name.
        let f = clean(
            &r(),
            RawEvent::new(Source::Exec, kind::EXEC_REQUEST).field("env", "A=secretvalue"),
        );
        assert_eq!(f["env"], json!(["A"]));
    }

    #[test]
    fn content_fields_become_lengths() {
        let f = clean(
            &r(),
            RawEvent::new(Source::Exec, kind::EXEC_FS)
                .field("path", "/home/developer/.env")
                .field("content", "SECRET=1\n"),
        );
        assert!(!f.contains_key("content"));
        assert_eq!(f["content_len"], 9);
        assert_eq!(f["path"], "/home/developer/.env");
        for name in ["body", "payload", "stdin", "data"] {
            let mut ev = RawEvent::new(Source::Exec, kind::EXEC_FS);
            ev = match name {
                "body" => ev.field("body", "abc"),
                "payload" => ev.field("payload", "abc"),
                "stdin" => ev.field("stdin", "abc"),
                _ => ev.field("data", "abc"),
            };
            let f = clean(&r(), ev);
            assert!(!f.contains_key(name), "{name}");
            assert_eq!(f[&format!("{name}_len")], 3);
        }
        // Multi-byte: length is in bytes. Non-string values use their JSON size.
        let f = clean(
            &r(),
            RawEvent::new(Source::Exec, kind::EXEC_FS)
                .field("content", "é")
                .field("data", json!({"k": "v"})),
        );
        assert_eq!(f["content_len"], 2);
        assert_eq!(f["data_len"], 9);
    }

    #[test]
    fn oversized_string_is_truncated_then_redacted() {
        let big = format!(
            "{}{}",
            "a".repeat(10 * 1024 * 1024),
            "sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAA"
        );
        let started = std::time::Instant::now();
        let f = clean(
            &r(),
            RawEvent::new(Source::Proc, kind::PROC_EXEC).field("cmdline", big),
        );
        let s = f["cmdline"].as_str().unwrap();
        assert!(s.len() < MAX_STRING_FIELD + 64);
        assert!(s.ends_with("[TRUNCATED:10485797]"));
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn oversized_argv_element_is_truncated_without_scanning_it_all() {
        let big = "a".repeat(10 * 1024 * 1024);
        let started = std::time::Instant::now();
        let f = clean(
            &r(),
            RawEvent::new(Source::Proc, kind::PROC_EXEC).field("argv", json!(["echo", big])),
        );
        let a = f["argv"][1].as_str().unwrap();
        assert!(a.len() < MAX_STRING_FIELD + 64 && a.ends_with("[TRUNCATED:10485760]"));
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn stats_count_events_and_replacements() {
        let r = r();
        r.add_secret("known-secret-xyz");
        r.apply(
            RawEvent::new(Source::Proc, kind::PROC_EXEC)
                .field("a", "known-secret-xyz known-secret-xyz"),
        );
        let st = r.stats();
        assert_eq!((st.events, st.replacements, st.errors), (1, 2, 0));
        r.apply(RawEvent::new(Source::Proc, kind::PROC_EXEC).field("a", "x".repeat(70_000)));
        let st = r.stats();
        assert_eq!((st.events, st.replacements, st.truncated), (2, 2, 1));
    }

    #[test]
    fn panic_in_redaction_yields_error_stub() {
        let r = r();
        r.add_secret("known-secret-xyz");
        PANIC_IN_WALK.with(|c| c.set(true));
        let ev = r.apply(
            RawEvent::new(Source::Proc, kind::PROC_EXEC)
                .guest_origin()
                .field("argv", json!(["known-secret-xyz"])),
        );
        PANIC_IN_WALK.with(|c| c.set(false));
        let ev = ev.into_inner();
        assert_eq!(ev.kind(), "redaction.error");
        assert_eq!(ev.src(), Source::Proc);
        assert_eq!(ev.origin(), crate::event::Origin::Guest);
        assert_eq!(
            Value::Object(ev.fields().clone()),
            json!({"orig_kind": "proc.exec"})
        );
        assert_eq!(r.stats().errors, 1);
        // The redactor keeps working after a caught panic.
        let f = clean(
            &r,
            RawEvent::new(Source::Proc, kind::PROC_EXEC).field("a", "known-secret-xyz"),
        );
        assert!(f["a"].as_str().unwrap().starts_with("[REDACTED:secret:"));
        assert_eq!(r.add_secret("another-secret-1"), SecretAdded::Added);
    }

    #[test]
    fn nested_object_keys_are_redacted_known_secret() {
        // Nested keys are data (final review): redacted like values.
        let r = r();
        r.add_secret("known-secret-xyz");
        let f = clean(
            &r,
            RawEvent::new(Source::Proc, kind::PROC_EXEC)
                .field("meta", json!({"known-secret-xyz": 1})),
        );
        assert!(f["meta"].get("known-secret-xyz").is_none());
        assert!(f["meta"]
            .as_object()
            .unwrap()
            .keys()
            .all(|k| k.starts_with("[REDACTED:")));
    }

    #[test]
    fn clean_event_carries_envelope() {
        let ts = chrono::Utc::now();
        let ev = r()
            .apply(
                RawEvent::new(Source::Net, kind::NET_DNS)
                    .guest_origin()
                    .guest_ts(ts)
                    .field("name", "example.com"),
            )
            .into_inner();
        assert_eq!(
            (ev.src(), ev.kind(), ev.origin(), ev.guest_ts()),
            (
                Source::Net,
                "net.dns",
                crate::event::Origin::Guest,
                Some(ts)
            )
        );
        assert_eq!(ev.fields()["name"], "example.com");
    }

    // ---- review fixes ----

    /// 6 KB JWT early (shrinks a lot), filler, then a format secret and a known
    /// secret each starting shortly before the end of the redaction window.
    fn shrinking_input(tail_secret: &str, back: usize) -> String {
        let jwt = format!(
            "eyJ{}.eyJ{}.{}",
            "A".repeat(2000),
            "B".repeat(2000),
            "C".repeat(2000)
        );
        let window = MAX_STRING_FIELD + REDACT_LOOKAHEAD;
        let head = format!("{jwt} ");
        let filler = window - back - head.len();
        format!(
            "{head}{}{tail_secret}{}",
            " ".repeat(filler),
            "z".repeat(5_000)
        )
    }

    fn no_prefix_survives(out: &str, secret: &str) {
        for n in 4..secret.len() {
            assert!(
                !out.contains(&secret[..n]),
                "prefix {:?} survived",
                &secret[..n]
            );
        }
    }

    #[test]
    fn cut_is_in_input_coordinates_when_redaction_shrinks_the_string() {
        let r = r();
        r.add_secret("known-secret-xyz-0123456789");
        for secret in [
            "sk-ant-api03-DDDDDDDDDDDDDDDDDDDDDDDD",
            "known-secret-xyz-0123456789",
        ] {
            for back in [12usize, 20, 30] {
                let f = clean(
                    &r,
                    RawEvent::new(Source::Proc, kind::PROC_EXEC)
                        .field("c", shrinking_input(secret, back))
                        .field("argv", json!(["echo", shrinking_input(secret, back)])),
                );
                let s = f["c"].as_str().unwrap();
                assert!(s.contains("[TRUNCATED:"));
                no_prefix_survives(s, secret);
                let a = f["argv"][1].as_str().unwrap();
                assert!(a.contains("[TRUNCATED:"));
                no_prefix_survives(a, secret);
            }
        }
    }

    #[test]
    fn argv_with_a_non_string_element_is_still_redacted() {
        let f = clean(
            &r(),
            RawEvent::new(Source::Proc, kind::PROC_EXEC).field(
                "argv",
                json!(["tool", "--password", "hunter2hunter2", null, 5]),
            ),
        );
        let s = serde_json::to_string(&f).unwrap();
        assert!(!s.contains("hunter2"), "{s}");
        assert_eq!(f["argv"][3], Value::Null);
        assert_eq!(f["argv"][4], 5);
    }

    #[test]
    fn env_drops_non_string_elements() {
        let f = clean(
            &r(),
            RawEvent::new(Source::Exec, kind::EXEC_REQUEST)
                .field("env", json!(["A=1", 5, null, true, "B"])),
        );
        assert_eq!(f["env"], json!(["A", "B"]));
    }

    #[test]
    fn quiet_hook_swallows_only_redaction_panics() {
        use std::sync::{Arc, Mutex};
        static LOCK: Mutex<()> = Mutex::new(());
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        install_panic_hook(); // settle the Once so it cannot fire mid-test
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let rec = seen.clone();
        let old = std::panic::take_hook();
        std::panic::set_hook(chain_quiet_hook(Box::new(move |info| {
            if let Some(m) = info.payload().downcast_ref::<String>() {
                rec.lock().unwrap().push(m.clone());
            }
        })));
        let quiet = std::thread::spawn(|| {
            IN_REDACTION.with(|c| c.set(true));
            let _ = catch_unwind(|| panic!("{}", "boom RAWINPUTMARKER-1"));
        });
        let loud = std::thread::spawn(|| {
            let _ = catch_unwind(|| panic!("{}", "other RAWINPUTMARKER-2"));
        });
        quiet.join().unwrap();
        loud.join().unwrap();
        std::panic::set_hook(old);
        let seen = seen.lock().unwrap();
        let mine: Vec<_> = seen
            .iter()
            .filter(|m| m.contains("RAWINPUTMARKER"))
            .collect();
        assert_eq!(mine.len(), 1, "{mine:?}");
        assert!(mine[0].contains("RAWINPUTMARKER-2"));
    }

    #[test]
    fn in_redaction_flag_is_cleared_after_a_caught_panic() {
        let r = r();
        PANIC_IN_WALK.with(|c| c.set(true));
        r.apply(RawEvent::new(Source::Proc, kind::PROC_EXEC));
        PANIC_IN_WALK.with(|c| c.set(false));
        assert!(!IN_REDACTION.with(|c| c.get()));
        assert_eq!(r.stats().errors, 1);
    }
}
