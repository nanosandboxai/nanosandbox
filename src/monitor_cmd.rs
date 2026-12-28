//! `nanosb monitor`: exports recorded activity to cloud storage.

use crate::cli::SandboxName;
use clap::Subcommand;
use nanosb_host::supervisor::{nanosb_home, sandboxes_root};
use nanosb_monitor_export::{
    archive, store::Target, verify_archive, Archiver, Cursor, ExportConfig, MonitorHome,
    PassOptions, PassReport,
};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Subcommand)]
pub enum MonitorAction {
    /// Keep uploading finished log segments until stopped
    Serve,
    /// Upload finished log segments once
    Upload {
        /// Only this sandbox (default: all)
        sandbox: Option<SandboxName>,
        /// Also upload the log file still being written (use before removing a sandbox)
        #[arg(long)]
        include_active: bool,
    },
    /// Show what has been archived and what is waiting
    Status {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Download a sandbox's archive and check that nothing was changed or removed
    VerifyArchive {
        /// Sandbox name
        sandbox: SandboxName,
    },
    /// Print one feature row per run, for analysis or ML training
    Features {
        /// Only this sandbox (default: all with a log)
        sandbox: Option<SandboxName>,
        /// Print JSON (one array). Default: one compact line per run.
        #[arg(long)]
        json: bool,
    },
    /// Print Prometheus/OpenMetrics text for recorded activity
    Metrics {
        /// Only this sandbox (default: all with a log)
        sandbox: Option<SandboxName>,
    },
    /// Write OCSF JSON lines to a directory (one file per run)
    ExportFile {
        /// Output directory
        dir: String,
        /// Only this sandbox (default: all with a log)
        sandbox: Option<SandboxName>,
    },
    /// Send recorded activity to an OTLP/HTTP logs endpoint
    Otlp {
        /// Collector logs endpoint, e.g. https://otel.example:4318/v1/logs
        endpoint: String,
        /// Only this sandbox (default: all with a log)
        sandbox: Option<SandboxName>,
    },
}

fn monitor_dir() -> PathBuf {
    nanosb_home().join("monitor")
}

/// The archiver and its poll interval.
fn archiver() -> anyhow::Result<(Archiver, Duration)> {
    let dir = monitor_dir();
    let path = ExportConfig::path(&dir);
    let cfg = ExportConfig::load(&path)?;
    let Some(store) = &cfg.object_store else {
        anyhow::bail!("{} has no object_store section", path.display());
    };
    let a = Archiver {
        target: Target::from_config(store)?,
        home: MonitorHome::open(&dir)?,
        sandboxes_root: sandboxes_root(),
        labels: cfg.labels,
        include_pty: cfg.include_pty,
    };
    Ok((a, Duration::from_secs(store.poll_secs)))
}

async fn pass(a: &Archiver, opts: &PassOptions) -> anyhow::Result<PassReport> {
    let _lock = a.home.lock_pass(Duration::from_secs(60)).await?;
    Ok(a.run(opts).await?)
}

pub async fn run(action: MonitorAction) -> anyhow::Result<()> {
    match action {
        MonitorAction::Serve => serve().await,
        MonitorAction::Upload {
            sandbox,
            include_active,
        } => {
            let (a, _) = archiver()?;
            let opts = PassOptions {
                sandbox: name_of(sandbox),
                include_active,
            };
            let r = pass(&a, &opts).await?;
            println!(
                "Uploaded {} log segment(s) and {} recording(s) to {}",
                r.segments, r.recordings, a.target.destination
            );
            for (name, e) in &r.errors {
                eprintln!("{name}: {e}");
            }
            if !r.errors.is_empty() {
                anyhow::bail!("upload failed for {} sandbox(es)", r.errors.len());
            }
            Ok(())
        }
        MonitorAction::Status { json } => status(json),
        MonitorAction::VerifyArchive { sandbox } => verify(&sandbox).await,
        MonitorAction::Features { sandbox, json } => features(name_of(sandbox), json),
        MonitorAction::Metrics { sandbox } => metrics(name_of(sandbox)),
        MonitorAction::ExportFile { dir, sandbox } => export_file(&dir, name_of(sandbox)),
        MonitorAction::Otlp { endpoint, sandbox } => otlp(&endpoint, name_of(sandbox)).await,
    }
}

fn name_of(sandbox: Option<SandboxName>) -> Option<String> {
    sandbox.as_ref().map(String::from)
}

/// Sandboxes that have an activity log, or just the one named.
fn log_sandboxes(sandbox: Option<String>) -> Vec<String> {
    match sandbox {
        Some(s) => vec![s],
        None => {
            let mut v = Vec::new();
            if let Ok(entries) = std::fs::read_dir(sandboxes_root()) {
                for e in entries.flatten() {
                    if e.path().join("activity").is_dir() {
                        if let Ok(n) = e.file_name().into_string() {
                            v.push(n);
                        }
                    }
                }
            }
            v.sort();
            v
        }
    }
}

fn activity_dir(sandbox: &str) -> PathBuf {
    nanosb_host::supervisor::sandbox_dir(sandbox).join("activity")
}

fn metrics(sandbox: Option<String>) -> anyhow::Result<()> {
    use nanosb_monitor_export::{prometheus, run_metrics_rows};
    let mut rows = Vec::new();
    for name in log_sandboxes(sandbox) {
        let dir = activity_dir(&name);
        if dir.is_dir() {
            rows.extend(run_metrics_rows(&name, &dir)?);
        }
    }
    print!("{}", prometheus(&rows));
    Ok(())
}

fn export_file(dir: &str, sandbox: Option<String>) -> anyhow::Result<()> {
    use nanosb_monitor_export::ocsf_file;
    let out = PathBuf::from(dir);
    let labels = export_labels()?;
    let mut total = 0u64;
    for name in log_sandboxes(sandbox) {
        let adir = activity_dir(&name);
        if adir.is_dir() {
            total += ocsf_file(&name, &adir, &out, &labels)?;
        }
    }
    println!("Wrote {total} OCSF event(s) to {dir}");
    Ok(())
}

async fn otlp(endpoint: &str, sandbox: Option<String>) -> anyhow::Result<()> {
    use nanosb_monitor_export::otlp_for_sandbox;
    let labels = export_labels()?;
    let client = reqwest::Client::new();
    let mut sent = 0u64;
    for name in log_sandboxes(sandbox) {
        let adir = activity_dir(&name);
        if !adir.is_dir() {
            continue;
        }
        for (run_id, payload) in otlp_for_sandbox(&name, &adir, &labels)? {
            let resp = client
                .post(endpoint)
                .json(&payload)
                .send()
                .await
                .map_err(|e| anyhow::anyhow!("OTLP post failed for {run_id}: {e}"))?;
            if !resp.status().is_success() {
                anyhow::bail!("OTLP endpoint returned {} for {run_id}", resp.status());
            }
            sent += 1;
        }
    }
    println!("Sent {sent} run payload(s) to {endpoint}");
    Ok(())
}

/// Labels from export.yml when present, else none (metrics/file/OTLP work
/// without a configured destination).
fn export_labels() -> anyhow::Result<std::collections::BTreeMap<String, String>> {
    let path = ExportConfig::path(&monitor_dir());
    match ExportConfig::load(&path) {
        Ok(cfg) => Ok(cfg.labels),
        Err(nanosb_monitor_export::ConfigError::Missing(_)) => Ok(Default::default()),
        Err(e) => Err(e.into()),
    }
}

/// Needs no configuration and no network: reads the local activity logs.
fn features(sandbox: Option<String>, json: bool) -> anyhow::Result<()> {
    use nanosb_monitor_export::extract_features;
    let root = sandboxes_root();
    let names = match sandbox {
        Some(s) => vec![s],
        None => {
            let mut v = Vec::new();
            if let Ok(entries) = std::fs::read_dir(&root) {
                for e in entries.flatten() {
                    if e.path().join("activity").is_dir() {
                        if let Ok(n) = e.file_name().into_string() {
                            v.push(n);
                        }
                    }
                }
            }
            v.sort();
            v
        }
    };
    let mut rows = Vec::new();
    for name in names {
        let dir = activity_dir(&name);
        if dir.is_dir() {
            rows.extend(extract_features(&name, &dir)?);
        }
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if rows.is_empty() {
        println!("No runs with an activity log yet.");
    }
    for r in &rows {
        println!(
            "{:<26} agent={:<10} label={:<10} score={:<3} events={:<5} flows={} dns={} meta={} tx/rx={:.1}",
            r.run_id,
            r.agent,
            r.weak_label,
            r.suspect_score,
            r.events,
            r.net_flows,
            r.distinct_dns_names,
            r.hit_cloud_metadata,
            r.tx_rx_ratio,
        );
        if !r.reasons.is_empty() {
            println!("    {}", r.reasons.join("; "));
        }
    }
    Ok(())
}

async fn serve() -> anyhow::Result<()> {
    let (a, every) = archiver()?;
    let _serve = a.home.lock_serve()?;
    println!(
        "Uploading finished log segments to {} every {}s",
        a.target.destination,
        every.as_secs()
    );
    let stop = stop_signal();
    tokio::pin!(stop);
    let opts = PassOptions::default();
    loop {
        // Dropping a pass half way is safe: a segment without a manifest is
        // uploaded again.
        tokio::select! {
            r = &mut stop => return r,
            r = pass(&a, &opts) => match r {
                Ok(r) => {
                    if r.segments + r.recordings > 0 {
                        println!("Uploaded {} segment(s), {} recording(s)", r.segments, r.recordings);
                    }
                    for (name, e) in r.errors {
                        tracing::warn!(sandbox = %name, error = %e, "activity upload failed");
                        eprintln!("{name}: {e}");
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "activity upload pass failed");
                    eprintln!("{e}");
                }
            }
        }
        tokio::select! {
            r = &mut stop => return r,
            () = tokio::time::sleep(every) => {}
        }
    }
}

async fn stop_signal() -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate())?;
        tokio::select! {
            r = tokio::signal::ctrl_c() => r?,
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;
    Ok(())
}

/// Needs no configuration and no network.
fn status(json: bool) -> anyhow::Result<()> {
    let home = MonitorHome::open(&monitor_dir())?;
    let root = sandboxes_root();
    let mut names = home.sandboxes()?;
    names.extend(archive::discover(&root)?);
    names.sort();
    names.dedup();

    let mut rows = Vec::new();
    for name in names {
        let cursor = home.load(&name)?.unwrap_or_default();
        let waiting = archive::pending(&activity_dir(&name), &cursor, false)?.len();
        rows.push((name, cursor, waiting));
    }
    if json {
        let out: Vec<_> = rows
            .iter()
            .map(|(name, c, waiting)| {
                serde_json::json!({
                    "sandbox": name,
                    "destination": c.destination,
                    "archived_segments": c.segments,
                    "waiting_segments": waiting,
                    "last_seq": c.last_seq,
                    "gaps": c.gaps,
                    "unreadable_segments": c.unreadable,
                    "last_success": c.last_success,
                    "last_error": c.last_error,
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }
    if rows.is_empty() {
        println!("No sandbox has recorded activity yet.");
    }
    for (name, c, waiting) in rows {
        print_row(&name, &c, waiting);
    }
    Ok(())
}

fn print_row(name: &str, c: &Cursor, waiting: usize) {
    println!("{name}: {} archived, {waiting} waiting", c.segments);
    if !c.destination.is_empty() {
        println!("  destination:  {}", c.destination);
    }
    if let Some(t) = c.last_success {
        println!("  last success: {}", t.format("%Y-%m-%d %H:%M:%S UTC"));
    }
    if c.gaps > 0 {
        println!("  gaps:         {} (events lost before upload)", c.gaps);
    }
    if c.unreadable > 0 {
        println!("  unreadable:   {} segment(s) skipped", c.unreadable);
    }
    if let Some(e) = &c.last_error {
        println!("  last error:   {e}");
    }
}

async fn verify(sandbox: &str) -> anyhow::Result<()> {
    let (a, _) = archiver()?;
    let cursor = a
        .home
        .load(sandbox)?
        .filter(|c| c.destination == a.target.destination);
    let head = cursor
        .as_ref()
        .and_then(|c| Some((c.last_seq?, c.last_hash.as_deref()?)));
    let r = verify_archive(&a.target, sandbox, head).await?;
    if r.segments == 0 && r.problems.is_empty() {
        anyhow::bail!("no archive for '{sandbox}' in {}", a.target.destination);
    }
    println!("{} segment(s), {} event(s)", r.segments, r.events);
    for seq in &r.known_gaps {
        println!("known gap: events before seq {seq} were lost before upload");
    }
    for p in &r.problems {
        println!("PROBLEM: {p}");
    }
    if r.problems.is_empty() {
        println!("Archive is intact.");
        Ok(())
    } else {
        anyhow::bail!("archive has {} problem(s)", r.problems.len())
    }
}
