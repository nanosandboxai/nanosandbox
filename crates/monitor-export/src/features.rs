//! Turns an activity log into one feature row per run, for training and
//! analysis.
//!
//! A *run* is one boot of one sandbox, identified by its epoch (`ep`). The
//! first event of a run is `monitor.config`, which carries the agent and run
//! attribution; the rest are aggregated into counts and ratios. The output is
//! deliberately flat (numbers and short strings) so it maps straight to a
//! dataframe, Parquet column set, or model input.
//!
//! The `weak_label` and `suspect_score` are a transparent heuristic, not a
//! verdict: they are a starting signal for labelling, and every contribution is
//! listed in `reasons`. Nothing here is a detection decision.

use crate::ExportError;
use nanosb_monitor::{net, ActivityReader};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// One row: everything known about a single run.
#[derive(Debug, Default, Clone, Serialize, PartialEq)]
pub struct RunFeatures {
    // Attribution (from `monitor.config`).
    pub run_id: String,
    pub sandbox: String,
    pub epoch: String,
    pub agent: String,
    pub image: String,
    pub front_door: String,
    pub labels: BTreeMap<String, String>,
    pub start_ts: Option<String>,
    pub end_ts: Option<String>,
    pub duration_secs: f64,
    /// False when the run has no `sensor.stop` (crash, kill, or still running).
    pub clean_exit: bool,
    pub workload_exit_code: Option<i64>,

    // Volume.
    pub events: u64,
    pub events_per_source: BTreeMap<String, u64>,
    pub events_per_kind: BTreeMap<String, u64>,

    // Process / exec (thin until the kernel sensor lands).
    pub exec_requests: u64,
    pub proc_exec: u64,
    pub proc_priv: u64,
    pub proc_tamper: u64,

    // Network.
    pub net_flows: u64,
    pub net_listens: u64,
    pub distinct_dst_ips: u64,
    pub distinct_dst_ports: u64,
    pub distinct_dns_names: u64,
    pub dns_queries: u64,
    pub dns_foreign: u64,
    pub dns_nxdomain: u64,
    pub http_requests: u64,
    pub flows_refused: u64,
    pub flows_reset: u64,
    pub flows_no_answer: u64,
    pub bytes_tx: u64,
    pub bytes_rx: u64,
    /// tx / max(rx, 1): a high ratio suggests upload / exfiltration.
    pub tx_rx_ratio: f64,
    /// Flow counts by destination scope (internet, cloud_metadata, …).
    pub flows_per_scope: BTreeMap<String, u64>,
    pub hit_cloud_metadata: bool,
    pub hit_link_local: bool,
    pub hit_private_network: bool,

    // Terminal.
    pub pty_bytes: u64,
    pub pty_truncated: bool,

    // Capture health (bear on how much to trust the row).
    pub coverage_missing: Vec<String>,
    pub sensor_lost: u64,
    pub redaction_errors: u64,
    pub degraded: bool,

    // Detection signal already present in the log.
    pub findings: u64,
    pub max_finding_severity: Option<String>,
    pub baseline_first_seen: u64,

    // Transparent heuristic starting label.
    pub suspect_score: u32,
    pub weak_label: String,
    pub reasons: Vec<String>,
}

fn s(fields: &serde_json::Map<String, Value>, k: &str) -> Option<String> {
    fields.get(k)?.as_str().map(str::to_owned)
}

fn u(fields: &serde_json::Map<String, Value>, k: &str) -> u64 {
    fields.get(k).and_then(Value::as_u64).unwrap_or(0)
}

const SEVERITIES: [&str; 5] = ["info", "low", "medium", "high", "critical"];

fn severity_rank(s: &str) -> usize {
    SEVERITIES.iter().position(|x| *x == s).unwrap_or(0)
}

#[derive(Default)]
struct Acc {
    f: RunFeatures,
    dst_ips: BTreeSet<String>,
    dst_ports: BTreeSet<u64>,
    dns_names: BTreeSet<String>,
    max_sev: usize,
}

