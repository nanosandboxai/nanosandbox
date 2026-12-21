//! The non-archive export sinks (design §10A.4–6): a Prometheus/OpenMetrics
//! text rendering, an OCSF JSON-lines file sink, and an OTLP/HTTP log-record
//! encoder.
//!
//! All three are pure functions over data already read from the redacted log,
//! so they carry nothing the log does not. Only the archive sink lives in
//! `archive.rs`; these are the rest of §10A.

use crate::features::RunFeatures;
use crate::ocsf::{to_ocsf, OcsfContext, OCSF_VERSION};
use crate::{sha_hex, ExportError};
use nanosb_monitor::{detect, ActivityReader, Severity, StoredEvent};

/// A run plus its findings grouped by severity — the metrics renderer input.
pub type RunMetricRow = (RunFeatures, Vec<(Severity, u64)>);
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

// ---------------------------------------------------------------------------
// Prometheus / OpenMetrics (§10A.4)
// ---------------------------------------------------------------------------

/// Escapes a label value per the OpenMetrics text format.
fn esc(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for c in v.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            _ => out.push(c),
        }
    }
    out
}

struct Metric {
    name: &'static str,
    kind: &'static str,
    help: &'static str,
    /// (labels, value) — labels are already escaped pairs.
    samples: Vec<(Vec<(&'static str, String)>, f64)>,
}

fn fmt_value(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// Renders `runs` (and their findings) as an OpenMetrics text exposition.
/// Labels are limited to sandbox and agent — never pid, path, command, domain
/// or IP (the cardinality rule in §10A.4).
pub fn prometheus(runs: &[RunMetricRow]) -> String {
    let lbl = |r: &RunFeatures| vec![("sandbox", esc(&r.sandbox)), ("agent", esc(&r.agent))];
    let mut events = Metric {
        name: "nanosb_activity_events_total",
        kind: "counter",
        help: "Activity events recorded for the run.",
        samples: Vec::new(),
    };
    let mut flows = Metric {
        name: "nanosb_net_flows_total",
        kind: "counter",
        help: "Network flows observed for the run.",
        samples: Vec::new(),
    };
    let mut dns = Metric {
        name: "nanosb_net_dns_total",
        kind: "counter",
        help: "DNS queries observed for the run.",
        samples: Vec::new(),
    };
    let mut bytes = Metric {
        name: "nanosb_net_bytes_total",
        kind: "counter",
        help: "Network bytes observed for the run, by direction.",
        samples: Vec::new(),
    };
    let mut findings = Metric {
        name: "nanosb_findings_total",
        kind: "counter",
        help: "Detection findings for the run, by severity.",
        samples: Vec::new(),
    };
    let mut suspect = Metric {
        name: "nanosb_suspect_score",
        kind: "gauge",
        help: "Heuristic suspicion score for the run.",
        samples: Vec::new(),
    };
    let mut metadata = Metric {
        name: "nanosb_hit_cloud_metadata",
        kind: "gauge",
        help: "1 if the run reached the cloud metadata address.",
        samples: Vec::new(),
    };

    for (r, fs) in runs {
        let l = lbl(r);
        events.samples.push((l.clone(), r.events as f64));
        flows.samples.push((l.clone(), r.net_flows as f64));
        dns.samples.push((l.clone(), r.dns_queries as f64));
        let mut tx = l.clone();
        tx.push(("direction", "tx".into()));
        bytes.samples.push((tx, r.bytes_tx as f64));
        let mut rx = l.clone();
        rx.push(("direction", "rx".into()));
        bytes.samples.push((rx, r.bytes_rx as f64));
        suspect
            .samples
            .push((l.clone(), f64::from(r.suspect_score)));
        metadata
            .samples
            .push((l.clone(), f64::from(u8::from(r.hit_cloud_metadata))));
        // findings grouped by severity
        let mut by_sev: BTreeMap<&'static str, u64> = BTreeMap::new();
        for (sev, n) in fs {
            *by_sev.entry(sev.as_str()).or_default() += n;
        }
        for (sev, n) in by_sev {
            let mut ls = l.clone();
            ls.push(("severity", sev.into()));
            findings.samples.push((ls, n as f64));
        }
    }

    let mut out = String::new();
    for m in [
        &events, &flows, &dns, &bytes, &findings, &suspect, &metadata,
    ] {
        out.push_str(&format!("# HELP {} {}\n", m.name, m.help));
        out.push_str(&format!("# TYPE {} {}\n", m.name, m.kind));
        for (labels, value) in &m.samples {
            let rendered: Vec<String> =
                labels.iter().map(|(k, v)| format!("{k}=\"{v}\"")).collect();
            out.push_str(&format!(
                "{}{{{}}} {}\n",
                m.name,
                rendered.join(","),
                fmt_value(*value)
            ));
        }
    }
    out.push_str("# EOF\n");
    out
}

/// Aggregates a sandbox's runs into `(features, findings-by-severity)` for the
/// metrics renderer.
pub fn run_metrics_rows(
    sandbox: &str,
    activity_dir: &Path,
) -> Result<Vec<RunMetricRow>, ExportError> {
    let rows = crate::features::extract(sandbox, activity_dir)?;
    // Findings are computed per run (per epoch) from the same log.
    let reader = ActivityReader::open(activity_dir)
        .map_err(|e| ExportError::io(format!("read {}", activity_dir.display()), e))?;
    let mut by_epoch: BTreeMap<String, Vec<StoredEvent>> = BTreeMap::new();
    for ev in reader.iter_from(0) {
        let ev = ev.map_err(|e| ExportError::io("read event", e))?;
        by_epoch.entry(ev.ep.clone()).or_default().push(ev);
    }
    Ok(rows
        .into_iter()
        .map(|r| {
            let findings = by_epoch.get(&r.epoch).map(detect).unwrap_or_default();
            let mut counts: BTreeMap<String, (Severity, u64)> = BTreeMap::new();
            for f in findings {
                counts
                    .entry(f.severity.as_str().to_owned())
                    .or_insert((f.severity, 0))
                    .1 += 1;
            }
            (r, counts.into_values().collect())
        })
        .collect())
}

// ---------------------------------------------------------------------------
// OCSF JSON-lines file sink (§10A.6)
// ---------------------------------------------------------------------------

/// Writes one OCSF object per event to `out_dir/<sandbox>-<ep>.ocsf.jsonl`, one
/// file per run. Returns the number of events written. Overwrites existing
/// files for the same run (the mapping is deterministic).
pub fn ocsf_file(
    sandbox: &str,
    activity_dir: &Path,
    out_dir: &Path,
    labels: &BTreeMap<String, String>,
) -> Result<u64, ExportError> {
    use std::io::Write;
    std::fs::create_dir_all(out_dir)
        .map_err(|e| ExportError::io(format!("create {}", out_dir.display()), e))?;
    let reader = ActivityReader::open(activity_dir)
        .map_err(|e| ExportError::io(format!("read {}", activity_dir.display()), e))?;
    let ctx = OcsfContext { sandbox, labels };
    let mut files: BTreeMap<String, std::fs::File> = BTreeMap::new();
    let mut written = 0u64;
    for ev in reader.iter_from(0) {
        let ev = ev.map_err(|e| ExportError::io("read event", e))?;
        let f = match files.get_mut(&ev.ep) {
            Some(f) => f,
            None => {
                let name = format!("{}-{}.ocsf.jsonl", crate::segment::key_part(sandbox), ev.ep);
                let path = out_dir.join(&name);
                let file = std::fs::File::create(&path)
                    .map_err(|e| ExportError::io(format!("create {}", path.display()), e))?;
                files.entry(ev.ep.clone()).or_insert(file)
            }
        };
        let line = to_ocsf(&ev, &ctx).to_string();
        writeln!(f, "{line}").map_err(|e| ExportError::io("write ocsf line", e))?;
        written += 1;
    }
    Ok(written)
}

// ---------------------------------------------------------------------------
// OTLP/HTTP logs encoder (§10A.5)
// ---------------------------------------------------------------------------

fn attr(key: &str, value: Value) -> Value {
    let v = match value {
        Value::String(s) => json!({ "stringValue": s }),
        Value::Number(n) => json!({ "intValue": n.to_string() }),
        Value::Bool(b) => json!({ "boolValue": b }),
        other => json!({ "stringValue": other.to_string() }),
    };
    json!({ "key": key, "value": v })
}

fn severity_number(sev: &str) -> i64 {
    match sev {
        "critical" => 21,
        "high" => 17,
        "medium" => 13,
        "low" => 9,
        _ => 1,
    }
}

/// One OTLP `ResourceLogs` JSON object for a run's events. `agent` and
/// `run_id` go on the resource; each event becomes a LogRecord whose body is
/// the OCSF object. This is the OTLP/HTTP JSON shape a collector accepts at
/// `/v1/logs`.
pub fn otlp_logs(
    sandbox: &str,
    agent: &str,
    run_id: &str,
    events: &[StoredEvent],
    labels: &BTreeMap<String, String>,
) -> Value {
    let ctx = OcsfContext { sandbox, labels };
    let mut records = Vec::with_capacity(events.len());
    for ev in events {
        let ocsf = to_ocsf(ev, &ctx);
        let sev = ocsf
            .get("severity_id")
            .and_then(Value::as_i64)
            .map(|id| match id {
                5 => "critical",
                4 => "high",
                3 => "medium",
                2 => "low",
                _ => "info",
            })
            .unwrap_or("info");
        records.push(json!({
            "timeUnixNano": (ev.ts.timestamp_nanos_opt().unwrap_or(0)).to_string(),
            "severityText": sev,
            "severityNumber": severity_number(sev),
            "eventName": ev.kind,
            "body": { "stringValue": ocsf.to_string() },
            "attributes": [
                attr("nanosb.seq", json!(ev.seq)),
                attr("nanosb.source", json!(format!("{:?}", ev.src).to_lowercase())),
                attr("ocsf.class_uid", ocsf.get("class_uid").cloned().unwrap_or(json!(0))),
            ],
        }));
    }
    let mut res_attrs = vec![
        attr("service.name", json!("nanosandbox")),
        attr("nanosb.sandbox.id", json!(sandbox)),
        attr("nanosb.agent.type", json!(agent)),
        attr("nanosb.run.id", json!(run_id)),
    ];
    for (k, v) in labels {
        res_attrs.push(attr(&format!("nanosb.label.{k}"), json!(v)));
    }
    json!({
        "resourceLogs": [{
            "resource": { "attributes": res_attrs },
            "scopeLogs": [{
                "scope": { "name": "nanosb-monitor", "version": OCSF_VERSION },
                "logRecords": records
            }]
        }]
    })
}

/// Builds the OTLP payloads for every run in a sandbox's log, keyed by run id.
pub fn otlp_for_sandbox(
    sandbox: &str,
    activity_dir: &Path,
    labels: &BTreeMap<String, String>,
) -> Result<Vec<(String, Value)>, ExportError> {
    let reader = ActivityReader::open(activity_dir)
        .map_err(|e| ExportError::io(format!("read {}", activity_dir.display()), e))?;
    let mut by_epoch: BTreeMap<String, Vec<StoredEvent>> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for ev in reader.iter_from(0) {
        let ev = ev.map_err(|e| ExportError::io("read event", e))?;
        by_epoch.entry(ev.ep.clone()).or_insert_with(|| {
            order.push(ev.ep.clone());
            Vec::new()
        });
        by_epoch.get_mut(&ev.ep).unwrap().push(ev);
    }
    Ok(order
        .into_iter()
        .map(|ep| {
            let evs = &by_epoch[&ep];
            let agent = evs
                .iter()
                .find(|e| e.kind == "monitor.config")
                .and_then(|e| e.fields.get("agent").and_then(Value::as_str))
                .unwrap_or("unknown");
            let run_id = format!("{sandbox}:{ep}");
            (
                run_id.clone(),
                otlp_logs(sandbox, agent, &run_id, evs, labels),
            )
        })
        .collect())
}

/// A stable id for a payload, so a receiver can de-duplicate a re-sent run.
pub fn payload_uid(v: &Value) -> String {
    sha_hex(v.to_string().as_bytes())[..16].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanosb_monitor::{
        kind, ActivityWriter, RawEvent, Recorder, RecorderOptions, Redactor, Source, WriterOptions,
    };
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

    fn sample(dir: &Path) {
        write(
            dir,
            vec![
                ev(
                    Source::Host,
                    kind::MONITOR_CONFIG,
                    json!({"agent":"opencode","run_id":"s:ep"}),
                ),
                ev(
                    Source::Net,
                    kind::NET_FLOW_OPEN,
                    json!({"dst_ip":"169.254.169.254","dst_port":80,"dst_scope":"cloud_metadata","name_source":"none","bytes_tx":74}),
                ),
                ev(Source::Proc, kind::PROC_TAMPER, json!({"op":"ptrace"})),
                ev(Source::Sensor, kind::SENSOR_STOP, json!({"source":"host"})),
            ],
        );
    }

    #[test]
    fn prometheus_text_has_expected_series_and_escaping() {
        let d = tempfile::tempdir().unwrap();
        sample(d.path());
        let rows = run_metrics_rows("box", d.path()).unwrap();
        let text = prometheus(&rows);
        assert!(text.contains("# TYPE nanosb_activity_events_total counter"));
        assert!(text.contains(r#"nanosb_activity_events_total{sandbox="box",agent="opencode"} 4"#));
        assert!(text.contains(r#"nanosb_hit_cloud_metadata{sandbox="box",agent="opencode"} 1"#));
        assert!(text.contains(
            r#"nanosb_findings_total{sandbox="box",agent="opencode",severity="high"} 2"#
        ));
        assert!(text.contains(r#"direction="tx""#));
        assert!(text.ends_with("# EOF\n"));
    }

    #[test]
    fn ocsf_file_sink_writes_one_line_per_event() {
        let d = tempfile::tempdir().unwrap();
        sample(d.path());
        let out = tempfile::tempdir().unwrap();
        let n = ocsf_file("box", d.path(), out.path(), &BTreeMap::new()).unwrap();
        assert_eq!(n, 4);
        let files: Vec<_> = std::fs::read_dir(out.path()).unwrap().collect();
        assert_eq!(files.len(), 1);
        let body = std::fs::read_to_string(files[0].as_ref().unwrap().path()).unwrap();
        assert_eq!(body.lines().count(), 4);
        let first: Value = serde_json::from_str(body.lines().next().unwrap()).unwrap();
        assert!(first.get("class_uid").is_some() && first.get("metadata").is_some());
    }

    #[test]
    fn otlp_shape_is_valid_and_carries_agent() {
        let d = tempfile::tempdir().unwrap();
        sample(d.path());
        let payloads = otlp_for_sandbox("box", d.path(), &BTreeMap::new()).unwrap();
        assert_eq!(payloads.len(), 1);
        let (run_id, v) = &payloads[0];
        assert!(run_id.starts_with("box:"));
        let rl = &v["resourceLogs"][0];
        let res_attrs = rl["resource"]["attributes"].as_array().unwrap();
        assert!(res_attrs
            .iter()
            .any(|a| a["key"] == "nanosb.agent.type" && a["value"]["stringValue"] == "opencode"));
        let records = rl["scopeLogs"][0]["logRecords"].as_array().unwrap();
        assert_eq!(records.len(), 4);
        // Raw events map to OCSF severity "info"; only detect.finding events are
        // elevated, so the tamper event is present and informational here.
        assert!(records
            .iter()
            .any(|r| r["eventName"] == "proc.tamper" && r["severityText"] == "info"));
        // body is the OCSF object as a JSON string
        let body: Value =
            serde_json::from_str(records[0]["body"]["stringValue"].as_str().unwrap()).unwrap();
        assert!(body.get("class_uid").is_some());
        assert_ne!(payload_uid(v), payload_uid(&json!({})));
    }
}
