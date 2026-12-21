//! `nanosb activity`: read, verify, scan and run detection over a sandbox's
//! local activity log. Read-only; no network and no configuration.

use clap::Subcommand;
use nanosb_host::supervisor::{nanosb_home, sandboxes_root};
use nanosb_monitor::{
    detect_with, max_severity, sanitize_for_display, scan_dir, verify, ActivityReader, Profile,
    StoredEvent,
};
use std::path::PathBuf;

#[derive(Subcommand)]
pub enum ActivityAction {
    /// Show which monitoring layers ran for this sandbox
    Status {
        /// Sandbox name
        sandbox: String,
    },
    /// Print recorded events (control characters escaped unless --raw)
    Show {
        /// Sandbox name
        sandbox: String,
        /// Only events with seq >= this
        #[arg(long, default_value_t = 0)]
        since: u64,
        /// Do not escape control characters (unsafe for a terminal)
        #[arg(long)]
        raw: bool,
        /// Print each event as its stored JSON line
        #[arg(long)]
        json: bool,
    },
    /// Check the hash chain and head anchor
    Verify {
        /// Sandbox name
        sandbox: String,
    },
    /// Report secret-shaped values stored unredacted (should find none)
    Scan {
        /// Sandbox name
        sandbox: String,
    },
    /// Run detection rules over the log and report findings
    Detect {
        /// Sandbox name
        sandbox: String,
        /// Print findings as JSON
        #[arg(long)]
        json: bool,
    },
    /// Add this sandbox's runs to its agent's behaviour baseline
    Learn {
        /// Sandbox name
        sandbox: String,
    },
}

fn activity_dir(sandbox: &str) -> anyhow::Result<PathBuf> {
    if sandbox.is_empty() || sandbox.contains(['/', '\\']) {
        anyhow::bail!("invalid sandbox name");
    }
    let dir = sandboxes_root().join(sandbox).join("activity");
    if !dir.is_dir() {
        anyhow::bail!("no activity log for sandbox '{sandbox}'");
    }
    Ok(dir)
}

pub fn run(action: ActivityAction) -> anyhow::Result<()> {
    match action {
        ActivityAction::Show {
            sandbox,
            since,
            raw,
            json,
        } => show(&sandbox, since, raw, json),
        ActivityAction::Status { sandbox } => status_cmd(&sandbox),
        ActivityAction::Verify { sandbox } => verify_cmd(&sandbox),
        ActivityAction::Scan { sandbox } => scan_cmd(&sandbox),
        ActivityAction::Detect { sandbox, json } => detect_cmd(&sandbox, json),
        ActivityAction::Learn { sandbox } => learn_cmd(&sandbox),
    }
}

fn read_events(sandbox: &str) -> anyhow::Result<Vec<StoredEvent>> {
    let dir = activity_dir(sandbox)?;
    let reader = ActivityReader::open(&dir)?;
    Ok(reader.iter_from(0).collect::<Result<_, _>>()?)
}

/// The agent recorded in the run header (`monitor.config`), if any.
fn agent_of(events: &[StoredEvent]) -> Option<String> {
    events
        .iter()
        .find(|e| e.kind == "monitor.config")
        .and_then(|e| e.fields.get("agent")?.as_str().map(str::to_owned))
}

fn profile_path(agent: &str) -> anyhow::Result<PathBuf> {
    Profile::path(&nanosb_home().join("monitor"), agent)
        .ok_or_else(|| anyhow::anyhow!("agent name '{agent}' cannot name a profile"))
}

fn learn_cmd(sandbox: &str) -> anyhow::Result<()> {
    let events = read_events(sandbox)?;
    let Some(agent) = agent_of(&events) else {
        anyhow::bail!("the log of '{sandbox}' has no run header naming its agent");
    };
    let path = profile_path(&agent)?;
    let mut profile = Profile::load(&path)?.unwrap_or_else(|| Profile::new(&agent));
    let before = (
        profile.executables.len(),
        profile.domains.len(),
        profile.write_prefixes.len(),
        profile.listen_ports.len(),
    );
    profile.learn(&events);
    let epochs: std::collections::BTreeSet<&str> = events.iter().map(|e| e.ep.as_str()).collect();
    for ep in epochs {
        profile.learned_from.insert(format!("{sandbox}:{ep}"));
    }
    profile.save(&path)?;
    println!(
        "{agent} baseline: {} executables (+{}), {} domains (+{}), {} write paths (+{}), {} listening ports (+{}) -> {}",
        profile.executables.len(),
        profile.executables.len() - before.0,
        profile.domains.len(),
        profile.domains.len() - before.1,
        profile.write_prefixes.len(),
        profile.write_prefixes.len() - before.2,
        profile.listen_ports.len(),
        profile.listen_ports.len() - before.3,
        path.display()
    );
    Ok(())
}

