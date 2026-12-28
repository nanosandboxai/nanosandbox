//! The text view of a sandbox's recorded activity (`/activity`), shared by the
//! TUI and the desktop.

use std::path::Path;

/// A short text view of a sandbox's activity for `/activity`: the last `count`
/// events (guest strings sanitised) and the detector's findings, judged
/// against the agent's baseline in `monitor_dir/profiles` when one exists.
pub fn activity_summary(sandbox_dir: &Path, monitor_dir: &Path, count: usize) -> String {
    let dir = sandbox_dir.join("activity");
    let events: Vec<nanosb_monitor::StoredEvent> = match nanosb_monitor::ActivityReader::open(&dir)
    {
        Ok(r) => r.iter_from(0).filter_map(Result::ok).collect(),
        Err(_) => return "No activity recorded for this sandbox.".to_string(),
    };
    let mut out = format!("Activity: {} event(s)\n", events.len());
    for ev in events.iter().skip(events.len().saturating_sub(count)) {
        let fields = serde_json::to_string(&ev.fields).unwrap_or_default();
        out.push_str(&format!(
            "{} #{} {} {}\n",
            ev.ts.format("%H:%M:%S"),
            ev.seq,
            nanosb_monitor::sanitize_for_display(&ev.kind),
            nanosb_monitor::sanitize_for_display(&truncate_chars(&fields, 160)),
        ));
    }
    let baseline = events
        .iter()
        .find(|e| e.kind == "monitor.config")
        .and_then(|e| e.fields.get("agent")?.as_str())
        .and_then(|agent| nanosb_monitor::Profile::path(monitor_dir, agent))
        .and_then(|p| nanosb_monitor::Profile::load(&p).ok().flatten());
    let findings = nanosb_monitor::detect_with(&events, baseline.as_ref());
    if findings.is_empty() {
        out.push_str("No findings.");
    } else {
        out.push_str(&format!(
            "{} finding(s), highest: {}\n",
            findings.len(),
            nanosb_monitor::max_severity(&findings).map_or("none", |s| s.as_str())
        ));
        for f in &findings {
            out.push_str(&format!(
                "[{}] {} #{} {}\n",
                f.severity.as_str(),
                f.rule,
                f.seq,
                nanosb_monitor::sanitize_for_display(&f.summary)
            ));
        }
    }
    out.trim_end().to_string()
}

fn truncate_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}
