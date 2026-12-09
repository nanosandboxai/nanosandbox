use super::*;

const SECRET: &str = "sk-test-VALUE-never-shown-0123456789";

fn env_of(pairs: &[(&str, &str)]) -> EnvLookup {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    Box::new(move |k| map.get(k).cloned())
}

fn resolver(env: &[(&str, &str)]) -> KeyResolver {
    KeyResolver::new(env_of(env), Box::new(MemoryStore::default()))
}

struct FakeShell(Result<Vec<u8>, String>);

impl ShellRunner for FakeShell {
    fn run(&self, _timeout: Duration) -> Result<Vec<u8>, String> {
        self.0.clone()
    }
}

#[test]
#[should_panic(expected = "tests must not touch the real keychain")]
fn the_real_keychain_cannot_be_built_in_tests() {
    let _ = KeyringStore::new();
}

#[test]
fn known_keys_come_from_the_catalog() {
    let known = known_keys();
    assert!(known["ANTHROPIC_API_KEY"].contains(&"claude".to_string()));
    assert!(known.contains_key("OPENAI_API_KEY"));
    assert!(!known.contains_key("PATH"));
    assert!(!known.contains_key("GITHUB_TOKEN"), "not a provider key");
}

#[test]
fn resolver_order_is_env_then_login_shell_then_keychain() {
    let r = resolver(&[("ANTHROPIC_API_KEY", "from-env")]);
    r.set_login_shell(
        Ok(HashMap::from([
            ("ANTHROPIC_API_KEY".to_string(), "from-shell".to_string()),
            ("OPENAI_API_KEY".to_string(), "from-shell".to_string()),
        ])),
        true,
    );
    r.set("ANTHROPIC_API_KEY", "from-keychain").unwrap();
    r.set("OPENAI_API_KEY", "from-keychain").unwrap();
    r.set("OPENROUTER_API_KEY", "from-keychain").unwrap();

    assert_eq!(
        r.lookup().value("ANTHROPIC_API_KEY").as_deref(),
        Some("from-env")
    );
    assert_eq!(
        r.status().source("ANTHROPIC_API_KEY"),
        KeySource::Environment
    );
    assert_eq!(
        r.lookup().value("OPENAI_API_KEY").as_deref(),
        Some("from-shell")
    );
    assert_eq!(r.status().source("OPENAI_API_KEY"), KeySource::LoginShell);
    assert_eq!(
        r.lookup().value("OPENROUTER_API_KEY").as_deref(),
        Some("from-keychain")
    );
    assert_eq!(r.status().source("OPENROUTER_API_KEY"), KeySource::Keychain);
    assert_eq!(r.lookup().value("GEMINI_API_KEY"), None);
    assert_eq!(r.status().source("GEMINI_API_KEY"), KeySource::Missing);
    assert!(!r.status().has("GEMINI_API_KEY"));
    assert!(r.status().in_keychain("ANTHROPIC_API_KEY"));

    // Turning the import off forgets the shell's values.
    r.set_login_shell(Ok(HashMap::new()), false);
    assert_eq!(r.status().source("OPENAI_API_KEY"), KeySource::Keychain);
}

#[test]
fn keychain_writes_are_limited_to_known_single_line_keys() {
    let r = resolver(&[]);
    assert!(r
        .set("PATH", "x")
        .unwrap_err()
        .contains("not a provider key"));
    assert!(r.set("GEMINI_API_KEY", "  ").is_err());
    assert!(r.set("GEMINI_API_KEY", "a\nb").is_err());
    r.set("GEMINI_API_KEY", SECRET).unwrap();
    assert_eq!(r.status().source("GEMINI_API_KEY"), KeySource::Keychain);
    assert!(r.remove("GEMINI_API_KEY").unwrap());
    assert!(!r.remove("GEMINI_API_KEY").unwrap());
    assert_eq!(r.status().source("GEMINI_API_KEY"), KeySource::Missing);
}

#[test]
fn save_to_keychain_copies_without_the_ui_seeing_the_value() {
    let r = resolver(&[("OPENAI_API_KEY", SECRET)]);
    r.save_to_keychain("OPENAI_API_KEY").unwrap();
    assert!(r.status().in_keychain("OPENAI_API_KEY"));
    assert!(r
        .save_to_keychain("GEMINI_API_KEY")
        .unwrap_err()
        .contains("not in the app's environment"));
}

