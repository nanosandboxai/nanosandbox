//! The 11 agent images on Windows (WIN-69): for each agent, from the
//! `linux/amd64` image on a WHP microVM, as the user runs it:
//!
//! 1. the image pulls;
//! 2. the TUI starts the agent in a panel (through a real pseudoconsole) and
//!    the agent shows its sign-in / first-run screen;
//! 3. in that sandbox, as the agent user: the guest is `x86_64`, the agent
//!    binary prints its version, and its commands that need no account work;
//! 4. a headless prompt (`nanosb apply` of a sandbox.yml with `prompt:`):
//!    - when one of the agent's credential variables is set in the
//!      environment (see [`AGENTS`]), it is passed to the sandbox and the
//!      prompt must complete (exit 0, the expected answer in the log);
//!    - otherwise the agent must fail with its missing-credentials error, and
//!      nothing else (no crash, missing library, wrong architecture, PTY or
//!      filesystem error).
//!
//!   cargo build -p nanosb-cli --bin nanosb --bin nanosb-runtime
//!   cargo test -p nanosb-client --test windows_agents_live -- --ignored --nocapture --test-threads=1
//!
//! One test per agent (`agent_claude`, `agent_codex`, ...), so a single agent
//! can be re-run by name. `NANOSB_AGENT_REGISTRY` / `NANOSB_AGENT_TAG`
//! override the image registry (`ghcr.io/nanosandboxai/nanosandbox`) and tag
//! (`latest`). Needs what `windows_tui_live` needs (git, internet access).
#![cfg(windows)]

mod win_cli;
mod win_conpty;

use std::ffi::OsStr;
use std::path::Path;
use std::time::{Duration, Instant};

use win_cli::*;
use win_conpty::*;

/// One agent image.
struct Agent {
    /// `type:` in sandbox.yml.
    ty: &'static str,
    /// Image repository under the registry.
    image: &'static str,
    /// The agent binary in the image.
    bin: &'static str,
    /// Commands that need no account (run as the agent user), each with a
    /// text its output must contain (case-insensitive).
    commands: &'static [(&'static str, &'static str)],
    /// The panel shows one of these once the agent is up (its sign-in or
    /// first-run screen).
    first_screen: &'static [&'static str],
    /// A first-run question: when the first screen shows this text, these
    /// keys answer it and one of these screens follows (empty: none).
    answer: (&'static str, &'static [u8], &'static [&'static str]),
    /// Credential variables: when any is set, it goes to the headless
    /// sandbox and the prompt must succeed.
    creds: &'static [&'static str],
    /// The TUI refuses this agent without credentials (no browser sign-in);
    /// the panel check then passes a placeholder value for this variable.
    gate_key: Option<&'static str>,
    /// Without credentials the agent still completes the prompt (a free
    /// default model), so the headless prompt must succeed either way.
    works_keyless: bool,
    /// Without credentials, the headless log must contain one of these
    /// (case-insensitive).
    missing_creds: &'static [&'static str],
}

const ANTHROPIC: &str = "ANTHROPIC_API_KEY";
const OPENAI: &str = "OPENAI_API_KEY";
const OPENROUTER: &str = "OPENROUTER_API_KEY";