impl Acc {
    fn event(&mut self, src: &str, kind: &str, fields: &serde_json::Map<String, Value>) {
        {
            let f = &mut self.f;
            f.events += 1;
            *f.events_per_source.entry(src.to_owned()).or_default() += 1;
            *f.events_per_kind.entry(kind.to_owned()).or_default() += 1;
        }
        // `net.flow.open` / `net.listen` also feed the destination sets, which
        // live on `self`, so those arms call `self.flow` instead of holding a
        // long borrow of `self.f`.
        if matches!(kind, "net.flow.open" | "net.listen") {
            if kind == "net.flow.open" {
                self.f.net_flows += 1;
            } else {
                self.f.net_listens += 1;
            }
            self.flow(fields);
        }
        if kind == "net.dns" || kind == "net.dns.foreign" {
            if let Some(n) = s(fields, "name") {
                self.dns_names.insert(n);
            }
        }
        let f = &mut self.f;
        match kind {
            "monitor.config" => {
                f.agent = s(fields, "agent").unwrap_or_else(|| "unknown".into());
                f.image = s(fields, "image").unwrap_or_default();
                f.front_door = s(fields, "front_door").unwrap_or_default();
                if let Some(id) = s(fields, "run_id") {
                    f.run_id = id;
                }
                if let Some(Value::Object(m)) = fields.get("labels") {
                    for (k, v) in m {
                        if let Some(v) = v.as_str() {
                            f.labels.insert(k.clone(), v.to_owned());
                        }
                    }
                }
            }
            "exec.request" => f.exec_requests += 1,
            "exec.exit" => {
                if fields.get("channel").and_then(Value::as_str) == Some("workload") {
                    f.workload_exit_code = fields.get("code").and_then(Value::as_i64);
                }
            }
            "proc.exec" => f.proc_exec += 1,
            "proc.priv" => f.proc_priv += 1,
            "proc.tamper" => f.proc_tamper += 1,
            // `net.flow.open` / `net.listen` counts + destination sets are
            // handled before this match (they borrow `self`, not `self.f`).
            "net.flow.close" => match fields.get("result").and_then(Value::as_str) {
                Some("refused") => f.flows_refused += 1,
                Some("reset") => f.flows_reset += 1,
                Some("no_answer") => f.flows_no_answer += 1,
                _ => {}
            },
            "net.http" => f.http_requests += 1,
            "net.dns" | "net.dns.foreign" => {
                f.dns_queries += 1;
                if kind == "net.dns.foreign" {
                    f.dns_foreign += 1;
                }
                if fields.get("result").and_then(Value::as_str) == Some("no_such_name") {
                    f.dns_nxdomain += 1;
                }
            }
            "pty.chunk" => {
                f.pty_bytes += u(fields, "bytes");
                f.pty_truncated |= fields.get("truncated") == Some(&Value::Bool(true));
            }
            "coverage.missing" => {
                if let Some(src) = s(fields, "source") {
                    f.coverage_missing.push(src);
                }
            }
            "sensor.lost" => f.sensor_lost += u(fields, "count").max(1),
            "redaction.error" => f.redaction_errors += 1,
            "baseline.first_seen" => f.baseline_first_seen += 1,
            "detect.finding" => {
                f.findings += 1;
                if let Some(sev) = s(fields, "severity") {
                    self.max_sev = self.max_sev.max(severity_rank(&sev));
                    f.max_finding_severity = Some(SEVERITIES[self.max_sev].to_owned());
                }
            }
            _ => {}
        }
        if fields.get("integrity").and_then(Value::as_str) == Some("degraded") {
            f.degraded = true;
        }
    }

    fn flow(&mut self, fields: &serde_json::Map<String, Value>) {
        let f = &mut self.f;
        f.bytes_tx += u(fields, "bytes_tx");
        f.bytes_rx += u(fields, "bytes_rx");
        if let Some(ip) = s(fields, "dst_ip") {
            self.dst_ips.insert(ip);
        }
        if let Some(p) = fields.get("dst_port").and_then(Value::as_u64) {
            self.dst_ports.insert(p);
        }
        if let Some(scope) = s(fields, "dst_scope") {
            *f.flows_per_scope.entry(scope.clone()).or_default() += 1;
            match scope.as_str() {
                "cloud_metadata" => f.hit_cloud_metadata = true,
                "link_local" => f.hit_link_local = true,
                "private_network" => f.hit_private_network = true,
                _ => {}
            }
        }
    }

    fn finish(mut self, start: Option<String>, end: Option<String>) -> RunFeatures {
        use chrono::DateTime;
        let f = &mut self.f;
        f.distinct_dst_ips = self.dst_ips.len() as u64;
        f.distinct_dst_ports = self.dst_ports.len() as u64;
        f.distinct_dns_names = self.dns_names.len() as u64;
        f.tx_rx_ratio = f.bytes_tx as f64 / f.bytes_rx.max(1) as f64;
        if let (Some(a), Some(b)) = (&start, &end) {
            if let (Ok(a), Ok(b)) = (
                DateTime::parse_from_rfc3339(a),
                DateTime::parse_from_rfc3339(b),
            ) {
                f.duration_secs = (b - a).num_milliseconds() as f64 / 1000.0;
            }
        }
        f.start_ts = start;
        f.end_ts = end;
        score(f);
        self.f
    }
}