#[test]
fn overview_reports_status_per_source_and_never_a_value() {
    let r = resolver(&[("OPENAI_API_KEY", SECRET)]);
    r.set_login_shell(
        Ok(HashMap::from([(
            "OPENROUTER_API_KEY".to_string(),
            SECRET.to_string(),
        )])),
        true,
    );
    r.set("ANTHROPIC_API_KEY", SECRET).unwrap();
    let o = overview(&r, true);
    let row = |k: &str| o.rows.iter().find(|row| row.key == k).unwrap().clone();
    assert_eq!(row("ANTHROPIC_API_KEY").source, KeySource::Keychain);
    assert!(row("ANTHROPIC_API_KEY").in_keychain);
    assert!(row("ANTHROPIC_API_KEY")
        .used_by
        .contains(&"claude".to_string()));
    assert_eq!(row("OPENAI_API_KEY").source, KeySource::Environment);
    assert!(!row("OPENAI_API_KEY").in_keychain);
    assert_eq!(row("OPENROUTER_API_KEY").source, KeySource::LoginShell);
    assert_eq!(row("GEMINI_API_KEY").source, KeySource::Missing);
    assert_eq!(
        o.login_shell.imported,
        vec!["OPENROUTER_API_KEY".to_string()]
    );
    assert!(o.import_login_shell);
    let mut names: Vec<_> = o.rows.iter().map(|r| r.key.clone()).collect();
    let sorted = {
        let mut s = names.clone();
        s.sort();
        s
    };
    assert_eq!(names, sorted);
    names.dedup();
    assert_eq!(names.len(), o.rows.len());

    let json = serde_json::to_string(&o).unwrap();
    assert!(!json.contains(SECRET), "a value crossed into a DTO: {json}");
    assert!(!json.contains("sk-test"));
}

#[test]
fn env0_parsing_keeps_only_known_non_empty_names() {
    let out = b"PATH=/usr/bin\0ANTHROPIC_API_KEY=a=b=c\0OPENAI_API_KEY=\0HOME=/h\0GEMINI_API_KEY=g\nwith newline\0junk\0";
    let vars = parse_env0(out, &known_keys());
    assert_eq!(
        vars,
        HashMap::from([
            ("ANTHROPIC_API_KEY".to_string(), "a=b=c".to_string()),
            ("GEMINI_API_KEY".to_string(), "g\nwith newline".to_string()),
        ])
    );
}

#[test]
fn login_shell_import_filters_and_reports_failures() {
    let ok = FakeShell(Ok(with_marker(
        b"SHELL=/bin/zsh\0OPENAI_API_KEY=o\0AWS_SECRET=x\0",
    )));
    let vars = import_login_shell(&ok, LOGIN_SHELL_TIMEOUT).unwrap();
    assert_eq!(vars.keys().collect::<Vec<_>>(), vec!["OPENAI_API_KEY"]);

    let timeout = FakeShell(Err("/bin/zsh did not finish within 3 s".into()));
    let r = resolver(&[]);
    r.set_login_shell(import_login_shell(&timeout, LOGIN_SHELL_TIMEOUT), true);
    let status = r.login_status();
    assert!(status.ran);
    assert!(status.imported.is_empty());
    assert_eq!(
        status.error.as_deref(),
        Some("/bin/zsh did not finish within 3 s")
    );

    let no_nul = FakeShell(Ok(with_marker(b"OPENAI_API_KEY=o\n")));
    assert!(import_login_shell(&no_nul, LOGIN_SHELL_TIMEOUT)
        .unwrap_err()
        .contains("-0"));
    let no_marker = FakeShell(Ok(b"OPENAI_API_KEY=o\0".to_vec()));
    assert!(import_login_shell(&no_marker, LOGIN_SHELL_TIMEOUT)
        .unwrap_err()
        .contains("did not print its environment"));
}

fn with_marker(env: &[u8]) -> Vec<u8> {
    [ENV_MARKER, env].concat()
}

