//! The `nanosb` TUI on Windows, driven through a real pseudoconsole (ConPTY,
//! what Windows Terminal hosts) against real WHP sandboxes: rendering,
//! keys (Ctrl, Tab, arrows, Esc), paste, resize, panels with the agent's
//! PTY, the slash commands, and the global flags that start the TUI
//! (`--config`, `--sandbox`, `--project`, `--cpus`, `--memory`, `--disk`,
//! `--max-pids`, `--timeout`, `--permissions`, `-e`, `--env-file`, `-r`,
//! `--session`), checked from outside with the CLI. Also the CLI commands
//! that work on what the TUI leaves behind: `sessions`, `projects`,
//! `projects-forget`, `cleanup`.
//!
//!   cargo build -p nanosb-cli --bin nanosb --bin nanosb-runtime
//!   cargo test -p nanosb-client --test windows_tui_live -- --ignored --nocapture --test-threads=1
//!
//! Needs what `windows_cli_live` needs, plus git. The agent panels run the
//! Claude image; signing in to Claude needs an account and is not
//! exercised (the test stops at Claude's first-run screens).
#![cfg(windows)]

mod win_cli;
mod win_conpty;

use std::ffi::OsStr;
use std::path::Path;
use std::time::{Duration, Instant};

use win_cli::*;
use win_conpty::*;

fn git(dir: &Path, args: &[&str]) -> String {
    let o = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}: {o:?}");
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn tui(args: &[&str], cwd: &Path, cols: u16, rows: u16) -> ConPty {
    let h = home().as_os_str().to_owned();
    ConPty::spawn(
        &nanosb_bin(),
        args,
        cwd,
        &[
            ("NANOSB_HOME", h.as_os_str()),
            ("NANOSB_LOG", OsStr::new("debug")),
        ],
        cols,
        rows,
    )
}

/// Failures collected so one run reports every broken step.
#[derive(Default)]
struct Checks {
    failed: Vec<String>,
    passed: Vec<String>,
}

impl Checks {
    fn ok(&mut self, step: &str, cond: bool, detail: impl FnOnce() -> String) {
        if cond {
            eprintln!("PASS {step}");
            self.passed.push(step.to_string());
        } else {
            let d = detail();
            eprintln!("FAIL {step}\n{d}");
            self.failed.push(format!("{step}: {d}"));
        }
    }

