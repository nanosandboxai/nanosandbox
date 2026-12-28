//! ```text
//! nanosb-win-setup check [--json] [--deps DIR] [--home DIR]
//! nanosb-win-setup install [--source DIR] [--home DIR] [--no-path]
//! nanosb-win-setup uninstall [--home DIR] [--remove-data]
//! ```
//!
//! `check` runs the Windows prerequisite checks: exit code 0 when nothing
//! failed (warnings allowed), 1 when a check failed. Used by install.ps1;
//! `nanosb doctor` calls the library directly.
//!
//! `install` installs the release this executable belongs to (default
//! `--source`: the directory above its `bin\`) for the current user, with
//! no prompts, then prints the checks; `uninstall` removes it again (see
//! [`nanosb_win_setup::install`]). This is the installer winget runs. Both
//! exit 0 on success and 1 on failure; a failed check after an install is
//! reported, not an install failure.
//!
//! Exit code 2 is a usage error.

use std::path::PathBuf;
use std::process::ExitCode;

use nanosb_win_setup::install::{default_home, InstallOptions};
use nanosb_win_setup::{run, Options, Report, Status};

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let cmd = args.next();
    let rest: Vec<String> = args.collect();
    match cmd.as_deref() {
        Some("check") => check(rest),
        Some("install") => install(rest),
        Some("uninstall") => uninstall(rest),
        _ => usage(),
    }
}

/// `--flag VALUE` pairs and the bare switches given.
type Parsed = (Vec<(String, String)>, Vec<String>);

/// Split `args` into values and switches; `None` on anything unknown.
fn parse(args: Vec<String>, values: &[&str], switches: &[&str]) -> Option<Parsed> {
    let (mut vals, mut sw) = (Vec::new(), Vec::new());
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        if values.contains(&a.as_str()) {
            vals.push((a, it.next()?));
        } else if switches.contains(&a.as_str()) {
            sw.push(a);
        } else {
            return None;
        }
    }
    Some((vals, sw))
}

fn value(vals: &[(String, String)], name: &str) -> Option<PathBuf> {
    vals.iter()
        .rev()
        .find(|(k, _)| k == name)
        .map(|(_, v)| PathBuf::from(v))
}

fn print_report(report: &Report) {
    for c in &report.checks {
        let tag = match c.status {
            Status::Pass => "PASS",
            Status::Warn => "WARN",
            Status::Fail => "FAIL",
        };
        println!("[{tag}] {}: {}", c.title, c.detail);
        if let Some(f) = &c.fix {
            println!("       fix: {f}");
        }
    }
}

fn check(args: Vec<String>) -> ExitCode {
    let Some((vals, sw)) = parse(args, &["--deps", "--home"], &["--json"]) else {
        return usage();
    };
    let opts = Options {
        deps_dir: value(&vals, "--deps"),
        home: value(&vals, "--home"),
    };
    let report = run(&opts);
    if sw.iter().any(|s| s == "--json") {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("serialize report")
        );
    } else {
        print_report(&report);
    }
    if report.ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn install(args: Vec<String>) -> ExitCode {
    let Some((vals, sw)) = parse(args, &["--source", "--home"], &["--no-path"]) else {
        return usage();
    };
    let source = match value(&vals, "--source") {
        Some(s) => s,
        None => match std::env::current_exe() {
            Ok(exe) => match exe.parent().and_then(|b| b.parent()) {
                Some(root) => root.to_path_buf(),
                None => return fail("cannot find the release directory; pass --source"),
            },
            Err(e) => return fail(format!("cannot find this executable: {e}")),
        },
    };
    let opts = InstallOptions {
        source,
        home: value(&vals, "--home").unwrap_or_else(default_home),
        no_path: sw.iter().any(|s| s == "--no-path"),
    };
    match do_install(&opts) {
        Ok(()) => {
            let bin = opts.home.join("bin");
            let report = run(&Options {
                deps_dir: Some(bin),
                home: Some(opts.home.clone()),
            });
            print_report(&report);
            let failed = report
                .checks
                .iter()
                .filter(|c| c.status == Status::Fail)
                .count();
            if failed == 0 {
                println!("nanosandbox is installed and this machine is ready.");
            } else {
                println!(
                    "nanosandbox is installed, but {failed} check(s) failed; fix them, then run: nanosb doctor"
                );
            }
            ExitCode::SUCCESS
        }
        Err(e) => fail(format!("install failed: {e}")),
    }
}

fn uninstall(args: Vec<String>) -> ExitCode {
    let Some((vals, sw)) = parse(args, &["--home"], &["--remove-data"]) else {
        return usage();
    };
    let home = value(&vals, "--home").unwrap_or_else(default_home);
    match do_uninstall(&home, sw.iter().any(|s| s == "--remove-data")) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(format!("uninstall failed: {e}")),
    }
}

#[cfg(windows)]
fn do_install(opts: &InstallOptions) -> std::io::Result<()> {
    let host = nanosb_win_setup::install_win::WinHost::default();
    nanosb_win_setup::install::install(&host, opts, &mut std::io::stdout()).map(drop)
}

#[cfg(windows)]
fn do_uninstall(home: &std::path::Path, remove_data: bool) -> std::io::Result<()> {
    let host = nanosb_win_setup::install_win::WinHost::default();
    nanosb_win_setup::install::uninstall(&host, home, remove_data, &mut std::io::stdout())
}

#[cfg(not(windows))]
fn do_install(_: &InstallOptions) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "install is Windows-only",
    ))
}

#[cfg(not(windows))]
fn do_uninstall(_: &std::path::Path, _: bool) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "uninstall is Windows-only",
    ))
}

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("nanosb-win-setup: {msg}");
    ExitCode::from(1)
}

fn usage() -> ExitCode {
    eprintln!(
        "usage: nanosb-win-setup check [--json] [--deps DIR] [--home DIR]\n       \
         nanosb-win-setup install [--source DIR] [--home DIR] [--no-path]\n       \
         nanosb-win-setup uninstall [--home DIR] [--remove-data]"
    );
    ExitCode::from(2)
}