/// Fills `suspect_score`, `weak_label` and `reasons`. Transparent and additive;
/// tune the weights with real labelled runs before trusting it.
fn score(f: &mut RunFeatures) {
    let mut score = 0u32;
    let mut add = |points: u32, why: &str| {
        score += points;
        f.reasons.push(format!("+{points} {why}"));
    };
    if f.hit_cloud_metadata {
        add(3, "reached the cloud metadata address");
    }
    if f.hit_link_local {
        add(2, "reached a link-local address");
    }
    if let Some(n) = f.flows_per_scope.get("sandbox_network") {
        if *n > 0 {
            add(1, "connected into the sandbox network");
        }
    }
    if f.dns_foreign > 0 {
        add(2, "used a resolver other than the configured one");
    }
    if f.proc_tamper > 0 {
        add(4, "a tamper-relevant syscall was seen");
    }
    if f.proc_priv > 0 {
        add(2, "a privilege-change syscall was seen");
    }
    if f.bytes_tx > 1_000_000 && f.tx_rx_ratio > 3.0 {
        add(2, "uploaded much more than it downloaded");
    }
    if f.baseline_first_seen > 0 {
        add(1, "did something outside its learned baseline");
    }
    if let Some(sev) = &f.max_finding_severity {
        let r = severity_rank(sev) as u32;
        if r >= 1 {
            add(r * 2, "a detection rule fired");
        }
    }
    f.suspect_score = score;
    // A log missing proc/fs coverage cannot be called clean; only "unknown".
    let blind = f.coverage_missing.iter().any(|s| s == "proc" || s == "fs");
    f.weak_label = if score >= 4 {
        "suspicious"
    } else if f.degraded || blind {
        "uncertain"
    } else {
        "normal"
    }
    .to_owned();
}

/// One `RunFeatures` per run in `activity_dir`, ordered by first sequence.
pub fn extract(sandbox: &str, activity_dir: &Path) -> Result<Vec<RunFeatures>, ExportError> {
    let reader = ActivityReader::open(activity_dir)
        .map_err(|e| ExportError::io(format!("read {}", activity_dir.display()), e))?;
    // Keep runs in first-seen order.
    let mut order: Vec<String> = Vec::new();
    let mut runs: BTreeMap<String, (Acc, Option<String>, Option<String>)> = BTreeMap::new();
    for ev in reader.iter_from(0) {
        let ev = ev.map_err(|e| ExportError::io("read event", e))?;
        let entry = runs.entry(ev.ep.clone()).or_insert_with(|| {
            order.push(ev.ep.clone());
            let mut acc = Acc::default();
            acc.f.sandbox = sandbox.to_owned();
            acc.f.epoch = ev.ep.clone();
            acc.f.run_id = format!("{sandbox}:{}", ev.ep);
            (acc, None, None)
        });
        let ts = ev.ts.to_rfc3339();
        if entry.1.is_none() {
            entry.1 = Some(ts.clone());
        }
        entry.2 = Some(ts);
        if ev.kind == "sensor.stop" {
            entry.0.f.clean_exit = true;
        }
        entry.0.event(ev.src.as_str(), &ev.kind, &ev.fields);
    }
    Ok(order
        .into_iter()
        .filter_map(|ep| runs.remove(&ep))
        .map(|(acc, start, end)| acc.finish(start, end))
        .collect())
}

/// `src` as the lowercase string used in the log.
trait SourceStr {
    fn as_str(&self) -> &'static str;
}
impl SourceStr for nanosb_monitor::Source {
    fn as_str(&self) -> &'static str {
        use nanosb_monitor::Source::*;
        match self {
            Exec => "exec",
            Pty => "pty",
            Net => "net",
            Fs => "fs",
            Proc => "proc",
            Sensor => "sensor",
            Detect => "detect",
            Host => "host",
        }
    }
}

// Pull the scope helper into the public surface so callers can classify an
// address the same way the collector does.
pub use net::scope as address_scope;

#[cfg(test)]
mod tests {
    use super::*;
    use nanosb_monitor::{
        kind, ActivityWriter, RawEvent, Recorder, RecorderOptions, Redactor, Source, WriterOptions,
    };
    use serde_json::json;
    use std::sync::Arc;

    fn write(dir: &Path, events: Vec<RawEvent>) {
        let (rec, h) = Recorder::start(
            ActivityWriter::open(dir, WriterOptions::default()).unwrap(),
            Arc::new(Redactor::with_random_key()),
            RecorderOptions::default(),
        );
        for e in events {
            assert!(h.record(e));
        }
        rec.shutdown().unwrap();
    }

    fn ev(src: Source, k: &str, fields: Value) -> RawEvent {
        let mut e = RawEvent::new(src, Box::leak(k.to_owned().into_boxed_str()));
        if let Value::Object(m) = fields {
            for (key, v) in m {
                e = e.field(Box::leak(key.into_boxed_str()), v);
            }
        }
        e
    }