    /// Wait (up to `secs`) for the screen to satisfy `pred`.
    fn screen(&mut self, t: &ConPty, step: &str, secs: u64, pred: impl Fn(&str) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(secs);
        // Lines that showed up while waiting (popups and status messages
        // are gone again by the time a step times out).
        let mut seen: Vec<String> = Vec::new();
        loop {
            let s = t.screen();
            if pred(&s) {
                self.ok(step, true, String::new);
                return true;
            }
            for l in s.lines() {
                let l = l.trim().to_string();
                if !l.is_empty() && !seen.contains(&l) && seen.len() < 400 {
                    seen.push(l);
                }
            }
            if Instant::now() > deadline || t.exit_code().is_some() {
                let last: Vec<&str> = s.lines().map(str::trim).collect();
                let transient: Vec<&String> = seen
                    .iter()
                    .filter(|l| !last.contains(&l.as_str()))
                    .collect();
                self.ok(step, false, || {
                    format!(
                        "exit={:?} lines seen while waiting:\n{}\nscreen:\n{s}",
                        t.exit_code(),
                        transient
                            .iter()
                            .map(|l| l.as_str())
                            .collect::<Vec<_>>()
                            .join("\n")
                    )
                });
                return false;
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    fn text(&mut self, t: &ConPty, step: &str, secs: u64, needle: &str) -> bool {
        self.screen(t, step, secs, |s| s.contains(needle))
    }

    fn finish(self) {
        eprintln!("{} passed, {} failed", self.passed.len(), self.failed.len());
        assert!(
            self.failed.is_empty(),
            "failed steps:\n{}",
            self.failed.join("\n\n")
        );
    }
}

/// Type a slash command into the global bar (focusing it first).
fn command(t: &ConPty, line: &str) {
    focus_global(t);
    t.type_line(line);
    // Wait until the bar is empty again, so a check cannot match the typed
    // command itself.
    let deadline = Instant::now() + Duration::from_secs(10);
    let in_bar = |s: &str| {
        s.lines()
            .any(|l| l.trim_start().starts_with('>') && l.contains(line))
    };
    while Instant::now() < deadline && in_bar(&t.screen()) {
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn focus_global(t: &ConPty) {
    // Esc closes popups and returns from a panel.
    t.send(ESC);
    std::thread::sleep(Duration::from_millis(300));
    if !t.screen().contains("Tab switch tab") {
        t.send(&ctrl(b'g'));
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// `sh -c` in the guest, retried while the exec channel comes up. A command
/// that waits for input fails the test after a minute.
fn guest(name: &str, script: &str) -> String {
    let r = sh_within(Duration::from_secs(60), name, script);
    format!("{}{}", r.out, r.err)
}

/// The size of the agent's PTY in the guest (`rows cols`).
fn agent_pty_size(name: &str) -> String {
    guest(
        name,
        "for p in /proc/[0-9]*; do t=$(readlink $p/fd/0 2>/dev/null); \
         case $t in /dev/pts/*) stty -F $t size; exit;; esac; done",
    )
    .trim()
    .to_string()
}

#[test]
#[ignore = "boots WHP microVMs in the TUI"]
fn tui_flags_keys_paste_resize_commands_and_sessions() {
    let mut c = Checks::default();
    let proj = scratch("tui proj \u{fc}");
    write(&proj.join("README.md"), "hello from the project\n");
    git(&proj, &["init", "-q", "-b", "main"]);
    git(&proj, &["add", "."]);
    git(&proj, &["commit", "-q", "-m", "init"]);
    let proj_s = proj.to_str().unwrap().to_string();
    let cfg = scratch("tui cfg");
    let tw = uniq("tw");
    let other = format!("other-{tw}");
    write(
        &cfg.join("sandbox.yml"),
        &format!(
            "sandboxes:\n  {tw}:\n    image: claude\n    type: claude\n    interactive: true\n  \
             {other}:\n    image: claude\n    type: claude\n    interactive: true\n"
        ),
    );
    let envf = cfg.join("tui env.env");
    write(&envf, "TUI_FILE=from-file\n");
    let cwd = scratch("tui cwd");
    let _cleanup = Cleanup(vec![tw.clone(), other.clone()]);

    let t = tui(
        &[
            "--config",
            cfg.join("sandbox.yml").to_str().unwrap(),
            "--sandbox",
            &tw,
            "--project",
            &proj_s,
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
            "TUI_E=from-flag",
            "--env-file",
            envf.to_str().unwrap(),
        ],
        &cwd,
        140,
        42,
    );

    // ---- Rendering: prerequisites, alternate screen, sidebar, the agent's PTY.
    c.text(&t, "prerequisites shown", 30, "Ready. Starting TUI");
    c.screen(&t, "alternate screen", 30, |_| t.alternate_screen());
    c.text(&t, "sidebar lists the sandbox", 60, &tw);
    c.text(
        &t,
        "agent PTY renders (Claude first-run screen)",
        240,
        "Choose the text style",
    );

    // ---- Global flags, checked from outside.
    let row = ps_row(&tw);
    c.ok(
        "--config/--sandbox: the named sandbox runs",
        row.as_ref().is_some_and(|r| r["status"] == "Running"),
        || format!("{row:?}"),
    );
    c.ok(
        "--sandbox: the other config sandbox is not started",
        ps_row(&other).is_none(),
        || format!("{:?}", ps_row(&other)),
    );
    let d = nanosb(&["describe", &tw]).out;
    c.ok(
        "--cpus 3 / --memory 2048 in describe",
        d.contains("CPUs:      3") && d.contains("Memory:    2048 MB"),
        || d.clone(),
    );
    let cfgj: serde_json::Value =
        std::fs::read_to_string(home().join("sandboxes").join(&tw).join("config.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
    c.ok(
        "--timeout 900 / --disk 4000 / --max-pids 300 in the config",
        cfgj["timeout_secs"] == 900 && cfgj["disk_quota_mb"] == 4000 && cfgj["max_pids"] == 300,
        || cfgj.to_string(),
    );
    let g = guest(
        &tw,
        "nproc; read m < /sys/fs/cgroup/nanosb/pids.max; echo max=$m; \
         df -m / | awk 'NR==2{print \"disk=\"$2}'",
    );
    c.ok(
        "--cpus reaches the guest",
        g.lines().next().map(str::trim) == Some("3"),
        || g.clone(),
    );
    c.ok(
        "--max-pids reaches the guest",
        g.contains("max=300"),
        || g.clone(),
    );
    let disk: u64 = g
        .lines()
        .find_map(|l| l.strip_prefix("disk="))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0);
    c.ok(
        "--disk reaches the guest",
        (3500..=4100).contains(&disk),
        || g.clone(),
    );
    let envs = guest(
        &tw,
        "cat /proc/[0-9]*/environ 2>/dev/null | tr '\\0' '\\n' | grep '^TUI_' | sort -u",
    );
    c.ok(
        "-e reaches the agent",
        envs.contains("TUI_E=from-flag"),
        || envs.clone(),
    );
    c.ok(
        "--env-file reaches the agent",
        envs.contains("TUI_FILE=from-file"),
        || envs.clone(),
    );
    let cmdl = guest(&tw, "cat /proc/[0-9]*/cmdline 2>/dev/null | tr '\\0' ' '");
    c.ok(
        "--permissions allow-all reaches the agent command",
        cmdl.contains("--dangerously-skip-permissions"),
        || cmdl.clone(),
    );
    let pj = guest(
        &tw,
        "cat /home/developer/README.md; id -un; \
         touch /home/developer/from-agent && echo write-ok",
    );
    c.ok(
        "--project is mounted and writable for the agent user",
        pj.contains("hello from the project")
            && pj.lines().any(|l| l == "developer")
            && pj.contains("write-ok"),
        || pj.clone(),
    );
    let projects = nanosb(&["--format", "json", "projects"]).json();
    c.ok(
        "--project registers the project",
        projects.to_string().contains("tui proj"),
        || projects.to_string(),
    );

    // ---- Keys reach the agent's PTY: Tab focuses the panel; arrows and
    // Enter drive Claude's theme picker to its next screen.
    t.send(ESC);
    std::thread::sleep(Duration::from_millis(300));
    t.send(TAB);
    c.text(&t, "Tab focuses the panel", 10, "Terminal");
    let size_before = agent_pty_size(&tw);
    t.send(DOWN);
    std::thread::sleep(Duration::from_millis(500));
    t.send(ENTER);
    c.screen(&t, "arrow + Enter reach the agent", 30, |s| {
        !s.contains("Choose the text style")
    });

    // Ctrl+F maximizes the panel and restores it.
    t.send(&ctrl(b'f'));
    c.text(&t, "Ctrl+F maximizes", 10, "^F restore");
    t.send(&ctrl(b'f'));
    c.text(&t, "Ctrl+F restores", 10, "^F maximize");

    // Resize: the screen and the agent's PTY follow.
    t.resize(112, 34);
    c.screen(&t, "resize redraws at the new size", 15, |s| {
        s.lines().count() == 34
            && s.lines().all(|l| l.chars().count() <= 112)
            && s.contains("Sandboxes")
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut size_after = agent_pty_size(&tw);
    while size_after == size_before && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(500));
        size_after = agent_pty_size(&tw);
    }
    c.ok(
        "resize reaches the agent PTY",
        !size_before.is_empty() && size_after != size_before,
        || format!("before {size_before:?} after {size_after:?}"),
    );

    // Ctrl+G: the global bar.
    t.send(&ctrl(b'g'));
    c.text(&t, "Ctrl+G focuses the global bar", 10, "Tab switch tab");

    // ---- Paste (Windows Terminal style: bracketed when enabled).
    c.ok(
        "bracketed paste enabled by the TUI",
        t.bracketed_paste_enabled(),
        String::new,
    );
    t.paste("/exec printf %s-%s pasted one");
    c.text(
        &t,
        "single-line paste lands in the bar",
        10,
        "> /exec printf %s-%s pasted one",
    );
    t.send(ENTER);
    c.text(&t, "pasted command runs", 30, "pasted-one");
    focus_global(&t);
    t.paste("/exec printf %s-%s first line\n/exec printf %s-%s second line");
    std::thread::sleep(Duration::from_secs(3));
    let s = t.screen();
    c.ok(
        "multi-line paste stays in the bar (no line submitted)",
        s.contains("/exec printf %s-%s first line") && !s.contains("first-line"),
        || s.clone(),
    );
    for _ in 0..80 {
        t.send(BACKSPACE);
    }

    // ---- Slash commands without credentials.
    command(&t, "/help");
    c.text(&t, "/help", 10, "Available commands");
    command(&t, "/exec printf %s-%s exec ok");
    c.text(&t, "/exec", 30, "exec-ok");
    let before = t.screen();
    command(&t, "/logs 400");
    c.screen(&t, "/logs shows the console tail", 15, |s| s != before);
    command(&t, "/mounts");
    c.text(&t, "/mounts", 15, "/home/developer");
    command(&t, "/disk");
    c.text(&t, "/disk", 15, "nanosb state disk usage");
    command(&t, "/status");
    c.text(&t, "/status", 15, "Dirty files:");
    command(&t, "/diff --stat");
    c.screen(&t, "/diff", 15, |s| {
        s.contains("No changes since base") || s.contains("changed")
    });
    command(&t, "/branches");
    c.text(&t, "/branches", 15, "anosb branches");
    command(&t, "/sync --dry-run");
    c.screen(&t, "/sync --dry-run", 15, |s| {
        s.contains("Git sync:") || s.contains("nothing to sync") || s.contains("refs/nanosb")
    });
    command(&t, "/env TUI_SET=v1");
    c.text(&t, "/env offers a restart", 15, "Restart it now? (y/n)");
    t.send(b"n");
    c.screen(&t, "n leaves it running", 15, |s| {
        !s.contains("Restart it now?")
    });
    command(&t, "/env");
    c.text(&t, "/env set and list", 15, "TUI_SET=****");
    command(&t, "/theme");
    c.text(&t, "/theme lists", 10, "Available themes");
    command(&t, "/agent");
    c.screen(&t, "/agent", 10, |s| s.contains("Agent commands:"));
    command(&t, "/agent list");
    c.screen(&t, "/agent list", 15, |s| {
        s.contains("Available agents") || s.contains("No agents")
    });
    command(&t, "/skills");
    c.screen(&t, "/skills", 15, |s| {
        s.contains("No skills configured") || s.contains("Skills (from sandbox.yml)")
    });
    command(&t, "/mcp list");
    c.screen(&t, "/mcp list", 10, |s| s.contains("MCP"));
    command(&t, "/mcp");
    std::thread::sleep(Duration::from_secs(1));
    command(&t, "/mcp");
    command(&t, "/projects");
    c.text(&t, "/projects", 10, "Registered projects");
    command(&t, "/project");
    c.text(&t, "/project", 10, "Active project");
    command(&t, "/gc --dry-run");
    c.screen(&t, "/gc --dry-run", 20, |s| {
        s.contains("dead supervisor dir") || s.contains("would remove")
    });
    // /sb toggles the sandbox sidebar (whatever /mcp left it at).
    focus_global(&t);
    let shown = t.screen().contains("Sandboxes");
    command(&t, "/sb");
    c.screen(&t, "/sb toggles the sidebar", 10, |s| {
        s.contains("Sandboxes") != shown
    });
    command(&t, "/sb");
    c.screen(&t, "/sb toggles it back", 10, |s| {
        s.contains("Sandboxes") == shown
    });
    if !shown {
        command(&t, "/sb");
    }
    command(&t, "/zoom");
    t.send(TAB);
    c.text(&t, "/zoom maximizes", 10, "^F restore");
    command(&t, "/zoom");
    t.send(TAB);
    c.text(&t, "/zoom again restores", 10, "^F maximize");
    command(&t, "/focus 0");
    c.text(&t, "/focus 0", 10, "Terminal");
    command(&t, "/copy");
    std::thread::sleep(Duration::from_secs(2));
    let clip = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", "Get-Clipboard"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    c.ok(
        "/copy puts the panel text on the clipboard",
        clip.trim().len() > 10,
        || format!("clipboard: {clip:?}; screen:\n{}", t.screen()),
    );
    command(&t, "/clearhistory");
    c.text(&t, "/clearhistory", 10, "history cleared");
    command(&t, "/reconnect");
    c.screen(&t, "/reconnect", 30, |s| {
        !s.contains("failed")
            && (s.contains("Select login method") || s.contains("Choose the text style"))
    });
    command(&t, "/pause");
    c.text(&t, "/pause", 20, "Paused '");
    command(&t, "/resume");
    c.text(&t, "/resume", 20, "Resumed '");
    let r = guest(&tw, "echo alive");
    c.ok("sandbox runs after /resume", r.contains("alive"), || {
        r.clone()
    });
    command(&t, &format!("/close {tw}"));
    c.text(&t, "/close", 10, "Use /open");
    command(&t, &format!("/open {tw}"));
    c.text(&t, "/open", 10, "Showing");
    command(&t, "/stop");
    c.screen(&t, "/stop", 30, |s| {
        s.contains("Stopped") || s.contains("agent exited")
    });
    let st = wait_for_status(&tw, "Stopped", 60);
    c.ok(
        "/stop stops the sandbox (exit 0)",
        st.as_ref().is_some_and(|r| r["exit_code"] == 0),
        || format!("{st:?}"),
    );
    command(&t, "/restart");
    let st = wait_for_status(&tw, "Running", 120);
    c.ok("/restart runs it again", st.is_some(), || {
        format!("{:?}", ps_row(&tw))
    });
    c.text(
        &t,
        "agent back after /restart",
        240,
        "Choose the text style",
    );
    command(&t, "/discard");
    c.screen(&t, "/discard", 15, |s| {
        s.contains("Discarded agent changes")
    });
    command(&t, "/apply");
    c.screen(&t, "/apply", 15, |s| {
        s.contains("Nothing to apply yet") || s.contains("Applied ")
    });

    // A second agent panel, then /kill.
    let second = uniq("second");
    let _c2 = Cleanup(vec![second.clone()]);
    command(&t, &format!("/add claude --name {second}"));
    let st = wait_for_status(&second, "Running", 240);
    c.ok("/add starts a second agent sandbox", st.is_some(), || {
        t.screen()
    });
    c.text(&t, "/add shows the panel", 30, &second);
    command(&t, &format!("/kill {second}"));
    c.text(&t, "/kill", 30, "Killed");
    let gone = wait_until(60, || {
        ps_row(&second).is_none_or(|r| r["status"] != "Running")
    });
    c.ok("/kill stops the second sandbox", gone, || {
        format!("{:?}", ps_row(&second))
    });

    // ---- /quit suspends: session saved, TUI exits 0.
    command(&t, "/quit");
    let code = wait_exit(&t, 180);
    c.ok("/quit exits 0", code == Some(0), || {
        format!("exit {code:?}; screen:\n{}", t.screen())
    });
    drop(t);

    let sessions = nanosb(&["--format", "json", "sessions", "--project", &proj_s]).json();
    let sid = sessions["sessions"][0]["id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    c.ok("sessions lists the saved session", !sid.is_empty(), || {
        sessions.to_string()
    });
    let text = nanosb(&["sessions", "--project", &proj_s]).out;
    c.ok(
        "sessions (text)",
        !sid.is_empty() && text.contains(&sid) && text.contains("nanosb -r"),
        || text.clone(),
    );

    // ---- -r resumes the latest session.
    let t = tui(&["-r", "--project", &proj_s], &cwd, 140, 42);
    c.text(&t, "-r resumes the panel", 240, &tw);
    let st = wait_for_status(&tw, "Running", 240);
    c.ok("-r: the sandbox runs again", st.is_some(), || {
        format!("{:?}", ps_row(&tw))
    });
    command(&t, "/quit");
    let code = wait_exit(&t, 180);
    c.ok("-r: /quit exits 0", code == Some(0), || t.screen());
    drop(t);

    // ---- --session <id> resumes that session; /destroy cleans up.
    let t = tui(&["--session", &sid, "--project", &proj_s], &cwd, 140, 42);
    c.text(&t, "--session resumes the panel", 240, &tw);
    command(&t, "/destroy");
    let code = wait_exit(&t, 240);
    c.ok("/destroy exits 0", code == Some(0), || t.screen());
    drop(t);
    let gone = wait_until(60, || ps_row(&tw).is_none_or(|r| r["status"] != "Running"));
    c.ok("/destroy stops the sandbox", gone, || {
        format!("{:?}", ps_row(&tw))
    });
    // The two resume flags conflict.
    let both = nanosb(&["-r", "--session", &sid]);
    c.ok("-r with --session is refused", both.code != 0, || {
        format!("{both:?}")
    });

    // ---- cleanup / projects / projects-forget on what the TUI left.
    let dry = nanosb(&["cleanup", "--project", &proj_s, "--dry-run"]);
    c.ok("cleanup --dry-run", dry.code == 0, || format!("{dry:?}"));
    let real = nanosb(&["cleanup", "--project", &proj_s]);
    c.ok("cleanup", real.code == 0, || format!("{real:?}"));
    let p = nanosb(&["projects"]).out;
    c.ok(
        "projects (text) lists the project",
        p.contains("tui proj"),
        || p.clone(),
    );
    let f = nanosb(&["--format", "json", "projects-forget", &proj_s]).json();
    c.ok(
        "projects-forget removes it",
        f.to_string().contains("true"),
        || f.to_string(),
    );
    let after = nanosb(&["--format", "json", "projects"]).json();
    c.ok(
        "projects no longer lists it",
        !after.to_string().contains("tui proj"),
        || after.to_string(),
    );
    let again = nanosb(&["projects-forget", &proj_s]).out;
    c.ok(
        "projects-forget of an unknown project",
        again.contains("was not in the registry"),
        || again.clone(),
    );

    c.finish();
}

/// A panel with a project works in the host's clone, as on macOS and Linux: git
/// in the sandbox shows no change after the create (whatever Git for Windows
/// does to line ends), a script that is executable in git runs, and what the
/// agent does reaches the project by `/sync now` and, uncommitted, by `/kill`.
#[test]
#[ignore = "boots a WHP microVM in the TUI"]
fn the_work_of_a_panel_reaches_the_project() {
    let mut c = Checks::default();
    let proj = scratch("tui work");
    git(&proj, &["init", "-q", "-b", "main"]);
    write(&proj.join("README.md"), "one\ntwo\n");
    write(&proj.join("run.sh"), "#!/bin/sh\necho script-ran\n");
    git(&proj, &["add", "."]);
    git(&proj, &["update-index", "--chmod=+x", "run.sh"]);
    git(&proj, &["commit", "-q", "-m", "init"]);
    // For the log: `true` is what Git for Windows sets, and the harder case.
    let had = std::process::Command::new("git")
        .args(["config", "--get", "core.autocrlf"])
        .current_dir(&proj)
        .output()
        .unwrap();
    eprintln!("core.autocrlf: {}", String::from_utf8_lossy(&had.stdout));
    let name = uniq("work");
    let _cleanup = Cleanup(vec![name.clone()]);
    // The one ref the sandbox's work is saved to, and what `path` holds there.
    let refs = || {
        let all = git(
            &proj,
            &["for-each-ref", "--format=%(refname)", "refs/nanosb"],
        );
        all.lines().map(str::to_string).collect::<Vec<_>>()
    };
    let saved = |path: &str| {
        let r = refs().first()?.clone();
        let o = std::process::Command::new("git")
            .args(["show", &format!("{r}:{path}")])
            .current_dir(&proj)
            .output()
            .unwrap();
        (o.status.success()).then(|| String::from_utf8_lossy(&o.stdout).into_owned())
    };

    let t = tui(
        &["--project", proj.to_str().unwrap()],
        &scratch("tui work cwd"),
        140,
        42,
    );
    c.screen(&t, "the TUI starts", 60, |_| t.alternate_screen());
    command(&t, &format!("/add claude --name {name}"));
    let st = wait_for_status(&name, "Running", 240);
    c.ok("/add starts the sandbox", st.is_some(), || t.screen());

    let clean = guest(
        &name,
        "cd /home/developer && git status --porcelain && echo status-ok",
    );
    c.ok(
        "git status in the sandbox is empty after the create",
        clean.trim() == "status-ok",
        || clean.clone(),
    );
    let ran = guest(&name, "cd /home/developer && ./run.sh");
    c.ok(
        "an executable script runs",
        ran.contains("script-ran"),
        || ran.clone(),
    );

    let made = guest(
        &name,
        "cd /home/developer && echo first > first.txt && git add first.txt \
         && git -c user.name=a -c user.email=a@a commit -q -m first \
         && git gc -q && git fsck && echo commit-ok",
    );
    c.ok(
        "the agent commits, and its git can pack the clone",
        made.contains("commit-ok") && !made.contains("ermission denied"),
        || made.clone(),
    );
    command(&t, "/sync now");
    let synced = wait_until(60, || saved("first.txt").is_some());
    c.ok("/sync now brings the commit to the project", synced, || {
        format!("{:?}\n{}", refs(), t.screen())
    });

    let last = guest(
        &name,
        "cd /home/developer && echo last > last.txt && echo more >> README.md && echo write-ok",
    );
    c.ok("the agent goes on", last.contains("write-ok"), || {
        last.clone()
    });
    command(&t, &format!("/kill {name}"));
    if !c.text(&t, "/kill", 120, "Killed") {
        // The whole reason: the screen may be too small for it.
        for log in std::fs::read_dir(home().join("logs"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let text = std::fs::read_to_string(log.path()).unwrap_or_default();
            for line in text
                .lines()
                .filter(|l| l.contains("WARN") || l.contains("ERROR"))
            {
                eprintln!("log: {line}");
            }
        }
    }
    c.ok(
        "/kill saves what was not committed",
        saved("last.txt").as_deref() == Some("last\n")
            && saved("README.md").as_deref() == Some("one\ntwo\nmore\n"),
        || {
            format!(
                "{:?} {:?} {:?}",
                refs(),
                saved("last.txt"),
                saved("README.md")
            )
        },
    );
    c.ok(
        "one clone, so one ref, and the user's branch is as it was",
        refs().len() == 1 && git(&proj, &["log", "--format=%s", "main"]).trim() == "init",
        || format!("{:?}", refs()),
    );
    command(&t, "/quit");
    let code = wait_exit(&t, 180);
    c.ok("/quit exits 0", code == Some(0), || t.screen());
    c.finish();
}

fn wait_for_status(name: &str, status: &str, secs: u64) -> Option<serde_json::Value> {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(r) = ps_row(name).filter(|r| r["status"] == status) {
            return Some(r);
        }
        if Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn wait_until(secs: u64, f: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    false
}

fn wait_exit(t: &ConPty, secs: u64) -> Option<u32> {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        if let Some(c) = t.exit_code() {
            return Some(c);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    None
}