const AGENTS: &[Agent] = &[
    Agent {
        ty: "claude",
        image: "claude",
        bin: "claude",
        commands: &[("claude mcp list", "mcp")],
        first_screen: &["Choose the text style"],
        creds: &[ANTHROPIC, "CLAUDE_CODE_OAUTH_TOKEN"],
        answer: ("", b"", &[]),
        gate_key: None,
        works_keyless: false,
        missing_creds: &["Not logged in", "/login", "Invalid API key"],
    },
    Agent {
        ty: "codex",
        image: "codex",
        bin: "codex",
        commands: &[("codex login status", "Not logged in")],
        first_screen: &[
            "Sign in with ChatGPT",
            "Welcome to Codex",
            "Provide your own API key",
        ],
        creds: &[OPENAI, "CODEX_API_KEY"],
        answer: ("", b"", &[]),
        gate_key: None,
        works_keyless: false,
        missing_creds: &["401 Unauthorized", "Not logged in", "OPENAI_API_KEY"],
    },
    Agent {
        ty: "goose",
        image: "goose",
        bin: "goose",
        commands: &[("goose info", "config")],
        first_screen: &["No provider configured"],
        creds: &[ANTHROPIC, OPENAI, OPENROUTER, "GOOGLE_API_KEY"],
        answer: ("", b"", &[]),
        gate_key: None,
        works_keyless: false,
        missing_creds: &["No provider configured"],
    },
    Agent {
        ty: "cursor",
        image: "cursor",
        bin: "cursor-agent",
        commands: &[("cursor-agent status", "Not logged in")],
        first_screen: &["Press any key", "Not logged in", "Log in", "Login"],
        creds: &["CURSOR_API_KEY"],
        answer: ("", b"", &[]),
        gate_key: None,
        works_keyless: false,
        missing_creds: &["Authentication required"],
    },
    Agent {
        ty: "opencode",
        image: "opencode",
        bin: "opencode",
        commands: &[("opencode auth list", "integrations")],
        first_screen: &["Ask anything", "ctrl+p", "tab agents"],
        creds: &[ANTHROPIC, OPENAI, OPENROUTER],
        answer: ("", b"", &[]),
        gate_key: None,
        works_keyless: true,
        missing_creds: &[],
    },
    Agent {
        ty: "aider",
        image: "aider",
        bin: "aider",
        commands: &[],
        first_screen: &["Add .aider* to .gitignore", "No LLM model was specified"],
        creds: &[ANTHROPIC, OPENAI, OPENROUTER, "GEMINI_API_KEY"],
        answer: (
            "Add .aider* to .gitignore",
            b"\r",
            &["No LLM model was specified", "OpenRouter"],
        ),
        gate_key: None,
        works_keyless: false,
        missing_creds: &["No LLM model was specified and no API keys were provided"],
    },
    Agent {
        ty: "gemini",
        image: "gemini",
        bin: "gemini",
        commands: &[("gemini mcp list", "MCP")],
        first_screen: &[
            "How would you like to authenticate",
            "Login with Google",
            "Get started",
        ],
        creds: &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
        answer: ("", b"", &[]),
        gate_key: None,
        works_keyless: false,
        missing_creds: &["auth method", "GEMINI_API_KEY"],
    },
    Agent {
        ty: "crush",
        image: "crush",
        bin: "crush",
        commands: &[],
        first_screen: &[
            "Choose a model",
            "choose a provider",
            "Select a provider",
            "Find your fave",
        ],
        creds: &[ANTHROPIC, OPENAI, OPENROUTER, "GEMINI_API_KEY"],
        answer: ("", b"", &[]),
        gate_key: None,
        works_keyless: false,
        missing_creds: &["provider", "API key"],
    },
    Agent {
        ty: "oh-my-openagent",
        image: "oh-my-openagent",
        bin: "omo",
        commands: &[],
        first_screen: &[
            "Invalid API key",
            "invalid x-api-key",
            "authentication_error",
        ],
        creds: &[ANTHROPIC, OPENAI, OPENROUTER],
        answer: ("", b"", &[]),
        gate_key: Some(ANTHROPIC),
        works_keyless: false,
        missing_creds: &["API key", "provider", "auth"],
    },
    Agent {
        ty: "oh-my-codex",
        image: "oh-my-codex",
        bin: "omx",
        commands: &[("codex login status", "Not logged in")],
        first_screen: &["Update after this session exits?", "OpenAI Codex"],
        creds: &[OPENAI, "CODEX_API_KEY"],
        answer: (
            "Update after this session exits?",
            b"n\r",
            &["OpenAI Codex", "Sign in with ChatGPT"],
        ),
        gate_key: Some(OPENAI),
        works_keyless: false,
        missing_creds: &["401 Unauthorized", "Not logged in", "OPENAI_API_KEY"],
    },
    Agent {
        ty: "oh-my-claude",
        image: "oh-my-claude",
        bin: "omc",
        commands: &[("claude --version", "Claude Code")],
        first_screen: &["Choose the text style", "Detected a custom API key"],
        creds: &[ANTHROPIC, "CLAUDE_CODE_OAUTH_TOKEN"],
        answer: ("", b"", &[]),
        gate_key: Some(ANTHROPIC),
        works_keyless: false,
        missing_creds: &["Not logged in", "/login", "Invalid API key"],
    },
];

/// Output that means something other than missing credentials went wrong.
const BROKEN: &[&str] = &[
    "segmentation fault",
    "illegal instruction",
    "bus error",
    "core dumped",
    "exec format error",
    "cannot execute binary",
    "error while loading shared libraries",
    "version `glibc_",
    "command not found",
    "read-only file system",
    "permission denied",
    "inappropriate ioctl",
    "enotty",
    "eacces",
    "erofs",
    "enospc",
    "no space left",
    "espipe",
    "panicked at",
];

/// The headless prompt and the answer it asks for.
const PROMPT: &str = "Reply with exactly the word NANOSBOK and nothing else.";
const ANSWER: &str = "NANOSBOK";

