//! Start `nanosb` (`NANOSB_BIN`, e.g. a release install) in a real ConPTY
//! with one Claude sandbox, print the screen once the agent panel renders,
//! then `/destroy`. The screen capture in `docs/live-verification-windows.md`.
//!
//!   cargo test -p nanosb-client --test windows_tui_screen -- --ignored --nocapture
#![cfg(windows)]
mod win_cli;
mod win_conpty;
use std::ffi::OsStr;
use win_cli::*;
use win_conpty::*;

#[test]
#[ignore = "runs nanosb.exe"]
fn capture_tui_screen() {
    let cfg = scratch("tui screen cfg");
    let n = uniq("scr");
    write(
        &cfg.join("sandbox.yml"),
        &format!(
            "sandboxes:\n  {n}:\n    image: claude\n    type: claude\n    interactive: true\n"
        ),
    );
    let _c = Cleanup(vec![n.clone()]);
    let h = home().as_os_str().to_owned();
    let t = ConPty::spawn(
        &nanosb_bin(),
        &["--config", cfg.join("sandbox.yml").to_str().unwrap()],
        &scratch("tui screen cwd"),
        &[
            ("NANOSB_HOME", h.as_os_str()),
            ("NO_COLOR", OsStr::new("1")),
        ],
        120,
        36,
    );
    let s = t.wait_text(300, "Choose the text style");
    println!("=== SCREEN (120x36) after the agent panel rendered ===\n{s}\n=== END SCREEN ===");
    std::thread::sleep(std::time::Duration::from_secs(2));
    t.send(ESC);
    std::thread::sleep(std::time::Duration::from_millis(300));
    t.send(&ctrl(b'g'));
    std::thread::sleep(std::time::Duration::from_millis(300));
    t.type_line("/destroy");
    let code = t.wait_exit(120);
    println!("TUI exit code after /destroy: {code}");
    assert_eq!(code, 0);
}

/// `nanosb --config sandbox.yml` run from the directory that holds the file
/// loads it once (the CWD auto-detection used to add it a second time and
/// the TUI refused to start with "defined in both"). Found by WIN-68.
#[test]
#[ignore = "runs nanosb.exe"]
fn config_file_named_from_its_own_directory_loads_once() {
    let cfg = scratch("tui cfg in cwd");
    let n = uniq("cwd");
    write(
        &cfg.join("sandbox.yml"),
        &format!(
            "sandboxes:\n  {n}:\n    image: claude\n    type: claude\n    interactive: true\n"
        ),
    );
    let _c = Cleanup(vec![n.clone()]);
    let h = home().as_os_str().to_owned();
    for args in [
        vec!["--config", "sandbox.yml"],
        vec!["--config", cfg.join("sandbox.yml").to_str().unwrap()],
    ] {
        let t = ConPty::spawn(
            &nanosb_bin(),
            &args,
            &cfg,
            &[
                ("NANOSB_HOME", h.as_os_str()),
                ("NO_COLOR", OsStr::new("1")),
            ],
            120,
            36,
        );
        let s = t.wait_screen(300, "the sandbox in the TUI", |s| {
            s.contains(n.as_str()) || s.contains("defined in both")
        });
        assert!(!s.contains("defined in both"), "loaded twice:\n{s}");
        std::thread::sleep(std::time::Duration::from_secs(2));
        t.send(ESC);
        std::thread::sleep(std::time::Duration::from_millis(300));
        t.send(&ctrl(b'g'));
        std::thread::sleep(std::time::Duration::from_millis(300));
        t.type_line("/destroy");
        assert_eq!(t.wait_exit(120), 0, "TUI exit after /destroy ({args:?})");
    }
}