#[test]
fn profile_noise_before_marker_is_ignored() {
    // A profile that prints without a newline would otherwise glue its text
    // onto the first variable's name.
    let noisy = FakeShell(Ok([
        b"Welcome! OPENROUTER_API_KEY=fake-from-motd".as_slice(),
        ENV_MARKER,
        b"OPENAI_API_KEY=o\0".as_slice(),
    ]
    .concat()));
    let vars = import_login_shell(&noisy, LOGIN_SHELL_TIMEOUT).unwrap();
    assert_eq!(
        vars,
        HashMap::from([("OPENAI_API_KEY".to_string(), "o".to_string())])
    );
    // The real script prints exactly the marker the parser looks for.
    let home = tempfile::tempdir().unwrap();
    let mut sh = Command::new("/bin/sh");
    sh.args(["-c", LOGIN_SHELL_SCRIPT])
        .env_clear()
        .env("HOME", home.path())
        .env("OPENAI_API_KEY", "o");
    let out = run_with_timeout(sh, Duration::from_secs(5)).unwrap();
    assert!(out.windows(ENV_MARKER.len()).any(|w| w == ENV_MARKER));
}

/// Whether `pid` is still alive (a zombie counts as gone once reaped).
fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks for existence.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Kills the pid in `pidfile` (if written) on drop, so a failed assertion
/// never leaves the background child behind.
struct KillOnDrop<'a>(&'a std::path::Path);