fn image_ref(a: &Agent) -> String {
    let reg = std::env::var("NANOSB_AGENT_REGISTRY")
        .unwrap_or_else(|_| "ghcr.io/nanosandboxai/nanosandbox".into());
    let tag = std::env::var("NANOSB_AGENT_TAG").unwrap_or_else(|_| "latest".into());
    format!("{reg}/{}:{tag}", a.image)
}

/// The credential variables of `a` that are set (non-empty).
fn creds_set(a: &Agent) -> Vec<&'static str> {
    a.creds
        .iter()
        .copied()
        .filter(|k| std::env::var(k).is_ok_and(|v| !v.is_empty()))
        .collect()
}

fn broken_in(text: &str) -> Vec<&'static str> {
    let l = text.to_lowercase();
    BROKEN.iter().copied().filter(|b| l.contains(b)).collect()
}

fn contains_ci(text: &str, needle: &str) -> bool {
    text.to_lowercase().contains(&needle.to_lowercase())
}

/// Failures collected so one run reports every broken step.
struct Checks {
    agent: &'static str,
    failed: Vec<String>,
    passed: usize,
}

impl Checks {
    fn ok(&mut self, step: &str, cond: bool, detail: impl FnOnce() -> String) {
        let d = detail();
        if cond {
            eprintln!("PASS [{}] {step}\n{}", self.agent, indent(&d));
            self.passed += 1;
        } else {
            eprintln!("FAIL [{}] {step}\n{}", self.agent, indent(&d));
            self.failed.push(format!("{step}: {d}"));
        }
    }

    fn finish(self) {
        eprintln!(
            "RESULT [{}] {} passed, {} failed",
            self.agent,
            self.passed,
            self.failed.len()
        );
        assert!(
            self.failed.is_empty(),
            "[{}] failed steps:\n{}",
            self.agent,
            self.failed.join("\n\n")
        );
    }
}

fn indent(s: &str) -> String {
    let s = tail(s.trim_end(), 4000);
    s.lines().map(|l| format!("    | {l}\n")).collect()
}

/// `sh -c` in the guest as the agent user, in its home; output and status.
fn as_agent_user(name: &str, script: &str) -> (String, String) {
    let r = sh(
        name,
        &format!(
            "cd /home/developer && su developer -s /bin/sh -c '{script}' 2>&1; echo \"rc=$?\""
        ),
    );
    let out = format!("{}{}", r.out, r.err);
    let rc = out
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix("rc="))
        .unwrap_or("?")
        .to_string();
    (out, rc)
}

fn git(dir: &Path, args: &[&str]) {
    let o = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}: {o:?}");
}