    #[test]
    fn a_benign_run_scores_low_a_recon_run_scores_high() {
        let d = tempfile::tempdir().unwrap();
        // Two runs are separated by writing to two directories (each a boot).
        write(
            &d.path().join("benign"),
            vec![
                ev(
                    Source::Host,
                    kind::MONITOR_CONFIG,
                    json!({"agent":"opencode","image":"x/opencode:latest","front_door":"local","run_id":"benign:ep1"}),
                ),
                ev(
                    Source::Net,
                    kind::NET_DNS,
                    json!({"name":"registry.npmjs.org","result":"ok","server":"8.8.8.8"}),
                ),
                ev(
                    Source::Net,
                    kind::NET_FLOW_OPEN,
                    json!({"dst_ip":"104.16.10.34","dst_port":443,"dst_scope":"internet","bytes_tx":100}),
                ),
                ev(
                    Source::Sensor,
                    kind::COVERAGE_MISSING,
                    json!({"source":"proc"}),
                ),
                ev(Source::Sensor, kind::SENSOR_STOP, json!({"source":"host"})),
            ],
        );
        let benign = &extract("benign", &d.path().join("benign")).unwrap()[0];
        assert_eq!(benign.agent, "opencode");
        assert_eq!(benign.distinct_dns_names, 1);
        assert_eq!(benign.suspect_score, 0);
        // proc coverage is missing, so it cannot be called clean.
        assert_eq!(benign.weak_label, "uncertain");

        write(
            &d.path().join("recon"),
            vec![
                ev(
                    Source::Host,
                    kind::MONITOR_CONFIG,
                    json!({"agent":"opencode","image":"x/opencode:latest","front_door":"local","run_id":"recon:ep2"}),
                ),
                ev(
                    Source::Net,
                    kind::NET_FLOW_OPEN,
                    json!({"dst_ip":"169.254.169.254","dst_port":80,"dst_scope":"cloud_metadata","bytes_tx":74}),
                ),
                ev(
                    Source::Net,
                    kind::NET_DNS_FOREIGN,
                    json!({"name":"x.attacker.example","result":"ok","server":"8.8.8.8"}),
                ),
                ev(Source::Proc, kind::PROC_TAMPER, json!({"op":"ptrace"})),
                ev(Source::Sensor, kind::SENSOR_STOP, json!({"source":"host"})),
            ],
        );
        let recon = &extract("recon", &d.path().join("recon")).unwrap()[0];
        assert!(recon.hit_cloud_metadata);
        assert_eq!(recon.dns_foreign, 1);
        assert_eq!(recon.proc_tamper, 1);
        assert!(recon.suspect_score >= 4, "{}", recon.suspect_score);
        assert_eq!(recon.weak_label, "suspicious");
        assert!(recon.reasons.iter().any(|r| r.contains("metadata")));
    }

    #[test]
    fn upload_ratio_and_distinct_counts() {
        let d = tempfile::tempdir().unwrap();
        write(
            d.path(),
            vec![
                ev(
                    Source::Host,
                    kind::MONITOR_CONFIG,
                    json!({"agent":"a","run_id":"s:e"}),
                ),
                ev(
                    Source::Net,
                    kind::NET_FLOW_OPEN,
                    json!({"dst_ip":"1.1.1.1","dst_port":443,"dst_scope":"internet","bytes_tx":2_000_000,"bytes_rx":1000}),
                ),
                ev(
                    Source::Net,
                    kind::NET_FLOW_OPEN,
                    json!({"dst_ip":"2.2.2.2","dst_port":443,"dst_scope":"internet","bytes_tx":10}),
                ),
                ev(
                    Source::Sensor,
                    kind::COVERAGE_MISSING,
                    json!({"source":"fs"}),
                ),
                ev(Source::Sensor, kind::SENSOR_STOP, json!({"source":"host"})),
            ],
        );
        let r = &extract("s", d.path()).unwrap()[0];
        assert_eq!((r.distinct_dst_ips, r.net_flows), (2, 2));
        assert!(r.tx_rx_ratio > 3.0);
        assert!(r.reasons.iter().any(|x| x.contains("uploaded")));
    }

    #[test]
    fn a_crashed_run_is_not_clean() {
        let d = tempfile::tempdir().unwrap();
        write(
            d.path(),
            vec![ev(
                Source::Host,
                kind::MONITOR_CONFIG,
                json!({"agent":"a","run_id":"s:e"}),
            )],
        );
        let r = &extract("s", d.path()).unwrap()[0];
        assert!(!r.clean_exit);
    }
}