impl Drop for KillOnDrop<'_> {
    fn drop(&mut self) {
        let pid = std::fs::read_to_string(self.0)
            .ok()
            .and_then(|p| p.trim().parse::<i32>().ok());
        if let Some(pid) = pid.filter(|p| *p > 0) {
            // SAFETY: plain syscall on the pid this test started.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }
}

/// Load-independent: the background child holds stdout for 60 s while the
/// runner times out after 300 ms. Under load the shell may not even exit in
/// time (plain timeout) or exits and the child keeps the pipe open ("kept its
/// output open") — either way the call must fail with the timeout, import
/// nothing, return far sooner than the hold time and kill the whole group.
#[test]
fn login_shell_import_times_out_when_background_child_holds_stdout() {
    let home = tempfile::tempdir().unwrap();
    let pidfile = home.path().join("bg.pid");
    let _guard = KillOnDrop(&pidfile);
    // Like `cmd &` in .zprofile: the shell exits at once, its background
    // child keeps the inherited stdout open.
    let mut sh = Command::new("/bin/sh");
    sh.args([
        "-c",
        "sleep 60 & echo $! > \"$HOME/bg.pid\"; printf '\\0NSB_ENV_START\\0OPENAI_API_KEY=o\\0'",
    ])
    .env("HOME", home.path());
    let started = Instant::now();
    let res = run_with_timeout(sh, Duration::from_millis(300));
    let elapsed = started.elapsed();
    let err = res.expect_err("a held stdout must not import anything");
    assert!(err.contains("did not finish within 0.3 s"), "{err}");
    assert!(
        elapsed < Duration::from_secs(10),
        "returned after {elapsed:?}, not the 60 s hold"
    );
    // The child (if the shell got to start it) died with the group.
    if let Some(pid) = std::fs::read_to_string(&pidfile)
        .ok()
        .and_then(|p| p.trim().parse::<i32>().ok())
    {
        let deadline = Instant::now() + Duration::from_secs(10);
        while alive(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !alive(pid),
            "the background child was killed with the group"
        );
    }
}

#[test]
fn login_shell_output_is_capped() {
    let mut big = Command::new("/bin/sh");
    big.args(["-c", "head -c 3000000 /dev/zero"]);
    let started = Instant::now();
    let err = run_with_timeout(big, Duration::from_secs(5)).unwrap_err();
    assert!(err.contains("more than 1024 KiB"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn run_with_timeout_kills_a_slow_command() {
    let mut slow = Command::new("/bin/sh");
    slow.args(["-c", "sleep 10"]);
    let started = Instant::now();
    let err = run_with_timeout(slow, Duration::from_millis(200)).unwrap_err();
    assert!(err.contains("did not finish"), "{err}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "killed promptly"
    );

    let mut fast = Command::new("/bin/sh");
    fast.args(["-c", "printf 'OPENAI_API_KEY=o\\0'"]);
    assert_eq!(
        run_with_timeout(fast, Duration::from_secs(5)).unwrap(),
        b"OPENAI_API_KEY=o\0"
    );

    let mut failing = Command::new("/bin/sh");
    failing.args(["-c", "exit 3"]);
    assert!(run_with_timeout(failing, Duration::from_secs(5))
        .unwrap_err()
        .contains("exited"));
}

#[test]
fn agent_creation_resolves_env_file_then_env_then_shell_then_keychain() {
    use crate::new_agent::{prepare, NewAgentReq};
    let r = resolver(&[]);
    r.set("CODEX_API_KEY", "from-keychain").unwrap();
    let req = NewAgentReq {
        agent: "codex".into(),
        ..Default::default()
    };
    let resolved = |r: &KeyResolver, req: &NewAgentReq| {
        prepare(req, &|k: &str| r.lookup().value(k), false)
            .map(|p| p.config.sandbox.env.get("CODEX_API_KEY").cloned())
            .unwrap()
    };
    // A keychain-only key is enough to create the agent.
    assert_eq!(resolved(&r, &req).as_deref(), Some("from-keychain"));
    r.set_login_shell(
        Ok(HashMap::from([(
            "CODEX_API_KEY".to_string(),
            "from-shell".to_string(),
        )])),
        true,
    );
    assert_eq!(resolved(&r, &req).as_deref(), Some("from-shell"));
    let with_env = KeyResolver::new(
        env_of(&[("CODEX_API_KEY", "from-env")]),
        Box::new(MemoryStore::default()),
    );
    assert_eq!(resolved(&with_env, &req).as_deref(), Some("from-env"));
    // The sandbox's env file comes first.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("agent.env");
    std::fs::write(&file, "CODEX_API_KEY=from-file\n").unwrap();
    let from_file = NewAgentReq {
        env_file: Some(file),
        ..req.clone()
    };
    assert_eq!(
        resolved(&with_env, &from_file).as_deref(),
        Some("from-file")
    );
}

/// A keychain that counts reads per key.
#[derive(Default, Clone)]
struct CountingStore {
    inner: std::sync::Arc<MemoryStore>,
    reads: std::sync::Arc<Mutex<HashMap<String, usize>>>,
}

impl CountingStore {
    fn max_reads(&self) -> usize {
        self.reads
            .lock()
            .unwrap()
            .values()
            .copied()
            .max()
            .unwrap_or(0)
    }
    fn reset(&self) {
        self.reads.lock().unwrap().clear();
    }
}

impl SecretStore for CountingStore {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        *self
            .reads
            .lock()
            .unwrap()
            .entry(key.to_string())
            .or_default() += 1;
        self.inner.get(key)
    }
    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.inner.set(key, value)
    }
    fn remove(&self, key: &str) -> Result<bool, String> {
        self.inner.remove(key)
    }
    fn label(&self) -> &'static str {
        "counting keychain"
    }
}

#[test]
fn the_keychain_is_read_at_most_once_per_key_per_request() {
    let store = CountingStore::default();
    let r = KeyResolver::new(env_of(&[]), Box::new(store.clone()));
    r.set("ANTHROPIC_API_KEY", SECRET).unwrap();

    let o = overview(&r, false);
    assert!(o.rows.len() > 3);
    assert_eq!(store.max_reads(), 1, "provider_keys overview");
    assert_eq!(
        store.reads.lock().unwrap().len(),
        o.rows.len(),
        "every known key once"
    );

    store.reset();
    let status = r.status();
    let cat = crate::commands::agents::catalog(&|k| status.has(k));
    assert!(cat.len() > 3);
    assert_eq!(store.max_reads(), 1, "agents_catalog");

    // Agent creation looks each key up at most once too.
    store.reset();
    let lookup = r.lookup();
    for _ in 0..3 {
        assert_eq!(lookup.value("ANTHROPIC_API_KEY").as_deref(), Some(SECRET));
        assert_eq!(lookup.value("GEMINI_API_KEY"), None);
        assert_eq!(lookup.value("NOT_A_PROVIDER_KEY"), None);
    }
    assert_eq!(store.max_reads(), 1);
    assert!(
        !store
            .reads
            .lock()
            .unwrap()
            .contains_key("NOT_A_PROVIDER_KEY"),
        "unknown names never reach the keychain"
    );
}