fn wait_screen(t: &ConPty, secs: u64, pred: impl Fn(&str) -> bool) -> (bool, String) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let s = t.screen();
        if pred(&s) {
            return (true, s);
        }
        if Instant::now() > deadline || t.exit_code().is_some() {
            return (false, s);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn wait_for_running(name: &str, secs: u64) -> Option<serde_json::Value> {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(r) = ps_row(name).filter(|r| r["status"] == "Running") {
            return Some(r);
        }
        if Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Terminal output as plain text: escape sequences and control characters
/// removed.
fn plain(raw: &str) -> String {
    let mut out = String::new();
    let mut it = raw.chars().peekable();
    while let Some(ch) = it.next() {
        match ch {
            '\x1b' => match it.next() {
                Some('[') => {
                    for c in it.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(c) = it.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' {
                            it.next();
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' => {}
            '\n' | '\t' => out.push(ch),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn run_agent(ty: &str) {
    let a = AGENTS.iter().find(|a| a.ty == ty).unwrap();
    let mut c = Checks {
        agent: a.ty,
        failed: Vec::new(),
        passed: 0,
    };
    let img = image_ref(a);

    // ---- 1. Pull.
    let p = nanosb(&["pull", &img]);
    c.ok(&format!("pull {img}"), p.code == 0, || {
        format!("exit {}\n{}{}", p.code, p.out, p.err)
    });
    if p.code != 0 {
        return c.finish();
    }

    // ---- 2. The TUI starts the agent in a panel.
    let tag = a.ty.replace("oh-my-", "om");
    let tw = uniq(&format!("ag-{tag}"));
    let _cleanup = Cleanup(vec![tw.clone()]);
    let proj = scratch(&format!("{tag} proj"));
    write(&proj.join("README.md"), "agent project\n");
    git(&proj, &["init", "-q", "-b", "main"]);
    git(&proj, &["add", "."]);
    git(&proj, &["commit", "-q", "-m", "init"]);
    let cfg = scratch(&format!("{tag} tui"));
    write(
        &cfg.join("sandbox.yml"),
        &format!(
            "sandboxes:\n  {tw}:\n    image: {img}\n    type: {ty}\n    interactive: true\n",
            ty = a.ty
        ),
    );
    let tui = |extra: &[&str]| {
        let h = home().as_os_str().to_owned();
        let cfg_file = cfg.join("sandbox.yml");
        let mut args = vec![
            "--config",
            cfg_file.to_str().unwrap(),
            "--sandbox",
            tw.as_str(),
            "--project",
            proj.to_str().unwrap(),
        ];
        args.extend_from_slice(extra);
        ConPty::spawn(
            &nanosb_bin(),
            &args,
            &cfg,
            &[
                ("NANOSB_HOME", h.as_os_str()),
                ("NANOSB_LOG", OsStr::new("debug")),
            ],
            140,
            42,
        )
    };
    let gate_env;
    let mut extra: Vec<&str> = Vec::new();
    if let Some(key) = a.gate_key.filter(|_| creds_set(a).is_empty()) {
        // The TUI refuses to start this agent without credentials (it has
        // no browser sign-in): check the refusal, then start the panel with
        // a placeholder key so the agent itself comes up.
        let t = tui(&[]);
        let (shown, screen) = wait_screen(&t, 60, |s| s.contains("is missing credentials"));
        c.ok(
            "TUI refuses the panel without credentials (no browser sign-in)",
            shown && ps_row(&tw).is_none(),
            || format!("{screen}\n{:?}", ps_row(&tw)),
        );
        drop(t);
        gate_env = format!("{key}=nanosb-placeholder-not-a-key");
        extra = vec!["-e", &gate_env];
    }
    let t = tui(&extra);
    let running = wait_for_running(&tw, 300);
    c.ok("the panel's sandbox runs", running.is_some(), || {
        format!("{:?}\n{}", ps_row(&tw), t.screen())
    });
    let (shown, screen) = wait_screen(&t, 180, |s| {
        s.contains(&tw) && a.first_screen.iter().any(|n| s.contains(n))
    });
    c.ok(
        "TUI panel shows the agent's first-run screen",
        shown,
        || {
            format!(
                "exit={:?}\n{screen}\n--- raw output (plain text, tail):\n{}",
                t.exit_code(),
                tail(&plain(&t.raw()), 3000)
            )
        },
    );
    let (question, keys, next_screen) = a.answer;
    if shown && !question.is_empty() && screen.contains(question) {
        t.send(keys);
        let (next, s2) = wait_screen(&t, 120, |s| next_screen.iter().any(|n| s.contains(n)));
        c.ok(
            "the answer takes the agent to its next screen",
            next,
            || {
                format!(
                    "{s2}\n--- raw output (plain text, tail):\n{}",
                    tail(&plain(&t.raw()), 3000)
                )
            },
        );
    }
    let bad = broken_in(&screen);
    c.ok("panel shows no crash or OS error", bad.is_empty(), || {
        format!("{bad:?}")
    });

    // ---- 3. The binary and its account-free commands, as the agent user.
    let r = sh(&tw, "uname -m; id developer");
    let rout = format!("{}{}", r.out, r.err);
    c.ok(
        "guest is x86_64 with the agent user",
        rout.lines().next().map(str::trim) == Some("x86_64") && rout.contains("developer"),
        || rout.clone(),
    );
    let (out, rc) = as_agent_user(&tw, &format!("{} --version", a.bin));
    c.ok(
        &format!("{} --version", a.bin),
        rc == "0" && out.chars().any(|ch| ch.is_ascii_digit()) && broken_in(&out).is_empty(),
        || out.clone(),
    );
    let (out, rc) = as_agent_user(&tw, &format!("{} --help", a.bin));
    c.ok(
        &format!("{} --help", a.bin),
        rc == "0"
            && ["usage", "options", "commands"]
                .iter()
                .any(|n| contains_ci(&out, n))
            && broken_in(&out).is_empty(),
        || out.clone(),
    );
    // The agent works on the project clone: edit a tracked file and commit.
    let (out, rc) = as_agent_user(
        &tw,
        "echo edit >> README.md && git add -A && git -c user.name=a -c user.email=a@a \
         commit -qm agent-edit && git log --format=%s -1",
    );
    c.ok(
        "the agent user can edit the project and commit",
        rc == "0" && out.contains("agent-edit"),
        || {
            let d = sh(
                &tw,
                "id developer; pwd; ls -lan /home/developer | head -20; ls -lan /home/developer/.git | head; \
                 tr '\\0' ' ' < /proc/1/cmdline; echo; md5sum /.nanosb/exec-agent",
            );
            format!("rc={rc}\n{out}\n--- workspace:\n{}{}", d.out, d.err)
        },
    );
    for (cmd, needle) in a.commands {
        let (out, rc) = as_agent_user(&tw, cmd);
        c.ok(
            cmd,
            contains_ci(&out, needle) && broken_in(&out).is_empty(),
            || format!("rc={rc}\n{out}"),
        );
    }
    drop(t);
    let _ = nanosb(&["rm", "-f", &tw]);

    // ---- 4. Headless prompt.
    let hl = uniq(&format!("hl-{tag}"));
    let _cleanup2 = Cleanup(vec![hl.clone()]);
    let set = creds_set(a);
    let dir = scratch(&format!("{tag} headless"));
    let mut y = format!(
        "sandboxes:\n  {hl}:\n    image: {img}\n    type: {ty}\n    prompt: {p}\n    \
         permissions: allow_all\n    timeout: 600\n",
        ty = a.ty,
        p = yq(PROMPT),
    );
    if !set.is_empty() {
        y.push_str("    env:\n");
        for k in &set {
            y.push_str(&format!("      {k}: '${{{k}}}'\n"));
        }
    }
    write(&dir.join("sandbox.yml"), &y);
    let ap = nanosb(&["apply", "-f", dir.join("sandbox.yml").to_str().unwrap()]);
    c.ok("headless: apply", ap.code == 0, || {
        format!("exit {}\n{}{}", ap.code, ap.out, ap.err)
    });
    let secs = if ap.code == 0 { 420 } else { 0 };
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut row = ps_row(&hl);
    while Instant::now() < deadline
        && row
            .as_ref()
            .is_none_or(|r| r["status"] == "Running" || r["status"] == "Starting")
    {
        std::thread::sleep(Duration::from_secs(2));
        row = ps_row(&hl);
    }
    let logs = nanosb(&["logs", &hl]);
    let log = format!("{}{}", logs.out, logs.err);
    let exit = row.as_ref().map(|r| r["exit_code"].clone());
    let stopped = row.as_ref().is_some_and(|r| r["status"] == "Stopped");
    c.ok("headless: the agent ran to its end", stopped, || {
        format!("{row:?}\n{log}")
    });
    let bad = broken_in(&log);
    if set.is_empty() && a.works_keyless {
        c.ok(
            "headless without credentials: the prompt completes (free default model)",
            exit.as_ref().is_some_and(|e| *e == 0) && log.contains(ANSWER) && bad.is_empty(),
            || format!("exit_code={exit:?} broken={bad:?}\n{log}"),
        );
    } else if set.is_empty() {
        let hit: Vec<&&str> = a
            .missing_creds
            .iter()
            .filter(|n| contains_ci(&log, n))
            .collect();
        c.ok(
            "headless without credentials: only the missing-credentials error",
            !hit.is_empty() && bad.is_empty() && !log.contains(ANSWER),
            || format!("exit_code={exit:?} matched={hit:?} broken={bad:?}\n{log}"),
        );
        eprintln!(
            "BLOCKED [{}] sign-in + headless prompt: set one of {:?} to run it",
            a.ty, a.creds
        );
    } else {
        c.ok(
            &format!("headless with {set:?}: the prompt completes"),
            exit.as_ref().is_some_and(|e| *e == 0) && log.contains(ANSWER) && bad.is_empty(),
            || format!("exit_code={exit:?} broken={bad:?}\n{log}"),
        );
    }
    c.finish();
}

macro_rules! agent_tests {
    ($($f:ident => $ty:literal),* $(,)?) => {$(
        #[test]
        #[ignore = "pulls the agent image and boots WHP microVMs"]
        fn $f() {
            run_agent($ty);
        }
    )*};
}

agent_tests! {
    agent_claude => "claude",
    agent_codex => "codex",
    agent_goose => "goose",
    agent_cursor => "cursor",
    agent_opencode => "opencode",
    agent_aider => "aider",
    agent_gemini => "gemini",
    agent_crush => "crush",
    agent_oh_my_openagent => "oh-my-openagent",
    agent_oh_my_codex => "oh-my-codex",
    agent_oh_my_claude => "oh-my-claude",
}

#[test]
fn every_agent_type_is_covered() {
    let mut types: Vec<&str> = AGENTS.iter().map(|a| a.ty).collect();
    types.sort();
    types.dedup();
    assert_eq!(types.len(), 11, "{types:?}");
}
