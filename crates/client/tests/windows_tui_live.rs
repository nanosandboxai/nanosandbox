//! The `nanosb` TUI on Windows, driven through a real pseudoconsole (ConPTY,
//! what Windows Terminal hosts) against real WHP sandboxes: rendering,
//! keys (Ctrl, Tab, arrows, Esc), paste, resize, panels with the agent's
//! PTY, the slash commands, and the global flags that start the TUI
//! (`--config`, `--sandbox`, `--project`, `--cpus`, `--memory`, `--disk`,
//! `--max-pids`, `--timeout`, `--permissions`, `-e`, `--env-file`, `-r`,
//! `--session`), checked from outside with the CLI.
//!
//!   cargo build -p nanosb-cli --bin nanosb --bin nanosb-runtime
//!   cargo test -p nanosb-client --test windows_tui_live -- --ignored --nocapture --test-threads=1
//!
//! Needs what `windows_cli_live` needs, plus git. The agent panels use the
//! Claude image (`NANOSB_TUI_AGENT_IMAGE`); signing in to Claude needs an
//! account and is not exercised.
#![cfg(windows)]

mod win_cli;
mod win_conpty;

use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;

use win_cli::*;
use win_conpty::*;

fn git(dir: &Path, args: &[&str]) {
    let o = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}: {o:?}");
}

fn tui(args: &[&str], cwd: &Path) -> ConPty {
    let h = home().as_os_str().to_owned();
    ConPty::spawn(
        &nanosb_bin(),
        args,
        cwd,
        &[
            ("NANOSB_HOME", h.as_os_str()),
            ("NANOSB_LOG", OsStr::new("debug")),
        ],
        140,
        42,
    )
}

fn dump(t: &ConPty, step: &str) {
    eprintln!("===== {step} =====\n{}\n===== end {step} =====", t.screen());
}

#[test]
#[ignore = "boots WHP microVMs in the TUI"]
fn explore_tui() {
    let proj = scratch("tui proj ü");
    write(&proj.join("README.md"), "hello from the project\n");
    git(&proj, &["init", "-q", "-b", "main"]);
    git(&proj, &["add", "."]);
    git(&proj, &["commit", "-q", "-m", "init"]);
    let cfg = scratch("tui cfg");
    let tw = uniq("tw");
    write(
        &cfg.join("sandbox.yml"),
        &format!("sandboxes:\n  {tw}:\n    image: claude\n    type: claude\n    interactive: true\n  other-{tw}:\n    image: claude\n    type: claude\n    interactive: true\n"),
    );
    let envf = cfg.join("tui env.env");
    write(&envf, "TUI_FILE=from-file\n");
    let cwd = scratch("tui cwd");
    let t = tui(
        &[
            "--config",
            cfg.join("sandbox.yml").to_str().unwrap(),
            "--sandbox",
            &tw,
            "--project",
            proj.to_str().unwrap(),
            "--cpus",
            "3",
            "--memory",
            "2048",
            "--disk",
            "4000",
            "--max-pids",
            "300",
            "--timeout",
            "900",
            "--permissions",
            "allow-all",
            "-e",
            "TUI_E=1",
            "--env-file",
            envf.to_str().unwrap(),
        ],
        &cwd,
    );
    let _c = Cleanup(vec![tw.clone()]);
    t.wait_screen(60, "alternate screen", |_| t.alternate_screen());
    dump(&t, "start");
    std::thread::sleep(Duration::from_secs(60));
    dump(&t, "after 60s");
    eprintln!(
        "exit so far: {:?}; raw tail:\n{}",
        t.exit_code(),
        tail(&t.raw(), 1500)
    );
    eprintln!("ps: {}", nanosb(&["ps", "-a"]).out);
    t.send(&ctrl(b'g'));
    std::thread::sleep(Duration::from_secs(1));
    t.type_line("/help");
    std::thread::sleep(Duration::from_secs(2));
    dump(&t, "help");
    t.send(ESC);
    t.type_line("/exec echo hi-from-exec");
    std::thread::sleep(Duration::from_secs(5));
    dump(&t, "exec");
    eprintln!("bracketed paste enabled: {}", t.bracketed_paste_enabled());
    t.send(&ctrl(b'g'));
    t.paste("/exec echo pasted-line");
    std::thread::sleep(Duration::from_secs(1));
    dump(&t, "pasted");
    t.send(ENTER);
    std::thread::sleep(Duration::from_secs(5));
    dump(&t, "pasted exec");
    t.resize(110, 32);
    std::thread::sleep(Duration::from_secs(3));
    dump(&t, "resized");
    t.send(TAB);
    std::thread::sleep(Duration::from_secs(1));
    t.send(DOWN);
    std::thread::sleep(Duration::from_secs(1));
    dump(&t, "panel focus + down");
    t.send(&ctrl(b'g'));
    t.type_line("/quit");
    let code = t.wait_exit(120);
    eprintln!("exit code {code}\nraw tail:\n{}", tail(&t.raw(), 1500));
    eprintln!(
        "sessions: {:?}",
        nanosb(&[
            "--format",
            "json",
            "sessions",
            "--project",
            proj.to_str().unwrap()
        ])
    );
}