/// One `name  on|off` line per layer, from the run header (`monitor.config`)
/// of the latest run. A log without `layers` (older runs) says so.
fn layers_status(events: &[StoredEvent]) -> String {
    let Some(layers) = events
        .iter()
        .rev()
        .find(|e| e.kind == "monitor.config")
        .and_then(|e| e.fields.get("layers"))
    else {
        return "layers: not recorded (log from an older version)".to_owned();
    };
    let mut out = String::from("Monitoring layers:");
    for name in ["net", "fs", "proc", "exec", "pty", "console"] {
        let state = match layers.get(name).and_then(|v| v.as_bool()) {
            Some(true) => "on",
            Some(false) => "off",
            None => "unknown",
        };
        out.push_str(&format!("\n  {name}  {state}"));
    }
    out
}

fn status_cmd(sandbox: &str) -> anyhow::Result<()> {
    println!("{}", layers_status(&read_events(sandbox)?));
    Ok(())
}

fn show(sandbox: &str, since: u64, raw: bool, json: bool) -> anyhow::Result<()> {
    let dir = activity_dir(sandbox)?;
    for ev in ActivityReader::open(&dir)?.iter_from(since) {
        let ev = ev?;
        if json {
            println!("{}", serde_json::to_string(&ev)?);
            continue;
        }
        let fields = serde_json::to_string(&ev.fields)?;
        let fields = if raw {
            fields
        } else {
            sanitize_for_display(&fields).into_owned()
        };
        println!(
            "{} seq={} {:<7} {:<18} {}",
            ev.ts.format("%H:%M:%S%.3f"),
            ev.seq,
            format!("{:?}", ev.src).to_lowercase(),
            ev.kind,
            fields
        );
    }
    Ok(())
}

fn verify_cmd(sandbox: &str) -> anyhow::Result<()> {
    let dir = activity_dir(sandbox)?;
    let r = verify(&dir)?;
    println!(
        "events {}, seq {}..{}, from genesis: {}, anchor: {:?}",
        r.events,
        r.first_seq.map_or_else(|| "-".into(), |s| s.to_string()),
        r.last_seq.map_or_else(|| "-".into(), |s| s.to_string()),
        r.complete_from_genesis,
        r.anchor,
    );
    for b in &r.breaks {
        println!("BREAK: {b:?}");
    }
    if r.breaks.is_empty() {
        println!("chain intact");
        Ok(())
    } else {
        anyhow::bail!("{} chain break(s)", r.breaks.len())
    }
}

fn scan_cmd(sandbox: &str) -> anyhow::Result<()> {
    let dir = activity_dir(sandbox)?;
    let hits = scan_dir(&dir)?;
    if hits.is_empty() {
        println!("no secret-shaped values found in the log");
        return Ok(());
    }
    for h in &hits {
        println!("{}:{} {:?}", h.file, h.line, h.kind);
    }
    anyhow::bail!("{} unredacted secret-shaped value(s) found", hits.len())
}

fn detect_cmd(sandbox: &str, json: bool) -> anyhow::Result<()> {
    let events = read_events(sandbox)?;
    let baseline = match agent_of(&events) {
        Some(agent) => Profile::load(&profile_path(&agent)?)?,
        None => None,
    };
    let findings = detect_with(&events, baseline.as_ref());
    if json {
        println!("{}", serde_json::to_string_pretty(&findings)?);
        return Ok(());
    }
    if findings.is_empty() {
        println!("no findings");
        return Ok(());
    }
    for f in &findings {
        println!(
            "[{:<8}] {:<22} seq={:<5} {}",
            f.severity.as_str(),
            f.rule,
            f.seq,
            f.summary
        );
    }
    println!(
        "\n{} finding(s), highest severity: {}",
        findings.len(),
        max_severity(&findings).map_or("none", |s| s.as_str()),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanosb_monitor::{ActivityWriter, RawEvent, Redactor, Source, WriterOptions};

    #[test]
    fn activity_status_lists_layers() {
        let d = tempfile::tempdir().unwrap();
        let r = Redactor::with_random_key();
        let mut w = ActivityWriter::open(d.path(), WriterOptions::default()).unwrap();
        w.append(r.apply(RawEvent::new(Source::Host, "monitor.config").field(
            "layers",
            serde_json::json!({"net":true,"fs":true,"proc":false,"exec":true,"pty":false,"console":true}),
        )))
        .unwrap();
        drop(w);
        let events: Vec<StoredEvent> = ActivityReader::open(d.path())
            .unwrap()
            .iter_from(0)
            .map(Result::unwrap)
            .collect();
        let out = layers_status(&events);
        assert!(out.contains("proc  off"), "{out}");
        assert!(out.contains("net  on"), "{out}");
        assert!(out.contains("pty  off"), "{out}");
    }
}
