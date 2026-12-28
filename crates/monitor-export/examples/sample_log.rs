//! Writes a sample activity log with one event of every kind, for trying an
//! export destination without a running sandbox:
//!
//! ```text
//! cargo run -p nanosb-monitor-export --example sample_log -- <sandboxes dir>/<name>/activity
//! ```
//!
//! The values contain fake secrets (`PLANTED…`). None may reach the log.

use nanosb_monitor::*;
use serde_json::{json, Value};
use std::sync::Arc;

fn source(k: &str) -> Source {
    match k.split('.').next().unwrap_or_default() {
        "exec" => Source::Exec,
        "pty" => Source::Pty,
        "net" => Source::Net,
        "fs" => Source::Fs,
        "proc" => Source::Proc,
        "detect" | "baseline" => Source::Detect,
        "sensor" | "coverage" => Source::Sensor,
        _ => Source::Host,
    }
}

/// Fields the design names for each group of events.
fn fields(k: &str) -> Vec<(&'static str, Value)> {
    match k.split('.').next().unwrap_or_default() {
        "proc" => vec![
            ("pid", json!(733)),
            ("ppid", json!(701)),
            ("uid", json!(501)),
            ("exe", json!("/usr/bin/curl")),
            (
                "argv",
                json!([
                    "curl",
                    "-H",
                    "Authorization: Bearer PLANTEDbearer0123456789",
                    "https://api.example.com/v1"
                ]),
            ),
            ("cwd", json!("/home/developer/app")),
            ("dst_ip", json!("93.184.216.34")),
            ("dst_port", json!(443)),
        ],
        "exec" => vec![
            ("command", json!("deploy")),
            ("argv", json!(["deploy", "--password", "PLANTEDpassword01"])),
            ("env_names", json!(["PATH", "API_TOKEN"])),
            ("cwd", json!("/workspace")),
            ("session", json!("s1")),
            ("pid", json!(40)),
            ("code", json!(0)),
            ("op", json!("write")),
            ("path", json!("/workspace/out.txt")),
        ],
        "net" => vec![
            ("name", json!("example.com")),
            ("type", json!("A")),
            ("answers", json!(["93.184.216.34"])),
            ("proto", json!("tcp")),
            ("src_port", json!(50000)),
            ("dst_ip", json!("93.184.216.34")),
            ("dst_port", json!(443)),
            ("bytes_tx", json!(1200)),
            ("bytes_rx", json!(5300)),
            ("method", json!("GET")),
            ("host", json!("example.com")),
            ("path", json!("/login?token=PLANTEDquery0123456789")),
        ],
        "fs" => vec![
            ("path", json!("/workspace/src/main.rs")),
            ("pid", json!(733)),
            ("uid", json!(501)),
            ("written", json!(true)),
        ],
        "detect" => vec![
            ("rule", json!("net.raw_ip")),
            ("severity", json!("high")),
            ("summary", json!("connection to a raw IP address")),
            ("evidence", json!([1, 2])),
        ],
        _ => vec![("source", json!("proc")), ("note", json!(k))],
    }
}

fn main() -> std::io::Result<()> {
    let Some(dir) = std::env::args_os().nth(1) else {
        eprintln!("usage: sample_log <activity dir>");
        std::process::exit(2);
    };
    let red = Arc::new(Redactor::with_random_key());
    red.add_env("API_TOKEN", "PLANTEDenvtoken0123456789");
    let mut w = ActivityWriter::open(
        dir.as_ref(),
        WriterOptions {
            segment_bytes: 4096,
            ..WriterOptions::default()
        },
    )?;
    for k in kind::ALL {
        let mut ev = RawEvent::new(source(k), k);
        for (name, v) in fields(k) {
            ev = ev.field(name, v);
        }
        ev = ev.field(
            "detail",
            format!("printed PLANTEDenvtoken0123456789 for {k}"),
        );
        w.append(red.apply(ev))?;
    }
    w.sync()?;
    println!("{} events", kind::ALL.len());
    Ok(())
}
