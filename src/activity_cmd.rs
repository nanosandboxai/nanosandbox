//! `nanosb activity`: read, verify, scan and run detection over a sandbox's
//! local activity log. Read-only; no network and no configuration.

use clap::Subcommand;
use nanosb_host::supervisor::sandboxes_root;
use nanosb_monitor::{
    detect, max_severity, sanitize_for_display, scan_dir, verify, ActivityReader,
};
use std::path::PathBuf;

#[derive(Subcommand)]
pub enum ActivityAction {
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
        ActivityAction::Verify { sandbox } => verify_cmd(&sandbox),
        ActivityAction::Scan { sandbox } => scan_cmd(&sandbox),
        ActivityAction::Detect { sandbox, json } => detect_cmd(&sandbox, json),
    }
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
    let dir = activity_dir(sandbox)?;
    let reader = ActivityReader::open(&dir)?;
    let events: Vec<_> = reader.iter_from(0).collect::<Result<_, _>>()?;
    let findings = detect(&events);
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
